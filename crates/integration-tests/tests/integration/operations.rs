use rusty_smithy_ast::{OperationIo, OperationPropertyKind as Property, ShapeKind, StatementKind};
use rusty_smithy_interpreter::{
    DiagnosticKind, ResolvedOperation, ResolvedShape, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

const HEADER: &str = "$version: \"2.0\"\nnamespace ns\n";

#[test]
fn preserves_order_spans_and_inline_syntax() {
    let source = format!(
        "{HEADER}operation O {{\r\n errors: [Z, // é\r\n a#B Z]\r\n output : a#Reply input := @sensitive {{ a: String }}}}"
    );
    let document = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &document.statements.last().unwrap().kind else {
        panic!()
    };
    let ShapeKind::Operation(properties) = &shape.kind else {
        panic!()
    };
    let [errors, output, input] = properties.as_slice() else {
        panic!()
    };
    let Property::Errors(ids) = &errors.kind else {
        panic!()
    };
    assert_eq!(
        ids.iter()
            .map(|id| &source[id.span.clone()])
            .collect::<Vec<_>>(),
        ["Z", "a#B", "Z"]
    );
    assert!(
        matches!(&output.kind, Property::Output(OperationIo::Named(id)) if id.value == "a#Reply")
    );
    assert_eq!(&source[output.span.clone()], "output : a#Reply");
    let Property::Input(OperationIo::Inline(inline)) = &input.kind else {
        panic!()
    };
    assert_eq!(
        &source[input.span.clone()],
        "input := @sensitive { a: String }"
    );
    assert_eq!(&source[inline.name.span.clone()], "input");
    assert_eq!(inline.name.value, "OInput");
    assert_eq!(inline.annotations.traits.len(), 1);
    assert!(
        matches!(&inline.kind, ShapeKind::Structure {members, ..} if members[0].name.value == "a")
    );
}

#[test_case("input: A input := {}", "input", "duplicate operation property"; "duplicate input")]
#[test_case("output := {} output: B", "output", "duplicate operation property"; "duplicate output")]
#[test_case("errors: [] errors: []", "errors", "duplicate operation property"; "duplicate errors")]
#[test_case("error: []", "error", "unknown operation property"; "unknown property")]
#[test_case("input := String", "String", "expected opening brace"; "inline scalar")]
#[test_case("input := { 1. code: String }", "1", "member indexes require Smithy 2.1"; "inline index gate")]
#[test_case(r#"output := { @pattern(#re "abc") code: String }"#, "#", "tagged string literals require Smithy 2.1"; "inline tag gate")]
#[test_case("output : = {}", "=", "expected operation target"; "split walrus")]
#[test_case("errors := {}", "=", "expected [ before operation errors"; "inline errors")]
#[test_case("errors: [A$b]", "$", "expected a root shape ID"; "member error")]
#[test_case("output: ns#A$b", "$", "expected a root shape ID"; "member output")]
#[test_case("input := { a: A a: B }", "a", "duplicate member name"; "duplicate inline member")]
#[test_case("input : {}", "{", "expected operation target"; "missing walrus")]
fn rejects_property(body: &str, token: &str, message: &str) {
    let source = format!("{HEADER}operation O {{ {body} }}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, message);
    let start = source.rfind(token).unwrap();
    assert_eq!(error.span, start..start + token.len());
}

#[test_case("input: String", "", "input", "String"; "scalar input")]
#[test_case("input: Values", "list Values { member: String }", "input", "Values"; "list input")]
#[test_case("output: Choice", "enum Choice { A }", "output", "Choice"; "enum output")]
#[test_case("errors: [Failure]", "union Failure { reason: String }", "errors", "Failure"; "union error")]
#[test_case("output: O", "", "output", "O"; "operation output")]
#[test_case("errors: [E]", "structure E {}", "errors", "E"; "missing error marker")]
#[test_case("errors: [Unit]", "", "errors", "Unit"; "unit error")]
#[test_case("input: E", "@error(\"client\") structure E {}", "input", "E"; "error input")]
#[test_case("output: I", "structure I {}\napply I @input", "output", "I"; "late input marker")]
#[test_case("input := @output {}", "", "input", "input"; "opposite inline marker")]
#[test_case("input: T", "@trait structure T {}", "input", "T"; "trait definition")]
fn invalid_relationship(body: &str, extra: &str, role: &str, token: &str) {
    let source = format!("{HEADER}operation O {{ {body} }}\n{extra}");
    let document = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &document)]);
    assert!(report.model.is_none());
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        matches!(&finding.kind, DiagnosticKind::InvalidOperationTarget {property, ..} if *property == role)
    );
    assert_eq!(&source[finding.primary.span.clone()], token);
}

#[test_case("input"; "request")]
#[test_case("output"; "response")]
fn validates_generated_structure_members(role: &str) {
    let source = format!("{HEADER}operation O {{ {role} := {{ bad: Unit }} }}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert!(matches!(
        report.diagnostics[0].kind,
        DiagnosticKind::UnitTarget(_)
    ));
    assert_eq!(&source[report.diagnostics[0].primary.span.clone()], "Unit");
}

#[test_case("operation O {}", "smithy.api#Unit"; "omitted bypasses shadow")]
#[test_case("operation O { input: Unit }", "ns#Unit"; "explicit local shadow")]
#[test_case("operation O { input: smithy.api#Unit errors: [] }", "smithy.api#Unit"; "absolute prelude")]
fn unit_resolution(body: &str, expected: &str) {
    let document = parse_document(&format!("{HEADER}{body}\nstructure Unit {{}}")).unwrap();
    let model = assemble(&[("api", &document)]).unwrap();
    assert_eq!(
        model.shapes["ns#O"],
        ResolvedShape::Operation(ResolvedOperation {
            input: expected.into(),
            ..ResolvedOperation::default()
        })
    );
}

#[test]
fn errors_use_effective_traits_and_absolute_identity() {
    let document = parse_document(&format!(
        "{HEADER}operation O {{ errors: [E ns#E] }}\nstructure E {{}}\napply E @error(\"server\")"
    ))
    .unwrap();
    let model = assemble(&[("api", &document)]).unwrap();
    let ResolvedShape::Operation(operation) = &model.shapes["ns#O"] else {
        panic!()
    };
    assert_eq!(operation.errors, ["ns#E".to_owned()].into());
}

#[test]
fn generated_name_collides_across_files() {
    let source = format!("{HEADER}operation O {{ output := {{}} }}");
    let api = parse_document(&source).unwrap();
    let types = parse_document(&format!("{HEADER}string OOutput")).unwrap();
    let report = assemble_with_diagnostics(&[("types", &types), ("api", &api)]);
    let first = &report.diagnostics[0];
    assert_eq!(
        first.kind,
        DiagnosticKind::DuplicateShape("ns#OOutput".into())
    );
    assert_eq!(&source[first.primary.span.clone()], "output");
    assert_eq!(first.related.as_ref().unwrap().source, "types");
}

#[test_case("", "input := {}", "input"; "empty suffix collides with operation")]
#[test_case("Output", "input := {} output := {}", "output"; "generated siblings collide")]
fn generated_collision(suffix: &str, body: &str, token: &str) {
    let source = format!("$operationInputSuffix: \"{suffix}\"\n{HEADER}operation O {{ {body} }}");
    let doc = parse_document(&source).unwrap();
    let error = assemble(&[("api", &doc)]).unwrap_err();
    assert!(error.message.contains("duplicate shape ID"));
    assert_eq!(&source[error.span], token);
}

#[test]
fn invalid_generated_name() {
    let source =
        format!("$operationOutputSuffix: \"-Reply\"\n{HEADER}operation O {{ output := {{}} }}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "invalid generated operation shape name");
    assert_eq!(&source[error.span], "output");
}

#[test]
fn missing_import_does_not_fall_back_to_local_structure() {
    let source = format!("{HEADER}use other#I\noperation O {{ input: I }}");
    let doc = parse_document(&source).unwrap();
    let local = parse_document(&format!("{HEADER}structure I {{}}")).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc), ("local", &local)]);
    let [warning, error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(error.kind, DiagnosticKind::UnknownTarget("other#I".into()));
    assert_eq!(error.related.as_ref(), Some(&warning.primary));
    assert!(report.model.is_none());
}

#[test_case("operation P { input: OInput }", &DiagnosticKind::ReusedOperationIo("ns#OInput".into()); "shared dedicated input")]
#[test_case("structure S { a: OInput }", &DiagnosticKind::InvalidMemberTarget("ns#OInput".into()); "member to generated input")]
#[test_case("structure S { a: O }", &DiagnosticKind::InvalidMemberTarget("ns#O".into()); "member to operation")]
fn rejects_misuse(extra: &str, expected: &DiagnosticKind) {
    let doc = parse_document(&format!("{HEADER}operation O {{ input := {{}} }}\n{extra}")).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert_eq!(&report.diagnostics[0].kind, expected);
}

#[test_case(r#""input":{"target":"ns#Missing"}"#, "unknown target"; "missing input")]
#[test_case(r#""output":{"target":"smithy.api#String"}"#, "invalid operation output"; "scalar output")]
#[test_case(r#""errors":[{"target":"smithy.api#Unit"}]"#, "invalid operation errors"; "invalid error")]
#[test_case(r#""input":{"target":"ns#O","traits":{}}"#, "unknown field"; "reference traits")]
#[test_case(r#""errors":[{"target":"ns#O","target":"ns#O"}]"#, "duplicate key"; "duplicate reference field")]
#[test_case(r#""input":["smithy.api#Unit"]"#, "JSON object"; "array reference")]
#[test_case(r#""members":{}"#, "unknown field"; "unexpected members")]
fn rejects_json_relationship(field: &str, reason: &str) {
    let json = format!(r#"{{"smithy":"2.0","shapes":{{"ns#O":{{"type":"operation",{field}}}}}}}"#);
    let error = from_json_ast(&json).unwrap_err();
    assert!(error.contains(reason), "{error}");
}

#[test]
fn both_writers_validate_mutated_operations() {
    let mut model =
        from_json_ast(r#"{"smithy":"2.0","shapes":{"ns#O":{"type":"operation"}}}"#).unwrap();
    let Some(ResolvedShape::Operation(operation)) = model.shapes.get_mut("ns#O") else {
        panic!()
    };
    assert_eq!(operation, &ResolvedOperation::default());
    operation.input = "ns#O".into();
    assert!(to_json_ast(&model).is_err());
    assert!(to_idl(&model).is_err());
}
