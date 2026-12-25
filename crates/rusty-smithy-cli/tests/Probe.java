import java.nio.file.Path;
import software.amazon.smithy.build.SmithyBuild;
import software.amazon.smithy.model.Model;

// The Java CLI assembles source models before passing them to SmithyBuild.
class Probe {
    public static void main(String[] args) {
        Model model = Model.assembler().addImport(Path.of("model")).assemble().unwrap();
        new SmithyBuild().config(Path.of("smithy-build.json")).model(model).build();
    }
}
