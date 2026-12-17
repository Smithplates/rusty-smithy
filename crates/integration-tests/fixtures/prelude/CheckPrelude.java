import java.nio.file.Path;
import java.util.List;
import software.amazon.smithy.model.Model;
import software.amazon.smithy.model.node.Node;
import software.amazon.smithy.model.shapes.ShapeId;

class CheckPrelude {
    public static void main(String[] args) throws Exception {
        var model = Model.assembler().addImport(Path.of("public.smithy")).assemble().unwrap();
        var refs = model.getMetadata().get("refs").expectArrayNode().getElementsAs(Node::expectStringNode);
        for (var ref : refs) {
            System.out.println(ref.getValue());
        }
        var member = model.expectShape(ShapeId.from("example#Record$value")).asMemberShape().get();
        System.out.println(member.getTarget());
        check("smithy.api", "TraitDiffRule");
        check("smithy.api", "smithy.api#TraitDiffRule");
        check("example", "TraitDiffRule", "PrivateAccess");
        check("example", "required", "Target");
    }

    private static void check(String namespace, String target, String... events) {
        var source = "$version: \"2.0\"\nnamespace " + namespace + "\nstructure Record { value: " + target + " }";
        var result = Model.assembler().addUnparsedModel("restricted.smithy", source).assemble();
        var actual = result.getValidationEvents().stream().map(event -> event.getId()).toList();
        if (!actual.equals(List.of(events))) {
            throw new AssertionError(result.getValidationEvents());
        }
    }
}
