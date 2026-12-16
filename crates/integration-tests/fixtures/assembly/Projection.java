import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Comparator;
import software.amazon.smithy.model.Model;

class Projection {
    public static void main(String[] args) throws Exception {
        var assembler = Model.assembler();
        for (var file : args) {
            assembler.addUnparsedModel(file, Files.readString(Path.of(file)));
        }
        var result = assembler.assemble();
        if (result.isBroken()) throw new IllegalArgumentException(result.getValidationEvents().toString());
        for (var value : result.unwrap().getMetadata().get("references").expectArrayNode()) {
            System.out.println("reference " + value.expectStringNode().getValue());
        }
        result.unwrap().shapes()
            .filter(shape -> shape.getId().toString().startsWith("example.") && !shape.isMemberShape())
            .sorted(Comparator.comparing(shape -> shape.getId().toString()))
            .forEach(shape -> {
                System.out.println(shape.getType() + " " + shape.getId());
                for (var member : shape.members()) {
                    System.out.println("  " + member.getMemberName() + ": " + member.getTarget());
                }
            });
    }
}
