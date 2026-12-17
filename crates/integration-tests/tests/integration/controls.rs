//! File-local control syntax and pinned Java 2.0 observations (fixtures/controls).

use rusty_smithy_ast::{NodeKind, SimpleType, StatementKind, Version};
use rusty_smithy_interpreter::{ResolvedMember, ResolvedShape, assemble};
use rusty_smithy_parser::parse_document;
use test_case::test_case;

const OVERRIDES: &str = include_str!("../../fixtures/controls/overrides.smithy");
const DEFAULTS: &str = include_str!("../../fixtures/controls/defaults.smithy");

#[test]
fn preserves_order_decoded_keys_and_node_spans() {
    let doc = parse_document(OVERRIDES).unwrap();
    let [input, version, future, output, ..] = doc.statements.as_slice() else {
        panic!("missing controls");
    };
    let StatementKind::Control { key, value } = &input.kind else {
        panic!("expected input suffix");
    };
    assert_eq!(key.value, "operationInputSuffix");
    assert_eq!(
        &OVERRIDES[key.span.clone()],
        r#""operation\u0049nputSuffix""#
    );
    assert_eq!(&OVERRIDES[value.span.clone()], "\"Request\"");
    assert!(matches!(version.kind, StatementKind::Version(_)));
    let StatementKind::Control { key, value } = &future.kind else {
        panic!("missing unknown control");
    };
    assert_eq!(key.value, "future");
    assert_eq!(
        &OVERRIDES[future.span.clone()],
        "$future: {nested: [true, null, 42]}"
    );
    let NodeKind::Object(entries) = &value.kind else {
        panic!("expected object");
    };
    assert_eq!(&OVERRIDES[entries[0].1.span.clone()], "[true, null, 42]");
    assert_eq!(
        &OVERRIDES[output.span.clone()],
        "$operationOutputSuffix: \"Response\""
    );
}

#[test]
fn suffixes_stay_local_and_assembly_matches_java_2_0() {
    let overrides = parse_document(OVERRIDES).unwrap();
    let defaults = parse_document(DEFAULTS).unwrap();
    assert_eq!(defaults.operation_input_suffix(), "Input");
    assert_eq!(defaults.operation_output_suffix(), "Output");
    assert_eq!(overrides.operation_input_suffix(), "Request");
    assert_eq!(overrides.operation_output_suffix(), "Response");
    let model = assemble(&[
        ("overrides.smithy", &overrides),
        ("defaults.smithy", &defaults),
    ])
    .unwrap();
    assert!(model.metadata.is_empty());
    assert_eq!(model.shapes.len(), 2);
    assert_eq!(
        model.shapes["example.controls#Name"],
        ResolvedShape::Simple(SimpleType::String)
    );
    assert_eq!(
        model.shapes["example.controls#Message"],
        ResolvedShape::Structure(vec![ResolvedMember {
            name: "name".into(),
            target: "example.controls#Name".into(),
        }])
    );
}

#[test]
fn ignores_unresolved_ids_in_unknown_controls() {
    let doc = parse_document("$version: \"2.0\"\n$unknown: [Missing]").unwrap();
    let model = assemble(&[("unknown.smithy", &doc)]).unwrap();
    assert!(model.metadata.is_empty() && model.shapes.is_empty());
}

#[test]
fn rejects_numeric_suffix_at_java_2_0_location() {
    let source = include_str!("../../fixtures/controls/wrong-type.smithy");
    let error = parse_document(source).unwrap_err();
    let start = "$version: \"2.0\"\n".len() + 24;
    assert_eq!(error.span, start..start + 1);
    assert_eq!(error.message, "expected string for operation suffix");
}

#[test]
fn reads_bare_suffixes_without_changing_shape_id_nodes() {
    let source = "$version: \"2.0\"\n$operationInputSuffix: String\n$operationOutputSuffix: Blob";
    let doc = parse_document(source).unwrap();
    assert_eq!(doc.operation_input_suffix(), "String");
    assert_eq!(doc.operation_output_suffix(), "Blob");
    let [_, input, output] = doc.statements.as_slice() else {
        panic!("expected version and both suffix controls");
    };
    for (control, suffix) in [(input, "String"), (output, "Blob")] {
        let StatementKind::Control { value, .. } = &control.kind else {
            panic!("expected suffix control");
        };
        assert_eq!(value.kind, NodeKind::ShapeId(suffix.into()));
        assert_eq!(&source[value.span.clone()], suffix);
    }
}

#[test_case("$operationInputSuffix: [1]", "[1]"; "array")]
#[test_case("$operationOutputSuffix: null", "null"; "null")]
#[test_case("$operationOutputSuffix: false", "false"; "boolean")]
fn rejects_non_string_suffix(control: &str, bad: &str) {
    let source = format!("$version: \"2.0\"\n{control}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "expected string for operation suffix");
    assert_eq!(&source[error.span], bad);
}

#[test_case("$\"vers\\u0069on\": \"2\"", "\"vers\\u0069on\""; "escaped version")]
#[test_case("$x: true\n$\"\\u0078\": 1", "\"\\u0078\""; "unknown")]
#[test_case("$\"operationInputSuffix\": \"X\"\n$operationInputSuffix: \"Y\"", "operationInputSuffix"; "quoted suffix")]
fn rejects_duplicate_decoded_key(body: &str, duplicate: &str) {
    let source = format!("$version: \"2.0\"\n{body}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "duplicate control key");
    assert_eq!(error.span.start, source.rfind(duplicate).unwrap());
    assert_eq!(&source[error.span], duplicate);
}

#[test]
fn rejects_duplicate_decoded_object_key_at_the_second_key() {
    let prefix = "$x: { x: true ";
    let duplicate = r#""\u0078""#;
    let error = parse_document(&format!("{prefix}{duplicate}: 1 }}")).unwrap_err();
    assert_eq!(error.message, "duplicate object key");
    assert_eq!(error.span, prefix.len()..prefix.len() + duplicate.len());
}

#[test_case("metadata a = 1"; "after metadata")]
#[test_case("namespace demo"; "after namespace")]
#[test_case("namespace demo\nstring Name"; "after shape")]
fn rejects_late_control(before: &str) {
    let source = format!("$version: \"2.0\"\n{before}\n$x: true");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(
        error.message,
        "controls must precede metadata and namespace"
    );
    assert_eq!(&source[error.span], "$");
}

#[test_case("$version: \"2.0\"\n", Some("2.0"); "explicit")]
#[test_case("$version: \"2\"\n", Some("2"); "latest supported minor")]
#[test_case("", None; "omitted")]
fn selects_version_per_file(header: &str, declared: Option<&str>) {
    let other = parse_document(OVERRIDES).unwrap();
    let source = format!("{header}$operationOutputSuffix: \"\"\"\nResult\"\"\"");
    let doc = parse_document(&source).unwrap();
    assert_eq!(doc.effective_version, Version::V2_0);
    assert_eq!(
        doc.statements.iter().find_map(|s| match &s.kind {
            StatementKind::Version(text) => Some(text.value.as_str()),
            _ => None,
        }),
        declared
    );
    assert_eq!(doc.operation_input_suffix(), "Input");
    assert_eq!(doc.operation_output_suffix(), "Result");
    assert_eq!(other.operation_output_suffix(), "Response");
    let error = parse_document(&format!("{source}\nmetadata a = #hex \"01\"")).unwrap_err();
    assert_eq!(error.message, "tagged string literals require Smithy 2.1");
}

#[test_case("#", "expected node value"; "bare hash")]
#[test_case("# hex \"01\"", "expected node value"; "separated tag identifier")]
#[test_case("#1 \"01\"", "expected node value"; "adjacent number")]
#[test_case("#__ \"01\"", "expected node value"; "underscores without identifier")]
#[test_case("#hex", "expected node value"; "missing opening quote")]
#[test_case("#hex true", "expected node value"; "unquoted payload")]
#[test_case("#hex\n\"01\"", "expected node value"; "newline before opening quote")]
#[test_case("#hex\"01\"", "tagged string literals require Smithy 2.1"; "adjacent opening quote")]
#[test_case("#hex \"01\"", "tagged string literals require Smithy 2.1"; "space before opening quote")]
#[test_case("#hex\t\"", "tagged string literals require Smithy 2.1"; "tab before unterminated quote")]
#[test_case("#_9unknown \t\"x\"", "tagged string literals require Smithy 2.1"; "unknown valid tag name")]
fn distinguishes_tagged_string_prefixes(value: &str, message: &str) {
    let prefix = "$version: \"2.0\"\nmetadata a = ";
    let error = parse_document(&format!("{prefix}{value}")).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(error.span, prefix.len()..prefix.len() + 1);
}

#[test_case("2.1"; "gated minor")]
#[test_case("3"; "unsupported major")]
fn rejects_unsupported_versions_after_other_controls(version: &str) {
    let source = format!("$future: true\n$version: \"{version}\"");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "unsupported Smithy version");
    assert_eq!(&source[error.span], format!("\"{version}\""));
}

#[test_case("["; "unterminated array")]
#[test_case(r#""2\q""#; "invalid escape")]
fn rejects_invalid_version_string_at_the_value(value: &str) {
    let prefix = "$version: ";
    let error = parse_document(&format!("{prefix}{value}")).unwrap_err();
    assert_eq!(
        (error.message, error.span),
        (
            "expected quoted version string",
            prefix.len()..prefix.len() + value.len()
        )
    );
}

#[test_case("1 name: String", "1", "expected member name"; "integer without dot")]
#[test_case("1.5 name: String", "1.5", "expected member name"; "decimal")]
#[test_case("1 . name: String", "1", "expected member name"; "space before dot")]
#[test_case("42.\tname: String", "42", "member indexes require Smithy 2.1"; "tab after dot")]
#[test_case("-1. name: String", "-1", "expected member name"; "negative index")]
#[test_case("0. name: String", "0", "expected member name"; "zero index")]
#[test_case("01. name: String", "01", "expected member name"; "leading zero")]
#[test_case("1.name: String", "1", "expected member name"; "missing space after dot")]
#[test_case("1.\nname: String", "1", "expected member name"; "newline after dot")]
#[test_case("1.5. name: String", "1.5", "expected member name"; "fractional index")]
#[test_case("1e+2. name: String", "1e+2", "expected member name"; "exponent index")]
fn distinguishes_member_index_prefixes(member: &str, token: &str, message: &str) {
    let prefix = "$version: \"2.0\"\nnamespace demo\nstructure S { ";
    let source = format!("{prefix}{member} }}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(error.span, prefix.len()..prefix.len() + token.len());
    assert_eq!(&source[error.span], token);
}

#[test_case("$", r#""\q""#, ": 1"; "invalid escape in control key")]
#[test_case("metadata ", "\"\"\"\nkey\"\"\"", " = 1"; "text block metadata key")]
#[test_case("metadata x = { ", "1", ": 1 }"; "numeric object key")]
fn rejects_invalid_keys_at_the_key(prefix: &str, key: &str, suffix: &str) {
    let source = format!("{prefix}{key}{suffix}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "expected identifier or quoted key");
    assert_eq!(error.span, prefix.len()..prefix.len() + key.len());
}

#[test_case("names: [String]", "inline collections require Smithy 2.1"; "inline list")]
#[test_case("names: {String: String}", "inline collections require Smithy 2.1"; "inline map")]
fn gates_new_member_syntax(member: &str, message: &str) {
    let source = format!("$version: \"2.0\"\nnamespace demo\nstructure S {{ {member} }}");
    assert_eq!(parse_document(&source).unwrap_err().message, message);
}
