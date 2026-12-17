//! Member index assembly before the public 2.1 version gate opens.

use rusty_smithy_ast::{
    Document, OperationIo, OperationPropertyKind as Property, ShapeKind, SpannedText, StatementKind,
};
use rusty_smithy_interpreter::{
    DiagnosticKind, MetadataValue, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::to_json_ast;
use test_case::test_case;

const IDX: &str = include_str!("../../fixtures/indexes/idx.smithy");
const SHORT: &str = include_str!("../../fixtures/indexes/shorthand.smithy");
const EXPLICIT: &str = include_str!("../../fixtures/indexes/explicit.smithy");

#[test_case("2.0"; "explicit 2.0")]
#[test_case("2"; "bare 2")]
fn rejects_public_shorthand(version: &str) {
    let source = SHORT.replace("2.1", version);
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "member indexes require Smithy 2.1");
    assert_eq!(&source[error.span], "1");
}

// Supply the preview parser's AST at the public interpreter boundary. Keep
// every byte offset identical by masking the index with spaces.
fn indexed(source: &str, digits: &str) -> Document {
    let marker = format!("{digits}. ");
    let start = source.find(&marker).unwrap();
    let masked = source
        .replace("2.1\"", "2.0\"")
        .replacen(&marker, &" ".repeat(marker.len()), 1);
    let mut document = parse_document(&masked).unwrap();
    let StatementKind::Shape(shape) = &mut document.statements.last_mut().unwrap().kind else {
        panic!("expected shape")
    };
    let kind = match &mut shape.kind {
        ShapeKind::Operation { properties, .. } => match &mut properties[0].kind {
            Property::Input(OperationIo::Inline(shape))
            | Property::Output(OperationIo::Inline(shape)) => &mut shape.kind,
            _ => panic!("expected inline structure"),
        },
        kind => kind,
    };
    let (ShapeKind::Structure { members, .. }
    | ShapeKind::List { members, .. }
    | ShapeKind::Map { members, .. }
    | ShapeKind::Union { members, .. }) = kind
    else {
        panic!("expected aggregate")
    };
    members[0].index = Some(SpannedText {
        value: digits.into(),
        span: start..start + digits.len(),
    });
    document
}

#[test_case("input", "ReadInput"; "generated request")]
#[test_case("output", "ReadOutput"; "generated response")]
fn lowers_inline_index(role: &str, name: &str) {
    let source = format!(
        "$version: \"2.1\"\nnamespace example\noperation Read {{ {role} := {{ 1. code: String }} }}"
    );
    let doc = indexed(&source, "1");
    let idx = parse_document(IDX).unwrap();
    let model = assemble(&[("idx", &idx), ("api", &doc)]).unwrap();
    assert_eq!(
        model.traits[&format!("example#{name}$code")]["smithy.protocols#idx"],
        MetadataValue::Number("1".into())
    );
    let json = to_json_ast(&model).unwrap();
    assert_eq!(
        rusty_smithy_serialization::from_json_ast(&json).unwrap(),
        model
    );
}

#[test]
fn matches_java_and_explicit_trait() {
    let idx = parse_document(IDX).unwrap();
    let explicit = parse_document(EXPLICIT).unwrap();
    let short = indexed(SHORT, "1");
    let model = assemble(&[("idx", &idx), ("short", &short)]).unwrap();
    assert_eq!(
        model,
        assemble(&[("idx", &idx), ("explicit", &explicit)]).unwrap()
    );
    assert_eq!(
        to_json_ast(&model).unwrap(),
        include_str!("../../fixtures/indexes/model.json")
    );
}

#[test_case("", "2147483647"; "maximum signed value")]
#[test_case("@smithy.protocols#idx(1)", "1"; "equal absolute application")]
#[test_case("@idx(1)", "1"; "equal imported application")]
fn coalesces_matching_indexes(annotation: &str, digits: &str) {
    let source = EXPLICIT
        .replace("@required", annotation)
        .replace("@idx(1)\n    name", &format!("{digits}. name"));
    let doc = indexed(&source, digits);
    let idx = parse_document(IDX).unwrap();
    let model = assemble(&[("idx", &idx), ("doc", &doc)]).unwrap();
    assert_eq!(
        model.traits["example#Record$name"]["smithy.protocols#idx"],
        MetadataValue::Number(digits.into())
    );
}

#[test_case("2147483648"; "first out of range")]
#[test_case("99999999999999999999999999999"; "unbounded digits")]
#[test_case("+1"; "leading plus")]
#[test_case("01"; "leading zero")]
fn invalid_index_is_located_before_protocol_validation(digits: &str) {
    let source = SHORT.replace("1. name", &format!("{digits}. name"));
    let doc = indexed(&source, digits);
    let files = [("doc", &doc)];
    let fail_fast = assemble(&files).unwrap_err();
    assert_eq!(
        fail_fast.message,
        DiagnosticKind::InvalidMemberIndex.to_string()
    );
    assert_eq!(&source[fail_fast.span], digits);

    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected invalid member index")
    };
    assert_eq!(error.kind, DiagnosticKind::InvalidMemberIndex);
    assert_eq!(&source[error.primary.span.clone()], digits);
}

#[test_case("structure Record", "name: Missing", ""; "structure")]
#[test_case("list L", "member: Missing", ""; "list")]
#[test_case("map M", "key: Missing value: String", ""; "map")]
#[test_case("union U", "name: Missing", ""; "union")]
#[test_case("operation O { input :=", "name: Missing", " }"; "inline input")]
fn reports_unknown_trait_before_index_overflow(shape: &str, members: &str, suffix: &str) {
    assert_trait_error_before_index_overflow_and_unknown_target(
        shape,
        members,
        suffix,
        "@missing",
        "missing",
        &DiagnosticKind::UnknownTrait("example#missing".into()),
    );
}

#[test_case(
    "@documentation(\"first\") @documentation(\"second\")",
    "@documentation(\"second\")",
    &DiagnosticKind::TraitConflict {
        target: "example#Record$name".into(),
        trait_id: "smithy.api#documentation".into(),
    };
    "deferred trait conflict"
)]
fn reports_trait_conflict_before_index_overflow(
    annotations: &str,
    trait_error_span: &str,
    trait_error: &DiagnosticKind,
) {
    assert_trait_error_before_index_overflow_and_unknown_target(
        "structure Record",
        "name: Missing",
        "",
        annotations,
        trait_error_span,
        trait_error,
    );
}

fn assert_trait_error_before_index_overflow_and_unknown_target(
    shape: &str,
    members: &str,
    suffix: &str,
    annotations: &str,
    trait_error_span: &str,
    trait_error: &DiagnosticKind,
) {
    let digits = "2147483648";
    let source = format!(
        "$version: \"2.1\"\nnamespace example\n{shape} {{ {annotations} {digits}. {members} }}{suffix}"
    );
    let doc = indexed(&source, digits);
    let files = [("doc", &doc)];

    let error = assemble(&files).unwrap_err();
    assert_eq!(error.message, trait_error.to_string());
    assert_eq!(&source[error.span], trait_error_span);

    let report = assemble_with_diagnostics(&files);
    let [annotation, overflow, target] = report.diagnostics.as_slice() else {
        panic!("expected trait error, overflow and unknown target")
    };
    assert_eq!(&annotation.kind, trait_error);
    assert_eq!(&source[annotation.primary.span.clone()], trait_error_span);
    assert_eq!(overflow.kind, DiagnosticKind::InvalidMemberIndex);
    assert_eq!(&source[overflow.primary.span.clone()], digits);
    assert_eq!(
        target.kind,
        DiagnosticKind::UnknownTarget("example#Missing".into())
    );
    assert_eq!(&source[target.primary.span.clone()], "Missing");
}

#[test]
fn conflicting_explicit_index_has_both_spans() {
    let source = EXPLICIT.replace("name:", "2. name:");
    let doc = indexed(&source, "2");
    let idx = parse_document(IDX).unwrap();
    let report = assemble_with_diagnostics(&[("idx", &idx), ("doc", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected conflict")
    };
    assert!(matches!(error.kind, DiagnosticKind::TraitConflict { .. }));
    assert_eq!(&source[error.primary.span.clone()], "2");
    assert_eq!(
        &source[error.related.as_ref().unwrap().span.clone()],
        "@idx(1)"
    );
}
