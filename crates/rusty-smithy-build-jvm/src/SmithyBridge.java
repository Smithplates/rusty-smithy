import java.io.DataInputStream;
import java.io.DataOutputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.PrintWriter;
import java.io.StringWriter;
import java.nio.charset.StandardCharsets;
import java.nio.file.Path;
import java.util.ArrayList;
import java.util.HashSet;
import java.util.Optional;
import java.util.ServiceConfigurationError;
import java.util.ServiceLoader;
import java.util.Set;
import java.util.function.Function;
import java.util.logging.Level;
import java.util.logging.Logger;
import software.amazon.smithy.build.FileManifest;
import software.amazon.smithy.build.PluginContext;
import software.amazon.smithy.build.ProjectionTransformer;
import software.amazon.smithy.build.TransformContext;
import software.amazon.smithy.build.SmithyBuildPlugin;
import software.amazon.smithy.build.model.ProjectionConfig;
import software.amazon.smithy.model.Model;
import software.amazon.smithy.model.loader.ModelAssembler;
import software.amazon.smithy.model.shapes.ModelSerializer;
import software.amazon.smithy.model.node.ArrayNode;
import software.amazon.smithy.model.node.Node;
import software.amazon.smithy.model.node.ObjectNode;
import software.amazon.smithy.model.node.StringNode;
import software.amazon.smithy.model.validation.Severity;
import software.amazon.smithy.model.validation.ValidatedResult;
import software.amazon.smithy.model.validation.ValidatedResultException;
import software.amazon.smithy.model.validation.ValidationEvent;
import software.amazon.smithy.model.validation.Validator;

class SmithyBridge {
    private final ServiceLoader<SmithyBuildPlugin> plugins = ServiceLoader.load(SmithyBuildPlugin.class);
    private final ServiceLoader<ProjectionTransformer> transforms = ServiceLoader.load(ProjectionTransformer.class);
    private final Function<String, Optional<SmithyBuildPlugin>> pluginFactory =
            SmithyBuildPlugin.createServiceFactory(plugins);
    private final Function<String, Optional<ProjectionTransformer>> transformFactory =
            ProjectionTransformer.createServiceFactory(transforms);
    // One serial projection preflight supplies the model and events to every plugin.
    private ValidatedResult<Model> projected;

    public static void main(String[] args) throws IOException {
        var input = new DataInputStream(System.in);
        var output = new DataOutputStream(System.out);
        System.setIn(InputStream.nullInputStream());
        System.setOut(System.err);
        SmithyBridge bridge;
        try {
            if (args.length != 0) {
                configureLogging(args[0]);
            }
            bridge = new SmithyBridge();
            success(output, bridge.discover(args.length != 0));
        } catch (Exception | AssertionError | ServiceConfigurationError failure) {
            error(output, failure);
            return;
        }

        while (true) {
            int length;
            try {
                length = input.readInt();
            } catch (EOFException end) {
                return;
            }
            if (length <= 0) {
                error(output, new IllegalArgumentException("Invalid request length: " + length));
                return;
            }
            byte[] bytes = new byte[length];
            input.readFully(bytes);
            try {
                var request = Node.parse(new String(bytes, StandardCharsets.UTF_8)).expectObjectNode();
                if (request.getMember("validate").isPresent()) {
                    success(output, bridge.validate(request));
                } else if (request.getMember("transform").isPresent()) {
                    success(output, bridge.transform(request));
                } else {
                    success(output, bridge.execute(request));
                }
            } catch (Exception | AssertionError | ServiceConfigurationError failure) {
                error(output, failure);
            }
        }
    }

    private static void configureLogging(String setting) {
        Level level;
        if (setting.equals("default")) {
            if (System.getProperty("java.util.logging.config.file") != null
                    || System.getProperty("java.util.logging.config.class") != null
                    || System.getProperty("java.util.logging.manager") != null) {
                return;
            }
            level = Level.WARNING;
        } else {
            level = Level.parse(setting);
        }
        var root = Logger.getLogger("");
        root.setLevel(level);
        for (var handler : root.getHandlers()) {
            handler.setLevel(level);
        }
    }

    private static void success(DataOutputStream output, Node result) throws IOException {
        frame(output, Node.printJson(result), false);
    }

    private static void error(DataOutputStream output, Throwable failure) throws IOException {
        var trace = new StringWriter();
        failure.printStackTrace(new PrintWriter(trace));
        frame(output, trace.toString(), true);
    }

    private static void frame(DataOutputStream output, String payload, boolean error) throws IOException {
        byte[] bytes = payload.getBytes(StandardCharsets.UTF_8);
        output.writeBytes("RSB2");
        output.writeInt(error ? -bytes.length : bytes.length);
        output.write(bytes);
        output.flush();
    }

    private ObjectNode discover(boolean loggingConfigured) {
        var reserved = System.getProperty("rusty.smithy.nativePlugins", "");
        var nativePlugins = reserved.isEmpty() ? Set.of() : Set.of(reserved.split(","));
        var list = ArrayNode.builder();
        for (var plugin : plugins) {
            var name = plugin.getName();
            if (nativePlugins.contains(name)) {
                continue;
            }
            list.withValue(Node.objectNodeBuilder()
                    .withMember("name", name)
                    .withMember("class", plugin.getClass().getName())
                    .withMember("valid", plugin.requiresValidModel())
                    .withMember("after", Node.fromStrings(plugin.runAfter()))
                    .withMember("before", Node.fromStrings(plugin.runBefore()))
                    .build());
        }
        var transformers = ArrayNode.builder();
        for (var transform : transforms) {
            if (transform.getName().equals("filterSuppressions")
                    || !transform.getClass().getPackageName().equals("software.amazon.smithy.build.transforms")) {
                transformers.withValue(transform.getName());
            }
        }
        return Node.objectNodeBuilder().withMember("plugins", list.build())
                .withMember("transforms", transformers.build())
                .withMember("projectionValidation", true)
                .withMember("loggingConfigured", loggingConfigured).build();
    }

    private ObjectNode execute(ObjectNode request) {
        var name = request.expectStringMember("plugin").getValue();
        var plugin = pluginFactory.apply(name)
                .orElseThrow(() -> new IllegalArgumentException("Missing plugin: " + name));
        var context = context(request, plugin.requiresValidModel());
        plugin.execute(context);
        return Node.objectNodeBuilder().withMember("files", files(context.getFileManifest()))
                .withMember("shared", files(context.getSharedFileManifest())).build();
    }

    private static ArrayNode files(FileManifest manifest) {
        var files = ArrayNode.builder();
        for (var path : manifest.getFiles()) {
            files.withValue(manifest.getBaseDir().relativize(path).toString());
        }
        return files.build();
    }

    private static ArrayList<Path> roots(ObjectNode request) {
        var roots = new ArrayList<Path>();
        for (var root : request.expectArrayMember("roots")) {
            roots.add(Path.of(root.expectStringNode().getValue()).toAbsolutePath());
        }
        return roots;
    }

    private static ValidatedResult<Model> projectedModel(ObjectNode request, boolean validate) {
        var removed = new HashSet<>(request.expectArrayMember("removedTraits").getElementsAs(StringNode::getValue));
        var assembler = Model.assembler().addUnparsedModel("model.json", request.expectStringMember("model").getValue());
        if (!validate || !removed.isEmpty()) {
            assembler.disableValidation();
        }
        if (removed.isEmpty()) {
            return assembler.assemble();
        }

        // JSON loading reports missing trait definitions even with validation disabled.
        // Forgive only tracked removals, then validate the in-memory model as Smithy Build does.
        var result = assembler.putProperty(ModelAssembler.ALLOW_UNKNOWN_TRAITS, true).assemble();
        var events = new ArrayList<ValidationEvent>();
        String prefix = "Unable to resolve trait `";
        for (var event : result.getValidationEvents()) {
            if (event.getId().equals(Validator.MODEL_ERROR + ".UnresolvedTrait")) {
                String message = event.getMessage();
                int end = message.indexOf('`', prefix.length());
                if (message.startsWith(prefix) && end >= 0 && removed.contains(message.substring(prefix.length(), end))) {
                    continue;
                }
                event = event.toBuilder().severity(Severity.ERROR).build();
            }
            events.add(event);
        }
        var model = result.getResult().orElse(null);
        var loaded = new ValidatedResult<>(model, events);
        if (!validate || loaded.isBroken() || model == null) {
            return loaded;
        }
        var validated = Model.assembler().addModel(model).assemble();
        events = new ArrayList<>(events);
        events.addAll(validated.getValidationEvents());
        return new ValidatedResult<>(validated.getResult().orElse(null), events);
    }

    private ObjectNode validate(ObjectNode request) {
        projected = null;
        projected = projectedModel(request, true);
        var events = ArrayNode.builder();
        for (var event : projected.getValidationEvents()) {
            events.withValue(event.toNode());
        }
        var response = Node.objectNodeBuilder().withMember("events", events.build());
        if (projected.isBroken()) {
            response.withMember("error", new ValidatedResultException(projected.getValidationEvents()).getMessage());
        }
        return response.build();
    }

    private ObjectNode transform(ObjectNode request) {
        var name = request.expectStringMember("transform").getValue();
        var provider = transformFactory.apply(name).orElseThrow();
        var original = Model.assembler()
                .addUnparsedModel("original.json", request.expectStringMember("original").getValue())
                .assemble();
        var context = TransformContext.builder().model(projectedModel(request, false).unwrap())
                .originalModel(original.getResult().orElseThrow())
                .originalModelValidationEvents(original.getValidationEvents())
                .sources(new HashSet<>(roots(request)))
                .projectionName(request.expectStringMember("projectionName").getValue())
                .settings(request.expectObjectMember("settings"))
                .build();
        var result = provider.transform(context);
        return Node.objectNodeBuilder().withMember("model", ModelSerializer.builder().build().serialize(result))
                .withMember("queued", Node.fromStrings(provider.getAdditionalProjections(context))).build();
    }

    private PluginContext context(ObjectNode request, boolean requiresValidModel) {
        var roots = roots(request);
        String source = roots.isEmpty() ? "sources.json" : roots.get(0).toString();
        var original = Model.assembler().disableValidation()
                .addDocumentNode(Node.parse(request.expectStringMember("sources").getValue(), source))
                .addUnparsedModel("imports.json", request.expectStringMember("imports").getValue())
                .assemble().unwrap();
        var shared = FileManifest.create(Path.of(request.expectStringMember("shared").getValue()));
        for (var path : request.expectArrayMember("sharedFiles")) {
            shared.addFile(Path.of(path.expectStringNode().getValue()));
        }
        var model = requiresValidModel ? projected.unwrap() : projected.getResult().orElseThrow();
        return PluginContext.builder()
                .model(model)
                .events(projected.getValidationEvents())
                .originalModel(original)
                .sources(roots)
                .projection(request.expectStringMember("projectionName").getValue(),
                        ProjectionConfig.fromNode(request.expectObjectMember("projection")))
                .settings(request.expectObjectMember("settings"))
                .artifactName(request.getStringMemberOrDefault("artifact", null))
                .fileManifest(FileManifest.create(Path.of(request.expectStringMember("output").getValue())))
                .sharedFileManifest(shared)
                .pluginClassLoader(Thread.currentThread().getContextClassLoader())
                .build();
    }
}
