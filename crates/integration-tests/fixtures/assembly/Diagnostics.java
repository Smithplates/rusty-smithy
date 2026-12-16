import java.nio.file.Files;
import java.nio.file.Path;
import software.amazon.smithy.model.Model;

class Diagnostics {
    public static void main(String[] args) throws Exception {
        var result = Model.assembler().addUnparsedModel(args[0], Files.readString(Path.of(args[0]))).assemble();
        for (var event : result.getValidationEvents().stream().sorted().toList()) {
            var location = event.getSourceLocation();
            System.out.print(event.getSeverity() + " " + event.getId() + " "
                + location.getLine() + ":" + location.getColumn() + "\n");
        }
    }
}
