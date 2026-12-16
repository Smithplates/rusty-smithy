use rusty_smithy_interpreter::{DiagnosticKind, assemble, assemble_with_diagnostics};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

const VALID: &str = include_str!("../../fixtures/selectors/valid.smithy");
const INVALID: &str = include_str!("../../fixtures/selectors/invalid.smithy");
const BOUND: &str = include_str!("../../fixtures/selectors/bound.smithy");
const RESTATED: &str = include_str!("../../fixtures/selectors/restated.smithy");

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
#[test_case("string:test(< member < structure)"; "reverse predicate")]
#[test_case("string:in(:root(structure ~> string))"; "root membership")]
#[test_case("[id|namespace=example][id|name^=s i]"; "id comparison")]
#[test_case("[trait|length|min >= 2]"; "nested attribute")]
#[test_case("[trait|length|min > 1.9999999999999999999999]"; "exact decimal comparison")]
#[test_case("[trait|example#mark]"; "custom trait")]
#[test_case("[id=example#mark] <-[trait]-"; "explicit trait edge")]
#[test_case("[trait|(keys)|namespace=example]"; "trait keys projection")]
#[test_case("[id=example#T] :recursive(>) string"; "recursive result")]
#[test_case(&format!("{}string{}", ":test(".repeat(63), ")".repeat(63)); "deep valid predicate")]
fn custom_selector_matches_root(selector: &str) {
    let text = format!(
        "$version: \"2.0\"\nnamespace example\n@trait(selector: \"{selector}\") structure mark {{}}\n@mark @length(min: 2) string S\nstructure T {{ a: S }}"
    );
    let document = parse_document(&text).unwrap();
    assert!(
        assemble(&[("test", &document)])
            .unwrap()
            .shapes
            .contains_key("example#S")
    );
}

#[test_case(""; "empty")]
#[test_case("unknown"; "unknown type")]
#[test_case(":not(string, blob)"; "incorrect arity")]
#[test_case("structure > member["; "truncated")]
#[test_case("[trait|foo =]"; "missing value")]
#[test_case("$x(*)"; "unsupported variable")]
#[test_case("[@: @{id} = 'a#B']"; "unsupported scoped assertion")]
#[test_case("operation -[bogus]->"; "unknown relationship")]
#[test_case(&format!("{}*{}", ":not(".repeat(200), ")".repeat(200)); "depth limit")]
fn malformed_definition_is_reported_once(selector: &str) {
    let text = format!(
        "$version: \"2.0\"\nnamespace example\n@trait(selector: \"{selector}\") structure mark {{}}\n@mark string A\n@mark string B"
    );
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
    let text = format!(
        "$version: \"2.0\"\nnamespace example\n@trait(selector: \"{selector}\") structure mark {{}}\n@mark string S\nstructure T {{ a: S }}"
    );
    let document = parse_document(&text).unwrap();
    let error = assemble(&[("test", &document)]).unwrap_err();
    assert_eq!(&text[error.span], "@mark");
    assert!(error.message.contains("example#S"));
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

#[test]
fn unresolved_member_has_no_secondary_selector_error() {
    let document = parse_document(
        "$version: \"2.0\"\nnamespace example\nstructure S { @length(min: 2) x: Missing }",
    )
    .unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    assert!(
        matches!(report.diagnostics.as_slice(), [error] if matches!(error.kind, DiagnosticKind::UnknownTarget(_)))
    );
}

#[test_case("service[service|version='1'] -[resource]-> resource -[read]-> operation"; "service and lifecycle")]
#[test_case("service :topdown([id|name=Api]) operation"; "inherited qualifier")]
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

#[test]
fn recursive_neighbor_stops_on_cycles() {
    let document = parse_document("$version: \"2.0\"\nnamespace example\n@uniqueItems list Items { member: Item }\nstructure Item { children: Items }").unwrap();
    let model = assemble(&[("test", &document)]).unwrap();
    assert!(model.shapes.contains_key("example#Items"));
}
