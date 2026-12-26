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
import software.amazon.smithy.model.shapes.ModelSerializer;
import software.amazon.smithy.model.node.ArrayNode;
import software.amazon.smithy.model.node.Node;
import software.amazon.smithy.model.node.ObjectNode;

class SmithyBridge {
    private final ServiceLoader<SmithyBuildPlugin> plugins = ServiceLoader.load(SmithyBuildPlugin.class);
    private final ServiceLoader<ProjectionTransformer> transforms = ServiceLoader.load(ProjectionTransformer.class);
    private final Function<String, Optional<SmithyBuildPlugin>> pluginFactory =
            SmithyBuildPlugin.createServiceFactory(plugins);
    private final Function<String, Optional<ProjectionTransformer>> transformFactory =
            ProjectionTransformer.createServiceFactory(transforms);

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
                success(output, request.getMember("transform").isPresent()
                        ? bridge.transform(request) : bridge.execute(request));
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
        var list = ArrayNode.builder();
        var names = new HashSet<String>();
        for (var plugin : plugins) {
            if (names.add(plugin.getName())) {
                list.withValue(Node.objectNodeBuilder()
                        .withMember("name", plugin.getName())
                        .withMember("valid", plugin.requiresValidModel())
                        .withMember("after", Node.fromStrings(plugin.runAfter()))
                        .withMember("before", Node.fromStrings(plugin.runBefore()))
                        .build());
            }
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

    private static Model model(ObjectNode request, String key) {
        return Model.assembler().disableValidation()
                .addUnparsedModel(key + ".json", request.expectStringMember(key).getValue())
                .assemble().unwrap();
    }

    private ObjectNode transform(ObjectNode request) {
        var name = request.expectStringMember("transform").getValue();
        var provider = transformFactory.apply(name).orElseThrow();
        var original = Model.assembler()
                .addUnparsedModel("original.json", request.expectStringMember("original").getValue())
                .assemble();
        var context = TransformContext.builder().model(model(request, "model"))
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

    private static PluginContext context(ObjectNode request, boolean requiresValidModel) {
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
        var projected = Model.assembler()
                .addUnparsedModel("model.json", request.expectStringMember("model").getValue())
                .assemble();
        // unwrap enforces isBroken() and reports Java validation events to the caller.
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
