use std::fmt::Write as _;

use rusty_smithy_interpreter::{DiagnosticKind, assemble, assemble_with_diagnostics};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

const VALID: &str = include_str!("../../fixtures/selectors/valid.smithy");
const INVALID: &str = include_str!("../../fixtures/selectors/invalid.smithy");
const BOUND: &str = include_str!("../../fixtures/selectors/bound.smithy");
const RESTATED: &str = include_str!("../../fixtures/selectors/restated.smithy");
const MARKED_STRING: &str = "@mark @length(min: 2) string S\nstructure T { a: S }";
const ERROR_ROOT: &str =
    ":root(operation -[error]-> :is([trait|error=client], [trait|error=server] < operation))";
const MISSING_ERROR: &str = "@mark operation S { errors: [Missing] }";
const MID: &str = "@mixin structure Mid with [Missing] {}\n@mark structure S with [Mid] {}";
const NO_PARENT_DOC: &str = "structure:not(-[mixin]-> [trait|documentation])";
const NO_PARENT_DOC_EDGE: &str =
    "structure:not(-[mixin]-> -[trait]-> [id=smithy.api#documentation])";
const NO_INPUT_ANCESTOR_DOC: &str =
    "operation:not(-[input]-> -[mixin]-> -[mixin]-> -[trait]-> [id=smithy.api#documentation])";
const INPUT_CHAIN: &str = "@mixin structure Mid with [Missing] {}\nstructure Input with [Mid] {}\n@mark operation S { input: Input }";
const NO_INPUT_DOC: &str = "operation:not(-[input]-> [trait|documentation])";
const NO_INPUT_DOC_EDGE: &str =
    "operation:not(-[input]-> -[trait]-> [id=smithy.api#documentation])";
const NO_NEW_PARENT_DOC: &str = "operation:not(-[input]-> -[mixin]-> [trait|documentation=new])";
const OPEN_INPUT: &str = "structure Input with [Missing] {}\n@mark operation S { input: Input }";
const NO_INPUT_REQUIRED: &str = "operation:not(-[input]-> [trait|required])";
const ENUM_A: &str = "enum:test(> member [trait|enumValue=A])";
const LATE_ENUM: &str = "@mixin enum Known { A }\n@mark enum S with [Missing, Known] {}";
const DOC_OPERATION: &str = "structure Input with [Missing] {}\n@documentation(\"local\") @mark operation S { input: Input }";
const NO_REVERSE_DOC: &str =
    "operation:not(-[trait]-> [id=smithy.api#documentation] <-[trait]- [id=example#Input])";
const NO_INPUT_STRING: &str = "operation:not(-[input]-> [trait|String])";
const CUSTOM_OPERATION: &str = "@trait structure custom {}\nstructure Input with [Missing] {}\n@custom @mark operation S { input: Input }";
const DATA_PRESENT: &str = "operation:test(-[input]-> [trait|example#data ?= true])";
const NO_NEW_MEMBER_DOC: &str = "structure:not(> member [trait|documentation=new])";
const HIDDEN_DOC: &str = "@documentation(\"local\") @mixin(localTraits: [documentation]) structure Mid with [Missing] {}\nstructure Input with [Mid] {}\n@mark operation S { input: Input }";
const GATED_EXCLUSION: &str = "operation:test(operation :not(-[error]-> [trait|error=client]), service) :not(-[error]-> [id|name=B][trait|error=server])";
const CONFLICTING_GATE: &str =
    "operation:not(:not(-[error]-> [trait|error=client]) :test(-[error]-> [trait|error=client]))";
const REVERSED_GATE: &str =
    "operation:not(:test(-[error]-> [trait|error=client]) :not(-[error]-> [trait|error=client]))";
const INDEPENDENT_GATE: &str = "operation:not(:not(-[error]-> [id|name=A][trait|error=client]) :test(-[error]-> [id|name=B][trait|error=client]))";
const TOPDOWN_EXCLUSION: &str =
    "operation:topdown(:not(-[error]-> [trait|error=client]), -[error]-> [trait|error=server])";
const CONTRADICTORY_FILTER_ARMS: &str = "operation:is(:test(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=client]), :test(-[error]-> [trait|error=server]):not(-[error]-> [trait|error=server]))";
const COMPLEMENTARY_FILTER_ARMS: &str = "operation:is(:test(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=server]), :test(-[error]-> [trait|error=server]):not(-[error]-> [trait|error=client]))";
const INDEPENDENT_FILTER_ARMS: &str = "operation:is(:test(-[error]-> [id|name=A][trait|error=client]):not(-[error]-> [id|name=B][trait|error=client]), :test(-[error]-> [id|name=A][trait|error=server]))";
const SPLIT_TOPDOWN: &str = "operation:topdown(:is([id|name=A] -[error]-> [trait|error=client], [id|name=B] -[error]-> [trait|error=server]))";
const SPLIT_TEST: &str = "operation:test(:is([id|name=A] -[error]-> [trait|error=client], [id|name=B] -[error]-> [trait|error=server]))";
const SPLIT_NOT: &str = ":not(:is([id|name=A] -[error]-> [trait|error=client], [id|name=B] -[error]-> [trait|error=server]))";
const ROOT_NEGATED_TEST: &str =
    "operation:test(-[error]-> [trait|error=client,server]):not(-[error]-> [trait|error=client])";
const SPLIT_IN: &str = "operation:in(:is([id|name=A] -[error]-> [trait|error=client] <-[error]- [id|name=A], [id|name=B] -[error]-> [trait|error=server] <-[error]- [id|name=B]))";
const SPLIT_ROOT: &str = " :root([id|name=Z])";
const SHARED_ERROR: &str =
    "operation A { errors: [E] }\noperation B { errors: [E] }\n@mark string Z";
const INHERITED_EXCLUSION: &str = "service:test(:topdown(:test(-[error]-> [trait|error=client]), operation :root(service -[error]-> [trait|error=client])) operation, -[error]-> [trait|error=server])";
const MISSING_PUT: &str = "@mark resource S { put: Missing }";
const FRONTIER_TEST: &str = "operation:test(:recursive(:is(-[error]->, [trait|error=client] <, [trait|error=server] -[trait]->)) :not(structure))";
const FRONTIER_IN: &str = "operation:in(:recursive(:is(-[error]->, [trait|error=client] <, [trait|error=server] -[trait]->)) :is(operation, <-[trait]- < operation))";
const RECURSIVE_WITNESS: &str = "operation:test(-[error]-> :test(:recursive(:is([trait|error=client], [trait|error=server] < operation))))";
const REVERSE_ROOT: &str = ":root([id=smithy.api#error] <-[trait]- :is([trait|error=client], [trait|error=server] < operation))";
const RETURN_CHOICE: &str =
    "< operation -[error]-> :is([trait|error=client], [trait|error=server] < operation)";
const NESTED_MEMBERSHIP: &str = "operation:in(:is(-[error]-> :is([trait|error=client], [trait|error=server] < operation), blob) :is(< operation, operation))";
const NESTED_SET: &str = "operation :is(-[error]-> :is([trait|error=client], [trait|error=server] < operation), blob) :is(< operation, operation)";

#[test_case(false; "elided then explicit")]
#[test_case(true; "explicit then elided")]
fn selector_sees_merged_bound_member(reverse: bool) {
    let bound = parse_document(BOUND).unwrap();
    let restated = parse_document(RESTATED).unwrap();
    let mut files = [("bound", &bound), ("restated", &restated)];
    if reverse {
        files.reverse();
    }
    let model = assemble(&files).unwrap();
    let java = include_str!("../../fixtures/selectors/bound.json");
    assert_eq!(model, from_json_ast(java).unwrap());
    assert_eq!(model, from_json_ast(&to_json_ast(&model).unwrap()).unwrap());
}

#[test_case(false; "selector declared first")]
#[test_case(true; "selector declared last")]
fn rejected_bound_application_keeps_its_origin(reverse: bool) {
    let text = BOUND.replace("> string", "> integer");
    let bound = parse_document(&text).unwrap();
    let restated = parse_document(RESTATED).unwrap();
    let mut files = [("bound", &bound), ("restated", &restated)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        matches!(&error.kind, DiagnosticKind::InvalidTraitTarget {target, trait_id, ..}
        if target == "example.bound#Request$id" && trait_id == "example.bound#readKey")
    );
    assert_eq!(error.primary.source, "bound");
    assert_eq!(&text[error.primary.span.clone()], "@readKey");
}

#[test_case("resource -[property]-> string < member"; "reverse property target")]
#[test_case("resource -[read]-> operation -[output]-> structure > member:test(> string)"; "elided output")]
fn resource_property_selects_elided_member(selector: &str) {
    let text = format!(
        "$version: \"2.0\"\nnamespace example\n@trait(selector: \"{selector}\") structure titleField {{}}\nresource Item {{ properties: {{ title: String }} read: Read }}\n@readonly operation Read {{ output := for Item {{ @titleField $title }} }}"
    );
    let doc = parse_document(&text).unwrap();
    let model = assemble(&[("item", &doc)]).unwrap();
    assert!(model.traits["example#ReadOutput$title"].contains_key("example#titleField"));
}

#[test]
fn mixin_only_elision_uses_inherited_target() {
    let text = "$version: \"2.0\"\nnamespace example\n@trait(selector: \"structure > member:test(> integer)\") structure numeric {}\n@mixin structure Keys { id: String }\nstructure Request with [Keys] { @numeric $id }";
    let doc = parse_document(text).unwrap();
    let report = assemble_with_diagnostics(&[("request", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        matches!(&error.kind, DiagnosticKind::InvalidTraitTarget {target, ..}
        if target == "example#Request$id")
    );
    assert_eq!(&text[error.primary.span.clone()], "@numeric");
}

#[test]
fn inherited_member_has_its_own_selector_result() {
    let base = parse_document(
        "$version: \"2.0\"\nnamespace example\n@trait(selector: \"structure[trait|mixin] > member\") structure marked {}\n@mixin structure Base { @marked value: String }",
    ).unwrap();
    let text = "$version: \"2.0\"\nnamespace example\nstructure Derived with [Base] {}";
    let derived = parse_document(text).unwrap();
    let report = assemble_with_diagnostics(&[("base", &base), ("derived", &derived)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        matches!(&error.kind, DiagnosticKind::InvalidTraitTarget {target, ..} if target == "example#Derived$value")
    );
    assert_eq!(error.primary.source, "derived");
    assert_eq!(error.related.as_ref().unwrap().source, "base");
    assert_eq!(&text[error.primary.span.clone()], "Derived");
}

#[test]
fn operation_error_suppresses_only_the_invalid_marker() {
    let document = parse_document(
        "$version: \"2.0\"\nnamespace example\noperation Get { input: Input }\n@input @required string Input",
    ).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let [operation, selector] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(
        operation.kind,
        DiagnosticKind::InvalidOperationTarget { .. }
    ));
    assert!(
        matches!(&selector.kind, DiagnosticKind::InvalidTraitTarget {trait_id, ..} if trait_id == "smithy.api#required")
    );
}

#[test_case("", "put: Missing", None; "only unresolved put is reported")]
#[test_case("@required ", "put: Missing", Some("smithy.api#required"); "unrelated trait on same resource is checked")]
#[test_case("", "read: Missing", Some("smithy.api#noReplace"); "another missing role does not suppress noReplace")]
fn unresolved_lifecycle_binding_limits_selector_diagnostics(
    marker: &str,
    binding: &str,
    rejected: Option<&str>,
) {
    let text = format!(
        "$version: \"2.0\"\nnamespace example\n@noReplace {marker}resource R {{ {binding} }}"
    );
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let (relationship, selectors) = report.diagnostics.split_first().unwrap();
    assert!(
        matches!(&relationship.kind, DiagnosticKind::UnknownTarget(id) if id == "example#Missing"),
        "{report:?}"
    );
    assert_eq!(&text[relationship.primary.span.clone()], "Missing");
    match (rejected, selectors) {
        (None, []) => {}
        (Some(expected), [error]) => {
            assert!(
                matches!(&error.kind, DiagnosticKind::InvalidTraitTarget { target, trait_id, .. }
                    if target == "example#R" && trait_id == expected),
                "{report:?}"
            );
            assert_eq!(
                text[error.primary.span.clone()].strip_prefix('@'),
                expected.strip_prefix("smithy.api#")
            );
        }
        _ => panic!("{report:?}"),
    }
}

#[test_case("resource:test(-[put]->)", "@noReplace @mark resource S { put: Missing }", false; "custom and prelude share a missing put")]
#[test_case("resource:not(-[put]->)", "@mark resource S { put: Missing }", true; "declared missing put defeats negation")]
#[test_case("resource:not(-[instanceOperation]->)", "@mark resource S { put: Missing }", true; "missing put guarantees instance binding")]
#[test_case("resource:not(-[instanceOperation]->)", "@mark resource S { list: Missing }", false; "missing list does not guarantee instance binding")]
#[test_case("resource:not(-[put]-> operation)", "@mark resource S { put: Missing }", true; "declared put requires an operation")]
#[test_case("resource:not(:root(resource -[put]->))", "@mark resource S { put: Missing }", true; "root traversal sees declared put")]
#[test_case("resource:not(-[put]-> resource)", "@mark resource S { put: Missing }", false; "declared put cannot supply a resource")]
#[test_case("operation:not(-[input]-> structure)", "@mark operation S { input: Missing }", true; "declared input requires a structure")]
#[test_case("service:not(-[operation]-> operation)", "@mark service S with [Missing] {}", false; "unavailable mixin need not declare operations")]
#[test_case("structure:not(> member > dataType)", "@mark structure S { x: Missing }", true; "declared member requires data")]
#[test_case("resource:not(:is(-[read]->, -[put]-> *))", "@mark resource S { put: Missing }", true; "declared missing put supplies an existence alternative")]
#[test_case("resource:not(-[put]-> [trait|documentation])", "@mark resource S { put: Missing }", false; "missing put does not guarantee a destination trait")]
#[test_case("resource:not(-[put]-> [trait|(length)=0])", "@mark resource S { put: Missing }", false; "missing put need not have zero traits")]
#[test_case("resource:test(-[put]-> [trait|(length) >= 0])", MISSING_PUT, false; "missing put trait count is nonnegative")]
#[test_case("resource:test(-[put]-> [trait|(length) != -1])", MISSING_PUT, false; "missing put trait count excludes negative text")]
#[test_case("resource:test(-[put]-> [trait|(length) > -0.1])", MISSING_PUT, false; "trait count exceeds negative fraction")]
#[test_case("resource:not(-[put]-> [trait|(length) >= 0])", MISSING_PUT, true; "cannot negate nonnegative trait count")]
#[test_case("resource:not(-[put]-> [trait|(length) != -1])", MISSING_PUT, true; "cannot negate impossible trait count inequality")]
#[test_case("resource:test(-[put]-> [trait|(length) > 0])", MISSING_PUT, true; "missing put need not have traits")]
#[test_case("resource:test(-[put]-> [trait|(length) != 0])", MISSING_PUT, true; "zero remains a possible count")]
#[test_case("resource:test(-[put]-> [trait|(length) != 0, 1])", MISSING_PUT, false; "distinct inequalities include zero")]
#[test_case("resource:test(-[put]-> [trait|(length) = 0])", MISSING_PUT, true; "zero is not an exact count")]
#[test_case("resource:test(-[put]-> [trait|(length)|(length) >= 1])", MISSING_PUT, false; "zero count still has a digit")]
#[test_case("resource:test(-[put]-> [trait|documentation|(length) >= 0])", MISSING_PUT, true; "optional trait has no guaranteed length")]
#[test_case("resource:not(-[put]-> [trait|documentation ?= false])", "@mark resource S { put: Missing }", false; "missing put need not lack documentation")]
#[test_case("resource:test(-[put]-> [trait|documentation])", "@mark resource S { put: Missing }", true; "missing put cannot supply a destination trait")]
#[test_case("resource:is(:not(-[put]->), :test(-[read]->))", "@mark resource S { put: Missing, read: Get }\n@readonly operation Get {}", false; "resolved read provides a positive alternative to negated put")]
#[test_case("service:not(-[operation]->)", "@mark service S with [Missing] {}", false; "unknown mixin need not supply an operation")]
#[test_case("operation:test(-[input]-> structure)", "@mark operation S { input: Missing }", false; "missing operation input")]
#[test_case("operation:test(-[error]-> [trait|error])", "@mark operation S { errors: [Missing] }", false; "missing error guarantees trait presence")]
#[test_case("operation:test(-[error]-> [trait|(length) >= 1])", "@mark operation S { errors: [Missing] }", false; "missing error guarantees one or more traits")]
#[test_case("operation:test(-[error]-> :not([trait|(length) >= 1]))", "@mark operation S { errors: [Missing] }", true; "missing error cannot negate trait minimum")]
#[test_case("operation:test(-[error]-> [trait|(length) > 0])", "@mark operation S { errors: [Missing] }", false; "missing error has positive trait count")]
#[test_case("operation:test(-[error]-> [trait|(length) != 0])", "@mark operation S { errors: [Missing] }", false; "missing error has nonzero trait count")]
#[test_case("operation:test(-[error]-> :not([trait|(length) < 1]))", "@mark operation S { errors: [Missing] }", false; "trait count cannot fall below one")]
#[test_case("operation:test(-[error]-> :not([trait|(length) <= 0]))", "@mark operation S { errors: [Missing] }", false; "trait count cannot be nonpositive")]
#[test_case("operation:test(-[error]-> :not([trait|(length) = 0]))", "@mark operation S { errors: [Missing] }", false; "trait count cannot equal zero")]
#[test_case("operation:test(-[error]-> :not([trait|(length) = 0, 2]))", "@mark operation S { errors: [Missing] }", true; "trait count may match second alternative")]
#[test_case("operation:test(-[error]-> :not([trait|(length) <= 1]))", "@mark operation S { errors: [Missing] }", true; "trait count may equal minimum")]
#[test_case("operation:test(-[error]-> :not([trait|(length) > 1]))", "@mark operation S { errors: [Missing] }", true; "trait count may exceed minimum")]
#[test_case("operation:test(-[error]-> [trait|(length)|(length) >= 1])", "@mark operation S { errors: [Missing] }", false; "trait count has decimal digits")]
#[test_case("operation:test(-[error]-> [trait|(length)|(length) = 1])", "@mark operation S { errors: [Missing] }", true; "trait count need not have one digit")]
#[test_case("operation:test(-[error]-> [trait|(length) = 1])", "@mark operation S { errors: [Missing] }", true; "missing error has no exact trait count")]
#[test_case("operation:test(-[error]-> [trait|(length) != 2])", "@mark operation S { errors: [Missing] }", true; "missing error may have two traits")]
#[test_case("operation:test(-[error]-> [trait|(length) != 1, 2])", "@mark operation S { errors: [Missing] }", false; "distinct inequalities cover every trait count")]
#[test_case("operation:test(-[error]-> [trait|(length) != 1, 1])", "@mark operation S { errors: [Missing] }", true; "repeated inequality can miss the trait count")]
#[test_case("operation:test(-[error]-> :not([trait|(length) != 1, 2]))", "@mark operation S { errors: [Missing] }", true; "cannot negate exhaustive trait count alternatives")]
#[test_case("operation:test(-[error]-> [trait|error=server])", "@mark operation S { errors: [Missing] }", true; "missing error has no known server value")]
#[test_case("operation:test(-[error]-> :not(< operation -[error]-> [trait|documentation]))", MISSING_ERROR, true; "return traversal has possible documentation")]
#[test_case("operation:test(-[error]-> :not(< operation :test(-[error]-> [trait|documentation])))", MISSING_ERROR, true; "nested test has possible documentation")]
#[test_case("operation:test(-[error]-> :not(:root(operation :test(-[error]-> [trait|documentation]))))", MISSING_ERROR, true; "nested root has possible documentation")]
#[test_case("operation:test(-[error]-> :not(< operation :in(-[error]-> [trait|documentation] < operation)))", MISSING_ERROR, true; "nested membership has possible documentation")]
#[test_case("operation:test(-[error]-> :not(< operation :test(-[error]-> service)))", MISSING_ERROR, false; "nested test has impossible type")]
#[test_case(RECURSIVE_WITNESS, MISSING_ERROR, false; "recursive existence permits different witnesses")]
#[test_case(FRONTIER_TEST, MISSING_ERROR, false; "recursive frontier has different witnesses")]
#[test_case(FRONTIER_IN, MISSING_ERROR, false; "recursive frontier converges after membership suffix")]
#[test_case("operation:in(:recursive(:is(-[error]->, [trait|error=client] <)) :is(operation, [trait|error=server] < operation))", MISSING_ERROR, false; "recursive frontier can stop at different depths")]
#[test_case("operation:in(:recursive(:is(-[error]->, [trait|error=client] <, [trait|error=server] -[trait]->)) operation)", MISSING_ERROR, true; "recursive frontier misses server membership")]
#[test_case("operation:test(-[error]-> :test(:recursive([trait|error=client])))", MISSING_ERROR, true; "recursive existence needs both choices")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server]))", "@mark operation S { errors: [Missing] }", false; "error union covers both values")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server], >))", "@mark operation S { errors: [Missing] }", false; "mixed union covers both errors")]
#[test_case("operation:test(-[error]-> :test(>, [trait|error=server], [trait|error=client]))", "@mark operation S { errors: [Missing] }", false; "mixed test covers both errors")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=client], [trait|error=server], >)))", "@mark operation S { errors: [Missing] }", true; "cannot negate exhaustive mixed union")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=client], >)))", "@mark operation S { errors: [Missing] }", true; "cannot negate possible mixed union")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=other], < service)))", "@mark operation S { errors: [Missing] }", false; "negation requires both local and graph miss")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=other], < operation)))", "@mark operation S { errors: [Missing] }", true; "local miss cannot negate reverse traversal")]
#[test_case("operation:test(-[error]-> :not(< service))", "@mark operation S { errors: [Missing] }", false; "negated traversal still checks graph")]
#[test_case("operation:test(-[error]-> :not(< operation))", "@mark operation S { errors: [Missing] }", true; "negated traversal finds operation")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=client] < operation, [trait|error=server] < operation)))", "@mark operation S { errors: [Missing] }", true; "both error prefixes reach declaring operation")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] < operation, [trait|error=server] < operation) [id|name=S])", "@mark operation S { errors: [Missing] }", false; "both prefixes emit the same operation")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=client] < operation, [trait|error=server] < service)))", "@mark operation S { errors: [Missing] }", true; "one possible traversal prevents definite negation")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=client] < service, [trait|error=server] < service)))", "@mark operation S { errors: [Missing] }", false; "both prefixed traversals miss")]
#[test_case("operation:test(-[error]-> :test([trait|error=client] < operation, [trait|error=server] -[trait]->))", "@mark operation S { errors: [Missing] }", false; "predicate witnesses may differ by choice")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] < operation, [trait|error=server] -[trait]->))", "@mark operation S { errors: [Missing] }", false; "existence permits different union witnesses")]
#[test_case("operation:in(-[error]-> :is([trait|error=client], [trait|error=server] < operation) :is(< operation, operation))", "@mark operation S { errors: [Missing] }", false; "membership suffix converges on the operation")]
#[test_case("operation -[error]-> :is([trait|error=client], [trait|error=server] < operation) :is(< operation, operation)", "@mark operation S { errors: [Missing] }", false; "set suffix converges on the operation")]
#[test_case(NESTED_MEMBERSHIP, "@mark operation S { errors: [Missing] }", false; "nested membership converges after outer union")]
#[test_case(NESTED_SET, "@mark operation S { errors: [Missing] }", false; "nested set converges after outer union")]
#[test_case(&format!("{ERROR_ROOT} :is(< operation, operation)"), MISSING_ERROR, false; "error root converges after suffix")]
#[test_case(&format!("{REVERSE_ROOT} :is(< operation, operation)"), MISSING_ERROR, false; "reverse trait root converges")]
#[test_case(&format!("{REVERSE_ROOT} operation"), MISSING_ERROR, true; "reverse trait root misses client")]
#[test_case(&format!("operation:test(-[error]-> :test({RETURN_CHOICE}))"), MISSING_ERROR, false; "nested traversal accepts different witnesses")]
#[test_case(&format!("operation:test(-[error]-> :test({RETURN_CHOICE} operation))"), MISSING_ERROR, true; "nested traversal misses client")]
#[test_case("operation:test(:root(operation) -[error]-> :is([trait|error=client], [trait|error=server] < operation))", MISSING_ERROR, false; "fixed continuation accepts different witnesses")]
#[test_case("operation:in(:root(operation) -[error]-> :is([trait|error=client], [trait|error=server] < operation))", MISSING_ERROR, true; "fixed continuation membership needs same witness")]
#[test_case("operation:test(-[error]-> :not(:recursive([trait|documentation]) structure))", MISSING_ERROR, true; "nonterminal recursion retains possible documentation")]
#[test_case("operation:in(-[error]-> :recursive(:is([trait|error=client], [trait|error=server] < operation)) :is(< operation, operation))", MISSING_ERROR, false; "recursive membership converges after suffix")]
#[test_case(":root(operation -[error]-> :recursive(:is([trait|error=client], [trait|error=server] < operation))) :is(< operation, operation)", MISSING_ERROR, false; "recursive outputs converge after enclosing root")]
#[test_case("operation:in(-[error]-> :recursive(:is([trait|error=client], [trait|error=server] < operation)) operation)", MISSING_ERROR, true; "recursive membership suffix misses client")]
#[test_case("operation:test(-[error]-> :test(:root(operation:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=server])) operation))", MISSING_ERROR, true; "nonterminal root cannot negate both possible errors")]
#[test_case("operation:test(-[error]-> :test(:root(operation:not(-[error]-> [trait|error=other])) operation))", MISSING_ERROR, false; "nonterminal root can negate impossible error")]
#[test_case("operation:test(-[error]-> :not(:recursive(:is(< operation, -[error]-> [trait|documentation])) structure))", MISSING_ERROR, true; "second recursive step retains possible documentation")]
#[test_case("operation:test(-[error]-> :recursive(< operation -[error]-> [trait|error]) structure)", MISSING_ERROR, false; "recursive return checks both fresh values")]
#[test_case(&format!("operation {} operation", nested_selector(24, ":is(operation, structure) ", ":is(-[error]->, [trait|error] < operation)")), MISSING_ERROR, false; "nested recursive choices share transitions and continuations")]
#[test_case("operation:test(-[error]-> [trait|(length)|missing ?= false])", MISSING_ERROR, false; "unknown trait count has no properties")]
#[test_case("operation:test(-[error]-> :not([trait|(length)|missing ?= true]))", MISSING_ERROR, false; "unknown trait count cannot supply a property")]
#[test_case(&format!("operation:test(-[error]-> :not({} [trait|documentation]))", nested_selector(24, ":is(operation, structure) ", ":is(< operation, -[error]->)")), MISSING_ERROR, true; "nested recursive cycle shares possible frontiers")]
#[test_case("operation:test(-[error]-> :not(:recursive([trait|error=client]) [trait|error=server]))", MISSING_ERROR, false; "recursive filter cannot switch error values")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :recursive([trait|error=client]) structure, [trait|error=server]))", MISSING_ERROR, false; "recursive filter retains client assumption")]
#[test_case("operation:test(-[error]-> :not(< operation :topdown(:test(-[error]-> [trait|documentation]))))", MISSING_ERROR, true; "topdown retains possible documentation")]
#[test_case("operation:test(-[error]-> :not(< operation :topdown(:test(-[error]-> service))))", MISSING_ERROR, false; "topdown rejects impossible type")]
#[test_case("operation:test(-[error]-> :test(< operation :topdown(*, :test(-[error]-> [trait|documentation]))))", MISSING_ERROR, true; "possible topdown exclusion prevents definite match")]
#[test_case(&format!("operation:test(-[error]-> :in({RETURN_CHOICE}))"), MISSING_ERROR, true; "nested traversal membership needs same witness")]
#[test_case(&format!("operation:test(-[error]-> :not({RETURN_CHOICE}))"), MISSING_ERROR, true; "nested traversal cannot negate different witnesses")]
#[test_case(&format!("operation:test(-[error]-> :test({ERROR_ROOT} :is(< operation, operation)))"), MISSING_ERROR, false; "nested predicate retains root suffix")]
#[test_case(&format!("operation:test(-[error]-> :test({ERROR_ROOT} operation))"), MISSING_ERROR, true; "nested predicate root misses client")]
#[test_case(&format!("operation:test(-[error]-> :not([trait|documentation] {ERROR_ROOT} :is(< operation, operation)))"), MISSING_ERROR, true; "unknown prefix cannot negate root suffix")]
#[test_case(&format!(":is(:is({ERROR_ROOT}, blob), integer) :is(< operation, operation)"), MISSING_ERROR, false; "error root converges after nested unions")]
#[test_case(&format!("operation:in({ERROR_ROOT} :is(< operation, operation))"), MISSING_ERROR, false; "error root membership converges")]
#[test_case(&format!("{ERROR_ROOT} operation"), MISSING_ERROR, true; "error root misses client")]
#[test_case(&format!("operation:in(:is({ERROR_ROOT}, blob) < operation)"), MISSING_ERROR, true; "error root membership misses server")]
#[test_case("operation :is(-[error]-> :is([trait|error=client], [trait|error=server] < operation), blob) :is(structure, operation)", "@mark operation S { errors: [Missing] }", true; "nested set needs a common result")]
#[test_case("operation -[error]-> :is([trait|error=client] :root(operation), [trait|error=server] < operation)", "@mark operation S { errors: [Missing] }", false; "root and local choices converge")]
#[test_case(&format!(":root(:is({ERROR_ROOT}, blob) operation)"), MISSING_ERROR, true; "rooted union suffix must match both choices")]
#[test_case(&format!(":root(:is({ERROR_ROOT}, blob) :is(< operation, operation))"), MISSING_ERROR, false; "rooted union choices converge through suffix")]
#[test_case(":root(:is(operation, string :root(blob)) :recursive(> :not([trait|error=client])) operation)", MISSING_ERROR, true; "rooted union does not emit an unreached start")]
#[test_case("operation -[error]-> :is([trait|error=client] :root(operation), [trait|error=server] :root(blob))", "@mark operation S { errors: [Missing] }", true; "disjoint roots do not converge")]
#[test_case("operation:test(:is(-[error]-> :is([trait|error=client], [trait|error=server] < operation), blob) :is(structure, operation))", "@mark operation S { errors: [Missing] }", false; "nested existence permits distinct witnesses")]
#[test_case("operation:in(-[error]-> :is([trait|error=client], [trait|error=server] < operation) :is(structure, operation))", "@mark operation S { errors: [Missing] }", true; "membership suffix has distinct witnesses")]
#[test_case("operation -[error]-> :is([trait|error=client], [trait|error=server] < operation) :is([trait|error=server] < operation, operation)", "@mark operation S { errors: [Missing] }", true; "set suffix cannot switch error values")]
#[test_case(&format!("operation -[error]-> {} < operation", ":is(*, < operation -[error]->) ".repeat(256)), "@mark operation S { errors: [Missing] }", false; "wide suffix shares repeated error traversals")]
#[test_case(&format!("operation -[error]-> {}*{} < operation", ":is(< operation -[error]-> ".repeat(50), ")".repeat(50)), "@mark operation S { errors: [Missing] }", false; "deep unions share repeated error traversals")]
#[test_case("operation:test(-[error]-> :in(:is([trait|error=client] < operation, [trait|error=server])))", "@mark operation S { errors: [Missing] }", true; "membership requires the starting endpoint for both choices")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=client], [trait|error=server] < operation) operation))", "@mark operation S { errors: [Missing] }", true; "mixed suffix checks traversed result under negation")]
#[test_case("operation:test(-[error]-> :not([trait|documentation] < operation))", "@mark operation S { errors: [Missing] }", true; "unknown prefix cannot prove traversal miss")]
#[test_case("operation:test(-[error]-> :not(:not(< operation)))", "@mark operation S { errors: [Missing] }", false; "double negation preserves reverse operation")]
#[test_case("operation:test(-[error]-> :not(:not(< service)))", "@mark operation S { errors: [Missing] }", true; "double negation preserves reverse miss")]
#[test_case("operation:test(-[error]-> :not(:not([trait|documentation])))", "@mark operation S { errors: [Missing] }", true; "double negation preserves uncertainty")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], > [trait|error=server]))", "@mark operation S { errors: [Missing] }", true; "traversal cannot complete local error coverage")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server], <) operation)", "@mark operation S { errors: [Missing] }", false; "mixed union still emits reverse neighbors")]
#[test_case(&format!("operation:test(-[error]-> {}:is([trait|error=client], [trait|error=server]){})", ":test(".repeat(55), ")".repeat(55)), "@mark operation S { errors: [Missing] }", false; "deep local tests share one error choice")]
#[test_case("operation:not(-[error]-> :is([trait|error=client], [trait|error=server]))", "@mark operation S { errors: [Missing] }", true; "cannot negate exhaustive error union")]
#[test_case("operation:test(:is(-[error]-> [trait|error=client], -[error]-> [trait|error=server]))", MISSING_ERROR, false; "parallel traversals cover one error")]
#[test_case("operation:test(-[error]-> [trait|error=client], -[error]-> [trait|error=server])", MISSING_ERROR, false; "variadic test covers one error")]
#[test_case("operation:test(:test(-[error]-> [trait|error=client]), -[error]-> [trait|error=server])", MISSING_ERROR, false; "nested test complements traversal")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :not(:root(operation -[error]-> [trait|error=server])), [trait|error=server]))", MISSING_ERROR, false; "client rules out possible server through root")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :not(< operation -[error]-> [trait|error=server]), [trait|error=server]))", MISSING_ERROR, false; "client rules out possible server through reverse traversal")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :not(< operation :recursive(-[error]-> [trait|error=server]) structure), [trait|error=server]))", MISSING_ERROR, false; "client rules out possible recursive server")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :not(< operation :recursive(-[error]-> [trait|error=client]) structure), [trait|error=server]))", MISSING_ERROR, true; "client cannot rule out recursive client")]
#[test_case("operation:test(-[error]-> :not(< operation :recursive(:test(-[error]-> [trait|documentation][trait|error=client])) operation))", MISSING_ERROR, true; "possible recursive test keeps conditional documentation")]
#[test_case("operation:test(-[error]-> :not(< operation :recursive(:topdown(-[error]-> [trait|documentation][trait|error=client])) operation))", MISSING_ERROR, true; "possible recursive topdown keeps conditional documentation")]
#[test_case("operation:test(-[error]-> :not(< operation :recursive(:test(-[error]-> [trait|documentation][trait|error=client])) service))", MISSING_ERROR, false; "possible recursive test still requires suffix")]
#[test_case("operation:test(-[error]-> :not(< operation :recursive(:topdown(-[error]-> [trait|documentation][trait|error=other])) operation))", MISSING_ERROR, false; "possible recursive topdown rejects impossible value")]
#[test_case("operation:test([id|name=A] :test(:root(operation -[error]-> [trait|error=client])), :test(:root(operation -[error]-> [trait|error=server])))", "@mark operation A {}\n@mark operation S { errors: [Missing] }", true; "passing gate cannot supply a failing gate")]
#[test_case("operation:test([id|name=Z] :test(:root(operation -[error]-> [trait|error=client])), :test(:root(operation -[error]-> [trait|error=server])))", "@mark operation S { errors: [Missing] }\n@mark operation Z {}", true; "failing gate cannot hide a passing gate")]
#[test_case("operation:test(:is([id|name=A], service) :test(:root(operation -[error]-> [trait|error=client])), :test(:root(operation -[error]-> [trait|error=server])))", "@mark operation A {}\n@mark operation S { errors: [Missing] }", true; "union gate distinguishes passing and failing operations")]
#[test_case("operation:test(:each(service, :is([id|name=Z], blob)) :test(:root(operation -[error]-> [trait|error=client])), :test(:root(operation -[error]-> [trait|error=server])))", "@mark operation S { errors: [Missing] }\n@mark operation Z {}", true; "nested union gate distinguishes failing and passing operations")]
#[test_case("operation:test(:is(< service, service) :test(:root(operation -[error]-> [trait|error=client])), :test(:root(operation -[error]-> [trait|error=server])))", "@mark operation A {}\n@mark operation S { errors: [Missing] }\nservice Api { operations: [A] }", true; "traversing union gate depends on actual neighbors")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :not(< operation -[error]-> [trait|error=client]), [trait|error=server]))", MISSING_ERROR, true; "client cannot rule out itself on return")]
#[test_case("operation:test(:not(:not(-[error]-> [trait|error=client])), -[error]-> [trait|error=server])", MISSING_ERROR, false; "double negation retains client witness")]
#[test_case("operation:test(:not(:not(-[error]-> [trait|error=client])), -[error]-> [trait|error=client])", MISSING_ERROR, true; "double negation cannot manufacture server witness")]
#[test_case("operation:test(:topdown(-[error]-> [trait|error=client]), -[error]-> [trait|error=server])", MISSING_ERROR, false; "topdown retains client witness")]
#[test_case("operation :is(:topdown(-[error]-> [trait|error=client]), -[error]-> [trait|error=server] < operation)", MISSING_ERROR, false; "topdown set converges with reverse operation")]
#[test_case("operation:test(:topdown(-[error]-> [trait|error=client]), -[error]-> [trait|error=client])", MISSING_ERROR, true; "topdown client alone is conditional")]
#[test_case("operation:test(:topdown(*, -[error]-> [trait|error=server]), -[error]-> [trait|error=server])", MISSING_ERROR, false; "topdown exclusion retains complementary witness")]
#[test_case("service:test(:topdown(-[error]-> [trait|error=client]) operation, -[error]-> [trait|error=server])", "operation O {}\n@mark service S { operations: [O], errors: [Missing] }", false; "topdown inherits conditional service witness")]
#[test_case("operation:test(:test(-[error]-> [trait|error=client]), :test(-[error]-> [trait|error=server]))", MISSING_ERROR, false; "two nested tests cover one error")]
#[test_case(&format!("operation:test({}-[error]-> [trait|error=client]{}, -[error]-> [trait|error=server])", ":test(".repeat(55), ")".repeat(55)), MISSING_ERROR, false; "deep nested tests preserve traversal witness")]
#[test_case("operation:not(:test(:test(-[error]-> [trait|error=client]), :test(-[error]-> [trait|error=server])))", MISSING_ERROR, true; "cannot negate exhaustive nested tests")]
#[test_case("operation:test(:test(-[error]-> [trait|error=client]), :test(-[error]-> [trait|error=client]))", MISSING_ERROR, true; "nested client alone remains conditional")]
#[test_case("operation:test(:test(-[error]-> [trait|error=client]) structure, -[error]-> [trait|error=server])", MISSING_ERROR, true; "nested test filters its input rather than emitting witness")]
#[test_case("operation:in(:is(:in(-[error]-> [trait|error=client] < operation), :test(-[error]-> [trait|error=server])))", MISSING_ERROR, false; "nested membership complements nested test")]
#[test_case("operation:test(:in(-[error]-> [trait|error=client]), -[error]-> [trait|error=server])", MISSING_ERROR, true; "nested membership rejects a different witness")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :root(operation -[error]-> [trait|error=client]), [trait|error=server]))", MISSING_ERROR, false; "client pin discharges same root endpoint")]
#[test_case("operation:test(-[error]-> :test(:is([trait|error=client] :root(operation -[error]-> [trait|error=client]), [trait|error=server])))", MISSING_ERROR, false; "pinned predicate discharges same root endpoint")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :root(operation -[error]-> [trait|error=server]), [trait|error=server]))", MISSING_ERROR, true; "client pin cannot discharge server root")]
#[test_case("operation:test(-[error]-> :is([trait|error=server] :test(:root(operation -[error]-> [trait|error=server])), [trait|error=client]))", MISSING_ERROR, false; "server pin discharges nested root test")]
#[test_case("operation:not(:test(-[error]-> [trait|error=client], -[error]-> [trait|error=server]))", MISSING_ERROR, true; "cannot negate exhaustive variadic test")]
#[test_case("operation:test(-[error]-> [trait|error=client], -[error]-> [trait|error=client])", MISSING_ERROR, true; "variadic client alone remains conditional")]
#[test_case("operation:in(:is(:recursive(-[error]-> [trait|error=client]) < operation, -[error]-> [trait|error=server] < operation))", MISSING_ERROR, false; "recursive client completes membership")]
#[test_case("operation:in(:is(:recursive(-[error]-> [trait|error=client]) < operation, -[error]-> [trait|error=server]))", MISSING_ERROR, true; "recursive membership needs common witness")]
#[test_case("operation:in(:is(:recursive(:is(operation, -[error]-> [trait|error=client])) < operation, -[error]-> [trait|error=server] < operation))", MISSING_ERROR, false; "cyclic recursive client completes membership")]
#[test_case("operation:in(-[error]-> :is([trait|error=server] < operation, [trait|error=client] < operation -[input]-> :is(:recursive(:is(< operation, operation -[error]-> [trait|error=client])) < operation, < operation -[error]-> [trait|error=server] < operation)))", "structure I {}\n@mark operation S { input: I, errors: [Missing] }", false; "pending witness propagates through recursive cycle")]
#[test_case("operation:test(:is(:root(operation -[error]-> [trait|error=client]), :root(operation -[error]-> [trait|error=server])))", MISSING_ERROR, false; "root alternatives cover one error")]
#[test_case("operation:test(:is(:root(operation -[error]-> [trait|error=client]), :root(operation -[error]-> [trait|error=client])))", MISSING_ERROR, true; "root client alone remains conditional")]
#[test_case("operation:not(:is(-[error]-> [trait|error=client], -[error]-> [trait|error=server]))", MISSING_ERROR, true; "cannot negate exhaustive parallel traversals")]
#[test_case("operation:test(:is(-[error]-> [trait|error=client], > [trait|error=server] < operation))", MISSING_ERROR, false; "parallel traversals have different witnesses")]
#[test_case("operation:in(:is(-[error]-> [trait|error=client], > [trait|error=server] < operation))", MISSING_ERROR, true; "parallel membership needs common witness")]
#[test_case("operation :is(-[error]-> [trait|error=client], > [trait|error=server]) < operation", MISSING_ERROR, false; "parallel traversals share set suffix")]
#[test_case("operation:test(:is(-[error]-> [trait|error=client], -[error]-> [trait|error=client]))", MISSING_ERROR, true; "repeated parallel client is conditional")]
#[test_case("operation:test(-[error]-> :test([trait|error=client], [trait|smithy.api#error=server]))", "@mark operation S { errors: [Missing] }", false; "error test alternatives cover both values")]
#[test_case("operation:test(-[error]-> :in(:each([trait|(values)=client], :not([trait|error=client]))))", "@mark operation S { errors: [Missing] }", false; "error membership covers complementary arms")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=client], [trait|error=server])))", "@mark operation S { errors: [Missing] }", true; "endpoint cannot negate exhaustive error union")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server][trait|error=client]))", "@mark operation S { errors: [Missing] }", true; "error arm cannot switch values")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server][trait|documentation ?= false]))", "@mark operation S { errors: [Missing] }", true; "error arm cannot assume optional trait absence")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server]:not([trait|documentation])))", "@mark operation S { errors: [Missing] }", true; "negated unknown trait cannot complete an error union")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server]))", "@mark operation S with [Missing] {}", false; "missing mixin can supply either error value")]
#[test_case("operation:not(-[error]-> :is([trait|error=client], [trait|error=server]))", "@mark operation S with [Missing] {}", false; "exhaustive union cannot guarantee a mixin edge")]
#[test_case("operation:test(-[error]-> [trait|error|foo ?= false])", "@mark operation S { errors: [Missing] }", false; "error scalar lacks fields")]
#[test_case("operation:not(-[error]-> [trait|smithy.api#error|foo ?= false])", "@mark operation S { errors: [Missing] }", true; "cannot negate absent qualified error field")]
#[test_case("operation:test(-[error]-> [trait|(values)|foo ?= false])", "@mark operation S { errors: [Missing] }", true; "other projected traits may have fields")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys) ?= bogus, other]))", MISSING_ERROR, false; "optional presence rejects nonboolean alternatives")]
#[test_case("operation:test(-[error]-> [trait|(values)|(keys) ?= true, false])", MISSING_ERROR, false; "optional presence accepts both boolean alternatives")]
#[test_case("operation:test(-[error]-> [trait|(values)|(keys) ?= true, other])", MISSING_ERROR, true; "optional presence cannot prove a key exists")]
#[test_case("operation:test(-[error]-> [trait|(values)|(keys) ?= bogus, false])", MISSING_ERROR, true; "optional presence cannot prove a key is absent")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys) ?= true]))", MISSING_ERROR, true; "optional presence cannot rule out a key")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys) ?= false]))", MISSING_ERROR, true; "optional presence cannot rule out an absent key")]
#[test_case("operation:test(-[error]-> :not([trait|(values) ?= false]))", MISSING_ERROR, false; "optional presence preserves a required value")]
#[test_case("operation:test(-[error]-> :not([trait|(keys) ?= false]))", MISSING_ERROR, false; "optional presence preserves a required key")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|name ?= bogus, false]))", MISSING_ERROR, false; "required projected key name cannot be absent")]
#[test_case("operation:test(-[error]-> :not([trait|error|foo ?= true, other]))", MISSING_ERROR, false; "known absent field cannot be present")]
#[test_case("operation:test(-[error]-> [trait|(keys)|member ?= bogus, false])", MISSING_ERROR, false; "known absent trait key member accepts false")]
#[test_case("operation:test(-[error]-> :not([trait|(length) ?= false]))", MISSING_ERROR, false; "bounded count is always present")]
#[test_case("operation:test(-[error]-> [trait|documentation|foo ?= false])", "@mark operation S { errors: [Missing] }", true; "unknown trait field is not known absent")]
#[test_case("operation:test(-[error]-> [trait|error=client, server])", "@mark operation S { errors: [Missing] }", false; "both legal error values match")]
#[test_case("operation:not(-[error]-> [trait|error=client, server])", "@mark operation S { errors: [Missing] }", true; "cannot negate both legal error values")]
#[test_case("operation:test(-[error]-> [trait|error=CLIENT, SERVER i])", "@mark operation S { errors: [Missing] }", false; "fold both error alternatives")]
#[test_case("operation:test(-[error]-> [trait|(values)^=cl, se])", "@mark operation S { errors: [Missing] }", false; "projected error prefixes cover both values")]
#[test_case("operation:test(-[error]-> [trait|(values)=client])", "@mark operation S { errors: [Missing] }", true; "projected error value remains uncertain")]
#[test_case("operation:not(-[error]-> [trait|error!=other])", "@mark operation S { errors: [Missing] }", true; "both legal values differ from other")]
#[test_case("operation:not(-[error]-> [trait|error=client])", "@mark operation S { errors: [Missing] }", false; "client is not guaranteed under negation")]
#[test_case("operation:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=server])", MISSING_ERROR, true; "sequential negations cannot exclude both values")]
#[test_case("operation:test(:not(-[error]-> [trait|error=client])) :not(-[error]-> [trait|error=server])", MISSING_ERROR, true; "test wrapper keeps client exclusion")]
#[test_case("operation:in(:not(-[error]-> [trait|error=client])) :not(-[error]-> [trait|error=server])", MISSING_ERROR, true; "membership wrapper keeps client exclusion")]
#[test_case("operation:not(-[error]-> [trait|error=server]) [id|name=S] :in(operation :test(:not(-[error]-> [trait|error=client]) [id|name=S]))", MISSING_ERROR, true; "nested wrappers keep exclusions across filters")]
#[test_case("operation:test(:in(:not(-[error]-> [trait|error=client]))) :is(operation, service) :in(:test(:not(-[error]-> [trait|error=server])))", MISSING_ERROR, true; "local union between wrapped exclusions")]
#[test_case("operation:in(:each(operation, service) :not(-[error]-> [trait|error=client])) :test(-[error]-> structure) :test(:not(-[error]-> [trait|error=server]))", MISSING_ERROR, true; "wrapped union and intervening traversal predicate keep input")]
#[test_case("operation:test(:not(-[error]-> [trait|error=client])) :in(:not(-[error]-> [trait|error=client]))", MISSING_ERROR, false; "repeated wrapped exclusion permits server")]
#[test_case("operation:not(:test(:not(-[error]-> [trait|error=client])) :in(:not(-[error]-> [trait|error=server])))", MISSING_ERROR, false; "outer negation reverses wrapped exclusions")]
#[test_case("operation:test(service :not(-[error]-> [trait|error=client])) :not(-[error]-> [trait|error=client])", MISSING_ERROR, true; "wrapped exclusion retains failing gate")]
#[test_case("operation:test(-[error]-> :not(-[error]-> [trait|error=client])) :not(-[error]-> [trait|error=server])", MISSING_ERROR, false; "traversing test evaluates exclusion on the error")]
#[test_case("operation:in(-[error]-> :not(-[error]-> [trait|error=client])) :not(-[error]-> [trait|error=server])", MISSING_ERROR, true; "membership still needs the original operation")]
#[test_case("operation:test(:root(string) :not(-[error]-> [trait|error=client])) :not(-[error]-> [trait|error=server])", MISSING_ERROR, false; "root changes exclusion input")]
#[test_case("operation:test(:not(-[error]-> [trait|error=client]), operation) :not(-[error]-> [trait|error=server])", MISSING_ERROR, false; "independent passing arm bypasses wrapped exclusion")]
#[test_case("operation:test(:not(-[error]-> [trait|error=client]), service) :not(-[error]-> [trait|error=server])", MISSING_ERROR, true; "failing alternative cannot bypass wrapped exclusion")]
#[test_case("operation:each(:not(-[error]-> [trait|error=client]), service) :not(-[error]-> [trait|error=server])", MISSING_ERROR, true; "local alternatives retain exclusion evidence")]
#[test_case("operation:is(:not(-[error]-> [trait|error=client]), operation) :not(-[error]-> [trait|error=server])", MISSING_ERROR, false; "local alternatives can bypass an exclusion")]
#[test_case("operation:in(:is(:not(-[error]-> [trait|error=client]))) :not(-[error]-> [trait|error=server])", MISSING_ERROR, true; "singleton union exposes wrapped exclusion")]
#[test_case("operation:recursive(operation :not(-[error]-> [trait|error=client])) :in(:not(-[error]-> [trait|error=server]))", MISSING_ERROR, true; "filter closure retains wrapped exclusion")]
#[test_case("operation:test(:is(service, -[error]->) :not(-[error]-> [trait|error=client])) :not(-[error]-> [trait|error=server])", MISSING_ERROR, false; "moving union changes exclusion input")]
#[test_case(&format!("operation{}:not(-[error]-> [trait|error=client]){} :not(-[error]-> [trait|error=server])", ":test(:in(".repeat(28), "))".repeat(28)), MISSING_ERROR, true; "deep alternating wrappers retain evidence")]
#[test_case("operation:not(-[error]-> [trait|error=server]) [id|name=S] :not(-[error]-> [trait|error=client])", MISSING_ERROR, true; "local filter retains reverse order exclusions")]
#[test_case("operation:not(-[error]-> [trait|error=client]):test(operation):not(:test(-[error]-> [trait|error=server]))", MISSING_ERROR, true; "nested test retains opposite exclusion")]
#[test_case("operation:not(-[error]-> [trait|error=client]):not(:root(operation -[error]-> [trait|error=server]))", MISSING_ERROR, true; "root and direct negations share endpoint")]
#[test_case("operation:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=client])", MISSING_ERROR, false; "repeated exclusion still allows server")]
#[test_case("operation:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|documentation][trait|error=server])", MISSING_ERROR, false; "optional guard need not exclude server")]
#[test_case("operation:not(:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=server]))", MISSING_ERROR, false; "outer negation reverses exhaustive exclusions")]
#[test_case("operation:not(:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=client]))", MISSING_ERROR, true; "outer negation cannot guarantee client")]
#[test_case("operation:not(-[error]-> [trait|error=client]) :test(-[error]-> [trait|error=client])", MISSING_ERROR, true; "positive predicate cannot contradict exclusion")]
#[test_case("operation:is(operation:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=server]), service)", MISSING_ERROR, true; "layered arm preserves exclusions")]
#[test_case(":root(:is(operation:not(-[error]-> [trait|error=client]), blob > :is(blob, integer)))", MISSING_ERROR, false; "layered sibling preserves ordinary negation")]
#[test_case(":is(blob > :is(blob, integer), operation:not(-[error]-> [trait|error=client, server]))", MISSING_ERROR, true; "layered sibling cannot negate guaranteed error")]
#[test_case(":root(:is(operation:test(-[error]-> :not([trait|error=client])), blob > :is(blob, integer)))", MISSING_ERROR, true; "layered sibling keeps endpoint choice pinned")]
#[test_case(":root(:is(structure, operation) :recursive(> :not([trait|error=client])) < operation)", MISSING_ERROR, true; "conditional recursive exit alone cannot return to operation")]
#[test_case(":root(:is(structure, operation) :recursive(> :is([trait|error=client], [trait|error=server])) < operation)", MISSING_ERROR, false; "both recursive choices return to operation")]
#[test_case(":root(:is(structure, operation -[error]->) :recursive([trait|error=client] < operation) operation)", MISSING_ERROR, true; "split before recursion cannot use client alone")]
#[test_case(":root(:is(structure, operation -[error]->) :recursive(:is([trait|error=client], [trait|error=server]) < operation) operation)", MISSING_ERROR, false; "split alternatives converge on operation")]
#[test_case(":root(:is(operation, operation -[error]->) :recursive(:is(operation, [trait|error=client] < operation)) operation)", MISSING_ERROR, false; "independent recursive path overlaps client exit")]
#[test_case("operation:test(-[error]-> [trait|error != client, server])", "@mark operation S { errors: [Missing] }", false; "distinct inequalities cover every error value")]
#[test_case("operation:not(-[error]-> [trait|error != client, server])", "@mark operation S { errors: [Missing] }", true; "cannot negate exhaustive error inequalities")]
#[test_case("operation:test(-[error]-> :not([trait|error != client, server]))", "@mark operation S { errors: [Missing] }", true; "missing error cannot negate exhaustive alternatives")]
#[test_case("operation:not(-[error]-> [trait|error != client, server])", "@mark operation S with [Missing] {}", false; "unknown mixin need not supply an error")]
#[test_case("operation:test(-[error]-> [trait|error != client, CLIENT i])", "@mark operation S { errors: [Missing] }", true; "case folded error alternatives can coincide")]
#[test_case("operation:test(-[error]-> [trait|(values) != client, CLIENT])", "@mark operation S { errors: [Missing] }", false; "case sensitive alternatives cover projected error text")]
#[test_case("operation:test(-[error]-> [trait|error|(length) = 6])", "@mark operation S { errors: [Missing] }", false; "missing error value has length six")]
#[test_case("operation:not(-[error]-> [trait|error|(length) = 6])", "@mark operation S { errors: [Missing] }", true; "cannot negate missing error value length")]
#[test_case("operation:test(-[error]-> [trait|error|(length) != 6])", "@mark operation S { errors: [Missing] }", true; "missing error value cannot have another length")]
#[test_case("operation:test(-[error]-> [trait|error|(length) != 1, 2])", "@mark operation S { errors: [Missing] }", false; "error length differs from both alternatives")]
#[test_case("operation:test(-[error]-> [trait|(values)|(length) = 6])", "@mark operation S { errors: [Missing] }", false; "projected error value has length six")]
#[test_case("operation:not(-[error]-> [trait|(values)|(length) = 6])", "@mark operation S { errors: [Missing] }", true; "cannot negate projected error value length")]
#[test_case("operation:test(-[error]-> :is([trait|error=server], [trait|error|(length)=6]))", "@mark operation S { errors: [Missing] }", false; "guaranteed length supplies a positive alternative to unknown error value")]
#[test_case("operation:not(-[error]-> [trait|error|(length) = 6])", "@mark operation S with [Missing] {}", false; "unknown mixin need not supply an error of length six")]
#[test_case("operation:test(-[error]-> [trait|(length) <= 1])", "@mark operation S { errors: [Missing] }", true; "missing error has no trait upper bound")]
#[test_case("operation:test(-[error]-> [trait|(length) > 1])", "@mark operation S { errors: [Missing] }", true; "missing error need not have extra traits")]
#[test_case("operation:test(-[error]-> :not([trait|error]))", "@mark operation S { errors: [Missing] }", true; "missing error cannot lack error trait")]
#[test_case("operation:test(-[error]-> [trait|error=client])", "@mark operation S { errors: [Missing] }", true; "missing error has no known client value")]
#[test_case("service:test(-[error]-> [trait|smithy.api#error ?= true])", "@mark service S { errors: [Missing] }", false; "missing service error requires qualified trait")]
#[test_case("operation:test(-[error]-> -[trait]-> [id=smithy.api#error])", "@mark operation S { errors: [Missing] }", false; "missing error exposes required trait edge")]
#[test_case("operation:test(-[input]-> string)", "@mark operation S { input: Missing }", true; "required input kind cannot match")]
#[test_case("structure:test(-[mixin]-> structure)", "@mark structure S with [Missing] {}", false; "missing direct mixin has the consumer kind")]
#[test_case("structure:test(-[mixin]-> [trait|mixin])", "@mark structure S with [Missing] {}", false; "missing direct mixin requires marker")]
#[test_case("structure:test(-[mixin]-> :not([trait|error]))", "@mark structure S with [Missing] {}", true; "optional error marker may be present")]
#[test_case("structure:test(-[mixin]-> :not([trait|smithy.api#error=client]))", "@mark structure S with [Missing] {}", true; "optional error marker may be client")]
#[test_case("structure:test(-[mixin]-> [trait|error])", "@mark structure S with [Missing] {}", true; "optional error marker may be absent")]
#[test_case("structure:test(-[mixin]-> :not(-[trait]-> [id=smithy.api#error]))", "@mark structure S with [Missing] {}", true; "optional error edge may be present")]
#[test_case("structure:test(-[mixin]-> -[trait]-> [id=smithy.api#error])", "@mark structure S with [Missing] {}", true; "optional error edge may be absent")]
#[test_case("structure:test(-[mixin]-> :not(-[trait]-> [id=smithy.api#documentation]))", "@mark structure S with [Missing] {}", true; "optional documentation edge may be present")]
#[test_case("structure:not(-[mixin]-> -[trait]-> [id=smithy.api#documentation])", "@mark structure S with [Missing] {}", true; "consumer cannot negate possible documentation edge")]
#[test_case("structure:not(-[mixin]-> -[mixin]-> -[trait]-> [id=smithy.api#documentation])", "@mixin structure Mid with [Missing] {}\n@mark structure S with [Mid] {}", true; "consumer cannot negate grandparent documentation")]
#[test_case("structure:not(~> -[trait]-> [id=smithy.api#documentation])", "@mixin structure Mid with [Missing] {}\n@mark structure S with [Mid] {}", true; "closure cannot negate grandparent documentation")]
#[test_case("structure:not(-[mixin]-> -[mixin]-> -[trait]-> [id=smithy.api#String])", "@mixin structure Mid with [Missing] {}\n@mark structure S with [Mid] {}", false; "consumer can negate impossible grandparent trait")]
#[test_case("structure:not(:is(-[mixin]->, blob) -[trait]-> [id=smithy.api#documentation])", "@mark structure S with [Missing] {}", true; "consumer cannot negate union parent edge")]
#[test_case("structure:not(:test(-[mixin]-> -[trait]-> [id=smithy.api#documentation]))", "@mark structure S with [Missing] {}", true; "consumer cannot negate tested parent edge")]
#[test_case("structure:not(-[mixin]-> [trait|documentation])", "@mark structure S with [Missing] {}", true; "consumer cannot negate possible documentation attribute")]
#[test_case(NO_PARENT_DOC, MID, true; "resolved parent may inherit documentation attribute")]
#[test_case(NO_PARENT_DOC_EDGE, MID, true; "resolved parent may inherit documentation edge")]
#[test_case("structure:test(-[mixin]-> :not([trait|documentation]))", MID, true; "resolved parent cannot negate inherited documentation")]
#[test_case("structure:test(-[mixin]-> :not([trait|documentation=other]))", "@documentation(\"local\") @mixin structure Mid with [Missing] {}\n@mark structure S with [Mid] {}", false; "local documentation settles inherited value")]
#[test_case("structure:test(-[mixin]-> :not([trait|mixin|localTraits]))", MID, false; "local marker configuration is settled")]
#[test_case("structure:test(-[mixin]-> [trait|(length)>=2])", "@documentation(\"local\") @mixin structure Mid with [Missing] {}\n@mark structure S with [Mid] {}", false; "local traits establish minimum count")]
#[test_case("structure:test(-[mixin]-> [trait|(length)=1])", MID, true; "local traits do not establish exact count")]
#[test_case("operation:not(-[input]-> -[mixin]-> [trait|documentation])", "structure Input with [Missing] {}\n@mark operation S { input: Input }", true; "traversed input direct missing parent")]
#[test_case(NO_INPUT_ANCESTOR_DOC, INPUT_CHAIN, true; "traversed input transitive missing parent")]
#[test_case(NO_INPUT_DOC, OPEN_INPUT, true; "ordinary input can inherit documentation")]
#[test_case(NO_INPUT_DOC_EDGE, OPEN_INPUT, true; "ordinary input can inherit documentation edge")]
#[test_case("operation:not(:topdown(-[input]-> [trait|documentation]))", OPEN_INPUT, true; "possible inherited trait qualifies topdown")]
#[test_case("operation:not(:topdown(*, -[input]-> [trait|documentation]))", OPEN_INPUT, true; "possible inherited trait cannot guarantee topdown exclusion")]
#[test_case("operation:not(:topdown(*, -[input]-> [trait|documentation]))", "@documentation(\"local\") structure Input with [Missing] {}\n@mark operation S { input: Input }", false; "local trait guarantees topdown exclusion")]
#[test_case("operation:not(:topdown(:root([id=smithy.api#documentation]) <-[trait]- [id=example#Input]))", OPEN_INPUT, true; "fixed reverse trait probe qualifies topdown")]
#[test_case(NO_REVERSE_DOC, DOC_OPERATION, true; "possible reverse documentation edge reaches input")]
#[test_case(NO_REVERSE_DOC, &HIDDEN_DOC.replace("@mark", "@documentation(\"local\") @mark"), false; "reverse edge respects local only documentation")]
#[test_case(NO_REVERSE_DOC, OPEN_INPUT, false; "reverse path still needs a forward witness")]
#[test_case(NO_REVERSE_DOC, "structure Other with [Missing] {}\nstructure Input {}\n@documentation(\"local\") @mark operation S { input: Input }", false; "reverse edge cannot reach unrelated input")]
#[test_case("operation:test(-[trait]-> [id=smithy.api#documentation] <-[trait]- [id=example#Input])", DOC_OPERATION, true; "possible reverse edge cannot prove positive witness")]
#[test_case("operation:not(:root([id=smithy.api#documentation]) <-[trait]- [id=example#Input])", OPEN_INPUT, true; "reverse only predicate probes optional edges")]
#[test_case("operation:not(:root([id=smithy.api#documentation]) <-[trait]- [id=example#Missing])", OPEN_INPUT, true; "reverse edge reaches unresolved supplier")]
#[test_case("operation:not(:root([id=smithy.api#mixin]) <-[trait]- [id=example#Input])", OPEN_INPUT, false; "reverse marker edge respects settled absence")]
#[test_case(NO_INPUT_STRING, OPEN_INPUT, false; "prelude string is not an inheritable trait")]
#[test_case(NO_INPUT_REQUIRED, OPEN_INPUT, false; "required cannot target input structure")]
#[test_case("operation:not(-[input]-> [trait|smithy.api#required ?= true])", OPEN_INPUT, false; "required value cannot target structure")]
#[test_case("operation:not(-[input]-> [trait|(keys)=smithy.api#required])", OPEN_INPUT, false; "required key cannot project on structure")]
#[test_case("operation:not(-[input]-> -[trait]-> [id=smithy.api#required])", OPEN_INPUT, false; "required forward edge excludes structure")]
#[test_case("operation:not(:root([id=smithy.api#required]) <-[trait]- [id=example#Input])", OPEN_INPUT, false; "required reverse edge excludes structure")]
#[test_case("operation:not(-[input]-> -[mixin]-> [trait|required])", OPEN_INPUT, false; "required excludes missing structure mixin")]
#[test_case("structure:not(> [id='example#S$x'] [trait|required])", "@mark structure S with [Missing] { x: String }", true; "required can reach structure member")]
#[test_case("structure:not(:root([id=smithy.api#required]) <-[trait]- [id='example#S$x'])", "@mark structure S with [Missing] { x: String }", true; "required reverse edge reaches structure member")]
#[test_case("union:not(> [id='example#S$x'] [trait|required])", "@mark union S with [Missing] { x: String }", false; "required excludes union member")]
#[test_case("operation:not(-[input]-> [trait|smithy.api#String ?= true])", OPEN_INPUT, false; "qualified nontrait cannot supply named value")]
#[test_case("operation:not(-[input]-> [trait|example#Input])", OPEN_INPUT, false; "local nontrait cannot supply named key")]
#[test_case("operation:not(-[input]-> [trait|(keys)=smithy.api#String])", OPEN_INPUT, false; "nontrait key cannot project")]
#[test_case("operation:not(-[input]-> -[trait]-> [id=smithy.api#String])", OPEN_INPUT, false; "nontrait cannot receive forward edge")]
#[test_case("operation:not(:root([id=smithy.api#String]) <-[trait]- [id=example#Input])", OPEN_INPUT, false; "nontrait cannot supply reverse edge")]
#[test_case("operation:not(-[input]-> -[mixin]-> [trait|String])", OPEN_INPUT, false; "missing mixin cannot carry nontrait key")]
#[test_case("operation:not(-[input]-> -[mixin]-> [trait|(keys)=smithy.api#String])", OPEN_INPUT, false; "missing mixin cannot project nontrait key")]
#[test_case("operation:not(-[input]-> [trait|example#custom])", CUSTOM_OPERATION, true; "local trait remains a possible key")]
#[test_case("operation:not(-[input]-> [trait|(keys)=example#custom])", CUSTOM_OPERATION, true; "local trait remains a possible projection")]
#[test_case("operation:not(-[trait]-> [id=example#custom] <-[trait]- [id=example#Input])", CUSTOM_OPERATION, true; "local trait remains a possible reverse edge")]
#[test_case(NO_INPUT_DOC, INPUT_CHAIN, true; "ordinary input can inherit transitive documentation")]
#[test_case(NO_INPUT_DOC_EDGE, INPUT_CHAIN, true; "ordinary input can inherit transitive trait edge")]
#[test_case(NO_INPUT_DOC, HIDDEN_DOC, false; "local only documentation cannot reach ordinary input")]
#[test_case(NO_INPUT_DOC_EDGE, HIDDEN_DOC, false; "local only documentation edge cannot reach ordinary input")]
#[test_case(NO_NEW_MEMBER_DOC, "@mixin structure Earlier { @documentation(\"old\") x: String }\n@mixin structure Mid with [Earlier, Missing] {}\n@mark structure S with [Mid] {}", true; "existing slot passes provisional documentation through parent")]
#[test_case(NO_NEW_MEMBER_DOC, "@mixin structure Earlier { @documentation(\"old\") x: String }\n@mixin structure Mid with [Earlier, Missing] { @documentation(\"local\") x: String }\n@mark structure S with [Mid] {}", false; "existing slot passes settled documentation through parent")]
#[test_case("operation:test(-[input]-> [trait|documentation ?= true])", "@mixin @documentation(\"old\") structure Earlier {}\nstructure Input with [Earlier, Missing] {}\n@mark operation S { input: Input }", false; "nonnullable provisional trait retains named presence")]
#[test_case("operation:not(-[input]-> [trait|(keys)=smithy.api#documentation])", HIDDEN_DOC, false; "excluded documentation key stays absent")]
#[test_case("operation:not(-[input]-> [trait|(keys)=smithy.api#mixin])", OPEN_INPUT, false; "ordinary input never inherits marker key")]
#[test_case("operation:not(-[input]-> [trait|(keys)=smithy.api#MIXIN i])", OPEN_INPUT, false; "case insensitive marker key stays absent")]
#[test_case("operation:not(-[input]-> [trait|(keys)=smithy.api#mixin, smithy.api#documentation])", OPEN_INPUT, true; "another queried key may be inherited")]
#[test_case("operation:not(-[input]-> [trait|(keys)=smithy.api#documentation])", OPEN_INPUT, true; "documentation key remains possible")]
#[test_case("operation:not(-[input]-> [trait|(keys)|name=mixin])", OPEN_INPUT, false; "ordinary input cannot project absent marker name")]
#[test_case("operation:not(-[input]-> [trait|mixin])", OPEN_INPUT, false; "ordinary input never inherits marker")]
#[test_case("operation:not(-[input]-> -[trait]-> [id=smithy.api#mixin])", OPEN_INPUT, false; "ordinary input never inherits marker edge")]
#[test_case("operation:not(-[input]-> [trait|documentation=new])", "@documentation(\"old\") structure Input with [Missing] {}\n@mark operation S { input: Input }", false; "ordinary input local documentation wins")]
#[test_case("operation:not(-[input]-> -[mixin]-> [trait|documentation])", INPUT_CHAIN, true; "traversed input resolved incomplete parent")]
#[test_case("operation:not(-[input]-> -[mixin]-> [trait|documentation])", "structure Other with [Missing] {}\n@mixin structure Base {}\nstructure Input with [Base] {}\n@mark operation S { input: Input }", false; "unrelated missing parent cannot affect plain input")]
#[test_case("structure:not(-[mixin]-> -[trait]-> [id=smithy.api#String])", "@mark structure S with [Missing] {}", false; "consumer can negate impossible trait edge")]
#[test_case("structure:test(-[mixin]-> :not(-[trait]-> [id=smithy.api#String]))", "@mark structure S with [Missing] {}", false; "optional trait edge cannot target ordinary string")]
#[test_case("structure:test(-[mixin]-> :not(> [id=smithy.api#error]))", "@mark structure S with [Missing] {}", false; "optional trait edge excluded from ordinary neighbors")]
#[test_case("structure:not(-[mixin]-> [trait|smithy.api#mixin])", "@mark structure S with [Missing] {}", true; "missing direct mixin defeats negated marker")]
#[test_case("structure:test(-[mixin]-> -[trait]-> [id=smithy.api#mixin])", "@mark structure S with [Missing] {}", false; "missing direct mixin exposes marker edge")]
#[test_case("structure:not(-[mixin]-> -[trait]-> [id=smithy.api#mixin])", "@mark structure S with [Missing] {}", true; "missing direct mixin defeats negated marker edge")]
#[test_case("structure:test(-[mixin]-> [trait|(length) >= 1])", "@mark structure S with [Missing] {}", false; "missing direct mixin has a trait minimum")]
#[test_case("structure:test(-[mixin]-> [trait|(length) = 1])", "@mark structure S with [Missing] {}", true; "missing direct mixin has no exact trait count")]
#[test_case("structure:test(-[mixin]-> [trait|mixin|localTraits])", "@mark structure S with [Missing] {}", true; "missing direct mixin need not configure local traits")]
#[test_case("structure:test(-[mixin]-> :not([trait|mixin|localTraits]))", "@mark structure S with [Missing] {}", true; "missing direct mixin may configure local traits")]
#[test_case("structure:test(-[mixin]-> [trait|mixin|(length) = 0])", "@mark structure S with [Missing] {}", true; "missing direct mixin has no exact configuration size")]
#[test_case("structure:test(-[mixin]-> :not([trait|mixin|(length) < 0]))", "@mark structure S with [Missing] {}", false; "missing mixin configuration length cannot be negative")]
#[test_case("structure:test(-[mixin]-> union)", "@mark structure S with [Missing] {}", true; "missing direct mixin cannot change kind")]
#[test_case("structure:test(-[mixin]-> [id|name=Other])", "@mark structure S with [Missing] {}", true; "missing direct mixin retains its name")]
#[test_case("structure:test(-[mixin]-> structure)[id|name=Other]", "@mark structure S with [Missing] {}", true; "missing direct mixin cannot repair a wrong suffix")]
#[test_case("structure:test(> member)", "@mark structure S with [Missing] {}", false; "failed mixin can supply a member")]
#[test_case("structure:test(> member[id|member=''])", "@mark structure S with [Missing] {}", true; "failed mixin cannot supply an empty member name")]
#[test_case("structure:test(> member:not([id|namespace]))", "@mark structure S with [Missing] {}", true; "inherited member always has a namespace")]
#[test_case("structure:test(> member:not(:is([id|name=S], [id|member])))", "@mark structure S with [Missing] {}", true; "inherited member has the consumer name and a member name")]
#[test_case("structure:test(> member:not([id|namespace=other]))", "@mark structure S with [Missing] {}", false; "inherited member keeps the consumer namespace")]
#[test_case("structure:test(> member) [id|name=Other]", "@mark structure S with [Missing] {}", true; "failed mixin cannot change consumer id")]
#[test_case("resource:test(-[put]->) [trait|sensitive]", "@mark resource S { put: Missing }", true; "missing put cannot supply an owner trait")]
#[test_case("resource:test(-[put]->)", "resource Other { put: Missing }\n@mark resource S {}", true; "missing put belongs to another resource")]
#[test_case("operation:test(:root([id=example#Missing]))", "resource R { put: Missing }\n@mark operation S {}", true; "unresolved endpoints are not root shapes")]
#[test_case("structure:test(> member >)", "@mark structure S { x: Missing }", false; "missing member target still has an edge")]
#[test_case("structure:test(> member > dataType)", "@mark structure S { x: Missing }", false; "missing member target is data")]
#[test_case("structure:test(> member > simpleType)", "@mark structure S { x: Missing }", true; "missing member target has no known concrete category")]
#[test_case("structure:test(> member > :not(:is(simpleType, aggregateType)))", "@mark structure S { x: Missing }", true; "all legal member targets belong to a data category")]
#[test_case("structure:test(> member > :not(simpleType) :not(aggregateType))", "@mark structure S with [Missing] {}", true; "inherited data target cannot miss both categories")]
#[test_case("structure:test(> member > :not(simpleType))", "@mark structure S { x: Missing }", false; "missing target could be aggregate data")]
#[test_case("map:test(> [id|member=key] > string)", "@mark map S { key: Missing, value: String }", false; "missing map key is string like")]
#[test_case("map:test(> [id|member=key] > enum)", "@mark map S { key: Missing, value: String }", false; "missing map key could be an enum")]
#[test_case("structure:test(> member > :not([trait|error]))", "@mark structure S { x: Missing }", true; "optional error marker cannot prove absence")]
#[test_case("structure:test(> member > :not([trait|smithy.api#error=client]))", "@mark structure S { x: Missing }", true; "optional error value cannot prove absence")]
#[test_case("structure:test(> member > :not([trait|documentation]))", "@mark structure S { x: Missing }", true; "optional documentation cannot prove absence")]
#[test_case("structure:test(> member > :not([trait|(keys)|member]))", "@mark structure S { x: Missing }", false; "known absent key member still negates")]
#[test_case("operation:test(-[error]-> [trait|(keys)|name|missing ?= false])", MISSING_ERROR, false; "trait key name has no fields")]
#[test_case("operation:test(-[error]-> [trait|(keys)|member ?= false])", MISSING_ERROR, false; "trait keys have no member")]
#[test_case("operation:test(-[error]-> [trait|(keys)|member ?= true])", MISSING_ERROR, true; "trait keys cannot supply a member")]
#[test_case("operation:not(-[error]-> [trait|(keys)|member ?= false])", MISSING_ERROR, true; "cannot negate absent trait key member")]
#[test_case("operation:test(-[input]-> [trait|(keys)|name|missing ?= false])", "@mark operation S { input: Missing }", false; "optional trait key name has no fields")]
#[test_case("operation:test(-[input]-> [trait|(keys)|member ?= false])", "@mark operation S { input: Missing }", false; "optional trait keys have no member")]
#[test_case("operation:test(-[input]-> [trait|(keys)|name ?= false])", "@mark operation S { input: Missing }", true; "optional trait keys may have names")]
#[test_case("operation:test(-[error]-> [trait|(keys)|namespace|(values) ?= false])", MISSING_ERROR, false; "trait key namespace has no values")]
#[test_case("operation:test(-[error]-> [trait|(keys)|name|missing ?= true])", MISSING_ERROR, true; "trait key name cannot supply a field")]
#[test_case("map:test(> [id|member=key] > :not(string))", "@mark map S { key: Missing, value: String }", true; "missing map key cannot be nonstring")]
#[test_case("map:test(> [id|member=value] > :not(string))", "@mark map S { key: String, value: Missing }", false; "missing map value could be nonstring")]
#[test_case("service:test(-[operation]-> operation)", "@mark service S with [Missing] {}", false; "failed service mixin can supply an operation")]
#[test_case("service:test(-[resource]-> resource)", "@mark service S with [Missing] {}", false; "failed service mixin can supply a resource")]
#[test_case("service:test(-[error]-> structure)", "@mark service S with [Missing] {}", false; "failed service mixin can supply an error")]
#[test_case("service:test(-[operation]-> resource)", "@mark service S with [Missing] {}", true; "failed service mixin cannot supply an incompatible operation")]
#[test_case("service:test(-[operation]-> operation)[trait|sensitive]", "@mark service S with [Missing] {}", true; "failed service mixin cannot supply a known owner attribute")]
#[test_case("operation:test(-[error]-> structure)", "@mark operation S with [Missing] {}", false; "failed operation mixin can supply an error")]
#[test_case("operation:test(-[error]-> [id|name=Missing][trait|error])", "@mixin operation Base { errors: [Missing] }\n@mixin operation Mid with [Base] {}\n@mark operation S with [Mid] {}", false; "transitive operation mixin retains missing error")]
#[test_case("operation:not(-[error]->)", "@mixin operation Base { errors: [Missing] }\n@mark operation S with [Base] {}", true; "inherited missing error defeats negation")]
#[test_case("operation:test(-[error]-> operation)", "@mark operation S with [Missing] {}", true; "failed operation mixin cannot supply an incompatible error")]
#[test_case("operation:test(-[input,output]->)", "@mark operation S with [Missing] {}", true; "failed operation mixin cannot supply io")]
#[test_case("structure:test(> member >)", "@mark structure S with [Missing] {}", false; "failed aggregate mixin can supply a member target")]
#[test_case("structure:test(> member > operation)", "@mark structure S with [Missing] {}", true; "failed aggregate mixin cannot supply an operation target")]
#[test_case("enum:test(> member >)", "@mark enum S with [Missing] { X }", true; "failed enum mixin cannot supply a member target")]
#[test_case("enum:test(-[mixin]-> -[member]->)", "@mark enum S with [Missing] { Y }", false; "missing enum mixin guarantees a member edge")]
#[test_case("enum:not(-[mixin]-> -[member]->)", "@mark enum S with [Missing] { Y }", true; "missing enum mixin defeats member edge negation")]
#[test_case("enum:test(-[mixin]-> -[member]-> [id|namespace=example][id|name=Missing] <-[member]- [id=example#Missing])", "@mark enum S with [Missing] { Y }", false; "missing enum member retains its owner in both directions")]
#[test_case("enum:test(-[mixin]-> -[member]-> [id|member=Y])", "@mark enum S with [Missing] { Y }", true; "missing enum member has no invented name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X])", "@mark enum S with [Missing] { Y }", true; "unknown enum member name defeats negation")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member='\u{212A}' i])", "@mark enum S with [Missing] { Y }", true; "folded Kelvin sign can name a missing enum member")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member='\u{212A}'])", "@mark enum S with [Missing] { Y }", false; "sensitive Kelvin sign cannot name an enum member")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member^='\u{212A}'])", "@mark enum S with [Missing] { Y }", false; "sensitive Kelvin prefix cannot match an enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member$='\u{212A}'])", "@mark enum S with [Missing] { Y }", false; "sensitive Kelvin suffix cannot match an enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member*='\u{212A}'])", "@mark enum S with [Missing] { Y }", false; "sensitive Kelvin substring cannot match an enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member^='\u{212A}' i])", "@mark enum S with [Missing] { Y }", true; "folded Kelvin prefix can match an enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member$='\u{212A}' i])", "@mark enum S with [Missing] { Y }", true; "folded Kelvin suffix can match an enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member*='\u{212A}' i])", "@mark enum S with [Missing] { Y }", true; "folded Kelvin substring can match an enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member^='1'])", "@mark enum S with [Missing] { Y }", false; "enum member name cannot start with a digit")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member$='1'])", "@mark enum S with [Missing] { Y }", true; "enum member name can end with a digit")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member^='_'])", "@mark enum S with [Missing] { Y }", true; "underscore prefix can be extended to an enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member*='İ' i])", "@mark enum S with [Missing] { Y }", false; "substring that folds outside ASCII cannot match an enum member name")]
#[test_case("enum:test(-[mixin]-> -[member]-> [id|member^=''])", "@mark enum S with [Missing] { Y }", false; "empty prefix matches every enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member^='\u{212A}', K])", "@mark enum S with [Missing] { Y }", true; "a viable ASCII prefix remains possible beside a Unicode alternative")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member='İ' i])", "@mark enum S with [Missing] { Y }", false; "folding to non ASCII still cannot name an enum member")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member='\u{212A}' i][id|member=K i])", "@mark enum S with [Missing] { Y }", true; "Kelvin equality can anchor correlated member filters")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=K i][id|member='\u{212A}' i])", "@mark enum S with [Missing] { Y }", true; "reversed Kelvin equality can match the same member")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$\u{212A}' i][id|member^=K])", "@mark enum S with [Missing] { Y }", true; "folded Kelvin full ID can match a sensitive member prefix")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member^=K][id='example#Missing$\u{212A}' i])", "@mark enum S with [Missing] { Y }", true; "reversed Kelvin full ID can match a sensitive member prefix")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$\u{212A}' i][id|member^=Y])", "@mark enum S with [Missing] { Y }", false; "folded Kelvin full ID rules out a conflicting member prefix")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X][trait|enumValue])", "@mark enum S with [Missing] { Y }", true; "required trait does not change unknown member identity")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X'])", "@mark enum S with [Missing] { Y }", true; "unknown full enum member ID defeats negation")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Other$X'])", "@mark enum S with [Missing] { Y }", false; "unknown member cannot have a different owner")]
#[test_case("enum:test(-[mixin]-> -[member]-> [id|(length)>=17])", "@mark enum S with [Missing] { Y }", false; "unknown member ID length includes its owner separator and name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|(length)<17])", "@mark enum S with [Missing] { Y }", false; "unknown member ID cannot be shorter than its owner and suffix")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id^='example#Other'])", "@mark enum S with [Missing] { Y }", false; "unknown member ID cannot start with another owner")]
#[test_case("enum:test(-[mixin]-> -[member]-> [id^='EXAMPLE#MISSING$' i])", "@mark enum S with [Missing] { Y }", false; "unknown member ID guarantees its folded owner prefix")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id$='Other$X'])", "@mark enum S with [Missing] { Y }", false; "unknown member suffix cannot cross a different owner")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X'][id|member=Y] -[trait]-> [id=smithy.api#enumValue])", "@mark enum S with [Missing] { Y }", false; "forward enum value path rejects incompatible member identity filters")]
#[test_case("enum:not(:root([id=smithy.api#enumValue]) <-[trait]- [id|member=Y][id='example#Missing$X'] <-[member]- [id=example#Missing])", "@mark enum S with [Missing] { Y }", false; "reverse enum value path rejects incompatible member identity filters")]
#[test_case("enum:not(:root([id=smithy.api#enumValue]) <-[trait]- [id|member=X][id='example#Missing$X'] <-[member]- [id=example#Missing])", "@mark enum S with [Missing] { Y }", true; "reverse enum value path retains a compatible member identity")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X', 'example#Missing$Y'][trait|enumValue][id|member=Y])", "@mark enum S with [Missing] { Y }", true; "member identity alternatives retain a compatible full ID through local filters")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$x' i][id|member=X])", "@mark enum S with [Missing] { Y }", true; "member identity honors case sensitivity for each filter")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X' i][id|member^=Y])", "@mark enum S with [Missing] { Y }", false; "folded member identity cannot start with a different letter")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X' i][id|member^=x])", "@mark enum S with [Missing] { Y }", true; "folded member identity may match a differently cased prefix")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X i][id|member^=X][id|member$=x])", "@mark enum S with [Missing] { Y }", false; "folded member prefix and suffix must agree on one spelling")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X i][id|member^=X][id$='Missing$x'])", "@mark enum S with [Missing] { Y }", false; "folded full ID and member fragments share the same casing")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=XY i][id|member^=X][id|member$=y])", "@mark enum S with [Missing] { Y }", true; "folded fragments can constrain different letters")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X i][id|member^=X,x][id|member$=x])", "@mark enum S with [Missing] { Y }", true; "folded fragment alternatives can share a spelling")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=XXX i][id|member*=xx][id|member^=X][id|member$=X])", "@mark enum S with [Missing] { Y }", false; "folded substring cannot escape the fixed endpoints")]
#[test_case(&format!("enum:not(-[mixin]-> -[member]-> [id|member={} i][id|member^=X][id|member$={}])", "X".repeat(64), "x".repeat(64)), "@mark enum S with [Missing] { Y }", false; "long folded name does not enumerate case variants")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X i][id|member^=X][id|member!=X])", "@mark enum S with [Missing] { Y }", false; "forced casing also constrains a sensitive inequality")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X i][id|member!=X][id|member!=x])", "@mark enum S with [Missing] { Y }", false; "sensitive inequalities can exclude every folded spelling")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=XX i][id|member^=XX,xx][id|member$=Xx,xX])", "@mark enum S with [Missing] { Y }", false; "folded fragment alternatives must share a complete spelling")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=XX i][id|member^=XX,xx][id|member$=xx,xX][id!='example#Missing$XX'])", "@mark enum S with [Missing] { Y }", true; "folded alternatives can share a spelling after a full ID exclusion")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=XX i][id|member^=XX,xx][id|member!=XX][id!='example#Missing$xx'])", "@mark enum S with [Missing] { Y }", false; "full ID and member exclusions constrain the same alternatives")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X i][id|member!=X,x])", "@mark enum S with [Missing] { Y }", true; "multiple values within a sensitive inequality remain alternatives")]
#[test_case(&format!("enum:not(-[mixin]-> -[member]-> [id|member={upper} i][id|member!={upper}][id|member!={lower}])", upper = "X".repeat(64), lower = "x".repeat(64)), "@mark enum S with [Missing] { Y }", true; "excluding two long spellings leaves mixed case possible")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X' i][id|member|(length)>1])", "@mark enum S with [Missing] { Y }", false; "folded member identity retains its exact name length")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X' i][id|member|(length)=1])", "@mark enum S with [Missing] { Y }", true; "folded member identity permits its exact name length")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X' i][id*='Missing$x'])", "@mark enum S with [Missing] { Y }", true; "sensitive substring may cross from the fixed owner into a folded member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X' i][id$='missing$x'])", "@mark enum S with [Missing] { Y }", false; "folded member identity does not vary the owner case")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X' i][id|member!=X])", "@mark enum S with [Missing] { Y }", true; "sensitive inequality can match another spelling of the folded name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X'][id^='example#Missing$Y'])", "@mark enum S with [Missing] { Y }", false; "pinned member identity also constrains a name prefix")]
#[test_case("enum:test(-[mixin]-> -[member]-> [trait|enumValue])", "@mark enum S with [Missing] { Y }", false; "missing enum member guarantees enum value presence")]
#[test_case("enum:test(-[mixin]-> -[member]-> [trait|(keys)=smithy.api#enumValue][trait|(length)>=1])", "@mark enum S with [Missing] { Y }", false; "missing enum member projects the required enum value key")]
#[test_case("enum:test(-[mixin]-> -[member]-> [trait|smithy.api#enumValue|(length)>=1])", "@mark enum S with [Missing] { Y }", false; "missing string enum member has a nonempty wire")]
#[test_case("enum:not(-[mixin]-> -[member]-> [trait|enumValue=Y])", "@mark enum S with [Missing] { Y }", true; "missing enum member cannot rule out a possible wire")]
#[test_case("enum:test(-[mixin]-> -[member]-> -[trait]-> [id=smithy.api#enumValue] <-[trait]- [id|name=Missing] <-[member]- [id=example#Missing])", "@mark enum S with [Missing] { Y }", false; "missing enum member guarantees both enum value edge directions")]
#[test_case("enum:not(-[mixin]-> -[member]-> [trait|documentation])", "@mark enum S with [Missing] { Y }", true; "missing enum member may supply named documentation")]
#[test_case("enum:test(-[mixin]-> -[member]-> -[trait]-> [id=smithy.api#documentation])", "@mark enum S with [Missing] { Y }", true; "missing enum member does not guarantee a documentation edge")]
#[test_case("enum:not(-[mixin]-> -[member]-> [trait|(keys)=smithy.api#documentation])", "@mark enum S with [Missing] { Y }", true; "missing enum member may project the documentation key")]
#[test_case("enum:not(-[mixin]-> -[member]-> -[trait]-> [id=smithy.api#documentation])", "@mark enum S with [Missing] { Y }", true; "missing enum member may supply a forward documentation edge")]
#[test_case("enum:not(:root([id=smithy.api#documentation]) <-[trait]- [id|name=Missing] <-[member]- enum <-[mixin]- [id=example#S])", "@mark enum S with [Missing] { Y }", true; "missing enum member may supply a reverse documentation edge")]
#[test_case("enum:not(:root([id=smithy.api#documentation]) <-[trait]- [id|member=X] <-[member]- [id=example#Missing])", "@mark enum S with [Missing] { Y }", true; "optional reverse edge may reach an unknown member name")]
#[test_case("enum:not(:root([id=smithy.api#documentation]) <-[trait]- [id='example#Missing$X'] <-[member]- [id=example#Missing])", "@mark enum S with [Missing] { Y }", true; "optional reverse edge may reach an unknown full member ID")]
#[test_case("enum:not(-[mixin]-> -[member]-> [trait|required])", "@mark enum S with [Missing] { Y }", false; "required is ineligible on a missing enum member")]
#[test_case("enum:test(-[mixin]-> -[member]-> [trait|enumValue=Y])", "@mark enum S with [Missing] { Y }", true; "missing enum member has no invented wire value")]
#[test_case("enum:test(-[mixin]-> -[member]-> >)", "@mark enum S with [Missing] { Y }", true; "missing enum member has no target edge")]
#[test_case("enum:test(-[member]->)", "@mark enum S with [Missing] {}", false; "incomplete enum without known members guarantees a member")]
#[test_case("enum:not(-[member]->)", "@mark enum S with [Missing] {}", true; "incomplete enum cannot claim to have no members")]
#[test_case("intEnum:test(-[mixin]-> -[member]-> <-[member]- intEnum)", "@mark intEnum S with [Missing] { Y = 1\n}", false; "missing integer enum mixin guarantees a member and its reverse edge")]
#[test_case("intEnum:not(-[mixin]-> -[member]->)", "@mark intEnum S with [Missing] { Y = 1\n}", true; "missing integer enum mixin defeats member edge negation")]
#[test_case("intEnum:test(-[mixin]-> -[member]-> >)", "@mark intEnum S with [Missing] { Y = 1\n}", true; "missing integer enum member has no target edge")]
#[test_case("intEnum:test(-[mixin]-> -[member]-> [trait|enumValue ?= true] -[trait]-> [id=smithy.api#enumValue])", "@mark intEnum S with [Missing] { Y = 1\n}", false; "missing integer enum member guarantees enum value presence and edge")]
#[test_case("intEnum:test(-[mixin]-> -[member]-> [trait|enumValue=1])", "@mark intEnum S with [Missing] { Y = 1\n}", true; "missing integer enum member has no invented number")]
#[test_case("intEnum:test(-[mixin]-> -[member]-> [trait|enumValue|(length) ?= false])", "@mark intEnum S with [Missing] { Y = 1\n}", false; "missing integer enum wire does not have a string length")]
#[test_case("intEnum:not(-[mixin]-> -[member]-> -[trait]-> [id=smithy.api#documentation])", "@mark intEnum S with [Missing] { Y = 1\n}", true; "missing integer enum member may have a documentation edge")]
#[test_case("enum:test(-[mixin]-> [trait|enum])", "@mark enum S with [Missing] { Y }", false; "missing enum mixin has short alias")]
#[test_case("enum:test(-[mixin]-> [trait|smithy.api#enum ?= true])", "@mark enum S with [Missing] { Y }", false; "missing enum mixin has qualified alias")]
#[test_case("enum:not(-[mixin]-> [trait|enum])", "@mark enum S with [Missing] { Y }", true; "missing enum mixin defeats negated short alias")]
#[test_case("enum:not(-[mixin]-> [trait|smithy.api#enum])", "@mark enum S with [Missing] { Y }", true; "missing enum mixin defeats negated qualified alias")]
#[test_case("enum:test(-[mixin]-> [trait|mixin][trait|(keys)=smithy.synthetic#enum][trait|(length)>=2])", "@mark enum S with [Missing] { Y }", false; "missing enum mixin guarantees two distinct keys")]
#[test_case("enum:test(-[mixin]-> [trait|mixin][trait|enum=''][trait|enum|(values)=''])", "@mark enum S with [Missing] { Y }", false; "missing enum mixin containers compare as empty text")]
#[test_case("enum:test(-[mixin]-> [trait|enum|(values)|tags|(values) ?= false])", "@mark enum S with [Missing] { Y }", true; "missing enum mixin may project tag values")]
#[test_case("enum:test(-[mixin]-> [trait|enum|(values)|documentation|x ?= false])", "@mark enum S with [Missing] { Y }", false; "missing enum mixin documentation has no child field")]
#[test_case("enum:test(-[mixin]-> [trait|(values)|(length)>=1])", "@mark enum S with [Missing] { Y }", false; "projected enum array retains its own lower bound")]
#[test_case("enum:test(-[mixin]-> [trait|(values)|(values)|name|(length)>=1])", "@mark enum S with [Missing] { Y }", false; "projected enum entries retain required fields")]
#[test_case("enum:test(-[mixin]-> :not([trait|enum|(values)|missing]))", "@mark enum S with [Missing] { Y }", false; "unavailable enum entry cannot supply an arbitrary field")]
#[test_case("enum:not(-[mixin]-> -[trait]-> [id=smithy.synthetic#enum])", "@mark enum S with [Missing] { Y }", false; "synthetic key does not create a trait edge")]
#[test_case("enum:not([trait|enum|(length)>1])", "@mark enum S with [Missing] { Y }", true; "missing parent may extend enum array")]
#[test_case("enum [trait|smithy.api#enum|(length)>=2]", "@mark enum S with [Missing] { Y Z }", false; "known members raise partial array lower bound")]
#[test_case("enum [trait|enum|(values)|name=Y][trait|smithy.api#enum|(values)|value|(length)>=1]", "@mark enum S with [Missing] { Y }", false; "partial enum retains known member name and nonempty wire value")]
#[test_case("enum:test(-[member]-> [id|member=Y][trait|enumValue])", "@mark enum S with [Missing] { Y }", false; "known enum member guarantees a provisional enum value key")]
#[test_case("enum:test(-[member]-> [id|member=Y] -[trait]-> [id=smithy.api#enumValue] <-[trait]- [id='example#S$Y'])", "@mark enum S with [Missing] { Y }", false; "known enum member guarantees both provisional enum value edges")]
#[test_case("enum:test(-[member]-> [id|member=Y][trait|enumValue=Y])", "@mark enum S with [Missing] { Y }", true; "known enum member does not guarantee an inferred provisional wire")]
#[test_case("enum:not(-[member]-> [id|member=Y][trait|enumValue=Y])", "@mark enum S with [Missing] { Y }", true; "known enum member cannot rule out its inferred provisional wire")]
#[test_case("intEnum:test(-[member]-> [id|member=Y][trait|enumValue=1] -[trait]-> [id=smithy.api#enumValue])", "@mark intEnum S with [Missing] { Y = 1\n}", false; "known integer enum member preserves its settled wire and edge")]
#[test_case("enum [trait|enum|(values)|value=Y]", "@mark enum S with [Missing] { Y }", true; "implicit wire value may come from missing parent")]
#[test_case("enum [trait|smithy.api#enum|(values)|value=wire]", "@mark enum S with [Missing] { Y = \"wire\"\n}", false; "partial enum retains a settled wire value")]
#[test_case("enum:not([trait|enum|(values)|value=wire])", "@mark enum S with [Missing] { Y = \"wire\"\n}", true; "known wire value defeats negation")]
#[test_case("enum:not([trait|enum|(values)|value=Z])", "@mark enum S with [Missing] { Y }", true; "unknown member prevents ruling out another wire value")]
#[test_case("enum:not([trait|enum|(values)|value|(length)=0])", "@mark enum S with [Missing] { Y }", false; "all projected enum wire values are nonempty")]
#[test_case("enum [trait|enum|(values)|(length)>=3]", "@mark enum S with [Missing] { @deprecated Y }", false; "known entry lower bound proves a mixed projection match")]
#[test_case("enum:not([trait|enum|(values)|(length)=3])", "@mark enum S with [Missing] { Y }", true; "unknown entry length prevents a mixed projection miss")]
#[test_case("intEnum:not(-[mixin]-> [trait|enum])", "@mark intEnum S with [Missing] { Y = 1\n}", false; "missing integer enum mixin has no synthetic enum attribute")]
#[test_case("string:not(-[mixin]-> [trait|enum])", "@mark string S with [Missing]", true; "missing string mixin may supply the ordinary enum trait")]
#[test_case("enum:test([trait|enum|(values)|documentation=old])", "@mixin enum First { @documentation(\"old\") Y }\n@mark enum S with [First, Missing] {}", true; "later missing parent can replace synthetic documentation")]
#[test_case("enum:test(> member [trait|documentation=old])", "@mixin enum First { @documentation(\"old\") Y }\n@mark enum S with [First, Missing] {}", true; "member edge also treats inherited documentation as provisional")]
#[test_case("enum [trait|enum|(values)|documentation ?= true][trait|enum|(values)|(keys)=documentation]", "@mixin enum First { @documentation(\"old\") Y }\n@mark enum S with [First, Missing] {}", false; "provisional documentation retains field presence and key")]
#[test_case("enum [trait|enum|(values)|documentation=old]", "@mixin enum First { @documentation(\"old\") Y }\n@mark enum S with [Missing, First] {}", false; "later known parent settles synthetic documentation")]
#[test_case("enum:test([trait|enum|(values)|tags|(values)=old])", "@mixin enum First { @tags([\"old\"]) Y }\n@mark enum S with [First, Missing] {}", true; "later missing parent can replace synthetic tags")]
#[test_case("enum [trait|enum|(values)|tags|(values)=internal][trait|enum|(values)|deprecated=true]", "@mixin enum First { @tags([\"old\"]) @internal @deprecated Y }\n@mark enum S with [First, Missing] {}", false; "provisional tags preserve independent internal and deprecated markers")]
#[test_case("enum [trait|enum|(values)|tags|(values)=local]", "@mixin enum First { @internal Y }\n@mark enum S with [First, Missing] { @tags([\"local\"]) Y }", false; "local tag still proves an exact value with provisional internal")]
#[test_case("enum:not([trait|example#custom])", "@trait(selector: \"enum:not(-[member]->)\") structure custom {}\n@mark enum S with [Missing] {}", false; "empty string enum selector cannot supply a possible trait")]
#[test_case("enum:not(-[trait]-> [id=example#custom])", "@trait(selector: \"enum:not(-[member]->)\") structure custom {}\n@mark enum S with [Missing] {}", false; "empty enum selector cannot supply a possible trait edge")]
#[test_case("intEnum:not([trait|example#custom])", "@trait(selector: \"intEnum:not(-[member]->)\") structure custom {}\n@mark intEnum S with [Missing] {}", false; "empty integer enum selector cannot supply a possible trait")]
#[test_case("enum:not([trait|example#custom])", "@trait(selector: \"enum:test(-[member]->)\") structure custom {}\n@mark enum S with [Missing] {}", true; "nonempty enum selector can supply a possible trait")]
#[test_case("list:test(-[mixin]-> -[member]-> >)", "@mark list S with [Missing] {}", false; "missing list mixin guarantees a member and target")]
#[test_case("list:test(-[mixin]-> -[member]-> [id|member=member] [id='example#Missing$member'])", "@mark list S with [Missing] {}", false; "missing list mixin has its named member slot")]
#[test_case("map:test(-[mixin]-> -[member]-> <-[member]- [id=example#Missing])", "@mark map S with [Missing] {}", false; "missing map mixin guarantees a member and reverse owner edge")]
#[test_case("map:test(-[mixin]-> -[member]-> [id|member=key] > string):test(-[mixin]-> -[member]-> [id='example#Missing$value'] > dataType)", "@mark map S with [Missing] {}", false; "missing map mixin supplies both named slots and their target kinds")]
#[test_case("map:test(-[mixin]-> -[member]-> [id|member=key] > enum)", "@mark map S with [Missing] {}", false; "missing map mixin key may target a string enum")]
#[test_case("map:test(-[mixin]-> -[member]-> [id|member=key] > integer)", "@mark map S with [Missing] {}", true; "missing map mixin key cannot target an integer")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:test(> integer)\") structure custom {}\n@mark map S with [Missing] {}", false; "integer-target trait is ineligible on a missing map key")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key] -[trait]-> [id=example#custom])", "@trait(selector: \"member:test(> integer)\") structure custom {}\n@mark map S with [Missing] {}", false; "missing map key cannot supply an integer-target forward trait edge")]
#[test_case("map:not(:root([id=example#custom]) <-[trait]- [id='example#Missing$key'] <-[member]- [id=example#Missing])", "@trait(selector: \"member:test(> integer)\") structure custom {}\n@mark map S with [Missing] {}", false; "missing map key cannot supply an integer-target reverse trait edge")]
#[test_case("map:not(:root([id=example#custom]) <-[trait]- [id='example#Missing$value'] <-[member]- [id=example#Missing])", "@trait(selector: \"member:test(> integer)\") structure custom {}\n@mark map S with [Missing] {}", true; "missing map value can supply an integer-target reverse trait edge")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:test(> enum)\") structure custom {}\n@mark map S with [Missing] {}", true; "string enum target can make a missing map key trait eligible")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:not(> string)\") structure custom {}\n@mark map S with [Missing] {}", false; "missing map key guarantees a string-family target for named trait eligibility")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key] -[trait]-> [id=example#custom])", "@trait(selector: \"member:not(> string)\") structure custom {}\n@mark map S with [Missing] {}", false; "missing map key cannot supply a nonstring-target forward trait edge")]
#[test_case("map:not(:root([id=example#custom]) <-[trait]- [id='example#Missing$key'] <-[member]- [id=example#Missing])", "@trait(selector: \"member:not(> string)\") structure custom {}\n@mark map S with [Missing] {}", false; "missing map key cannot supply a nonstring-target reverse trait edge")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:not(> enum)\") structure custom {}\n@mark map S with [Missing] {}", true; "missing map key need not target a string enum")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:not(:in(> string <))\") structure custom {}\n@mark map S with [Missing] {}", false; "map key guarantees membership through its target and reverse edge")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key] -[trait]-> [id=example#custom])", "@trait(selector: \"member:not(:in(> string <))\") structure custom {}\n@mark map S with [Missing] {}", false; "map key round trip makes the forward trait edge ineligible")]
#[test_case("map:not(:root([id=example#custom]) <-[trait]- [id='example#Missing$key'] <-[member]- [id=example#Missing])", "@trait(selector: \"member:not(:in(> string <))\") structure custom {}\n@mark map S with [Missing] {}", false; "map key round trip makes the reverse trait edge ineligible")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:not(:in(> enum <))\") structure custom {}\n@mark map S with [Missing] {}", true; "map key round trip need not pass through an enum")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=value][trait|example#custom])", "@trait(selector: \"member:not(:in(> string <))\") structure custom {}\n@mark map S with [Missing] {}", true; "map value need not return through a string-family target")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:not(:in(<-[member]- -[member]-> > string <))\") structure custom {}\n@mark map S with [Missing] {}", false; "map owner round trip preserves the key for named trait eligibility")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key] -[trait]-> [id=example#custom])", "@trait(selector: \"member:not(:in(<-[member]- -[member]-> > string <))\") structure custom {}\n@mark map S with [Missing] {}", false; "map owner round trip makes the forward trait edge ineligible")]
#[test_case("map:not(:root([id=example#custom]) <-[trait]- [id='example#Missing$key'] <-[member]- [id=example#Missing])", "@trait(selector: \"member:not(:in(<-[member]- -[member]-> > string <))\") structure custom {}\n@mark map S with [Missing] {}", false; "map owner round trip makes the reverse trait edge ineligible")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=value][trait|example#custom])", "@trait(selector: \"member:not(:in(<-[member]- -[member]-> > string <))\") structure custom {}\n@mark map S with [Missing] {}", true; "map value does not necessarily return via its owner's string key")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:not(> :is(enum, string:not(enum)))\") structure custom {}\n@mark map S with [Missing] {}", false; "either alternative still supplies a string-family target")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=value][trait|example#custom])", "@trait(selector: \"member:not(> string)\") structure custom {}\n@mark map S with [Missing] {}", true; "missing map value may target a nonstring")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=value])", "@mark map S with [Missing] {}", true; "missing map mixin guarantees its value slot")]
#[test_case("map:test(-[member]-> [id='example#S$value'] > dataType):test(-[member]-> [id='example#S$key'] > [id=smithy.api#String])", "@mark map S with [Missing] { key: String }", false; "incomplete map adds the missing slot without replacing its key")]
#[test_case("union:not(-[mixin]-> -[member]->)", "@mark union S with [Missing] {}", true; "missing union mixin cannot be empty")]
#[test_case("structure:not(-[mixin]-> -[member]->)", "@mark structure S with [Missing] {}", false; "missing structure mixin may be empty")]
#[test_case("list:not([trait|example#custom])", "@trait(selector: \"list:not(-[member]->)\") structure custom {}\n@mark list S with [Missing] {}", false; "empty list selector cannot supply a possible trait")]
#[test_case("map:not([trait|example#custom])", "@trait(selector: \"map:not(-[member]->)\") structure custom {}\n@mark map S with [Missing] {}", false; "empty map selector cannot supply a possible trait")]
#[test_case("map:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"map:not(:in(-[member]-> > string < <-[member]-))\") structure custom {}\n@mark map S with [Missing] {}", false; "map returns to itself through its key for named trait eligibility")]
#[test_case("map:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"map:not(-[member]-> > string <)\") structure custom {}\n@mark map S with [Missing] {}", false; "map key witnesses the selector for named trait eligibility")]
#[test_case("map:not(-[mixin]-> -[trait]-> [id=example#custom])", "@trait(selector: \"map:not(-[member]-> > string <)\") structure custom {}\n@mark map S with [Missing] {}", false; "map key witness makes the forward trait edge ineligible")]
#[test_case("map:not(:root([id=example#custom]) <-[trait]- [id=example#Missing])", "@trait(selector: \"map:not(-[member]-> > string <)\") structure custom {}\n@mark map S with [Missing] {}", false; "map key witness makes the reverse trait edge ineligible")]
#[test_case("map:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"map:not(-[member]-> > enum <)\") structure custom {}\n@mark map S with [Missing] {}", true; "map key need not witness a path through an enum")]
#[test_case("map:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"map:not(:in(-[member]-> > string <))\") structure custom {}\n@mark map S with [Missing] {}", true; "a key witness does not imply membership of the map")]
#[test_case("string:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"string:not(< member <-[member]- map -[member]-> > string <)\") structure custom {}\n@mark string S with [Missing]", true; "a string mixin is not necessarily used by a map key")]
#[test_case("map:not(-[mixin]-> -[trait]-> [id=example#custom])", "@trait(selector: \"map:not(:in(-[member]-> > string < <-[member]-))\") structure custom {}\n@mark map S with [Missing] {}", false; "map origin round trip makes the forward trait edge ineligible")]
#[test_case("map:not(:root([id=example#custom]) <-[trait]- [id=example#Missing])", "@trait(selector: \"map:not(:in(-[member]-> > string < <-[member]-))\") structure custom {}\n@mark map S with [Missing] {}", false; "map origin round trip makes the reverse trait edge ineligible")]
#[test_case("map:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"map:not(:in(-[member]-> :is(> string <, blob) <-[member]-))\") structure custom {}\n@mark map S with [Missing] {}", false; "map key round trip composes inside a selector alternative")]
#[test_case("map:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"map:not(:in(-[member]-> > enum < <-[member]-))\") structure custom {}\n@mark map S with [Missing] {}", true; "map does not necessarily return through an enum")]
#[test_case("map:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"map:not(:in(-[member]-> [id|member=value] > string < <-[member]-))\") structure custom {}\n@mark map S with [Missing] {}", true; "map value does not guarantee the map origin round trip")]
#[test_case("union:not([trait|example#custom])", "@trait(selector: \"union:not(-[member]->)\") structure custom {}\n@mark union S with [Missing] {}", false; "empty union selector cannot supply a possible trait")]
#[test_case("structure:not([trait|example#custom])", "@trait(selector: \"structure:not(-[member]->)\") structure custom {}\n@mark structure S with [Missing] {}", true; "empty structure selector can supply a possible trait")]
#[test_case(ENUM_A, LATE_ENUM, false; "later inferred enum value wins")]
#[test_case("enum:not(> member [trait|enumValue=B])", LATE_ENUM, false; "later inferred enum excludes other values")]
#[test_case(ENUM_A, "@mixin enum Known { A = \"A\"\n}\n@mark enum S with [Missing, Known] {}", false; "later explicit enum value wins")]
#[test_case(ENUM_A, "@mixin enum Known { A }\n@mark enum S with [Known, Missing] {}", true; "earlier inferred enum remains provisional")]
#[test_case(ENUM_A, "@mixin enum Known { A }\n@mixin enum Mid with [Missing, Known] {}\n@mark enum S with [Mid] {}", false; "later inferred enum settles through intermediate mixin")]
#[test_case(ENUM_A, "@mixin enum Known { A }\n@mixin enum Mid with [Known, Missing] {}\n@mark enum S with [Mid] {}", true; "open intermediate mixin keeps inferred enum provisional")]
fn incomplete_relationship_preserves_independent_errors(
    selector: &str,
    body: &str,
    rejected: bool,
) {
    check_incomplete_relationship(selector, body, None, rejected);
}

#[test]
fn folded_kelvin_sign_can_match_the_missing_owner() {
    let text = marked_selector_source(
        "enum:not(-[mixin]-> -[member]-> [id='example#\u{212A}nown$K' i])",
        "@mark enum S with [Known] { Y }",
    );
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    assert!(
        matches!(&report.diagnostics[..], [missing, target]
            if matches!(&missing.kind, DiagnosticKind::UnknownTarget(id) if id == "example#Known")
                && matches!(&target.kind, DiagnosticKind::InvalidTraitTarget { target, .. }
                    if target == "example#S")),
        "{report:?}"
    );
}

#[test_case(":is(operation, string)", false; "union excludes structure")]
#[test_case("string", false; "string excludes structure")]
#[test_case("string :is(*)", false; "identity union preserves string prefix")]
#[test_case(":test(:is(*) string)", false; "test checks string after identity union")]
#[test_case(":not(:is(*) structure)", false; "negation checks structure after identity union")]
#[test_case(":in(:is(*) string)", false; "membership checks string after identity union")]
#[test_case(":test(-[member]-> structure)", false; "member traversal cannot end on structure")]
#[test_case(":test(-[unknown]->)", false; "unknown traversal has no existential output")]
#[test_case(":test(-[input]->)", false; "input requires operation start even for existence")]
#[test_case(":in(-[input]->)", false; "input cannot return to a structure start")]
#[test_case("string -[input]->", false; "string cannot declare input")]
#[test_case("string <-[input]- -[output]->", false; "reverse input requires a structure start")]
#[test_case("operation -[input]-> -[input]->", false; "second input cannot restart at operation")]
#[test_case("operation -[input]-> <-[output]- -[input]->", true; "compatible chained io endpoints")]
#[test_case(":test(-[member, input]-> structure)", false; "mixed labels cannot combine unrelated endpoints")]
#[test_case(":test(-[member, input]-> member)", true; "compatible member survives mixed labels")]
#[test_case(":test(-[unknown, member]-> member)", true; "known alternative rescues unknown edge")]
#[test_case(":test(-[member]-> > string)", true; "member target can be string")]
#[test_case(":test(-[member]-> -[input]->)", false; "member cannot declare operation input")]
#[test_case(":test(-[member]-> <-[member]- union)", false; "member cannot return through a different owner")]
#[test_case(":test(-[member]-> <-[member]- structure)", true; "member returns to original container kind")]
#[test_case(":test(<-[input]- operation)", true; "reverse input can find operation")]
#[test_case(":test(<-[member]-)", false; "reverse member requires member start")]
#[test_case(":test(-[member]-> :test(-[input]->))", false; "nested test starts at reached member")]
#[test_case(":test(:is(-[unknown]->, -[member]->) structure)", false; "union suffix tests only reached kinds")]
#[test_case(":in(:is(-[member]->, <-[input]-) -[input]->)", true; "union can return through operation")]
#[test_case(":in(:root(operation) -[input]->)", true; "root resets membership to operation")]
#[test_case(":test(-[unknown]-> :root(operation))", false; "empty prefix cannot invoke root")]
#[test_case(":test(:root(string) -[input]->)", false; "root output must satisfy next edge source")]
#[test_case(":test(:is(-[unknown]->, :root(operation)) -[input]->)", true; "root alternative supplies compatible source")]
#[test_case(":test(:recursive(-[member]->) structure)", false; "recursive member steps cannot return structure")]
#[test_case(&format!(":test({}-[input]->)", ":is(*, -[member]->, <-[member]-) ".repeat(48)), false; "branching paths stay within member and owner kinds")]
#[test_case(":in(:recursive(:is(-[member]->, <-[member]-)))", true; "recursive alternatives return through owner")]
#[test_case(":not(:test(-[unknown]->))", true; "negation admits impossible test")]
#[test_case(":not(:not(-[unknown]->))", false; "double negation preserves impossible traversal")]
#[test_case(":in(-[member, operation]->)", false; "membership cannot return structure via member or operation")]
#[test_case(":in(:is(-[member, operation]->, string))", false; "membership needs a compatible union output")]
#[test_case(":in(:is(:is(-[member]->, operation), string))", false; "nested membership rejects incompatible outputs")]
#[test_case(":in(:is(-[member]->, *))", true; "membership retains identity alternative")]
#[test_case(":in(-[member]-> <-[member]-)", true; "membership can return through member owner")]
#[test_case(":in(:is(string, <-[input]- -[input]->))", true; "membership can return through operation")]
#[test_case(":in(structure > member)", false; "membership checks final kind after traversal")]
#[test_case(":in(string > structure)", false; "membership still requires compatible starting kind")]
#[test_case(":in(:root(operation))", false; "membership rejects incompatible root output")]
#[test_case(":not(:root(structure))", false; "root includes the starting structure")]
#[test_case(":not(:in(:root(structure)))", false; "root guarantees structure membership")]
#[test_case(":not(:in(:root(:is(string, aggregateType)) structure))", false; "root union guarantees compatible suffix")]
#[test_case(":not(:in(:root(structure[trait|documentation])))", true; "conditional root may miss the starting structure")]
#[test_case(":not(:root(structure) string)", true; "root guarantee does not survive incompatible filter")]
#[test_case(":not(:in(:root(operation) -[input]->))", true; "possible root traversal does not guarantee identity")]
#[test_case(":not(-[member]->)", true; "structure may be empty")]
#[test_case(":not(:in(-[member]->))", true; "negation keeps impossible membership")]
#[test_case(":test(-[member, operation]->)", true; "existence can end on a member")]
#[test_case(":test(:is(-[member, operation]->, string))", true; "existence keeps nonlocal union result")]
#[test_case(":test(<-[input, output]-)", true; "existence can end on an operation")]
#[test_case(":test(:is(:each(*, string), :test(> member)) string)", false; "nested local predicate union preserves input")]
#[test_case(":not(:is(operation, *) :is(structure, service) aggregateType)", false; "chained local unions keep definite predicate match")]
#[test_case(":test(:is(*, [trait|documentation]) structure)", true; "local union permits compatible suffix")]
#[test_case(":not(:is([trait|documentation], string) structure)", true; "unknown local arm cannot guarantee match")]
#[test_case(":test(:is(*, >) member)", true; "traversing arm can change predicate suffix kind")]
#[test_case(":test(:is(:is(*, :root(string)), blob) string)", true; "nested root arm need not preserve input")]
#[test_case("string :is(:is(*, structure), :test(*))", false; "nested filters preserve string prefix")]
#[test_case("string :is(*) :is(*, [trait|documentation])", false; "chained unions preserve string prefix")]
#[test_case("structure :is(:is(string, *))", true; "nested identity keeps compatible prefix")]
#[test_case("operation :is(*, -[input]-> structure)", true; "mixed union traversal can reach structure")]
#[test_case("operation :is(:is(*, -[input]->), string)", true; "nested traversal can leave original kind")]
#[test_case("operation :is(*, -[input]-> string)", false; "incompatible traversal does not rescue identity arm")]
#[test_case("operation :is(*, :test(-[input]-> structure))", false; "predicate traversal retains operation input")]
#[test_case("structure -[member]->", false; "member edge cannot output structure")]
#[test_case("structure -[member, member]->", false; "repeated member label still requires member")]
#[test_case("structure -[member, operation]->", false; "member and operation cannot emit structure")]
#[test_case("structure -[member, unknown]->", false; "unknown label cannot broaden member destinations")]
#[test_case("service -[operation, resource]->", false; "entity relationships exclude structure")]
#[test_case("resource -[identifier, read, collectionOperation, instanceOperation, bound]->", false; "resource bindings and identifiers exclude structure")]
#[test_case("operation -[unknown, output]->", true; "unknown label cannot hide output structure")]
#[test_case("operation -[operation, error]->", true; "mixed error label permits structure")]
#[test_case("resource -[identifier, property]->", true; "property permits structure data target")]
#[test_case("structure -[member, mixin]->", true; "mixed mixin label keeps structure kind")]
#[test_case("string -[member, trait]->", true; "trait link may reach structure definition")]
#[test_case("operation :is(*, -[member]->)", false; "member edge does not rescue incompatible union prefix")]
#[test_case("operation -[member, input]->", true; "mixed labels can output structure")]
#[test_case("member <-[member]-", true; "reverse member traversal can reach a container")]
#[test_case("structure <-[input, output]-", false; "reverse io returns operations not structures")]
#[test_case("structure <-[input, unknown]-", false; "unknown reverse label cannot add structure")]
#[test_case("structure <-[error, operation, resource]-", false; "reverse service edges exclude structure")]
#[test_case("member <-[input, member]-", true; "reverse member alternative permits structure")]
#[test_case("structure <-[input, mixin]-", true; "reverse mixin alternative preserves structure")]
#[test_case("structure <-[input, trait]-", true; "reverse trait alternative permits structure")]
#[test_case("structure <-[input]- -[output]->", true; "forward output can follow reverse input")]
#[test_case("string :is(:root(structure), *)", true; "root arm can reset incompatible prefix")]
#[test_case("operation :is(-[input]->, *) string", false; "suffix still filters mixed union outputs")]
#[test_case(":not(aggregateType)", false; "negated category excludes structure")]
#[test_case(":test(string, member > string)", false; "predicate excludes incompatible starts")]
#[test_case("operation -[input]-> structure", true; "traversal constrains output not starting kind")]
#[test_case("structure:test(> member)", true; "predicate traversal can reach another kind")]
#[test_case("structure[trait|example#custom]", true; "self dependent trait remains possible without recursive evaluation")]
#[test_case("structure:not([trait|documentation])", true; "negated unknown attribute remains possible")]
fn optional_trait_target_kinds(rule: &str, rejected: bool) {
    let body = format!("@trait(selector: \"{rule}\") structure custom {{}}\n{OPEN_INPUT}");
    check_incomplete_relationship(
        "operation:not(-[input]-> [trait|example#custom])",
        &body,
        None,
        rejected,
    );
}

#[test_case("enum [trait|enum ?= true]", false; "enum probe guarantees synthetic presence")]
#[test_case("enum [trait|smithy.api#enum]", false; "enum probe supports qualified alias")]
#[test_case("enum [trait|smithy.synthetic#enum]", false; "enum probe supports synthetic lookup")]
#[test_case("enum [trait|(keys)=smithy.synthetic#enum]", false; "enum probe guarantees synthetic key")]
#[test_case("enum [trait|(keys)=smithy.api#enum]", true; "enum probe does not add an alias key")]
#[test_case("enum [trait|(length) >= 1]", false; "enum probe guarantees minimum trait count")]
#[test_case("enum [trait|(length) = 1]", true; "enum probe permits additional traits")]
#[test_case("enum [trait|(values) ?= true]", false; "enum probe supplies a projected value")]
#[test_case("enum :not([trait|enum])", true; "enum probe cannot lack synthetic trait")]
#[test_case("enum [trait|enum|(length) >= 1]", false; "enum probe has at least one entry")]
#[test_case("enum [trait|enum|(values) ?= true]", false; "enum entry is present")]
#[test_case("enum [trait|enum|(values)|name ?= true]", false; "enum entry requires a name")]
#[test_case("enum [trait|enum|(values)|value ?= true]", false; "enum entry requires a wire value")]
#[test_case("enum [trait|enum|(values)|value != '']", false; "enum entry wire value cannot be empty")]
#[test_case("enum [trait|enum|(values)|value ^= '']", false; "enum wire value starts with empty text")]
#[test_case("enum [trait|enum|(values)|value $= '']", false; "enum wire value ends with empty text")]
#[test_case("enum [trait|enum|(values)|value *= '']", false; "enum wire value contains empty text")]
#[test_case("enum [trait|enum|(values)|value *= 'wire']", true; "enum wire value may lack a nonempty fragment")]
#[test_case("enum [trait|enum|(values)|name|x ?= false]", false; "enum name has no child field")]
#[test_case("enum [trait|enum|(values)|value = '']", true; "enum entry cannot match empty wire value")]
#[test_case("enum [trait|enum|(values)|documentation ?= false]", true; "enum entry may have documentation")]
#[test_case("enum [trait|enum|(values)|deprecated ?= false]", true; "enum entry may be deprecated")]
#[test_case("enum [trait|enum|(values)|tags|(values) ?= false]", true; "enum entry may have tag values")]
#[test_case("enum [trait|enum|(values)|documentation|x ?= false]", false; "optional documentation cannot have a child field")]
#[test_case("enum :not([trait|enum|(values)|value ?= false])", false; "enum entry wire value cannot be absent")]
#[test_case("enum [trait|enum|(values)|(length) >= 2]", false; "enum entry requires two fields")]
#[test_case("enum [trait|enum|(values)|(length) = 2]", true; "enum entry may have extra fields")]
#[test_case("enum [trait|enum|(values)|(keys)=name][trait|enum|(values)|(keys)=value]", false; "enum entry projects both keys")]
#[test_case("enum [trait|enum|(values)|(values) ?= true]", false; "enum entry projects field values")]
#[test_case("enum [trait|smithy.api#enum|(values)|name|(length) >= 1]", false; "enum entry name is nonempty")]
#[test_case("enum [trait|smithy.synthetic#enum|(values)|value|(length) >= 1]", false; "enum entry wire value is nonempty")]
#[test_case("enum [trait|enum|(values)|value|(length) = 1]", true; "enum entry wire length is unknown")]
#[test_case("enum :not([trait|enum|(values)|name|(length) = 0])", false; "enum entry name cannot have zero length")]
#[test_case("enum [trait|enum|(values)|value|(length)|(length) >= 1]", false; "enum entry wire length has a digit")]
#[test_case("enum [trait|(values)|(values)|name ?= true]", false; "enum entry survives trait value projection")]
#[test_case("enum [trait|enum|(values)|(values)=X]", true; "enum entry projection invents no field text")]
#[test_case("enum [trait|enum|(values)|name=X]", true; "enum entry name is unknown")]
#[test_case("enum :not([trait|enum|(values)|value=wire])", true; "enum entry cannot exclude a wire value")]
#[test_case("enum [trait|enum|(values)|documentation ?= true]", true; "enum entry documentation is optional")]
#[test_case("enum :not([trait|enum|(values)|tags])", true; "enum entry cannot exclude tags")]
#[test_case("string :not(enum) [trait|enum|(values)|name]", true; "plain string has no required enum entry")]
#[test_case("enum [trait|enum|(values)|value=X]", true; "enum probe invents no wire value")]
#[test_case("enum :not([trait|enum|(values)|name=X])", true; "enum probe cannot exclude a member name")]
#[test_case("enum [trait|enum = ''][trait|enum|(values) = '']", false; "enum list and entry compare as empty text")]
#[test_case("enum [trait|enum != '']", true; "enum list is not unequal to empty text")]
#[test_case("enum [trait|enum|(values) != '']", true; "enum entry is not unequal to empty text")]
#[test_case("enum [trait|error]", true; "enum probe supplies no error marker")]
#[test_case("string :not(enum) [trait|enum ?= true]", true; "plain string probe has no guaranteed enum trait")]
#[test_case("string :not(enum) [trait|(length) >= 1]", true; "plain string probe permits zero traits")]
#[test_case("string :not(enum)", false; "plain string probe remains available")]
fn missing_map_key_probe(filter: &str, rejected: bool) {
    check_incomplete_relationship(
        &format!("map:test(> [id|member=key] > {filter})"),
        "@mark map S { key: Missing, value: String }",
        None,
        rejected,
    );
}

#[test_case("service -[member, operation]->", "operation S with [Missing] {}", true; "operation survives mixed member labels")]
#[test_case("resource -[unknown, read]->", "operation S with [Missing] {}", true; "lifecycle survives unknown label")]
#[test_case("resource -[member, instanceOperation]->", "operation S with [Missing] {}", true; "instance operation alias retains operation")]
#[test_case("resource -[member, collectionOperation]->", "operation S with [Missing] {}", true; "collection operation retains operation")]
#[test_case("structure -[member, unknown]->", "operation S with [Missing] {}", false; "unknown label cannot invent an operation")]
#[test_case("resource -[member, identifier]->", "enum S with [Missing] { A }", true; "identifier permits string enum destination")]
#[test_case("structure <-[input, output]-", "operation S with [Missing] {}", true; "reverse io reaches operation")]
#[test_case("structure <-[error]-", "operation S with [Missing] {}", true; "reverse error reaches operation")]
#[test_case("operation <-[read, collectionOperation]-", "operation S with [Missing] {}", false; "reverse bindings cannot reach operation")]
#[test_case("operation <-[read, collectionOperation]-", "resource S with [Missing] {}", true; "reverse bindings reach resource")]
#[test_case("member <-[member]-", "enum S with [Missing] { A }", true; "reverse member reaches enum")]
#[test_case("member <-[member]-", "operation S with [Missing] {}", false; "reverse member excludes operation")]
#[test_case("string <-[input]-", "operation S with [Missing] {}", false; "reverse input cannot originate at string")]
#[test_case("operation -[read]->", "operation S with [Missing] {}", false; "operation cannot declare resource read")]
#[test_case("resource -[read]->", "operation S with [Missing] {}", true; "resource can declare read")]
#[test_case(":test(-[input]-> structure)", "operation S with [Missing] {}", true; "operation input existential positive")]
#[test_case(":in(-[input]-> <-[input]-)", "operation S with [Missing] {}", true; "operation input round trip")]
#[test_case(":test(-[member]-> >)", "enum S with [Missing] { A }", false; "enum members have no target edge")]
#[test_case(":topdown(string)", "operation S with [Missing] {}", false; "topdown needs a service family seed")]
#[test_case(":topdown(*, serviceType)", "operation S with [Missing] {}", false; "topdown excludes every service kind")]
#[test_case(":topdown(service, operation)", "operation S with [Missing] {}", false; "topdown excludes inherited operation")]
#[test_case(":topdown(service, service)", "operation S with [Missing] {}", false; "excluded seed cannot pass down a match")]
#[test_case("operation :topdown(service)", "operation S with [Missing] {}", false; "topdown cannot climb from operation")]
#[test_case("service :topdown(service)", "operation S with [Missing] {}", true; "operation inherits service match")]
#[test_case("service :topdown(operation, service)", "operation S with [Missing] {}", true; "child can qualify after parent exclusion")]
#[test_case(":topdown(*, [trait|documentation])", "operation S with [Missing] {}", true; "possible exclusion allows operation")]
#[test_case(":not(:in(:topdown(operation)))", "operation S with [Missing] {}", false; "topdown guarantees local operation")]
#[test_case(":topdown(-[input]-> structure)", "operation S with [Missing] {}", true; "topdown seed uses existential traversal")]
fn optional_trait_mixed_destinations(rule: &str, target: &str, rejected: bool) {
    let body = format!("@trait(selector: \"{rule}\") structure custom {{}}\n@mark {target}");
    check_incomplete_relationship(":not([trait|example#custom])", &body, None, rejected);
}

#[test_case("structure -[member]->", true; "member label reaches structure member")]
#[test_case("structure <-[input, output]-", false; "reverse io excludes members")]
#[test_case("structure <-[trait]-", true; "reverse trait can reach members")]
#[test_case(":in(<-[member]- -[member]->)", true; "member can return through its owner")]
#[test_case(":test(<-[member]- union)", false; "member predicate retains structure owner")]
#[test_case(":in(<-[member]- structure -[member]->)", true; "member returns through matching owner filter")]
#[test_case(":test(<-[member]- structure)", true; "member existence can end at owner")]
#[test_case(":not(<-[member]- structure)", false; "member always has structure owner")]
#[test_case(":not(:in(<-[member]- -[member]->))", false; "owner always returns original member")]
#[test_case(":not(:in(< :is(union, structure) > member))", false; "owner guarantee survives union and wildcard edges")]
#[test_case(":not(:in(<-[member]-))", true; "guaranteed owner is not the member")]
#[test_case(":not(<-[member]- union)", true; "wrong owner kind does not disprove negation")]
#[test_case(":not(:in(<-[member]- [trait|documentation] -[member]->))", true; "conditional owner may not return member")]
#[test_case(":not(:in(:root(structure) -[member]->))", false; "root owner includes original member")]
#[test_case(":not(:in(:recursive(:is(<-[member]-, -[member]->))))", false; "recursive owner round trip is guaranteed")]
#[test_case("operation -[member]->", false; "operation cannot emit structure member")]
#[test_case("structure -[operation, member]->", true; "operation label does not exclude members")]
#[test_case("structure -[unknown, member]->", true; "unknown label does not exclude members")]
#[test_case("structure :is(:is(-[member]->), string)", true; "nested member arm keeps compatible owner")]
#[test_case("union :is(:is(-[member]->), string)", false; "nested member arm checks preceding owner")]
#[test_case("union :is(*, structure) -[member]->", false; "identity cannot change member owner")]
fn optional_trait_member_kinds(rule: &str, rejected: bool) {
    let body = format!(
        "@trait(selector: \"{rule}\") structure custom {{}}\n@mark structure S with [Missing] {{ x: String }}"
    );
    check_incomplete_relationship(
        "structure:not(> [id='example#S$x'] [trait|example#custom])",
        &body,
        None,
        rejected,
    );
}

const OPEN_STRUCTURE: &str = "structure S with [Missing] {}";
const OPEN_OPERATION: &str = "operation S with [Missing] {}";
const OPEN_MEMBER: &str = "structure S with [Missing] { x: String }";
const OPEN_CYCLE: &str = "structure S with [Missing] { next: S }";
const NO_CUSTOM: &str = ":not([trait|example#custom])";
const NO_CUSTOM_EDGE: &str = ":not(-[trait]-> [id=example#custom])";
const NO_CUSTOM_REVERSE: &str = ":not(:root([id=example#custom]) <-[trait]- [id=example#S])";
const NO_MEMBER_EDGE: &str = ":not(> member -[trait]-> [id=example#custom])";
const NO_MEMBER_REVERSE: &str = ":not(:root([id=example#custom]) <-[trait]- [id='example#S$x'])";

#[test_case(":not(:root(string))", OPEN_CYCLE, NO_CUSTOM, false; "prelude guarantees string existence")]
#[test_case(":not(:in(:root(string) :root(structure)))", OPEN_CYCLE, NO_CUSTOM, false; "prelude unlocks root return")]
#[test_case(":not(:in(:root(string)))", OPEN_CYCLE, NO_CUSTOM, true; "prelude witness is not the input")]
#[test_case(":not(:root(string) structure)", OPEN_CYCLE, NO_CUSTOM, true; "incompatible filter removes prelude witness")]
#[test_case(":not(:root(string[trait|example#custom]))", OPEN_CYCLE, NO_CUSTOM, true; "conditional prelude selection can fail")]
#[test_case(":not(:root(operation))", OPEN_CYCLE, NO_CUSTOM, true; "nonprelude kind need not exist")]
#[test_case(":not(:root(number) :is(integer, string))", OPEN_CYCLE, NO_CUSTOM, false; "prelude witnesses survive compatible union")]
#[test_case(":not(:in(:is(:root(blob), operation) :root(aggregateType)))", OPEN_CYCLE, NO_CUSTOM, false; "union prelude seed permits guaranteed return")]
#[test_case(":not(:in(:root(string) string :root(structure)))", OPEN_CYCLE, NO_CUSTOM, false; "prelude filter retains guaranteed return")]
#[test_case(":not(:in(:root(string) operation :root(structure)))", OPEN_CYCLE, NO_CUSTOM, true; "empty root prefix prevents guaranteed return")]
#[test_case(":in(~>)", OPEN_CYCLE, NO_CUSTOM, false; "closure excludes cycle origin")]
#[test_case(":in(~> structure)", OPEN_CYCLE, NO_CUSTOM, false; "closure filter cannot restore origin")]
#[test_case(":in(:is(~>, string))", OPEN_CYCLE, NO_CUSTOM, false; "closure union lacks returning alternative")]
#[test_case(":in(:is(~>, *))", OPEN_CYCLE, NO_CUSTOM, true; "identity alternative restores origin")]
#[test_case(":in(:recursive(>))", OPEN_CYCLE, NO_CUSTOM, true; "recursive traversal can return cycle origin")]
#[test_case(":in(~> <-[member]-)", OPEN_CYCLE, NO_CUSTOM, true; "closure member can reach origin again")]
#[test_case(":test(~> structure)", OPEN_CYCLE, NO_CUSTOM, true; "closure may reach another structure")]
#[test_case(":not(-[member]->)", OPEN_CYCLE, NO_CUSTOM, false; "known structure member guarantees traversal")]
#[test_case(":not(:in(-[member]-> <-[member]-))", OPEN_CYCLE, NO_CUSTOM, false; "known member guarantees owner round trip")]
#[test_case(":not(-[member]->)", OPEN_STRUCTURE, NO_CUSTOM, true; "empty structure may lack members")]
#[test_case(":not(:in(-[member]-> <-[member]-))", OPEN_STRUCTURE, NO_CUSTOM, true; "empty structure need not return through owner")]
#[test_case(":not(-[member]->)", "structure S with [Mid] { next: S }\n@mixin structure Mid with [Missing] {}", NO_CUSTOM, false; "open empty parent cannot erase known member")]
#[test_case(":not(:root(string))", OPEN_CYCLE, NO_CUSTOM_EDGE, false; "prelude blocks forward edge")]
#[test_case(":not(:in(:root(string) :root(structure)))", OPEN_CYCLE, NO_CUSTOM_REVERSE, false; "prelude gated root blocks reverse edge")]
#[test_case(":in(~>)", OPEN_CYCLE, NO_CUSTOM_EDGE, false; "closure blocks forward edge")]
#[test_case(":in(~>)", OPEN_CYCLE, NO_CUSTOM_REVERSE, false; "closure blocks reverse edge")]
#[test_case(":not(-[member]->)", OPEN_CYCLE, NO_CUSTOM_EDGE, false; "known member blocks forward edge")]
#[test_case(":not(:in(-[member]-> <-[member]-))", OPEN_CYCLE, NO_CUSTOM_REVERSE, false; "known member blocks reverse edge")]
#[test_case(":not(:root(structure))", OPEN_STRUCTURE, NO_CUSTOM, false; "root exclusion blocks named trait")]
#[test_case(":not(:root(structure))", OPEN_STRUCTURE, NO_CUSTOM_EDGE, false; "root blocks forward edge")]
#[test_case(":not(:root(structure))", OPEN_STRUCTURE, NO_CUSTOM_REVERSE, false; "root blocks reverse edge")]
#[test_case(":not(:in(:root(structure)))", OPEN_STRUCTURE, NO_CUSTOM_EDGE, false; "root membership blocks forward edge")]
#[test_case(":not(:in(:root(structure)))", OPEN_STRUCTURE, NO_CUSTOM_REVERSE, false; "root membership blocks reverse edge")]
#[test_case(":topdown(string)", OPEN_OPERATION, NO_CUSTOM_EDGE, false; "impossible seed blocks forward edge")]
#[test_case(":topdown(string)", OPEN_OPERATION, NO_CUSTOM_REVERSE, false; "impossible seed blocks reverse edge")]
#[test_case(":topdown(*, serviceType)", OPEN_OPERATION, NO_CUSTOM_EDGE, false; "exclusion blocks forward edge")]
#[test_case(":topdown(*, serviceType)", OPEN_OPERATION, NO_CUSTOM_REVERSE, false; "exclusion blocks reverse edge")]
#[test_case(":topdown(service)", OPEN_OPERATION, NO_CUSTOM_EDGE, true; "inherited operation keeps forward edge")]
#[test_case(":topdown(service)", OPEN_OPERATION, NO_CUSTOM_REVERSE, true; "inherited operation keeps reverse edge")]
#[test_case(":not(<-[member]- structure)", OPEN_MEMBER, NO_MEMBER_EDGE, false; "owner blocks forward edge")]
#[test_case(":not(<-[member]- structure)", OPEN_MEMBER, NO_MEMBER_REVERSE, false; "owner blocks reverse edge")]
#[test_case(":not(:in(<-[member]- -[member]->))", OPEN_MEMBER, NO_MEMBER_EDGE, false; "owner return blocks forward edge")]
#[test_case(":not(:in(<-[member]- -[member]->))", OPEN_MEMBER, NO_MEMBER_REVERSE, false; "owner return blocks reverse edge")]
#[test_case(":not(<-[member]- union)", OPEN_MEMBER, NO_MEMBER_EDGE, true; "unrelated owner keeps forward edge")]
#[test_case(":not(<-[member]- union)", OPEN_MEMBER, NO_MEMBER_REVERSE, true; "unrelated owner keeps reverse edge")]
fn optional_trait_guaranteed_paths(rule: &str, target: &str, selector: &str, rejected: bool) {
    let body = format!("@trait(selector: \"{rule}\") structure custom {{}}\n@mark {target}");
    check_incomplete_relationship(selector, &body, None, rejected);
}

#[test_case("-[error]->", "server", false; "unfiltered recursive error")]
#[test_case("-[error]-> structure", "server", false; "structure keeps recursive error pin")]
#[test_case("-[error]-> [trait|error]", "server", false; "required trait keeps recursive error pin")]
#[test_case("-[error]-> :test(structure)", "server", false; "predicate keeps recursive error pin")]
#[test_case("-[error]-> :is(structure, blob)", "server", false; "union keeps recursive error pin")]
#[test_case("-[error]-> structure", "client", true; "matching recursive error remains possible")]
fn recursive_error_suffix(body: &str, value: &str, rejected: bool) {
    let selector = format!(
        "operation:test(-[error]-> :is([trait|error=client] :not(< operation :recursive({body}) [trait|error={value}]), [trait|error=server]))"
    );
    check_incomplete_relationship(&selector, MISSING_ERROR, None, rejected);
}

#[test_case("operation:not(-[error]-> [trait|error=client]):not(-[error]-> [id|name=B][trait|error=server])"; "one overlapping endpoint defeats exclusions")]
#[test_case("operation:in(:not(-[error]-> [trait|error=client])) :test(:not(-[error]-> [id|name=B][trait|error=server]))"; "wrapped exclusions overlap on one endpoint")]
#[test_case("operation:test(:not(-[error]-> [trait|error=client]), service) :not(-[error]-> [id|name=B][trait|error=server])"; "local alternative preserves each excluded endpoint")]
#[test_case(GATED_EXCLUSION; "gated alternative preserves each excluded endpoint")]
#[test_case("operation:not(:not(:not(-[error]-> [trait|error=client]))) :not(-[error]-> [id|name=B][trait|error=server])"; "triple negation retains both endpoint pins")]
#[test_case("operation:not(-[error]-> [id|name=A][trait|error=client]) :not(:not(:not(-[error]-> [trait|error=server])))"; "reversed triple negation retains first pin")]
#[test_case("operation:not(:not(operation :not(-[error]-> [trait|error=client]))) :not(-[error]-> [id|name=B][trait|error=server])"; "gated triple negation retains endpoint pins")]
#[test_case("operation:not(:test(:not(:in(:not(-[error]-> [trait|error=client]))))) :not(-[error]-> [id|name=B][trait|error=server])"; "wrapped triple negation retains endpoint pins")]
#[test_case(&format!("operation{}-[error]-> [trait|error=client]{} :not(-[error]-> [id|name=B][trait|error=server])", ":not(".repeat(61), ")".repeat(61)); "deep odd negation retains endpoint pins")]
#[test_case("operation:in(:is(service, :not(-[error]-> [trait|error=client]) [id|name=S])) :not(-[error]-> [id|name=A][trait|error=server])"; "trailing gate preserves excluded endpoints")]
#[test_case("operation:test(:test(operation) :not(-[error]-> [trait|error=server]) :in(operation), blob) :not(-[error]-> [id|name=B][trait|error=client])"; "predicate gates preserve excluded endpoints")]
#[test_case("operation:each(:is(operation, service) :not(-[error]-> [trait|error=client]), service) :not(-[error]-> [id|name=B][trait|error=server])"; "union gate preserves excluded endpoints")]
#[test_case("operation:test(operation :is(:not(-[error]-> [trait|error=client]), service), service) :not(-[error]-> [id|name=B][trait|error=server])"; "nested gated alternatives preserve excluded endpoints")]
#[test_case("operation:test(service :not(-[error]-> [trait|error=client]), blob) :not(-[error]-> [id|name=B][trait|error=client])"; "failed gate still defeats the arm")]
#[test_case("operation:test(-[error]-> :is([id|name=A][trait|error=client], [id|name=B][trait|error=server]))"; "local arms")]
#[test_case("operation:test(:is(-[error]-> [id|name=A][trait|error=client], -[error]-> [id|name=B][trait|error=server]))"; "parallel traversals need same error")]
#[test_case("operation:test(-[error]-> [id|name=A][trait|error=client], -[error]-> [id|name=B][trait|error=server])"; "variadic test needs same error")]
#[test_case("operation:test(:test(-[error]-> [id|name=A][trait|error=client]), :test(-[error]-> [id|name=B][trait|error=server]))"; "nested tests need same error")]
#[test_case("operation:test(-[error]-> [id|name=A] :is([trait|error=client] :not(:root(operation -[error]-> [id|name=B][trait|error=server])), [trait|error=server]))"; "client cannot rule out independent possible server")]
#[test_case("operation:test(-[error]-> [id|name=A] :is([trait|error=client] :not(< operation :recursive(-[error]-> [id|name=B][trait|error=server]) structure), [trait|error=server]))"; "client cannot rule out independent recursive server")]
#[test_case("operation:test(-[error]-> [id|name=A] :is([trait|error=client] :not(< operation :recursive(-[error]-> structure) [id|name=B][trait|error=server]), [trait|error=server]))"; "recursive suffix cannot rule out independent server")]
#[test_case("operation:test(-[error]-> [id|name=A] :not(< operation -[error]-> [id|name=B][trait|error=client] < operation -[error]-> [id|name=A][trait|error=server]))"; "independent client and server remain possible together")]
#[test_case("operation:test(:not(:not(-[error]-> [id|name=A][trait|error=client])), -[error]-> [id|name=B][trait|error=server])"; "double negation needs same error")]
#[test_case("operation:test(:topdown(-[error]-> [id|name=A][trait|error=client]), -[error]-> [id|name=B][trait|error=server])"; "topdown needs same error")]
#[test_case("operation:test(-[error]-> [id|name=A] :is([trait|error=client] :root(operation -[error]-> [id|name=B][trait|error=client]), [trait|error=server]))"; "client pin cannot discharge different root endpoint")]
#[test_case("operation:in(:is(:recursive(-[error]-> [id|name=A][trait|error=client]) < operation, -[error]-> [id|name=B][trait|error=server] < operation))"; "recursive membership needs same error")]
#[test_case("operation:test(:is(:root(operation -[error]-> [id|name=A][trait|error=client]), :root(operation -[error]-> [id|name=B][trait|error=server])))"; "root alternatives need same error")]
#[test_case("operation:test(-[error]-> :is([id|name=A][trait|error=client] < operation, [id|name=B][trait|error=server] < operation))"; "distinct prefixes reach same operation")]
#[test_case("operation:in(-[error]-> :is([id|name=A][trait|error=client], [id|name=B][trait|error=server] < operation) :is(< operation, operation))"; "membership suffix cannot combine independent errors")]
#[test_case(INDEPENDENT_GATE; "independent pins can satisfy a gated suffix")]
fn separate_errors_cannot_complete_each_others_union(selector: &str) {
    let text = marked_selector_source(selector, "@mark operation S { errors: [A, B] }");
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let [first, second, error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(&first.kind, DiagnosticKind::UnknownTarget(id) if id == "example#A"));
    assert!(matches!(&second.kind, DiagnosticKind::UnknownTarget(id) if id == "example#B"));
    assert!(
        matches!(&error.kind, DiagnosticKind::InvalidTraitTarget {target, ..} if target == "example#S")
    );
    assert_eq!(&text[error.primary.span.clone()], "@mark");
}

#[test_case("operation:test(operation :not(-[error]-> [trait|error=client]), operation) :not(-[error]-> [id|name=B][trait|error=server])"; "alternative bypasses gated exclusion")]
#[test_case("operation:test(operation :not(-[error]-> [id|name=A][trait|error=client]), service) :not(-[error]-> [id|name=B][trait|error=server])"; "gated exclusions on distinct errors remain possible")]
#[test_case("operation:test(operation :not(-[error]-> [trait|error=client]), service) :not(-[error]-> [id|name=B][trait|error=client])"; "repeated gated exclusion permits both servers")]
#[test_case("operation:not(:not(:not(-[error]-> [trait|error=client]))) :not(-[error]-> [id|name=B][trait|error=client])"; "triple negation admits repeated exclusion")]
#[test_case("operation:not(:not(:not(-[error]-> [id|name=A][trait|error=client]))) :not(-[error]-> [id|name=B][trait|error=server])"; "triple negation preserves independent endpoints")]
#[test_case("operation:test(:not(:not(-[error]-> [trait|error=client])), -[error]-> [id|name=B][trait|error=server])"; "even negation retains both pins in a positive union")]
#[test_case("operation:not(:not(-[error]-> :not(-[error]-> [trait|error=client]))) :not(-[error]-> [id|name=B][trait|error=server])"; "nested negation keeps traversal boundary")]
#[test_case(CONFLICTING_GATE; "all nonclient pins rule out every client suffix")]
#[test_case(REVERSED_GATE; "reversed gate rules out every client prefix")]
#[test_case("operation:test(:topdown(:not(-[error]-> [id|name=A][trait|error=client]), -[error]-> [id|name=B][trait|error=server]), -[error]-> [id|name=A][trait|error=client], -[error]-> [id|name=B][trait|error=server])"; "independent topdown guards retain the surviving conjunction")]
fn possible_gated_exclusions(selector: &str) {
    check_unknown_targets(selector, "@mark operation S { errors: [A, B] }", 2);
}

#[test_case(TOPDOWN_EXCLUSION, MISSING_ERROR, true; "the same missing endpoint cannot survive exclusion")]
#[test_case("operation:topdown(:not(-[error]-> [trait|error=server]), -[error]-> [trait|error=client])", MISSING_ERROR, true; "reversed values cannot survive exclusion")]
#[test_case("operation:topdown(*, -[error]-> [trait|error=server])", MISSING_ERROR, true; "a conditional result is not a definite target")]
#[test_case(INHERITED_EXCLUSION, "@mark service S { operations: [O], errors: [Missing] }\noperation O {}", true; "inherited inclusion shares the excluded endpoint")]
#[test_case(TOPDOWN_EXCLUSION, "@mixin operation Base { errors: [Missing] }\n@mark operation S with [Base] {}", true; "mixin error cannot survive topdown exclusion")]
#[test_case("operation:test(:topdown(*, -[error]-> [trait|error=server]), -[error]-> [trait|error=server])", "@mixin operation Base { errors: [Missing] }\n@mark operation S with [Base] {}", false; "mixin error retains complementary topdown witness")]
#[test_case("service:test(:topdown(:test(-[error]-> [trait|error=client], operation :root(service -[error]-> [trait|error=server]))) operation)", "@mark service S { operations: [O], errors: [Missing] }\noperation O {}", false; "local admission complements inherited inclusion")]
fn incomplete_conditional_filters(selector: &str, body: &str, rejected: bool) {
    check_incomplete_relationship(selector, body, None, rejected);
}

#[test_case(CONTRADICTORY_FILTER_ARMS, "@mark operation S { errors: [Missing] }", 1, Some("example#S"); "contradictory arms cannot qualify the operation")]
#[test_case("operation:is(:not(-[error]-> [trait|error=client]):test(-[error]-> [trait|error=client]), :not(-[error]-> [trait|error=server]):test(-[error]-> [trait|error=server]))", MISSING_ERROR, 1, Some("example#S"); "reversed contradictory arms cannot qualify the operation")]
#[test_case("operation:is(:in(-[error]-> [trait|error=client] <-[error]-):test(:not(-[error]-> [trait|error=client])), :in(-[error]-> [trait|error=server] <-[error]-):test(:not(-[error]-> [trait|error=server])))", MISSING_ERROR, 1, Some("example#S"); "wrapped negation conflicts with the membership guard")]
#[test_case("operation:is(:is(:test(-[error]-> [trait|error=client]), service):not(-[error]-> [trait|error=client]), :is(:test(-[error]-> [trait|error=server]), service):not(-[error]-> [trait|error=server]))", MISSING_ERROR, 1, Some("example#S"); "input preserving alternatives retain their neighboring exclusions")]
#[test_case(COMPLEMENTARY_FILTER_ARMS, MISSING_ERROR, 1, None; "compatible arms cover both choices")]
#[test_case("operation:is(:test(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=client][trait|documentation]), :test(-[error]-> [trait|error=server]))", MISSING_ERROR, 1, Some("example#S"); "possible documentation prevents a definite client witness")]
#[test_case("operation:is(:test(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=server][trait|documentation]), :test(-[error]-> [trait|error=server]))", MISSING_ERROR, 1, None; "opposite endpoint value rules out possible documentation")]
#[test_case(INDEPENDENT_FILTER_ARMS, "@mark operation S { errors: [A, B] }", 2, Some("example#S"); "independent exclusion leaves the both clients gap")]
#[test_case(&format!("operation:is({INDEPENDENT_FILTER_ARMS}, :test(-[error]-> [id|name=B][trait|error=client]))"), "@mark operation S { errors: [A, B] }", 2, None; "an independent arm covers the remaining gap")]
fn negation_in_guarded_filter_arms(
    selector: &str,
    body: &str,
    unresolved: usize,
    rejected: Option<&str>,
) {
    check_guarded_selection(selector, body, unresolved, rejected);
}

#[test_case(CONTRADICTORY_FILTER_ARMS, "client", Some("example#S"); "client does not satisfy conflicting gates")]
#[test_case(CONTRADICTORY_FILTER_ARMS, "server", Some("example#S"); "server does not satisfy conflicting gates")]
#[test_case(COMPLEMENTARY_FILTER_ARMS, "client", None; "client satisfies its compatible arm")]
#[test_case(COMPLEMENTARY_FILTER_ARMS, "server", None; "server satisfies its compatible arm")]
fn resolved_negation_in_guarded_filter_arms(selector: &str, value: &str, rejected: Option<&str>) {
    check_marked_selector(
        selector,
        &format!("@mark operation S {{ errors: [E] }}\n@error(\"{value}\") structure E {{}}"),
        rejected,
    );
}

#[test_case(" :root([id|name=Z])", "operation A { errors: [E] }\noperation B { errors: [E] }\n@mark string Z", None; "split topdown starts converge on the same output")]
#[test_case("", "@mark operation A { errors: [E] }\noperation B { errors: [E] }", Some("example#A"); "split topdown starts emit distinct outputs")]
#[test_case(" :root([id|name=Z])", "operation A { errors: [E] }\noperation B { errors: [F] }\n@mark string Z", Some("example#Z"); "independent topdown starts can both miss the shared output")]
fn split_topdown_outputs(suffix: &str, body: &str, rejected: Option<&str>) {
    check_guarded_selection(&format!("{SPLIT_TOPDOWN}{suffix}"), body, 2, rejected);
}

#[test_case(&format!("{SPLIT_TEST}{SPLIT_ROOT}"), SHARED_ERROR, None; "test guards converge at a shared root")]
#[test_case(&format!("{SPLIT_IN}{SPLIT_ROOT}"), SHARED_ERROR, None; "membership guards converge at a shared root")]
#[test_case(&format!(":is({SPLIT_TEST}, blob){SPLIT_ROOT}"), SHARED_ERROR, None; "union arm retains test guards through its suffix")]
#[test_case(&format!("string:not(:root({SPLIT_TEST}{SPLIT_ROOT}))"), SHARED_ERROR, Some("example#Z"); "negation sees the guaranteed shared root")]
#[test_case(SPLIT_TEST, "@mark operation A { errors: [E] }\noperation B { errors: [E] }", Some("example#A"); "test guards do not qualify distinct outputs")]
#[test_case(&format!("{SPLIT_TEST}{SPLIT_ROOT}"), "operation A { errors: [E] }\noperation B { errors: [F] }\n@mark string Z", Some("example#Z"); "independent test guards can both miss the shared root")]
fn split_predicate_outputs(selector: &str, body: &str, rejected: Option<&str>) {
    check_guarded_selection(selector, body, 2, rejected);
}

#[test_case(&format!("{SPLIT_TEST}{SPLIT_NOT}{SPLIT_ROOT}"), Some("example#Z"); "direct contradictory guards cannot reach the root")]
#[test_case(&format!(":is({SPLIT_TEST}{SPLIT_NOT}){SPLIT_ROOT}"), Some("example#Z"); "singleton union preserves contradictory guards")]
#[test_case(&format!("operation{SPLIT_NOT}{}{SPLIT_ROOT}", SPLIT_TEST.strip_prefix("operation").unwrap()), Some("example#Z"); "reversed contradictory guards cannot reach the root")]
#[test_case(&format!("{SPLIT_TEST}:not(:is([id|name=A] -[error]-> [trait|error=server], [id|name=B] -[error]-> [trait|error=client])){SPLIT_ROOT}"), None; "compatible guards still converge at the root")]
#[test_case(&format!("operation:not(:is([id|name=A] -[error]-> [trait|error=server], [id|name=B] -[error]-> [trait|error=client])){}{SPLIT_ROOT}", SPLIT_TEST.strip_prefix("operation").unwrap()), None; "reversed compatible guards still converge at the root")]
#[test_case(&format!("{SPLIT_TEST} :root(operation){SPLIT_NOT}{SPLIT_ROOT}"), None; "root can continue through the other operation")]
fn guarded_root_exclusions(selector: &str, rejected: Option<&str>) {
    check_guarded_selection(selector, SHARED_ERROR, 2, rejected);
}

#[test_case("server", Some("example#Z"); "opposite exclusions across a root cannot both hold")]
#[test_case("client", None; "repeated exclusions across a root remain satisfiable")]
fn exclusions_join_across_roots(value: &str, rejected: Option<&str>) {
    check_guarded_selection(
        &format!(
            "operation:not(-[error]-> [trait|error=client]) :root(operation) :not(-[error]-> [trait|error={value}]) :root(string)"
        ),
        "operation S { errors: [E] }\n@mark string Z",
        1,
        rejected,
    );
}

#[test_case(":test", "server", Some("example#S"); "nested existence keeps an incompatible exclusion")]
#[test_case(":in", "server", Some("example#S"); "nested membership keeps an incompatible exclusion")]
#[test_case(":test", "client", None; "nested existence permits a repeated exclusion")]
#[test_case(":in", "client", None; "nested membership permits a repeated exclusion")]
fn nested_root_exclusion(predicate: &str, excluded: &str, rejected: Option<&str>) {
    check_guarded_selection(
        &format!(
            "operation{predicate}(:root(operation:not(-[error]-> [trait|error=client]))):not(-[error]-> [trait|error={excluded}])"
        ),
        MISSING_ERROR,
        1,
        rejected,
    );
}

#[test_case(":test", "client", None; "existence retains ordinary evidence through an identity union")]
#[test_case(":in", "client", None; "membership retains ordinary evidence through an identity union")]
#[test_case(":test", "server", Some("example#S"); "identity union cannot hide incompatible existence guards")]
#[test_case(":in", "server", Some("example#S"); "identity union cannot hide incompatible membership guards")]
fn preserving_union_after_nested_exclusion(
    predicate: &str,
    excluded: &str,
    rejected: Option<&str>,
) {
    check_guarded_selection(
        &format!(
            "operation{predicate}(:root(operation:not(-[error]-> [trait|error=client])):is(operation)):not(-[error]-> [trait|error={excluded}])"
        ),
        MISSING_ERROR,
        1,
        rejected,
    );
}

#[test_case("", "B", None; "recursive roots reuse one factored guard")]
#[test_case(":test(:root(operation:not(-[error]-> [trait|error=server])))", "B", None; "recursive roots retain two different satisfiable factors")]
#[test_case(":test(:root(operation:not(-[error]-> [trait|error=server])))", "A", Some("example#S"); "recursive roots retain conflicting factors on one error")]
fn recursive_guard_factors_converge(second: &str, other_error: &str, rejected: Option<&str>) {
    check_guarded_selection(
        &format!(
            "[id|name=S] :recursive(:test(:root(operation:not(-[error]-> [trait|error=client]))){second} :root(operation))"
        ),
        &format!("@mark operation S {{ errors: [A] }}\noperation T {{ errors: [{other_error}] }}"),
        2,
        rejected,
    );
}

#[test_case("B", None; "alternating recursive branches retain distinct factors")]
#[test_case("A", None; "either recursive branch can provide a satisfiable exclusion")]
fn recursive_guard_alternatives_converge(other_error: &str, rejected: Option<&str>) {
    check_guarded_selection(
        "[id|name=S] :recursive(:is(:test(:root(operation:not(-[error]-> [trait|error=client]))) :root(operation), :test(:root(operation:not(-[error]-> [trait|error=server]))) :root(operation)))",
        &format!("@mark operation S {{ errors: [A] }}\noperation T {{ errors: [{other_error}] }}"),
        2,
        rejected,
    );
}

#[test_case("client", "", Some("example#S"); "an isolated positive arm remains conditional")]
#[test_case("client", ":not(-[error]-> [trait|error=server])", Some("example#S"); "duplicate exclusion cannot discharge a positive arm")]
#[test_case("client", ":not(-[error]-> [trait|error=client])", Some("example#S"); "opposite exclusion cannot discharge a positive arm")]
#[test_case("client,server", "", None; "an exhaustive positive arm permits uncertain exclusion")]
#[test_case("client,server", ":not(-[error]-> [trait|error=server])", None; "duplicate exclusion preserves an exhaustive positive arm")]
fn exclusions_preserve_positive_union_arms(values: &str, suffix: &str, rejected: Option<&str>) {
    check_guarded_selection(
        &format!(
            "operation:is(:test(-[error]-> [trait|error={values}]):not(-[error]-> [trait|error=server])){suffix}"
        ),
        MISSING_ERROR,
        1,
        rejected,
    );
}

#[test_case(1, Some("example#Z"); "a shared endpoint cannot satisfy opposite exclusions")]
#[test_case(256, None; "256 independent guarded root inputs")]
#[test_case(512, None; "512 independent guarded root inputs")]
#[test_case(1024, None; "1024 independent guarded root inputs")]
fn shared_root_exclusions_stay_factored(count: usize, rejected: Option<&str>) {
    let mut body = String::from("@mark string Z\n");
    for id in 0..count {
        writeln!(body, "operation S{id} {{ errors: [E{id}] }}").unwrap();
    }
    check_guarded_selection(
        "operation:not(-[error]-> [trait|error=client]) :root(operation):not(-[error]-> [trait|error=server]) :root(string)",
        &body,
        count,
        rejected,
    );
}

#[test_case(1, Some("example#S0"); "one output has conflicting exclusions")]
#[test_case(256, None; "256 independent guarded root exits")]
#[test_case(512, None; "512 independent guarded root exits")]
#[test_case(1024, None; "1024 independent guarded root exits")]
fn distinct_root_exclusions_stay_factored(count: usize, rejected: Option<&str>) {
    let mut body = String::from("@mark ");
    for id in 0..count {
        writeln!(body, "operation S{id} {{ errors: [E{id}] }}").unwrap();
    }
    check_guarded_selection(
        "operation:not(-[error]-> [trait|error=client]) :root(operation):not(-[error]-> [trait|error=server])",
        &body,
        count,
        rejected,
    );
}

#[test_case("operation:not(-[error]-> [trait|error=client]):is(:test(-[error]-> [trait|error=client]), :test(-[error]-> [trait|error=server])) :root(string)"; "preceding exclusion reaches the individual positive arms")]
#[test_case("operation:is(:test(-[error]-> [trait|error=client]), :test(-[error]-> [trait|error=server])):not(-[error]-> [trait|error=client]) :root(string)"; "following exclusion reaches the individual positive arms")]
fn exclusion_keeps_positive_alternatives_separate(selector: &str) {
    check_guarded_selection(
        selector,
        "operation S { errors: [E] }\n@mark string Z",
        1,
        Some("example#Z"),
    );
}

#[test_case(512, false; "512 incompatible root guard pairs")]
#[test_case(2048, false; "2048 incompatible root guard pairs")]
#[test_case(2048, true; "2048 compatible root guard pairs")]
fn shared_root_exclusion_scaling(pairs: usize, compatible: bool) {
    let positive = ":is([id|name ^= A] -[error]-> [trait|error=client], [id|name ^= B] -[error]-> [trait|error=server])";
    let excluded = if compatible {
        ":is([id|name ^= A] -[error]-> [trait|error=server], [id|name ^= B] -[error]-> [trait|error=client])"
    } else {
        positive
    };
    let mut body = String::from("@mark string Z\n");
    for i in 0..pairs {
        writeln!(body, "operation A{i} {{ errors: [E{i}] }}").unwrap();
        writeln!(body, "operation B{i} {{ errors: [E{i}] }}").unwrap();
    }
    check_guarded_selection(
        &format!("operation:test({positive}):not({excluded}) :root(string)"),
        &body,
        2 * pairs,
        (!compatible).then_some("example#Z"),
    );
}

#[test_case(ROOT_NEGATED_TEST; "exhaustive positive leaves ordinary negation uncertain")]
#[test_case("operation:test(-[error]-> [trait|error=client,server]):is(operation):not(-[error]-> [trait|error=client])"; "identity union does not constrain ordinary negation")]
#[test_case("operation:not(-[error]-> [trait|error=client]):is(operation):test(-[error]-> [trait|error=client,server])"; "identity union preserves reversed ordinary negation")]
#[test_case(&format!(":is({ROOT_NEGATED_TEST})"); "wrapped exhaustive positive leaves negation uncertain")]
fn unconditional_positive_with_exclusion(selector: &str) {
    check_incomplete_relationship(selector, MISSING_ERROR, None, false);
}

#[test_case(6, None; "matching pairs cover all three error choices")]
#[test_case(5, Some("example#S"); "omitting BC servers leaves a gap")]
fn mixed_error_coverage(arms: usize, rejected: Option<&str>) {
    let arms = [("A", "B"), ("A", "C"), ("B", "C")]
        .into_iter()
        .flat_map(|(first, second)| {
            ["client", "server"].map(|value| {
                format!(
                    ":test(-[error]-> [id|name={first}][trait|error={value}]) \
                     :test(-[error]-> [id|name={second}][trait|error={value}])"
                )
            })
        })
        .take(arms)
        .collect::<Vec<_>>()
        .join(", ");
    check_guarded_selection(
        &format!("operation:is({arms})"),
        "@mark operation S { errors: [A, B, C] }",
        3,
        rejected,
    );
}

#[test_case(true, None; "narrower copies do not exhaust the mixed budget")]
#[test_case(false, Some("example#S"); "narrower copies cannot fill the absent pair")]
fn subsumed_error_guards(include_last_pair: bool, rejected: Option<&str>) {
    let test = |name, value| format!(":test(-[error]-> [id|name={name}][trait|error={value}])");
    let pairs = [("D", "E"), ("D", "F"), ("E", "F")];
    let mut arms: Vec<_> = pairs
        .into_iter()
        .flat_map(|(first, second)| {
            ["client", "server"]
                .map(|value| format!("{} {}", test(first, value), test(second, value)))
        })
        .collect();
    arms.extend(
        (0..3)
            .map(|i| format!("{} {}", test("A", "client"), arms[i]))
            .collect::<Vec<_>>(),
    );
    if !include_last_pair {
        drop(arms.remove(5));
    }
    check_guarded_selection(
        &format!("operation:is({})", arms.join(", ")),
        "@mark operation S { errors: [A, D, E, F] }",
        4,
        rejected,
    );
}

#[test_case(1024; "1024 distinct guarded operations")]
#[test_case(4096; "4096 distinct guarded operations")]
fn distinct_mixed_topdown_outputs(count: usize) {
    let mut body = String::from("@mark ");
    for index in 0..count {
        writeln!(
            body,
            "operation S{index} {{ errors: [A{index}, B{index}] }}"
        )
        .unwrap();
    }
    check_guarded_selection(
        "operation:topdown(:not(-[error]-> [trait|error=client]))",
        &body,
        2 * count,
        Some("example#S0"),
    );
}

fn check_guarded_selection(selector: &str, body: &str, unresolved: usize, rejected: Option<&str>) {
    let text = marked_selector_source(selector, body);
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let Some((unknown, rest)) = report.diagnostics.split_at_checked(unresolved) else {
        panic!("{report:?}");
    };
    assert!(
        unknown
            .iter()
            .all(|d| matches!(d.kind, DiagnosticKind::UnknownTarget(_))),
        "{report:?}"
    );
    if let Some(expected) = rejected {
        let [error] = rest else { panic!("{report:?}") };
        assert!(
            matches!(&error.kind, DiagnosticKind::InvalidTraitTarget { target, trait_id, .. }
                if target == expected && trait_id == "example#mark"),
            "{report:?}"
        );
        assert_eq!(&text[error.primary.span.clone()], "@mark");
    } else {
        assert!(rest.is_empty(), "{report:?}");
    }
}

#[test_case(GATED_EXCLUSION, "client", "client", Some("example#S"); "gated exclusion rejects two clients")]
#[test_case(GATED_EXCLUSION, "client", "server", Some("example#S"); "gated exclusion rejects client and server")]
#[test_case(GATED_EXCLUSION, "server", "client", Some("example#S"); "gated exclusion rejects server and client")]
#[test_case(GATED_EXCLUSION, "server", "server", Some("example#S"); "gated exclusion rejects two servers")]
#[test_case(CONFLICTING_GATE, "client", "client", None; "conflicting gate accepts two clients")]
#[test_case(CONFLICTING_GATE, "client", "server", None; "conflicting gate accepts client and server")]
#[test_case(CONFLICTING_GATE, "server", "client", None; "conflicting gate accepts server and client")]
#[test_case(CONFLICTING_GATE, "server", "server", None; "conflicting gate accepts two servers")]
#[test_case(REVERSED_GATE, "server", "client", None; "reversed conflicting gate accepts server and client")]
#[test_case(INDEPENDENT_GATE, "server", "client", Some("example#S"); "independent gate rejects server and client")]
fn resolved_error_gates(selector: &str, a: &str, b: &str, rejected: Option<&str>) {
    check_marked_selector(
        selector,
        &format!(
            "@mark operation S {{ errors: [A, B] }}\n@error(\"{a}\") structure A {{}}\n@error(\"{b}\") structure B {{}}"
        ),
        rejected,
    );
}

#[test_case("structure -[mixin]-> structure < member", "structure S with [example#Missing] {}", false; "missing direct mixin shares a compatible member target")]
#[test_case("service -[mixin]-> service < member", "service S with [Missing] {}", true; "missing direct mixin cannot share an incompatible member target")]
#[test_case("operation -[input]-> structure < member", "operation Go { input: Missing }", false; "compatible input and member share the missing structure")]
#[test_case("operation -[error]-> [trait|error] < member", "operation Go { errors: [Missing] }", false; "compatible member shares the required error vertex")]
#[test_case(":root(member > :is([trait|error=client], [trait|error=server] < member)) :is(< member, member)", "operation Go { errors: [Missing] }", false; "shared member root converges")]
#[test_case(":root(member > :is([trait|error=client], [trait|error=server] < member)) member", "operation Go { errors: [Missing] }", true; "shared member root misses client")]
#[test_case("operation -[error]-> :is([trait|error=client], [trait|error=server]) < member", "operation Go { errors: [Missing] }", false; "error union retains shared endpoint for reverse traversal")]
#[test_case("operation -[input]-> structure < member", "operation Go { input: Other }", true; "different missing IDs are disconnected")]
#[test_case("operation -[input]-> structure < member", "operation Go { input: example#Missing }", false; "absolute and relative references share the missing ID")]
#[test_case("service -[operation]-> operation < member", "service Api { operations: [Missing] }", true; "incompatible roles cannot share a missing vertex")]
fn shared_missing_target(selector: &str, relationship: &str, rejected: bool) {
    let text = marked_selector_source(
        selector,
        &format!("{relationship}\nstructure Holder {{ @mark x: Missing }}"),
    );
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let (missing, selectors) = report.diagnostics.split_at(2);
    assert!(
        missing.iter().all(|error| matches!(
            &error.kind, DiagnosticKind::UnknownTarget(id)
                if id == "example#Missing" || id == "example#Other"
        )),
        "{report:?}"
    );
    assert_eq!(selectors.len(), usize::from(rejected), "{report:?}");
    if let [error] = selectors {
        assert!(
            matches!(&error.kind, DiagnosticKind::InvalidTraitTarget {target, ..} if target == "example#Holder$x"),
            "{report:?}"
        );
        assert_eq!(&text[error.primary.span.clone()], "@mark");
    }
}

#[test_case(":is(< resource, resource)", false; "property root converges")]
#[test_case("resource", true; "property root misses client")]
fn shared_error_property(suffix: &str, rejected: bool) {
    let selector = format!(
        ":root(resource -[property]-> :is([trait|error=client], [trait|error=server] < resource)) {suffix}"
    );
    let body =
        "operation Go { errors: [Missing] }\n@mark resource S { properties: { x: Missing } }";
    let text = marked_selector_source(&selector, body);
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let (missing, rest) = report.diagnostics.split_at(3);
    assert_eq!(
        missing
            .iter()
            .filter(
                |d| matches!(&d.kind, DiagnosticKind::UnknownTarget(id) if id == "example#Missing")
            )
            .count(),
        2
    );
    assert!(
        missing
            .iter()
            .any(|d| matches!(&d.kind, DiagnosticKind::InvalidResourceField(name) if name == "x"))
    );
    assert_eq!(rest.len(), usize::from(rejected), "{report:?}");
    if let [error] = rest {
        assert!(
            matches!(&error.kind, DiagnosticKind::InvalidTraitTarget {target, ..} if target == "example#S")
        );
        assert_eq!(&text[error.primary.span.clone()], "@mark");
    }
}

#[test_case("dataType", false; "missing property target is data")]
#[test_case("operation", true; "missing property cannot target an operation")]
fn incomplete_property_target_preserves_independent_errors(kind: &str, rejected: bool) {
    check_incomplete_relationship(
        &format!("resource:test(-[property]-> {kind})"),
        "@mark resource S { properties: { x: Missing } }",
        Some("x"),
        rejected,
    );
}

fn check_incomplete_relationship(
    selector: &str,
    body: &str,
    property: Option<&str>,
    rejected: bool,
) {
    let text = marked_selector_source(selector, body);
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let (target, rest) = report.diagnostics.split_first().unwrap();
    assert!(
        matches!(&target.kind, DiagnosticKind::UnknownTarget(id) if id == "example#Missing"),
        "{report:?}"
    );
    assert_eq!(&text[target.primary.span.clone()], "Missing");
    let rest = if let Some(property) = property {
        let (field, rest) = rest.split_first().unwrap();
        assert!(
            matches!(&field.kind, DiagnosticKind::InvalidResourceField(name) if name == property)
        );
        assert_eq!(field.primary, target.primary);
        rest
    } else {
        rest
    };
    if rejected {
        let [error] = rest else { panic!("{report:?}") };
        assert!(
            matches!(&error.kind, DiagnosticKind::InvalidTraitTarget { target, trait_id, .. }
                if target == "example#S" && trait_id == "example#mark"),
            "{report:?}"
        );
        assert_eq!(&text[error.primary.span.clone()], "@mark");
    } else {
        assert!(rest.is_empty(), "{report:?}");
    }
}

#[test]
fn inherited_trait_definition_constrains_applications() {
    let text = "$version: \"2.0\"\nnamespace example\n@trait(selector: \"string\") @mixin structure Base {}\nstructure mark with [Base] {}\n@mark integer Count";
    let document = parse_document(text).unwrap();
    let error = assemble(&[("test", &document)]).unwrap_err();
    assert_eq!(&text[error.span], "@mark");
    assert!(error.message.contains("example#Count"));
}

#[test]
fn directed_input_matches_only_the_selected_member() {
    let document = parse_document(VALID).unwrap();
    let model = assemble(&[("valid", &document)]).unwrap();
    assert_eq!(
        to_json_ast(&model).unwrap(),
        include_str!("../../fixtures/selectors/model.json")
    );
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    let document = parse_document(INVALID).unwrap();
    let report = assemble_with_diagnostics(&[("invalid", &document)]);
    assert_eq!(report.diagnostics.len(), 1);
    let error = &report.diagnostics[0];
    assert_eq!(&INVALID[error.primary.span.clone()], "@key");
    assert!(
        matches!(&error.kind, DiagnosticKind::InvalidTraitTarget { target, trait_id, .. }
        if target == "example.selectors#Reply$name" && trait_id == "example.selectors#key")
    );
}

#[test]
fn interchange_rechecks_mutated_selectors() {
    let document = parse_document(VALID).unwrap();
    let mut model = assemble(&[("valid", &document)]).unwrap();
    let json = to_json_ast(&model)
        .unwrap()
        .replace("-[input]", "-[output]");
    assert!(from_json_ast(&json).unwrap_err().contains("Request$name"));
    drop(
        model
            .traits
            .get_mut("example.selectors#Request$name")
            .unwrap()
            .remove("smithy.api#required"),
    );
    assert!(to_json_ast(&model).is_err());
    assert!(to_idl(&model).is_err());
}

#[test_case("@required string S"; "required outside structure")]
#[test_case("structure S { @length(min: 1) a: Integer }"; "wrong member target")]
#[test_case("@retryable structure S {}"; "missing error trait")]
#[test_case("@uniqueItems list L { member: S }\nstructure S { x: Double }"; "recursive neighbor")]
#[test_case("@noReplace resource R {}"; "missing lifecycle edge")]
#[test_case("structure S { @httpLabel a: String }"; "missing required")]
fn rejects_prelude_target(body: &str) {
    let text = format!("$version: \"2.0\"\nnamespace example\n{body}");
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    assert!(
        matches!(report.diagnostics.as_slice(), [error] if matches!(error.kind, DiagnosticKind::InvalidTraitTarget { .. })),
        "{report:?}"
    );
}

#[test_case("structure > member > string"; "yield target")]
#[test_case("* * :in(* *) *"; "wildcard only sequences preserve input")]
#[test_case("string:test(< member < structure)"; "reverse predicate")]
#[test_case("string:in(:root(structure ~> string))"; "root membership")]
#[test_case("[id|namespace=example][id|name^=s i]"; "id comparison")]
#[test_case("[trait|length|min >= 2]"; "nested attribute")]
#[test_case("[trait|length|min > 1.9999999999999999999999]"; "exact decimal comparison")]
#[test_case("[trait|example#mark]"; "custom trait")]
#[test_case("[id=example#mark] <-[trait]-"; "explicit trait edge")]
#[test_case("[trait|(keys)|namespace=example]"; "trait keys projection")]
#[test_case("[id=example#T] :recursive(>) string"; "recursive result")]
#[test_case(&format!("{}string{}", ":test(".repeat(99), ")".repeat(99)); "predicate at nesting limit")]
fn custom_selector_matches_root(selector: &str) {
    check_marked_selector(selector, MARKED_STRING, None);
}

#[test_case(""; "empty")]
#[test_case(":in( )"; "empty membership argument")]
#[test_case("unknown"; "unknown type")]
#[test_case(":not(string, blob)"; "incorrect arity")]
#[test_case("structure > member["; "truncated")]
#[test_case("[trait|foo =]"; "missing value")]
#[test_case("[id|name = _]"; "underscore only identifier")]
#[test_case("[id = example#1]"; "qualified id starts with digit")]
#[test_case("[trait|range|min > 01]"; "leading zero in number")]
#[test_case("[trait|range|min > 1e+]"; "incomplete signed exponent")]
#[test_case("[trait|range|min > 1.]"; "missing fractional digits")]
#[test_case("[trait|'not an id' ?= false]"; "invalid quoted trait id")]
#[test_case("[trait|'bad..ns#info']"; "invalid quoted trait namespace")]
#[test_case("[trait|'example#info$']"; "empty quoted member suffix")]
#[test_case("[trait|'example#info$1']"; "invalid quoted member identifier")]
#[test_case("[trait|'example#info$foo$bar']"; "multiple quoted member suffixes")]
#[test_case("[trait|example#info$foo]"; "unquoted member suffix")]
#[test_case("[id|name|( length name )=1]"; "attribute function expects one identifier")]
#[test_case("[service|version|(missing) ?= false]"; "unknown version function")]
#[test_case("[trait|1]"; "numeric trait key")]
#[test_case("$x(*)"; "unsupported variable")]
#[test_case("[@: @{id} = 'a#B']"; "unsupported scoped assertion")]
#[test_case("operation -[]->"; "empty relationship")]
#[test_case("operation -[error,]->"; "missing relationship after comma")]
#[test_case("operation <-[not-valid]-"; "malformed relationship identifier")]
#[test_case(&format!("{}*{}", ":test(".repeat(100), ")".repeat(100)); "depth limit")]
fn malformed_definition_is_reported_once(selector: &str) {
    check_malformed_selector(selector, "@mark string A\n@mark string B");
}

#[test]
fn unused_definition_with_invalid_trait_key() {
    check_malformed_selector("[trait|'not an id' ?= false]", "string S");
}

fn check_malformed_selector(selector: &str, body: &str) {
    let text = marked_selector_source(selector, body);
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    assert!(
        matches!(report.diagnostics.as_slice(), [error] if matches!(error.kind, DiagnosticKind::InvalidTraitSelector { .. })),
        "{report:?}"
    );
}

#[test_case("structure > member:test(> string)"; "predicate keeps member")]
#[test_case(":unknown(*)"; "unknown function yields nothing")]
#[test_case("string[trait|example#missing]"; "missing attribute")]
#[test_case("string >"; "empty traversal")]
fn custom_selector_excludes_root(selector: &str) {
    check_marked_selector(selector, MARKED_STRING, Some("example#S"));
}

#[test]
fn cross_file_applications_share_a_selector() {
    let definitions = parse_document("$version: \"2.0\"\nnamespace example\n@trait(selector: \"structure > member[trait|required]\") structure a {}\n@trait(selector: \"structure > member[trait|required]\") structure b {}\nstructure S { x: String y: String }").unwrap();
    let applications = parse_document("$version: \"2.0\"\nnamespace example\napply S$x { @a @b }\napply S$x @required\napply S$y { @a @b }").unwrap();
    let report =
        assemble_with_diagnostics(&[("applied", &applications), ("defined", &definitions)]);
    assert_eq!(report.diagnostics.len(), 2);
    assert!(report.diagnostics.iter().all(|error| error.primary.source == "applied" &&
        matches!(&error.kind, DiagnosticKind::InvalidTraitTarget {target, ..} if target == "example#S$y")));
}

#[test_case("member:test(> string)", "", false; "missing target could be a string")]
#[test_case("member:test(> enum [trait|enum])", "", false; "generic member enum probe supplies synthetic trait")]
#[test_case("member:test(> intEnum [trait|enum])", "", true; "integer enum probe has no synthetic trait")]
#[test_case("member:test(> :not([trait|error]))", "", true; "generic member cannot assume optional error absence")]
#[test_case("member:not(>)", "", true; "declared member has an edge")]
#[test_case("member:not(> dataType)", "", true; "declared member target is data")]
#[test_case("member:not(> string)", "", false; "declared member target might not be string")]
#[test_case("member:test(> string)", "@length(min: 2) ", false; "dependent prelude length selector is also deferred")]
#[test_case("member[id|member=y]", "", true; "member name mismatch is independent")]
#[test_case("member:test(> string)[id|member=y]", "", true; "missing target cannot change the member name")]
#[test_case("member:test(> operation)", "", true; "member target cannot be an operation")]
fn unresolved_member_preserves_independent_errors(
    selector: &str,
    annotations: &str,
    rejected: bool,
) {
    check_unresolved_member(
        selector,
        &format!("structure S {{ {annotations}@mark x: Missing }}"),
        DiagnosticKind::UnknownTarget,
        rejected,
    );
}

const IDENTIFIER_MEMBER: &str = "resource -[identifier]-> string < member";
const BOUND_MISSING: &str = "resource R {identifiers: {x: Missing}}\nstructure S for R {@mark $x}";
// A rejected local override drops its annotations. Apply to the inherited member.
const MIXED_MISSING: &str = "resource R {identifiers: {x: Missing}}\n@mixin structure Base {x: Integer}\nstructure S for R with [Base] {$x}\napply S$x @mark";

#[test_case(IDENTIFIER_MEMBER, BOUND_MISSING, false; "identifier and elision share a reverse edge")]
#[test_case("member:test(> integer)", BOUND_MISSING, true; "missing identifier retains string restriction")]
#[test_case("member:test(> [id=example#Missing])", BOUND_MISSING, false; "elision retains provider id")]
#[test_case("member:test(> [id=example#Other])", BOUND_MISSING, true; "elision cannot match another id")]
#[test_case(IDENTIFIER_MEMBER, "resource R {identifiers: {x: Missing}}\n@mixin structure Base for R {$x}\nstructure S with [Base] {@mark $x}", false; "mixin transmits unresolved resource identifier")]
#[test_case("member:test(> integer)", "resource R {identifiers: {x: Missing}}\n@mixin structure Base for R {$x}\nstructure S with [Base] {}\napply S$x @mark", true; "inherited identifier excludes integer")]
#[test_case(IDENTIFIER_MEMBER, MIXED_MISSING, true; "missing resource cannot replace resolved mixin edge")]
#[test_case("member:test(> integer)", MIXED_MISSING, false; "resolved mixin keeps its integer target")]
fn missing_identifier_elision(selector: &str, body: &str, rejected: bool) {
    check_unresolved_member(selector, body, DiagnosticKind::UnknownTarget, rejected);
}

#[test_case(IDENTIFIER_MEMBER, false; "explicit member shares missing identifier")]
#[test_case("member:test(> integer)", true; "explicit member respects identifier restriction")]
fn explicit_missing_identifier(selector: &str, rejected: bool) {
    let text = marked_selector_source(selector, &BOUND_MISSING.replace("$x", "x: Missing"));
    let doc = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &doc)]);
    let [member, resource, rest @ ..] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        member.kind,
        DiagnosticKind::UnknownTarget("example#Missing".into())
    );
    assert_eq!(resource.kind, member.kind);
    assert_ne!(resource.primary, member.primary);
    check_member_selector(&text, rest, rejected);
}

#[test_case("resource -[property]-> dataType < member", false; "property shares unresolved endpoint")]
#[test_case("member:test(> integer)", false; "property is not restricted to strings")]
#[test_case("member:test(> [id=example#Other])", true; "property retains its own identity")]
fn missing_property_elision(selector: &str, rejected: bool) {
    let text = marked_selector_source(
        selector,
        "resource R {properties: {x: Missing}}\nstructure S for R {@mark $x}",
    );
    let doc = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &doc)]);
    let [unknown, unused, rest @ ..] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        unknown.kind,
        DiagnosticKind::UnknownTarget("example#Missing".into())
    );
    assert_eq!(
        unused.kind,
        DiagnosticKind::InvalidResourceField("x".into())
    );
    assert_eq!(unknown.primary, unused.primary);
    check_member_selector(&text, rest, rejected);
}

#[test_case("identifiers: {x: Missing} properties: {x: Other}", "example#Missing"; "distinct unresolved fields cannot choose identifier")]
#[test_case("identifiers: {x: Missing} properties: {x: Other}", "example#Other"; "distinct unresolved fields cannot choose property")]
#[test_case("identifiers: {x: Integer}", "smithy.api#Integer"; "invalid prelude identifier supplies no identity")]
#[test_case("identifiers: {x: data#Secret}", "data#Secret"; "private identifier supplies no identity")]
#[test_case("identifiers: {x: data#Number}", "data#Number"; "invalid declared identifier supplies no identity")]
fn rejected_elision_has_no_provider_id(fields: &str, id: &str) {
    let text = marked_selector_source(
        &format!("member:test(> [id={id}])"),
        &format!("resource R {{{fields}}}\nstructure S for R {{@mark $x}}"),
    );
    let doc = parse_document(&text).unwrap();
    let data =
        parse_document("$version: \"2.0\"\nnamespace data\n@private string Secret\ninteger Number")
            .unwrap();
    let report = assemble_with_diagnostics(&[("test", &doc), ("data", &data)]);
    let (selector, providers) = report.diagnostics.split_last().unwrap();
    assert!(!providers.is_empty(), "{report:?}");
    check_member_selector(&text, std::slice::from_ref(selector), true);
}

#[test_case("Missing", "Other", false; "candidate cannot replace unresolved canonical identifier")]
#[test_case("Other", "Missing", true; "candidate cannot supply unresolved canonical identifier")]
#[test_case("Integer", "Missing", true; "candidate cannot name a rejected canonical identifier")]
fn elided_provider_isolation(first: &str, other: &str, rejected: bool) {
    let text = marked_selector_source(
        "member:test(> [id=example#Missing])",
        &format!("resource R {{identifiers: {{x: {first}}}}}\nstructure S for R {{@mark $x}}"),
    );
    let doc = parse_document(&text).unwrap();
    let candidate = parse_document(&format!("$version: \"2.0\"\nnamespace example\nresource T {{identifiers: {{x: {other}}}}}\nstructure S for T {{$x}}")).unwrap();
    let report = assemble_with_diagnostics(&[("test", &doc), ("candidate", &candidate)]);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|d| matches!(d.kind, DiagnosticKind::UnknownTarget(_)))
            .count(),
        if first == "Integer" { 1 } else { 2 },
        "{report:?}"
    );
    let selectors: Vec<_> = report
        .diagnostics
        .into_iter()
        .filter(|d| matches!(d.kind, DiagnosticKind::InvalidTraitTarget { .. }))
        .collect();
    check_member_selector(&text, &selectors, rejected);
}

#[test_case("structure S with [Base] { @mark $x }", "Missing", false; "elided member retains missing supplier id")]
#[test_case("structure S with [Base] {}\napply S$x @mark", "Missing", false; "apply retains missing supplier id")]
#[test_case("@mixin structure Mid with [Base] { $x }\nstructure S with [Mid] { @mark $x }", "Missing", false; "transitive elision retains missing supplier id")]
#[test_case("structure S with [Base] { @mark $x }", "Other", true; "missing supplier cannot match another id")]
fn inherited_missing_target(body: &str, name: &str, rejected: bool) {
    check_unresolved_member(
        &format!("member:test(> [id=example#{name}])"),
        &format!("@mixin structure Base {{ x: Missing }}\n{body}"),
        DiagnosticKind::UnknownTarget,
        rejected,
    );
}

#[test_case("member:not(>)", true; "rejected spelling still declares a target")]
#[test_case("member:test(> [id=example#Missing])", true; "rejected spelling does not supply an id")]
#[test_case("member:not(> operation)", false; "rejected spelling does not supply an operation")]
fn rejected_member_target(selector: &str, rejected: bool) {
    check_unresolved_member(
        selector,
        "operation Missing {}\nstructure S { @mark x: Missing }",
        DiagnosticKind::InvalidMemberTarget,
        rejected,
    );
}

fn check_unresolved_member(
    selector: &str,
    body: &str,
    expected: fn(String) -> DiagnosticKind,
    rejected: bool,
) {
    let text = marked_selector_source(selector, body);
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let (missing, rest) = report.diagnostics.split_first().unwrap();
    assert_eq!(
        missing.kind,
        expected("example#Missing".into()),
        "{report:?}"
    );
    assert_eq!(&text[missing.primary.span.clone()], "Missing");
    check_member_selector(&text, rest, rejected);
}

fn check_member_selector(
    text: &str,
    rest: &[rusty_smithy_interpreter::Diagnostic],
    rejected: bool,
) {
    if rejected {
        let [error] = rest else { panic!("{rest:?}") };
        assert!(
            matches!(&error.kind, DiagnosticKind::InvalidTraitTarget { target, trait_id, .. }
                if target == "example#S$x" && trait_id == "example#mark"),
            "{rest:?}"
        );
        assert_eq!(&text[error.primary.span.clone()], "@mark");
    } else {
        assert!(rest.is_empty(), "{rest:?}");
    }
}

#[test_case("service[service|version='1'] -[resource]-> resource -[read]-> operation"; "service and lifecycle")]
#[test_case("operation :not(-[input,output]->)"; "omitted io excludes unit")]
#[test_case("operation :not(> [trait|trait])"; "unlabeled traversal excludes traits")]
fn service_graph_selects_operation(selector: &str) {
    let text = format!(
        "$version: \"2.0\"\nnamespace example\n@trait(selector: \"{selector}\") structure mark {{}}\nservice Api {{ version: \"1\" resources: [R] }}\nresource R {{ read: Get }}\n@readonly @mark operation Get {{}}"
    );
    let document = parse_document(&text).unwrap();
    assert!(
        assemble(&[("test", &document)])
            .unwrap()
            .traits
            .contains_key("example#Get")
    );
}

#[test_case("service :topdown([id|name=Api]) operation", "Get", true; "ordinary operation inherits qualification")]
#[test_case("service :topdown(*) operation", "Read", false; "lifecycle operation excluded from topdown")]
#[test_case("service :topdown(*) operation", "Query", false; "collection operation excluded from topdown")]
#[test_case("resource -[collectionOperation]-> operation", "Query", true; "direct collection operation edge")]
#[test_case("resource -[operation]-> operation", "Query", false; "collection edge is not ordinary operation edge")]
#[test_case("resource -[future]->", "Get", false; "unknown relationship emits nothing")]
#[test_case("resource -[future,read]->", "Read", true; "unknown label does not suppress known label")]
#[test_case("operation <-[future,read]-", "R", true; "reverse unknown and known labels")]
#[test_case("resource -[bound]->", "Api", true; "deprecated resource owner")]
#[test_case("service:in(-[resource]-> -[bound]->)", "Api", true; "membership follows resource back to owner")]
#[test_case("operation:in(<-[operation]- -[instanceOperation]->)", "Get", true; "membership follows synthesized instance binding")]
#[test_case("resource:in(-[operation]-> <-[instanceOperation]-)", "R", false; "membership cannot synthesize reverse instance bindings")]
#[test_case("resource <-[bound]-", "Api", true; "deprecated bound ignores direction")]
#[test_case("operation -[bound]->", "R", false; "operations do not emit bound")]
#[test_case("resource -[instanceOperation]->", "Read", true; "instance lifecycle binding")]
#[test_case("resource -[instanceOperation]->", "Get", true; "ordinary instance binding")]
#[test_case("resource -[instanceOperation]->", "Query", false; "collection is not an instance binding")]
#[test_case("operation <-[instanceOperation]-", "R", false; "instance binding starts at resource only")]
#[test_case("resource -[bound,instanceOperation,collectionOperation]->", "Query", true; "synthetic and regular labels coexist")]
#[test_case("resource >", "Api", false; "unlabeled edge excludes synthetic bound")]
fn service_containment_selector(selector: &str, marked: &str, accepted: bool) {
    let body = format!(
        "service Api {{ resources: [R] }}\nresource R {{ identifiers: {{ id: String }} operations: [Get] read: Read collectionOperations: [Query] }}\n\
         operation Get {{ input := {{ @required id: String }} }}\n\
         @readonly operation Read {{ input := {{ @required id: String }} }}\n\
         operation Query {{ input := {{}} }}\napply {marked} @mark",
    );
    let target = format!("example#{marked}");
    check_marked_selector(selector, &body, (!accepted).then_some(target.as_str()));
}

const NULL_DOCUMENT_TRAIT: &str = "@trait document info\n@info(null) @mark string S";
const SELF_CYCLE: &str = "@mark structure A { a: A }\nstructure B { a: A }";
const FUNCTION_NAMED_KEYS: &str = "@trait document info\n@info({\"(length)\": \"yes\", \"(keys)\": \"key\", \"(values)\": \"value\"}) @mark string S";
const MIXED_UNION: &str = ":is(:root(string[id|name^=S]), string[trait|sensitive])";
const RECURSIVE_MIXED_UNION: &str =
    ":recursive(:is(:root(string[id|name^=S]), string[trait|sensitive]))";

#[test_case(&format!("string:in({MIXED_UNION})"), "@mark string S", None; "membership matches cached arm")]
#[test_case(&format!("string:in({MIXED_UNION})"), "@sensitive @mark string X", None; "membership matches local arm")]
#[test_case(&format!("string:in({MIXED_UNION})"), "string S\n@mark string X", Some("example#X"); "a nonempty union can miss membership")]
#[test_case(&format!("string:test({MIXED_UNION})"), "string S\n@mark string X", None; "existence matches a different shape")]
#[test_case("string:not(:each(:root(blob[id|name=Missing]), integer))", MARKED_STRING, None; "negated existence when both arms miss")]
#[test_case(&format!("string:in(blob {MIXED_UNION})"), MARKED_STRING, Some("example#S"); "an empty prefix never reaches the union")]
#[test_case(&format!("string:in({MIXED_UNION} [trait|sensitive])"), "@mark string S", Some("example#S"); "a later step filters the union result")]
#[test_case(&format!("string:in({RECURSIVE_MIXED_UNION})"), "@sensitive @mark string X", None; "recursive membership matches local arm")]
#[test_case(&format!("string:in({RECURSIVE_MIXED_UNION})"), "string S\n@mark string X", Some("example#X"); "recursive result can miss membership")]
#[test_case(&format!("string:in(blob {RECURSIVE_MIXED_UNION})"), MARKED_STRING, Some("example#S"); "empty prefix never reaches recursion")]
#[test_case(&format!("string:test({RECURSIVE_MIXED_UNION})"), "string S\n@mark string X", None; "recursive existence can match a different shape")]
#[test_case("string:in(:recursive(:is(:root([id|name=Start]), >)))", "@mark string X\nstructure Start { next: Middle }\nstructure Middle { next: X }", None; "fixed seed expands through the varying arm")]
#[test_case("string:in(:recursive(:each(:is(:root([id|name=Start]), >)) [id|namespace=example]))", "@mark string X\nstructure Start { next: Middle }\nstructure Middle { next: X }", None; "fixed closure composes with wrappers and a suffix")]
#[test_case("string:in(:recursive(:recursive(:each(:root([id|name=Start]), >))))", "@mark string X\nstructure Start { next: X }", None; "nested recursion shares fixed output")]
#[test_case(&format!("string:in(string {MIXED_UNION} string)"), "@mark string S", None; "nonempty prefix reaches the cached arm")]
#[test_case(&format!("string:in(string {MIXED_UNION} string)"), "@mark @sensitive string X", None; "nonempty prefix reaches the local arm")]
#[test_case(&format!("string:in(blob {MIXED_UNION} string)"), "@mark string S", Some("example#S"); "empty prefix gates the cached arm with a suffix")]
#[test_case(&format!("string:in(:each(string {MIXED_UNION}, blob) [trait|sensitive])"), "@sensitive @mark string X", None; "nested local arm passes the outer suffix")]
#[test_case(&format!("string:in(:each(blob {MIXED_UNION}, blob) string)"), "@mark string S", Some("example#S"); "empty prefix gates a nested rooted arm")]
#[test_case(&format!("string:in(:each(string {MIXED_UNION}, blob) string)"), "string S\n@mark string X", Some("example#X"); "nested cached arm must contain the original input")]
#[test_case(&format!("string:in(:each(string {MIXED_UNION}, blob) [trait|sensitive])"), "@mark string S", Some("example#S"); "outer suffix filters the nested cached arm")]
#[test_case(&format!(":each([id|name=Other] {MIXED_UNION}, blob) string"), "string Other\n@mark string S", None; "set consumer retains the nested rooted result")]
#[test_case("structure:in(> :is(:root([id|name=S]), member) *)", "@mark structure S { x: String }", None; "membership still tests the input before traversal")]
#[test_case("structure:in(> :is(:root([id|name=S]), member) *)", "@mark structure T { x: String }\nstructure S {}", Some("example#T"); "membership can miss after the prefix changes shapes")]
#[test_case("structure:in(> :is(:root(string), member) member :root([id|name=S]))", "@mark structure S { x: String }", None; "varying prefix gates a fixed suffix for the original input")]
#[test_case("structure:in(> :is(:root(string), member) member :root([id|name=S]))", "@mark structure S {}", Some("example#S"); "empty prefix cannot reach a fixed suffix")]
#[test_case("structure:in(> :is(:root(string), member) member :root([id|name=T]))", "@mark structure S { x: String }\nstructure T {}", Some("example#S"); "a nonempty fixed suffix can miss the original input")]
#[test_case("string:in(:recursive(:each(:root(blob[id|name=Missing]), :is(blob, string[trait|sensitive]) string :root([id|name=S]))))", "@sensitive @mark string S", None; "recursion reaches the gated suffix through the varying arm")]
#[test_case("string:in(:recursive(:each(:root(blob[id|name=Missing]), :is(blob, string[trait|sensitive]) string :root([id|name=S]))))", "@mark string S", Some("example#S"); "recursion cannot treat a gated suffix as an unconditional result")]
#[test_case("string:in(:is(:root(blob[id|name=Missing]), blob) :is(:root(string), string[trait|sensitive]) string)", MARKED_STRING, Some("example#S"); "empty mixed stage gates the second root")]
#[test_case("string:in(:recursive(:is(blob :is(:root(string), string[trait|sensitive]) string, blob)))", MARKED_STRING, Some("example#S"); "recursive frontier misses gate")]
#[test_case(&format!("string:in(:recursive(:is(string {MIXED_UNION} string, blob)))"), "string S\n@mark string X", Some("example#X"); "recursive gated root misses original input")]
#[test_case(&format!("[id|name=X] :recursive(:is(string {MIXED_UNION} string, blob))"), "@mark string S\n@sensitive @mark string X", None; "recursive set retains gated root and local output")]
#[test_case("string:in(:recursive(:is(string :root([id|name=A]), >)))", "@mark string X\nstructure A { x: X }", None; "gated seed reaches input through local edges")]
#[test_case("string:in(:recursive(:is(string :root([id|name=A]), structure :root([id|name=X]))))", "@mark string X\nstructure A {}", None; "fixed closure reaches another gated seed")]
fn mixed_union_predicate(selector: &str, body: &str, rejected: Option<&str>) {
    check_marked_selector(selector, body, rejected);
}

#[test_case("1e3", "1000.0"; "exponent spelling retained first")]
#[test_case("1000.0", "1e3"; "plain spelling retained first")]
fn merged_numbers_have_stable_selector_text(first: &str, second: &str) {
    let body = format!("@range(min: {first}) @mark bigDecimal S\napply S @range(min: {second})");
    let text = marked_selector_source("[trait|range|min = 1000.0]", &body);
    let document = parse_document(&text).unwrap();
    let model = assemble(&[("test", &document)]).unwrap();
    let json = to_json_ast(&model).unwrap();
    assert!(json.contains(&format!("\"min\":{first}")));
    assert_eq!(from_json_ast(&json).unwrap(), model);
}

#[test_case("[trait|range|min ^= '9.007199254740993125']", "9007199254740993.12500", None; "prefix uses exact digits")]
#[test_case("[trait|range|min $= '.125']", "1234.12500", None; "suffix omits redundant zeroes")]
#[test_case("[trait|range|min *= 'e+401' i]", "10.00e400", None; "scientific text is normalized")]
#[test_case("[trait|range|min = '1E+3']", "1e3", Some("example#S"); "string comparison keeps operand spelling")]
#[test_case("[trait|range|min = 0.0]", "-0e10", None; "decimal negative zero is stable")]
#[test_case("[trait|range|min = 0]", "-0", None; "integer negative zero is stable")]
#[test_case("[trait|range|min = -1E-1000000000000000000000000000000000000000]", "-0.10e-999999999999999999999999999999999999999", None; "unbounded negative exponent borrows")]
#[test_case("[trait|range|min = 1E+1000000000000000000000000000000000000000]", "10e999999999999999999999999999999999999999", None; "unbounded positive exponent carries")]
#[test_case("[trait|range|min > 9007199254740993.125000000000000000001]", "9007199254740993.125000000000000000002", None; "ordering does not round")]
fn number_node_comparisons(selector: &str, number: &str, rejected: Option<&str>) {
    check_marked_selector(
        selector,
        &format!("@range(min: {number}) @mark bigDecimal S"),
        rejected,
    );
}

#[test_case("enum > member :not(>)", "enum E { @mark X }", None; "enum member has no outgoing target")]
#[test_case("[trait|enum]", "@mark enum E { X }", None; "enum exposes synthetic trait")]
#[test_case("enum [trait|enum = ''][trait|enum|(values) = '']", "@mark enum E { X }", None; "resolved enum list and entry compare as empty text")]
#[test_case("enum [trait|enum != '']", "@mark enum E { X }", Some("example#E"); "resolved enum list fails unequal empty text")]
#[test_case("enum [trait|enum|(values) != '']", "@mark enum E { X }", Some("example#E"); "resolved enum entry fails unequal empty text")]
#[test_case("[trait|enum|(values)|name=X][trait|enum|(values)|value=X][trait|enum|(values)|(length)=2]", "@mark enum E { X }", None; "implicit enum entry has two required fields")]
#[test_case("[trait|enum|(values)|name=LONG][trait|enum|(values)|value=wire][trait|enum|(values)|(length)>2]", "@mark enum E { @deprecated LONG = \"wire\"\n}", None; "explicit enum entry has distinct wire and optional field")]
#[test_case("[trait|smithy.api#enum|(values)|value=x]", "@mark enum E { X = \"x\"\n}", None; "qualified enum projects explicit value")]
#[test_case(ENUM_A, "@mixin enum Missing { A = \"Z\"\n}\n@mixin enum Known { A }\n@mark enum S with [Missing, Known] {}", None; "resolved inferred enum overrides explicit value")]
#[test_case(ENUM_A, "@mixin enum Missing { A = \"Z\"\n}\n@mixin enum Known { A }\n@mark enum S with [Known, Missing] {}", Some("example#S"); "resolved explicit enum overrides inferred value")]
#[test_case(NO_INPUT_REQUIRED, "@mixin structure Base { @required x: String }\nstructure Input with [Base] {}\n@mark operation S { input: Input }", None; "required on inherited member does not apply to input")]
#[test_case("[trait|(length)=1]", "@mark enum E { X }", Some("example#E"); "synthetic trait contributes to count")]
#[test_case("[trait|(keys)=smithy.synthetic#enum][trait|(length)=2]", "@mark enum E { X }", None; "synthetic key counted once")]
#[test_case("[trait|enum]", "@mark intEnum E { X = 1\n}", Some("example#E"); "integer enum has no synthetic trait")]
#[test_case("enum:not([trait|enum|(length)>1])[trait|smithy.api#enum|(length)=1]", "@mark enum E { Y }", None; "complete enum has exact array length")]
#[test_case("enum:test(-[mixin]-> [trait|enum][trait|mixin][trait|(length)=2])", "@mixin enum Base { X }\n@mark enum E with [Base] { Y }", None; "complete enum mixin exposes both keys")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member='\u{212A}' i])", "@mixin enum Missing { K }\n@mark enum S with [Missing] { Y }", Some("example#S"); "folded Kelvin name matches a resolved K")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$\u{212A}' i])", "@mixin enum Missing { K }\n@mark enum S with [Missing] { Y }", Some("example#S"); "folded Kelvin ID matches a resolved K")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member='\u{212A}'])", "@mixin enum Missing { K }\n@mark enum S with [Missing] { Y }", None; "sensitive Kelvin name does not match a resolved K")]
#[test_case("enum:test([trait|enum|(values)|documentation=old])", "@mixin enum First { @documentation(\"old\") Y }\n@mixin enum Later { @documentation(\"new\") Y }\n@mark enum E with [First, Later] {}", Some("example#E"); "resolved later parent replaces synthetic documentation")]
#[test_case("[trait|enum|(values)|value=legacy][trait|smithy.api#enum|(values)|value=legacy]:not([trait|(keys)=smithy.synthetic#enum])", "@enum([{value: \"legacy\"}]) @mark string E", None; "ordinary enum alias falls back to legacy trait")]
#[test_case("[id|name|(length)|(length)=1]", "@mark string S", None; "repeated name length")]
#[test_case("[id|name|(length)|(length)=1]", "@mark string LongShapeName", Some("example#LongShapeName"); "two digit name length")]
#[test_case("[service|version|(length)|(length)=1]", "@mark service S { version: \"v1\" }", None; "repeated version length")]
#[test_case("enum > member :test(> [id=smithy.api#Unit])", "enum E { @mark X }", Some("example#E$X"); "enum unit edge absent and application checked")]
#[test_case("intEnum > member :not(>)", "intEnum E { @mark X = 1\n}", None; "intEnum member has no outgoing target")]
#[test_case("[id=smithy.api#Unit] < member", "intEnum E { @mark X = 1\n}", Some("example#E$X"); "intEnum unit reverse edge absent")]
#[test_case("union > member :test(> [id=smithy.api#Unit])", "union U { @mark x: Unit }", None; "ordinary unit edge retained")]
#[test_case("[trait|range|min > 1]", "@mark @range(min: 1e401) bigDecimal N", None; "large number attribute")]
#[test_case("[trait|range|min > 1e400]", "@mark @range(min: 1e401) bigDecimal N", None; "large number literal")]
#[test_case("[trait|range|min < ' 2 ']", "@mark @range(min: 1) bigDecimal N", Some("example#N"); "space padded comparison operand")]
#[test_case("[id|name = _1]", "@mark string _1", None; "underscore followed by digit")]
#[test_case("[id = example#__9_]", "@mark string __9_", None; "qualified underscore digit identifier")]
#[test_case("[service|id|name|(length) = 3]", "@mark service Api {}", None; "service name length")]
#[test_case("[service|id|namespace|(length) = 7]", "@mark service Api {}", None; "service namespace length")]
#[test_case("[service|version = '']", "@mark service Api {}", None; "omitted service version is empty")]
#[test_case("[service|version ?= false]", "@mark string S", None; "nonservice has no version")]
#[test_case("[service|version|missing ?= false]", "@mark service S { version: \"v1\" }", None; "missing version property is absent")]
#[test_case("[id|name|missing ?= false]", MARKED_STRING, None; "missing name property is absent")]
#[test_case("[id|(length)|missing ?= false]", MARKED_STRING, None; "missing length property is absent")]
#[test_case("[service|id|namespace|(keys) ?= false]", "@mark service S {}", None; "namespace has no keys")]
#[test_case("[service|version|missing]", "@mark service S {}", Some("example#S"); "missing version property does not exist")]
#[test_case(FRONTIER_TEST, "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "recursive frontier client witness")]
#[test_case(FRONTIER_TEST, "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "recursive frontier server witness")]
#[test_case(FRONTIER_IN, "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "recursive frontier client membership")]
#[test_case(FRONTIER_IN, "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "recursive frontier server membership")]
#[test_case("[trait|example#info|x ?= false]", "@trait structure info { x: Document }\n@info(x: null) @mark string S", None; "null field is absent")]
#[test_case("[trait|example#info|x = '']", "@trait structure info { x: Document }\n@info(x: null) @mark string S", Some("example#S"); "null field is not empty text")]
#[test_case("[trait|example#info|x|(values)]", "@trait structure info { x: Document }\n@info(x: [null]) @mark string S", None; "null element keeps projection present")]
#[test_case("[trait|example#info|x|(values) = '']", "@trait structure info { x: Document }\n@info(x: [null]) @mark string S", Some("example#S"); "null element is not empty text")]
#[test_case("[trait|example#info|x|(values) = 'yes']", "@trait structure info { x: Document }\n@info(x: [null, \"yes\"]) @mark string S", None; "nonnull projected value still matches")]
#[test_case("[trait|'length']", MARKED_STRING, None; "quoted relative trait id")]
#[test_case("[trait|'example#info$foo' ?= false]", MARKED_STRING, None; "quoted member shape id")]
#[test_case("[id|name|( length )=1]", MARKED_STRING, None; "space around attribute function name")]
#[test_case("string : test(*)", MARKED_STRING, None; "space after selector function prefix")]
#[test_case("string :\t test( : each( *) )", MARKED_STRING, None; "whitespace in nested selector functions")]
#[test_case("[trait|example#info|'( length )'=yes]", "@trait document info\n@info({\"( length )\": \"yes\"}) @mark string S", None; "quoted key keeps internal spaces")]
#[test_case("structure:test(> member >)", "@mark structure S {}", Some("example#S"); "missing member edge was never declared")]
#[test_case("member:not(>)", "structure S { @mark x: String }", Some("example#S$x"); "resolved member has an edge")]
#[test_case("member:not(>)", "enum S { @mark X }", None; "enum member has no edge")]
#[test_case("resource:not(-[put]-> operation)", "@mark resource S { put: Put }\n@idempotent operation Put {}", Some("example#S"); "resolved put is operation")]
#[test_case(RECURSIVE_WITNESS, "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "resolved recursive client witness")]
#[test_case(RECURSIVE_WITNESS, "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "resolved recursive server witness")]
#[test_case("operation:test(-[error]-> [trait|error=client, server])", "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "resolved client matches alternatives")]
#[test_case("operation:test(-[error]-> [trait|error=client, server])", "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "resolved server matches alternatives")]
#[test_case("resource:test(-[property]-> dataType)", "@mark resource S {}", Some("example#S"); "missing property edge was never declared")]
#[test_case("service:test(-[operation]-> operation)", "@mark service S {}", Some("example#S"); "service has no operation or failed mixin")]
#[test_case("service:test(-[operation]-> operation)", "@mixin service Base { operations: [Go] }\noperation Go {}\n@mark service S with [Base] {}", None; "valid service mixin supplies operation")]
#[test_case("operation:test(-[input]-> [id|name=Request]):test(-[output]-> [id|name=Response]):test(-[error]-> [id|name=Failure])", "service Api { operations: [Go] rename: {\"example#Failure\": \"Problem\"} }\n@mark operation Go { input: Request output: Response errors: [Failure] }\nstructure Request {}\nstructure Response {}\n@error(\"client\") structure Failure {}", None; "selector and service closure traverse effective operation edges")]
#[test_case("operation:not(-[input,output]->)", "@mark operation Go { input: Unit output: Unit }", None; "explicit Unit also omits IO edges")]
#[test_case("resource:not(-[put]->)", "@mark resource S { put: Put }\n@idempotent operation Put {}", Some("example#S"); "resolved put defeats negation")]
#[test_case("operation:test(-[error]-> [trait|error|(length)=6] [trait|(values)|(length)=6])", "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "client error lengths")]
#[test_case("operation:test(-[error]-> [trait|error|(length)=6] [trait|(values)|(length)=6])", "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "server error lengths")]
#[test_case("map:test(> [id|member=key] > string)", "@mark map S { key: Key, value: String }\nenum Key { K }", None; "resolved string enum map key matches string")]
#[test_case("map:test(> [id|member=key] > enum [trait|enum|(values)|value != ''])", "@mark map S { key: Key, value: String }\nenum Key { K }", None; "resolved enum map key has nonempty wire value")]
#[test_case("map:test(> [id|member=key] > enum [trait|enum|(values)|value ^= ''][trait|enum|(values)|value $= ''][trait|enum|(values)|value *= ''])", "@mark map S { key: Key, value: String }\nenum Key { K }", None; "resolved enum map key matches empty fragments")]
#[test_case("map:test(> [id|member=key] > enum [trait|enum|(values)|name|x ?= false])", "@mark map S { key: Key, value: String }\nenum Key { K }", None; "resolved enum map key name has no child field")]
#[test_case(TOPDOWN_EXCLUSION, "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", Some("example#S"); "resolved client fails topdown inclusion")]
#[test_case(TOPDOWN_EXCLUSION, "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", Some("example#S"); "resolved server triggers topdown exclusion")]
#[test_case(INHERITED_EXCLUSION, "@mark service S { version: \"v1\", operations: [O], errors: [E] }\noperation O {}\n@error(\"client\") structure E {}", Some("example#S"); "resolved inherited client triggers exclusion")]
#[test_case(INHERITED_EXCLUSION, "@mark service S { version: \"v1\", operations: [O], errors: [E] }\noperation O {}\n@error(\"server\") structure E {}", None; "resolved inherited server admits alternative")]
#[test_case("map:test(> [id|member=key] > :not(string))", "@mark map S { key: Key, value: String }\nstring Key", Some("example#S"); "resolved map key rejects negated string")]
#[test_case("operation:test(-[error]-> structure)", "@mixin operation Base { errors: [Failure] }\n@error(\"client\") structure Failure {}\n@mark operation S with [Base] {}", None; "valid operation mixin supplies an error edge")]
#[test_case("operation:test(-[error]-> [trait|error])", "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "resolved error has required trait")]
#[test_case("operation:test(-[error]-> [trait|error|(length)|(length)=1])", "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "resolved error length has one digit")]
#[test_case("operation:test(-[error]-> [trait|error|(length)|(length)=6])", "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", Some("example#S"); "length of length differs from original length")]
#[test_case("[trait|documentation|(length)|(length)=2]", "@mark @documentation(\"0123456789\") string S", None; "two digit documentation length")]
#[test_case("[trait|documentation|(length)|(length)=2]", "@mark @documentation(\"😀😀😀😀😀\") string S", None; "five supplementary characters have two digit UTF16 length")]
#[test_case("[trait|documentation|(length)=5]", "@mark @documentation(\"😀😀😀😀😀\") string S", Some("example#S"); "selector length does not count Unicode scalars")]
#[test_case("member:in(:recursive(>))", "structure S { @mark next: S }", None; "recursive membership expands a nonmatching frontier")]
#[test_case("member:in(> <-[trait]-)", "structure S { @mark next: String }", Some("example#S$next"); "reverse membership respects relationship labels")]
#[test_case("member:in(< -[member]->)", "structure S { @mark next: String }", None; "forward membership respects relationship labels")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server])[trait|error|foo ?= false])", "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "resolved server matches error union and lacks fields")]
#[test_case("operation:test(-[error]-> [trait|error=server])", "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", Some("example#S"); "resolved client cannot match server")]
#[test_case("operation:test(-[error]-> :not([trait|error]))", "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", Some("example#S"); "resolved error fails negated presence")]
#[test_case("structure:test(> member > dataType)", "@mixin structure Base { x: String }\n@mark structure S with [Base] {}", None; "valid aggregate mixin supplies a member target")]
#[test_case("[trait|'example#info']", NULL_DOCUMENT_TRAIT, None; "applied null document trait exists")]
#[test_case("[trait|example#info ?= false]", NULL_DOCUMENT_TRAIT, None; "null document value is absent")]
#[test_case("[trait|example#info = '']", NULL_DOCUMENT_TRAIT, Some("example#S"); "null document trait is not empty text")]
#[test_case("[trait|example#info|x ?= false]", NULL_DOCUMENT_TRAIT, None; "null document trait has no fields")]
#[test_case("[trait|example#info='']", "@trait string info\n@info(\"\") @mark string S", None; "Java empty selector literal")]
#[test_case(r"[trait|example#info='\\']", "@trait string info\n@info(\"\\\\\") @mark string S", None; "Java selector literal backslash")]
#[test_case(r"[trait|example#info='\n']", "@trait string info\n@info(\"\\n\") @mark string S", None; "Java selector literal decoded newline")]
#[test_case("[trait|example#info|'not an id' = present]", "@trait document info\n@info({\"not an id\": \"present\"}) @mark string S", None; "quoted node key is not a trait id")]
#[test_case("[trait|example#info|'(length)' = yes]", FUNCTION_NAMED_KEYS, None; "quoted length is an object key")]
#[test_case("[trait|example#info|'(length)' = 1]", "@trait document info\n@info({x: \"yes\"}) @mark string S", Some("example#S"); "quoted absent length is not the object size")]
#[test_case("[trait|example#info|'(keys)' = key]", FUNCTION_NAMED_KEYS, None; "quoted keys is an object key")]
#[test_case("[trait|example#info|'(values)' = value]", FUNCTION_NAMED_KEYS, None; "quoted values is an object key")]
#[test_case("[trait|example#info|(length) = 3][trait|example#info|(keys) = '(keys)'][trait|example#info|(values) = value]", FUNCTION_NAMED_KEYS, None; "unquoted length keys and values are functions")]
#[test_case("[trait|range|min > -2.5e-1i]", "@mark @range(min: -0.2) bigDecimal N", None; "number prefix leaves adjacent insensitive flag")]
#[test_case("integer:in(:root(string))", "@mark integer N\nstring S", Some("example#N"); "root existence differs from membership")]
#[test_case("integer:test(:root(string))", "@mark integer N\nstring S", None; "root existence ignores input membership")]
#[test_case("integer:not(blob :root(string))", "@mark integer N\nstring S", None; "empty prefix does not restart at root")]
#[test_case("integer:in(:root(number) integer)", "@mark integer N", None; "steps can filter cached root")]
#[test_case("integer:in(:root(number) blob :root(integer))", "@mark integer N", Some("example#N"); "empty suffix prevents a second root")]
#[test_case("integer:in(:root(number) integer :root(number) integer)", "@mark integer N", None; "nonempty suffix reaches a second root")]
#[test_case("integer:in(:recursive(:is(:root(number), :root(string)) integer))", "@mark integer N", None; "recursive union of fixed arms includes member")]
#[test_case("integer:in(:recursive(:is(:root(number), :root(string)) string))", "@mark integer N", Some("example#N"); "recursive union still filters by membership")]
#[test_case("integer:not(:recursive(:is(blob :root(number), :root(number) blob)))", "@mark integer N", None; "empty inputs cannot restart nested roots")]
#[test_case("[id=example#T] :recursive(:is(>)) string", MARKED_STRING, None; "input dependent recursion still takes multiple steps")]
#[test_case("[id=example#S] :recursive(:recursive(>))", "@mark structure S { next: S }", None; "nested cycle emits its start")]
#[test_case("[id=example#S] :recursive(:recursive(>))", "@mark structure S { next: String }", Some("example#S"); "nested closure excludes unreached start")]
#[test_case("string:in(:is(:root(blob), string))", MARKED_STRING, None; "mixed union still evaluates input dependent arm")]
#[test_case("[id=example#A] ~> [id=example#A]", SELF_CYCLE, Some("example#A"); "closure excludes its own start on a cycle")]
#[test_case("structure ~> [id=example#A]", SELF_CYCLE, None; "closure includes a start reached from another start")]
#[test_case("[id=example#S] ~> [id=example#mark]", MARKED_STRING, Some("example#S"); "closure skips trait edges")]
#[test_case(NESTED_SET, "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "nested set resolved client")]
#[test_case(&format!("{ERROR_ROOT} :is(< operation, operation)"), "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "error root resolved client")]
#[test_case(&format!("{ERROR_ROOT} :is(< operation, operation)"), "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "error root resolved server")]
#[test_case(NESTED_SET, "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "nested set resolved server")]
#[test_case(NESTED_MEMBERSHIP, "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "nested membership resolved client")]
#[test_case(NESTED_MEMBERSHIP, "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "nested membership resolved server")]
fn selector_review_boundaries(selector: &str, body: &str, rejected: Option<&str>) {
    check_marked_selector(selector, body, rejected);
}

fn marked_selector_source(selector: &str, body: &str) -> String {
    format!(
        "$version: \"2.0\"\nnamespace example\n@trait(selector: \"{selector}\") structure mark {{}}\n{body}"
    )
}

#[test]
fn inherited_enum_projection_stays_out_of_model() {
    let text = marked_selector_source(
        "[trait|enum|(values)|name=X][trait|enum|(values)|tags|(values)=internal]",
        "@mixin enum Base { @internal X }\n@mark enum E with [Base] {}",
    );
    let document = parse_document(&text).unwrap();
    let model = assemble(&[("test", &document)]).unwrap();
    assert_eq!(model.traits["example#E"].len(), 1);
    assert!(model.traits["example#E"].contains_key("example#mark"));
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
}

fn check_marked_selector(selector: &str, body: &str, rejected: Option<&str>) {
    let text = marked_selector_source(selector, body);
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    if let Some(expected) = rejected {
        let [error] = report.diagnostics.as_slice() else {
            panic!("{report:?}");
        };
        assert!(
            matches!(&error.kind, DiagnosticKind::InvalidTraitTarget { target, trait_id, .. }
                if target == expected && trait_id == "example#mark"),
            "{error:?}",
        );
        assert_eq!(&text[error.primary.span.clone()], "@mark");
    } else {
        assert!(report.diagnostics.is_empty(), "{report:?}");
        let model = report.model.unwrap();
        assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    }
}

#[test_case("string:in(:root(string))"; "terminal root")]
#[test_case("string:in(:root(string) string)"; "root with suffix")]
#[test_case("string:in(:is(:root(string)))"; "single root union")]
#[test_case("string:in(:recursive(:root(string)))"; "recursive root")]
#[test_case("string:in(:recursive(string :root(string)))"; "recursive root behind a filter")]
#[test_case("string:in(:each(:recursive(:is(:root(number), :root(string))) string))"; "nested recursive root union with suffix")]
#[test_case(&format!("string:in({MIXED_UNION})"); "mixed cached and local union")]
#[test_case(&format!("string:in({RECURSIVE_MIXED_UNION})"); "recursive mixed cached and local union")]
#[test_case("string:in(:recursive(:each(:recursive(:is(:root(string[id|name^=S]), string[trait|sensitive])) string)))"; "nested recursive mixed union")]
#[test_case("string:in(string :is(:root(string), string[trait|sensitive]) string)"; "mixed union after a prefix with a suffix")]
#[test_case("string:in(:is(string :is(:root(string), string[trait|sensitive]) string, blob) string)"; "nested prefixed union arm with a shared suffix")]
#[test_case("string:in(:each(string :recursive(:is(:root(string), string[trait|sensitive])), blob) string)"; "nested prefixed recursive arm with a shared suffix")]
#[test_case("string:in(string :recursive(:each(:root(string), string[trait|sensitive])) string)"; "mixed recursion after a prefix with a suffix")]
#[test_case("string:in(:is(:root(string), string[trait|sensitive]) string :root(string))"; "mixed prefix gates a fixed suffix")]
#[test_case("string:in(:is(:root(blob[id|name=Missing]), string) :is(:root(string), string[trait|sensitive]) string)"; "consecutive mixed stages reach the second root")]
#[test_case("string:in(:recursive(:is(string :is(:root(string), string[trait|sensitive]) string, blob)))"; "recursive frontier reaches gated root")]
fn cached_root_membership_across_many_applications(selector: &str) {
    let mut body = String::new();
    for index in 0..2048 {
        writeln!(body, "@mark string S{index}").unwrap();
    }
    check_marked_selector(selector, &body, None);
}

#[test_case(512, ":is(:is(:root(string), blob), integer)"; "error root unrelated 512")]
#[test_case(2048, ":is(:is(:root(string), blob), integer)"; "error root unrelated 2048")]
#[test_case(2048, &format!("{ERROR_ROOT} :is(< operation, operation) :root(string)"); "error root shared continuation")]
#[test_case(512, ":is(:root(operation -[error]-> [trait|error=client] :root(string)), :root(operation -[error]-> [trait|error=server] :root(string)))"; "replayed roots retain conditional membership")]
#[test_case(512, ":root(:is(string, :root(blob)) :recursive(:is(string, operation -[error]-> [trait|error=client])) string)"; "cached rooted union retains first emissions")]
fn membership_with_missing_error(count: usize, selector: &str) {
    let mut body = String::from("operation O { errors: [Missing] }\n");
    for index in 0..count {
        writeln!(body, "@mark string S{index}").unwrap();
    }
    check_unknown_targets(&format!("string:in({selector})"), &body, 1);
}

#[test_case(1024, ":is([trait|error=client] :root(operation), [trait|error=server] :root(operation))"; "equivalent roots 1024")]
#[test_case(1024, ":is([trait|error=client] :root(operation), [trait|error=server] :root(serviceType))"; "overlapping roots 1024")]
#[test_case(2048, ":is([trait|error=client] :root(operation:not([id|name=S0])), [trait|error=client] :root(operation:not([id|name=S1])), [trait|error=client] :root(operation:not([id|name=S2])), [trait|error=server] :root(operation:not([id|name=S3])), [trait|error=server] :root(operation:not([id|name=S4])), [trait|error=server] :root(operation:not([id|name=S5])))"; "nine overlapping root pairs share one intersection")]
#[test_case(256, ":is(:root(operation), blob)"; "union 256")]
#[test_case(512, ":is(:root(operation), blob)"; "union 512")]
#[test_case(512, ":is(:root(operation), structure)"; "mixed root 512")]
#[test_case(512, ":is(:root(operation), structure) operation"; "mixed root suffix 512")]
#[test_case(256, ":root(operation)"; "direct 256")]
#[test_case(512, ":root(operation)"; "direct 512")]
#[test_case(512, ":recursive(:is(-[trait]->, <-[trait]-)) < operation"; "recursive trait hub 512")]
#[test_case(1024, ":recursive(:is([trait|error] -[trait]->, <-[trait]-)) < operation"; "filtered recursive trait hub 1024")]
fn distinct_missing_errors_share_root(count: usize, suffix: &str) {
    check_distinct_errors(count, &format!("operation -[error]-> {suffix}"));
}

#[test_case(":root(operation)"; "direct root")]
#[test_case(":test(:root(operation))"; "nested root")]
#[test_case(":test(:recursive(:root(operation)))"; "nested recursive root")]
#[test_case(":test(:recursive(:root(operation)) [id|name=S0])"; "nested recursive root continuation")]
#[test_case(":test(:root(operation) [id|name=S0])"; "nested root continuation")]
#[test_case(":root(operation -[error]-> :recursive(:is(-[trait]->, <-[trait]-)) < operation)"; "root shares recursive trait hub")]
fn missing_error_predicates_share_root(predicate: &str) {
    check_distinct_errors(1024, &format!("operation:test(-[error]-> {predicate})"));
}

#[test_case(256, ""; "projected roots 256")]
#[test_case(1024, ""; "projected roots 1024")]
#[test_case(256, "operation "; "gated projections 256")]
#[test_case(512, "operation "; "gated projections 512")]
#[test_case(1024, "operation "; "gated projections 1024")]
#[test_case(1024, "operation [id|namespace=example] "; "multiple projection gates")]
#[test_case(256, ":is(operation, service) "; "union projections 256")]
#[test_case(512, ":is(operation, service) "; "union projections 512")]
#[test_case(1024, ":is(operation, service) "; "union projections 1024")]
#[test_case(1024, ":each(:is(operation, service) [id|namespace=example], blob) "; "nested union projections")]
fn shared_projected_witnesses(count: usize, gate: &str) {
    check_distinct_errors(
        count,
        &format!(
            "operation:test({gate}:test(:root(operation -[error]-> [trait|error=client])), :test(:root(operation -[error]-> [trait|error=server])))"
        ),
    );
}

#[test_case(2, "", ""; "independent endpoints admit opposite exclusions")]
#[test_case(128, "", ""; "many independent exclusions avoid assignment enumeration")]
#[test_case(2, ":test(operation :in(", ")) [id|name=S]"; "independent wrapped endpoints admit opposite exclusions")]
#[test_case(128, ":test(operation :in(", ")) [id|name=S]"; "many wrapped exclusions avoid assignment enumeration")]
#[test_case(128, ":test(operation ", ", service)"; "many gated alternatives avoid assignment enumeration")]
#[test_case(128, ":not(:not(", "))"; "many nested exclusions avoid assignment enumeration")]
fn independent_error_exclusions(count: usize, prefix: &str, suffix: &str) {
    let mut selector = String::from("operation");
    for i in 1..=count {
        let value = if i % 2 == 0 { "client" } else { "server" };
        write!(
            selector,
            "{prefix}:not(-[error]-> [id|name=E{i}][trait|error={value}]){suffix}"
        )
        .unwrap();
    }
    check_error_pins(&selector, count);
}

#[test_case(128, 60; "deep even negation preserves last of 128 pins")]
#[test_case(512, 4; "even negation preserves last of 512 pins")]
fn nested_error_pins(count: usize, depth: usize) {
    let selector = format!(
        "operation:test({}-[error]-> [trait|error=client]{}, -[error]-> [id|name=E{count}][trait|error=server])",
        ":not(".repeat(depth),
        ")".repeat(depth),
    );
    check_error_pins(&selector, count);
}

#[test_case(128, CONFLICTING_GATE; "128 required pins")]
#[test_case(512, CONFLICTING_GATE; "512 required pins")]
#[test_case(512, "operation:not(:topdown(:not(-[error]-> [trait|error=client]), -[error]-> [trait|error=server]))"; "512 topdown exclusion pins")]
fn wide_conflicting_guards(count: usize, selector: &str) {
    check_error_pins(selector, count);
}

fn check_error_pins(selector: &str, count: usize) {
    let mut body = String::from("@mark operation S { errors: [");
    for i in 1..=count {
        write!(body, " E{i}").unwrap();
    }
    body.push_str("] }");
    check_unknown_targets(selector, &body, count);
}

#[test_case(256; "synthetic enum keys 256")]
#[test_case(1024; "synthetic enum keys 1024")]
fn missing_enum_key_probes(count: usize) {
    let mut body = String::new();
    for i in 0..count {
        writeln!(body, "@mark map S{i} {{ key: Missing{i}, value: String }}").unwrap();
    }
    check_unknown_targets(
        "map:test(> [id|member=key] > enum [trait|enum ?= true][trait|(keys)=smithy.synthetic#enum][trait|(length) >= 1][trait|enum|(values)|name ?= true][trait|enum|(values)|value|(length) >= 1])",
        &body,
        count,
    );
}

fn check_distinct_errors(count: usize, selector: &str) {
    let mut body = String::new();
    for index in 0..count {
        writeln!(
            body,
            "@mark operation S{index} {{ errors: [Missing{index}] }}"
        )
        .unwrap();
    }
    check_unknown_targets(selector, &body, count);
}

#[test_case(DATA_PRESENT, "Earlier, Missing", "", true; "later document may be null")]
#[test_case(DATA_PRESENT, "Missing, Earlier", "", false; "later nonnull document wins")]
#[test_case(DATA_PRESENT, "Earlier, Missing", "@data(\"local\")", false; "local nonnull document wins")]
#[test_case("operation:test(-[input]-> [trait|example#data ?= false])", "Earlier, Missing", "@data(null)", false; "local null document wins")]
#[test_case("operation:test(-[input]-> [trait|example#data])", "Earlier, Missing", "", false; "provisional document key still exists")]
#[test_case("operation:test(-[input]-> [trait|(keys)=example#data])", "Earlier, Missing", "", false; "provisional document key projects")]
#[test_case("operation:not(-[input]-> [trait|example#data ?= false])", "Earlier, Missing", "", true; "cannot negate possible null")]
fn provisional_document_presence(selector: &str, parents: &str, local: &str, rejected: bool) {
    let body = format!(
        "@trait document data\n@mixin @data(\"old\") structure Earlier {{}}\n{local} structure Input with [{parents}] {{}}\n@mark operation S {{ input: Input }}"
    );
    check_incomplete_relationship(selector, &body, None, rejected);
}

#[test_case("Earlier, Missing", "", true; "later missing member may replace documentation")]
#[test_case("Missing, Earlier", "", false; "later known member settles documentation")]
#[test_case("Earlier, Missing", "@documentation(\"local\") x: String", false; "local member settles documentation")]
#[test_case("Earlier, Missing", "x: String", true; "bare restatement does not settle documentation")]
#[test_case("Earlier, Mid", "", true; "later open parent may supply member")]
#[test_case("Mid, Earlier", "", false; "earlier open parent cannot override member")]
fn provisional_member_documentation(parents: &str, local: &str, rejected: bool) {
    let mid = if parents.contains("Mid") {
        "@mixin structure Mid with [Missing] {}"
    } else {
        ""
    };
    let body = format!(
        "@mixin structure Earlier {{ @documentation(\"old\") x: String }}\n{mid}\n@mark structure S with [{parents}] {{ {local} }}"
    );
    check_incomplete_relationship(NO_NEW_MEMBER_DOC, &body, None, rejected);
}

#[test_case(DATA_PRESENT, "Earlier, Later", true; "later null removes named value")]
#[test_case(DATA_PRESENT, "Later, Earlier", false; "later nonnull restores named value")]
#[test_case("operation:test(-[input]-> [trait|(keys)=example#data])", "Earlier, Later", false; "later null retains projected key")]
#[test_case(NO_NEW_MEMBER_DOC, "Earlier, Later", true; "later documented slot wins")]
#[test_case(NO_NEW_MEMBER_DOC, "Later, Earlier", false; "reversed documented slot wins")]
fn resolved_trait_order(selector: &str, parents: &str, rejected: bool) {
    let target = if selector == NO_NEW_MEMBER_DOC {
        format!("@mark structure S with [{parents}] {{}}")
    } else {
        format!("structure Input with [{parents}] {{}}\n@mark operation S {{ input: Input }}")
    };
    let body = format!(
        "@trait document data\n@mixin @data(\"old\") structure Earlier {{ @documentation(\"old\") x: String }}\n@mixin @data(null) structure Later {{ @documentation(\"new\") x: String }}\n{target}"
    );
    check_marked_selector(selector, &body, rejected.then_some("example#S"));
}

#[test_case(NO_INPUT_DOC, "smithy.api#String"; "absolute prelude cannot supply trait")]
#[test_case(NO_INPUT_DOC_EDGE, "String"; "relative prelude cannot supply edge")]
fn prelude_parent_cannot_export_traits(selector: &str, parent: &str) {
    let text = marked_selector_source(selector, &OPEN_INPUT.replace("Missing", parent));
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::UnknownTarget("smithy.api#String".into())
    );
    assert_eq!(&text[error.primary.span.clone()], parent);
}

#[test_case(NO_NEW_PARENT_DOC, "Earlier, Missing", "", true; "later missing mixin may override earlier value")]
#[test_case(NO_NEW_PARENT_DOC, "Missing, Earlier", "", false; "later known mixin settles earlier uncertainty")]
#[test_case(NO_NEW_PARENT_DOC, "Earlier, Missing", "@documentation(\"local\")", false; "local value settles later uncertainty")]
#[test_case("operation:test(-[input]-> -[mixin]-> [trait|documentation=old])", "Earlier, Missing", "", true; "provisional value cannot prove equality")]
#[test_case("operation:test(-[input]-> -[mixin]-> [trait|documentation])", "Earlier, Missing", "", false; "provisional value still proves presence")]
#[test_case("operation:test(-[input]-> -[mixin]-> [trait|(values)=old])", "Earlier, Missing", "", true; "projection cannot prove provisional value")]
#[test_case("operation:test(-[input]-> -[mixin]-> [trait|(values)=old])", "Missing, Earlier", "", false; "projection retains settled value")]
#[test_case("operation:not(-[input]-> [trait|documentation=new])", "Earlier, Missing", "", true; "ordinary consumer inherits provisional value")]
#[test_case("operation:not(-[input]-> [trait|documentation=new])", "Missing, Earlier", "", false; "ordinary consumer inherits settled value")]
fn provisional_documentation(selector: &str, parents: &str, local: &str, rejected: bool) {
    let body = format!(
        "@mixin @documentation(\"old\") structure Earlier {{}}\n{local} @mixin structure Mid with [{parents}] {{}}\nstructure Input with [Mid] {{}}\n@mark operation S {{ input: Input }}"
    );
    check_incomplete_relationship(selector, &body, None, rejected);
}

#[test_case(NO_INPUT_DOC, OPEN_INPUT, "", false; "plain ordinary input attribute")]
#[test_case(NO_INPUT_DOC, OPEN_INPUT, "@documentation(\"doc\")", true; "documented ordinary input attribute")]
#[test_case(NO_INPUT_DOC_EDGE, OPEN_INPUT, "", false; "plain ordinary input edge")]
#[test_case(NO_INPUT_DOC_EDGE, OPEN_INPUT, "@documentation(\"doc\")", true; "documented ordinary input edge")]
#[test_case(NO_REVERSE_DOC, DOC_OPERATION, "", false; "plain input has no reverse documentation edge")]
#[test_case(NO_REVERSE_DOC, DOC_OPERATION, "@documentation(\"doc\")", true; "documented input has reverse documentation edge")]
#[test_case(NO_INPUT_STRING, OPEN_INPUT, "", false; "plain input cannot inherit prelude string")]
#[test_case(NO_INPUT_REQUIRED, OPEN_INPUT, "", false; "plain structure has no required trait")]
#[test_case(NO_PARENT_DOC, MID, "", false; "plain parent attribute")]
#[test_case(NO_PARENT_DOC, MID, "@documentation(\"doc\")", true; "documented parent attribute")]
#[test_case(NO_PARENT_DOC_EDGE, MID, "", false; "plain parent edge")]
#[test_case(NO_PARENT_DOC_EDGE, MID, "@documentation(\"doc\")", true; "documented parent edge")]
#[test_case(NO_INPUT_ANCESTOR_DOC, INPUT_CHAIN, "", false; "plain input ancestor")]
#[test_case(NO_INPUT_ANCESTOR_DOC, INPUT_CHAIN, "@documentation(\"doc\")", true; "documented input ancestor")]
fn resolved_ancestor_documentation(
    selector: &str,
    consumer: &str,
    annotation: &str,
    rejected: bool,
) {
    check_marked_selector(
        selector,
        &format!("{annotation} @mixin structure Missing {{}}\n{consumer}"),
        rejected.then_some("example#S"),
    );
}

#[test_case("client"; "missing parent does not pin independent client error")]
#[test_case("server"; "missing parent does not pin independent server error")]
fn unrelated_parent_preserves_error_alternatives(value: &str) {
    check_unknown_targets(
        &format!("operation:not(-[error]-> [trait|error={value}])"),
        "@mark operation S with [Missing] {errors:[Other]}",
        2,
    );
}

#[test_case("client"; "unreachable mixin arm preserves client alternative")]
#[test_case("server"; "unreachable mixin arm preserves server alternative")]
fn unrelated_mixin_branch_preserves_error_alternatives(value: &str) {
    check_unknown_targets(
        &format!("operation:not(:is(-[input]-> -[mixin]->, -[error]-> [trait|error={value}]))"),
        "structure Other with [Missing] {}\n@mark operation S {errors:[Unknown]}",
        2,
    );
}

fn check_unknown_targets(selector: &str, body: &str, count: usize) {
    check_guarded_selection(selector, body, count, None);
}

#[test_case(1024, "member:in(> < *)"; "wildcard 1024")]
#[test_case(2048, "member:in(> < *)"; "wildcard 2048")]
#[test_case(1024, "member:test(> <)"; "existence 1024")]
#[test_case(4096, "member:test(> <)"; "existence 4096")]
#[test_case(1024, "member:in(> <)"; "reverse membership 1024")]
#[test_case(4096, "member:in(> <)"; "reverse membership 4096")]
#[test_case(1024, "member:in(< >)"; "forward membership 1024")]
#[test_case(4096, "member:in(< >)"; "forward membership 4096")]
fn terminal_neighbor(count: usize, selector: &str) {
    let mut body = String::from("structure S {\n");
    for index in 0..count {
        writeln!(body, "@mark m{index}: String").unwrap();
    }
    body.push('}');
    check_marked_selector(selector, &body, None);
}

fn nested_selector(depth: usize, prefix: &str, step: &str) -> String {
    format!(
        "{}{step}{}",
        format!(":recursive({prefix}").repeat(depth),
        ")".repeat(depth)
    )
}

#[test_case(16, ""; "depth sixteen")]
#[test_case(18, ""; "depth eighteen")]
#[test_case(20, ""; "depth twenty")]
#[test_case(30, "string "; "filtered closures do not reexpand starts")]
fn nested_recursive_filter(depth: usize, prefix: &str) {
    let selector = format!(
        "[id=example#S] {}",
        nested_selector(depth, prefix, "string")
    );
    check_marked_selector(&selector, "@mark string S", None);
}

#[test_case(14, "* "; "wildcard depth fourteen")]
#[test_case(18, "* "; "wildcard depth eighteen")]
#[test_case(30, "[id|namespace=example] "; "namespace filter depth thirty")]
#[test_case(30, ":is(member, structure) "; "branching prefix depth thirty")]
#[test_case(30, "> "; "neighbor prefix depth thirty")]
fn nested_recursive_cycle(depth: usize, prefix: &str) {
    let selector = format!("[id=example#S] {}", nested_selector(depth, prefix, ">"));
    check_marked_selector(&selector, "@mark structure S { @mark next: S }", None);
}

#[test]
fn recursive_membership_misses_fixed_and_local_results() {
    let mut body = String::new();
    for index in 0..2048 {
        writeln!(
            body,
            "string S{index}\n@mark structure T{index} {{ x: String }}"
        )
        .unwrap();
    }
    check_marked_selector(
        "structure:not(:in(:recursive(:is(:root(string[id|name^=S]), >))))",
        &body,
        None,
    );
}

const CHAIN: &str = "structure :recursive(> :not([trait|error=client]))";
const ROOTED_SUFFIX: &str = ":recursive(> :not([trait|error=client])) structure";

#[test_case(128, "structure :recursive(> :not(blob))"; "unrelated error 128")]
#[test_case(256, "structure :recursive(> :not(blob))"; "unrelated error 256")]
#[test_case(512, "structure :recursive(> :not(blob))"; "unrelated error 512")]
#[test_case(512, "structure :recursive(> :test(:in(:not(blob))))"; "nested independent predicates")]
#[test_case(512, CHAIN; "choice never reached")]
#[test_case(512, &format!(":root({CHAIN})"); "root chain")]
#[test_case(512, &format!(":is({CHAIN}, blob)"); "union chain")]
#[test_case(512, &format!(":is(:root({CHAIN}), blob) structure"); "fixed chain with suffix")]
#[test_case(512, &format!(":is({CHAIN}, :root(blob)) structure"); "local chain with suffix")]
#[test_case(512, &format!(":root(:is(structure, :root(blob)) {ROOTED_SUFFIX})"); "rooted union before closure 512")]
#[test_case(1024, &format!(":root(:is(structure, :root(blob)) {ROOTED_SUFFIX})"); "rooted union before closure 1024")]
#[test_case(1024, &format!(":root(:is(structure, blob) {ROOTED_SUFFIX})"); "local union before closure 1024")]
#[test_case(512, &format!(":root(:is(structure, operation) {ROOTED_SUFFIX})"); "disconnected reachable choice 512")]
#[test_case(1024, &format!(":root(:is(structure, operation) {ROOTED_SUFFIX})"); "disconnected reachable choice 1024")]
#[test_case(512, &format!(":root(:is(structure, operation -[error]->) {ROOTED_SUFFIX})"); "split before recursion 512")]
#[test_case(1024, &format!(":root(:is(structure, operation -[error]->) {ROOTED_SUFFIX})"); "split before recursion 1024")]
#[test_case(1024, &format!(":root(:is(structure, operation -[error]->) :is({ROOTED_SUFFIX}, blob))"); "split before wrapped recursion")]
#[test_case(1024, &format!(":root(:is(structure, operation -[error]->) :is({ROOTED_SUFFIX}))"); "split before single arm recursion")]
#[test_case(1024, &format!(":root(:is(structure, operation -[error]-> [trait|error=client]) {ROOTED_SUFFIX})"); "split inside union before shared recursion")]
#[test_case(1024, &format!(":root({} {ROOTED_SUFFIX})", ":is(structure, operation, operation -[error]->, < operation) ".repeat(24)); "repeated mixed frontiers before recursion")]
#[test_case(512, &format!(":root(:is(structure, operation -[error]->) :is(structure, [trait|error]) {ROOTED_SUFFIX})"); "split before filtered union and recursion")]
#[test_case(1024, &format!(":root(:each(blob, :is(:root(structure), string)) {ROOTED_SUFFIX})"); "nested fixed starts before closure")]
#[test_case(1024, &format!(":is(:is(structure, :root(blob)) {ROOTED_SUFFIX}, integer)"); "one shot union before closure")]
fn recursive_chain_with_missing_error(count: usize, selector: &str) {
    let mut body = String::from("operation Bad { errors: [Missing] }\n@mark structure S0 {}\n");
    for index in 1..count {
        writeln!(body, "structure S{index} {{ tail: S{} }}", index - 1).unwrap();
    }
    check_unknown_targets(selector, &body, 1);
}

#[test_case("structure ~> [id=example#End]"; "all structure starts")]
#[test_case(&format!("[id=example#S2047] {} [id=example#End]", nested_selector(30, "[id|namespace=example] ", ">")); "nested filtered closures on a long path")]
fn overlapping_closures_across_many_starts(selector: &str) {
    let mut body = String::from("@mark structure End {}\n");
    for index in 1..2048 {
        writeln!(body, "structure S{index} {{ tail: S{} }}", index - 1).unwrap();
    }
    body.push_str("structure S0 { tail: End }");
    check_marked_selector(selector, &body, None);
}

#[test]
fn recursive_neighbor_stops_on_cycles() {
    let document = parse_document("$version: \"2.0\"\nnamespace example\n@uniqueItems list Items { member: Item }\nstructure Item { children: Items }").unwrap();
    let model = assemble(&[("test", &document)]).unwrap();
    assert!(model.shapes.contains_key("example#Items"));
}
