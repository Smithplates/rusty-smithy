import java.nio.file.Path;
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
        check("TraitDiffRule", "PrivateAccess");
        check("required", "Target");
    }

    private static void check(String target, String event) {
        var source = "$version: \"2.0\"\nnamespace example\nstructure Record { value: " + target + " }";
        var result = Model.assembler().addUnparsedModel("restricted.smithy", source).assemble();
        if (!result.isBroken() || result.getValidationEvents().stream().noneMatch(e -> e.getId().equals(event))) {
            throw new AssertionError(result.getValidationEvents());
        }
    }
}
