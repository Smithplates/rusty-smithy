import java.io.IOException;
import java.nio.file.Files;
import java.util.List;
import software.amazon.smithy.build.PluginContext;
import software.amazon.smithy.build.SmithyBuildPlugin;
import software.amazon.smithy.model.shapes.ShapeId;

public final class Probe implements SmithyBuildPlugin {
    private enum Stage { DISCOVERED, TRANSFORMED, SUCCEEDED, FAILED }
    private static Stage stage;

    public Probe() throws IOException {
        System.out.println("provider stdout");
        if (System.in.read() != -1) {
            throw new AssertionError("provider can read bridge input");
        }
        System.err.println("provider stderr");
    }

    public static final class Duplicate implements SmithyBuildPlugin {
        public String getName() { return "fixture"; }
        public void execute(PluginContext context) { throw new AssertionError("duplicate executed"); }
    }

    public static final class Model implements SmithyBuildPlugin {
        public String getName() { return "model"; }
        public List<String> runAfter() { throw new AssertionError("native plugin metadata queried"); }
        public void execute(PluginContext context) { throw new AssertionError("native plugin replaced"); }
    }

    public static final class Reader implements SmithyBuildPlugin {
        public String getName() { return "reader"; }
        public List<String> runAfter() { return List.of("fixture::alias"); }
        public void execute(PluginContext context) {
            if (stage != Stage.SUCCEEDED && stage != Stage.FAILED) {
                throw new AssertionError("reader did not follow fixture in the same JVM");
            }
            if (context.getArtifactName().isPresent()
                    || context.getSharedFileManifest().hasFile("marker") != (stage == Stage.SUCCEEDED)) {
                throw new AssertionError("incorrect alias or shared files");
            }
            context.getFileManifest().writeFile("read", "ok");
            stage = Stage.DISCOVERED;
        }
    }
    public static final class Queue implements software.amazon.smithy.build.ProjectionTransformer {
        public String getName() { return "queue"; }
        public software.amazon.smithy.model.Model transform(software.amazon.smithy.build.TransformContext ctx) {
            if (stage != Stage.DISCOVERED) {
                throw new AssertionError("transform did not follow discovery in the same JVM");
            }
            stage = Stage.TRANSFORMED;
            return ctx.getModel();
        }
        public List<String> getAdditionalProjections(software.amazon.smithy.build.TransformContext ctx) {
            return List.of(ctx.getSettings().expectStringMember("next").getValue());
        }
    }
    public String getName() { return "fixture"; }
    public List<String> runAfter() {
        stage = Stage.DISCOVERED;
        return List.of("model");
    }
    public List<String> runBefore() { return List.of("build-info"); }

    public void execute(PluginContext context) {
        System.out.println("plugin stdout");
        if (stage != Stage.TRANSFORMED) {
            throw new AssertionError("fixture did not follow transform in the same JVM");
        }
        var local = ShapeId.from("test#Local");
        var imported = ShapeId.from("test#Imported");
        var dir = context.getFileManifest().getBaseDir();
        var original = context.getOriginalModel().orElseThrow();
        if (!context.getProjectionName().equals("sample")
                || context.getProjection().orElseThrow().getTransforms().size() != 1
                || !context.getArtifactName().orElseThrow().equals("alias")
                || !original.getShape(imported).isPresent()
                || context.getModel().getShape(imported).isPresent()
                || !context.getModel().getShape(local).isPresent()
                || !context.isSourceShape(local) || context.isSourceShape(imported)
                || !context.isSourceMetadata("tag")
                || !context.getSources().iterator().next().endsWith("local.smithy")
                || Files.exists(dir.resolveSibling("build-info").resolve("smithy-build-info.json"))
                || !Files.exists(dir.resolveSibling("model").resolve("model.json"))) {
            throw new AssertionError("incorrect context or ordering");
        }
        var key = "$serde_json::private::Number";
        if (!original.getMetadata().get("tag").expectObjectNode().expectStringMember(key).getValue().equals("123")
                || !original.getMetadata().get("importedTag").expectObjectNode().expectStringMember(key).getValue().equals("456")
                || !context.getModel().getMetadata().get("tag").expectObjectNode().expectStringMember(key).getValue().equals("123")) {
            throw new AssertionError("literal number key was not preserved");
        }
        var message = context.getSettings().expectStringMember("message").getValue();
        if (message.equals("fail")) {
            stage = Stage.FAILED;
            throw new IllegalStateException("probe failed");
        }
        context.getFileManifest().writeFile("result", message);
        context.getSharedFileManifest().writeFile("marker", "shared");
        stage = Stage.SUCCEEDED;
    }
}
