import java.nio.file.Files;
import java.nio.file.Path;
import software.amazon.smithy.model.Model;

class Schema {
    public static void main(String[] args) throws Exception {
        for (String name : args) {
            var result = Model.assembler().addUnparsedModel(name, Files.readString(Path.of(name))).assemble();
            System.out.println(name + ": " + (result.isBroken() ? "broken" : "ok"));
            result.getValidationEvents().stream()
                    .map(e -> e.getSeverity() + " " + e.getId() + " " + e.getShapeId().orElseThrow())
                    .sorted().forEach(System.out::println);
        }
    }
}
