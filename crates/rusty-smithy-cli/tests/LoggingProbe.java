import java.util.logging.Logger;
import software.amazon.smithy.build.PluginContext;
import software.amazon.smithy.build.SmithyBuildPlugin;

public final class LoggingProbe implements SmithyBuildPlugin {
    private static final Logger LOG = Logger.getLogger(LoggingProbe.class.getName());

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
        context.getFileManifest().writeFile("result.txt", "success");
    }

    private static void log(String phase) {
        LOG.fine("probe " + phase + " fine");
        LOG.info("probe " + phase + " info");
        LOG.warning("probe " + phase + " warning");
        LOG.severe("probe " + phase + " severe");
    }
}
