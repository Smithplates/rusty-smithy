import java.io.IOException;
import java.nio.file.Files;
import java.nio.file.Path;
import software.amazon.smithy.build.PluginContext;
import software.amazon.smithy.build.SmithyBuildPlugin;
import software.amazon.smithy.model.shapes.ShapeId;

public final class MixedProvider implements SmithyBuildPlugin {
    public MixedProvider() throws IOException {
        Files.writeString(Path.of("java-constructed"), "mixed-provider");
    }

    @Override
    public String getName() {
        return "mixed-provider";
    }

    @Override
    public void execute(PluginContext context) {
        for (String id : new String[]{
                "project#Visible", "local#Imported", "release#Payload", "maven#Imported"
        }) {
            context.getModel().expectShape(ShapeId.from(id));
        }
        if (context.getModel().getShape(ShapeId.from("project#Hidden")).isPresent()) {
            throw new AssertionError("projection did not remove the internal shape");
        }
        context.getFileManifest().writeFile("result.txt", context.getProjectionName());
    }
}
