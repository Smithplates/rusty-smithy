import com.jacoby6000.smithplates.plugin.SmithplatesBuildPlugin;
import java.io.IOException;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.util.logging.Level;
import java.util.logging.Logger;
import software.amazon.smithy.build.FileManifest;
import software.amazon.smithy.build.PluginContext;
import software.amazon.smithy.model.Model;
import software.amazon.smithy.model.node.Node;

/** Native entry point for the Smithy run plugin. The working directory is the artifact root. */
public final class SmithplatesRun {
    public static void main(String[] args) throws IOException {
        if (args.length < 1 || args.length > 2 || (args.length == 2 && !args[1].equals("--capture"))) {
            throw new IllegalArgumentException("usage: smithplates-run SETTINGS.json [--capture]");
        }
        Level level = Level.parse(System.getenv().getOrDefault("SMITHPLATES_LOG_LEVEL", "WARNING"));
        Logger root = Logger.getLogger("");
        root.setLevel(level);
        for (var handler : root.getHandlers()) {
            handler.setLevel(level);
        }
        Path settings = Path.of(System.getenv().getOrDefault("SMITHY_ROOT_DIR", ".")).resolve(args[0]);
        var config = Node.parse(Files.readString(settings), settings.toString()).expectObjectNode();
        byte[] input = System.in.readAllBytes();
        if (args.length == 2) {
            Files.write(Path.of("stdin.json"), input);
        }
        var model = Model.assembler()
                .addUnparsedModel("projection.json", new String(input, StandardCharsets.UTF_8))
                .assemble().unwrap();
        var manifest = FileManifest.create(Path.of("").toAbsolutePath());
        var context = PluginContext.builder().model(model).settings(config).fileManifest(manifest).build();
        new SmithplatesBuildPlugin().execute(context);
        if (manifest.getFiles().isEmpty()) {
            throw new IllegalStateException("Smithplates generated no files; check service selection and settings");
        }
    }
}
