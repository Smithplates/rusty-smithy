import java.nio.file.Files;
import java.nio.file.Path;
import software.amazon.smithy.model.Model;

class Events {
    public static void main(String[] args) throws Exception {
        var definitions = Files.readString(Path.of(args[0]));
        for (int i = 1; i < args.length; i++) {
            var result = Model.assembler()
                .addUnparsedModel("indexed.smithy", definitions)
                .addUnparsedModel(args[i], Files.readString(Path.of(args[i])))
                .assemble();
            System.out.println(args[i] + (result.isBroken() ? " rejected" : " accepted"));
            for (var event : result.getValidationEvents().stream().sorted().toList()) {
                var location = event.getSourceLocation();
                System.out.println("  " + event.getSeverity() + " " + event.getId() + " "
                    + event.getShapeId().map(Object::toString).orElse("-") + " "
                    + location.getLine() + ":" + location.getColumn() + " " + event.getMessage());
            }
        }
    }
}
