import java.nio.file.Files;
import java.nio.file.Path;
import java.util.Comparator;
import software.amazon.smithy.model.Model;
import software.amazon.smithy.model.node.Node;
import software.amazon.smithy.model.traits.DefaultTrait;
import software.amazon.smithy.model.traits.synthetic.SyntheticShapeTrait;

class Projection {
    public static void main(String[] files) throws Exception {
        var assembler = Model.assembler();
        for (var file : files) {
            assembler.addUnparsedModel(file, Files.readString(Path.of(file)));
        }
        var result = assembler.assemble();
        result.getValidationEvents().forEach(System.err::println);
        result.unwrap().shapes()
            .filter(s -> s.getId().getNamespace().startsWith("example.") && !s.isMemberShape())
            .sorted(Comparator.comparing(s -> s.getId().toString()))
            .forEach(s -> {
                var marker = s.hasTrait(SyntheticShapeTrait.ID) ? " @synthetic" : "";
                System.out.println(s.getType() + " " + s.getId() + marker);
                for (var member : s.members()) {
                    var value = member.getTrait(DefaultTrait.class)
                        .map(t -> " = " + Node.printJson(t.toNode())).orElse("");
                    System.out.println("  " + member.getMemberName() + ": " + member.getTarget() + value);
                }
            });
    }
}
