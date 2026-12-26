import java.util.logging.Logger;
import software.amazon.smithy.build.PluginContext;
import software.amazon.smithy.build.ProjectionTransformer;
import software.amazon.smithy.build.SmithyBuildPlugin;
import software.amazon.smithy.build.TransformContext;
import software.amazon.smithy.model.Model;
import software.amazon.smithy.model.node.Node;
import software.amazon.smithy.model.shapes.ShapeId;
import software.amazon.smithy.model.shapes.StringShape;
import software.amazon.smithy.model.traits.DynamicTrait;

public final class LoggingProbe implements SmithyBuildPlugin {
    private static final Logger LOG = Logger.getLogger(LoggingProbe.class.getName());
    private static final ShapeId MARKER = ShapeId.from("example#marker");
    private static final ShapeId USER = ShapeId.from("example#User");

    public static final class CheckMarker implements ProjectionTransformer {
        public String getName() {
            return "check-marker";
        }

        public Model transform(TransformContext context) {
            var model = context.getModel();
            checkMarker(model);
            if (context.getSettings().getBooleanMemberOrDefault("addUnknown", false)) {
                var user = model.expectShape(USER, StringShape.class).toBuilder();
                user.addTrait(new DynamicTrait(ShapeId.from("example#unexpected"), Node.objectNode()));
                return model.toBuilder().addShape(user.build()).build();
            }
            return model;
        }
    }

    public LoggingProbe() {
        log("discovery");
    }

    @Override
    public String getName() {
        return "logging-probe";
    }

    @Override
    public void execute(PluginContext context) {
        log("execution");
        System.out.println("probe direct stdout");
        System.err.println("probe direct stderr");
        if (context.getSettings().getBooleanMemberOrDefault("fail", false)) {
            throw new IllegalStateException("logging probe failed");
        }
        if (context.getSettings().getBooleanMemberOrDefault("checkMarker", false)) {
            checkMarker(context.getModel());
        }
        context.getFileManifest().writeFile("result.txt", "success");
    }

    private static void checkMarker(Model model) {
        if (model.getShape(MARKER).isPresent() || !model.expectShape(USER).hasTrait(MARKER)) {
            throw new AssertionError("expected an applied marker without a definition");
        }
    }

    private static void log(String phase) {
        LOG.fine("probe " + phase + " fine");
        LOG.info("probe " + phase + " info");
        LOG.warning("probe " + phase + " warning");
        LOG.severe("probe " + phase + " severe");
    }
}
