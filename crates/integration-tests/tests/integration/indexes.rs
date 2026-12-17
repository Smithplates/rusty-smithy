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
const PROTOCOL: &str = include_str!("../../fixtures/protocol-index/indexed.smithy");
const ELIDED: &str = include_str!("../../fixtures/protocol-index/elided.smithy");
const ELIDED_JSON: &str = include_str!("../../fixtures/protocol-index/elided.json");
const SHORT: &str = include_str!("../../fixtures/indexes/shorthand.smithy");
const EXPLICIT: &str = include_str!("../../fixtures/indexes/explicit.smithy");

#[test_case(false; "indexed elision first")]
#[test_case(true; "explicit member first")]
fn reconciles_indexed_bindings_like_java(reverse: bool) {
    let protocol = parse_document(PROTOCOL).unwrap();
    let bindings =
        parse_document(include_str!("../../fixtures/reconcile/bindings.smithy")).unwrap();
    let elided = indexed(include_str!("../../fixtures/reconcile/elided.smithy"), "1");
    let explicit =
        parse_document(include_str!("../../fixtures/reconcile/explicit.smithy")).unwrap();
    let mut files = [
        ("protocol", &protocol),
        ("bindings", &bindings),
        ("elided", &elided),
        ("explicit", &explicit),
    ];
    if reverse {
        files.reverse();
    }
    let model = assemble(&files).unwrap();
    let java = rusty_smithy_serialization::from_json_ast(include_str!(
        "../../fixtures/reconcile/bound.json"
    ))
    .unwrap();
    assert_eq!(model, java);
    assert_eq!(
        model.shapes["example#Request"].members()[0].target,
        "example.bound#Key"
    );
    assert_eq!(
        model.traits["example#Request$id"]["smithy.protocols#idx"],
        MetadataValue::Number("1".into())
    );
}

#[test_case("structure S { 1. x: String }", "1", false; "matching index shorthand first")]
#[test_case("structure S { 1. x: String }", "1", true; "matching index explicit first")]
#[test_case("structure S { 1. x: String }", "2", false; "conflict shorthand first")]
#[test_case("structure S { 1. x: String }", "2", true; "conflict explicit first")]
#[test_case("resource R {identifiers: {x: String}}\nstructure S for R { 1. $x }", "2", false; "conflict elision first")]
#[test_case("resource R {identifiers: {x: String}}\nstructure S for R { 1. $x }", "2", true; "conflict elision last")]
fn reconciles_indexes_on_repeated_shapes(body: &str, explicit: &str, reverse: bool) {
    let protocol = parse_document(PROTOCOL).unwrap();
    let short = indexed(
        &format!("$version: \"2.1\"\nnamespace example\n{body}"),
        "1",
    );
    let long = parse_document(&format!("$version: \"2.0\"\nnamespace example\nuse smithy.protocols#idx\nstructure S {{ @idx({explicit}) x: String }}")).unwrap();
    let mut files = [("short", &short), ("long", &long), ("protocol", &protocol)];
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    if explicit == "1" {
        let model = report.model.unwrap();
        assert_eq!(
            model.traits["example#S$x"]["smithy.protocols#idx"],
            MetadataValue::Number("1".into())
        );
    } else {
        assert!(report.model.is_none());
        let conflict = &report.diagnostics[0];
        assert_eq!(
            conflict.kind,
            DiagnosticKind::TraitConflict {
                target: "example#S$x".into(),
                trait_id: "smithy.protocols#idx".into(),
            }
        );
        assert_eq!(conflict.primary.source, files[1].0);
        assert_eq!(conflict.related.as_ref().unwrap().source, files[0].0);
    }
}

#[test_case("2.0", "1"; "explicit 2.0")]
#[test_case("2", "1"; "bare 2")]
#[test_case("2.1", "\"2.1\""; "public 2.1 gate")]
fn rejects_public_shorthand(version: &str, expected: &str) {
    let source = SHORT.replace("2.1", version);
    assert_eq!(&source[parse_document(&source).unwrap_err().span], expected);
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
        ShapeKind::Operation(properties) => match &mut properties[0].kind {
            Property::Input(OperationIo::Inline(shape))
            | Property::Output(OperationIo::Inline(shape)) => &mut shape.kind,
            _ => panic!("expected inline structure"),
        },
        kind => kind,
    };
    let ShapeKind::Structure { members, .. } = kind else {
        panic!("expected structure")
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

#[test_case("for Item"; "identifier and output property")]
#[test_case("with [Keys]"; "index on consuming member only")]
#[test_case("for Item with [Keys]"; "matching resource and mixin")]
fn indexed_elisions_match_explicit_targets_and_java(binding: &str) {
    let protocol = parse_document(PROTOCOL).unwrap();
    let source = ELIDED.replace("for Item with [Keys]", binding);
    let shorthand = indexed(&source, "1");
    let explicit = parse_document(
        &source
            .replace("\"2.1\"", "\"2.0\"")
            .replace("1. $id", "@idx(1) id: String")
            .replace("$title", "title: String"),
    )
    .unwrap();
    let model = assemble(&[("api", &shorthand), ("protocol", &protocol)]).unwrap();
    assert_eq!(
        model,
        assemble(&[("protocol", &protocol), ("explicit", &explicit)]).unwrap()
    );
    let mut expected = rusty_smithy_serialization::from_json_ast(ELIDED_JSON).unwrap();
    if binding == "for Item" {
        drop(expected.inherited.remove("example#ReadInput$id"));
        // The Java fixture uses both bindings. A resource alone adds no mixin edge.
        assert_eq!(
            expected.mixins.remove("example#ReadInput").unwrap(),
            ["example#Keys"]
        );
    }
    assert_eq!(model, expected);
    assert_eq!(
        model.traits["example#ReadInput$id"]["smithy.protocols#idx"],
        MetadataValue::Number("1".into())
    );
    assert!(!model.traits.contains_key("example#Keys$id"));
    assert_eq!(
        rusty_smithy_serialization::from_json_ast(&to_json_ast(&model).unwrap()).unwrap(),
        model
    );
}

#[test_case("2", &DiagnosticKind::IndexGap("example#ReadInput$id".into(), 1, 1); "gap on consumed mixin member")]
#[test_case("65536", &DiagnosticKind::IndexRange("example#ReadInput$id".into()); "out of range on consumed mixin member")]
fn invalid_elided_shorthand_points_to_digits(digits: &str, expected: &DiagnosticKind) {
    let source = ELIDED.replace("1. $id", &format!("{digits}. $id"));
    let doc = indexed(&source, digits);
    let protocol = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("api", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(report.model.is_none());
    assert_eq!(&error.kind, expected);
    assert_eq!(error.primary.source, "api");
    assert_eq!(&source[error.primary.span.clone()], digits);
}

#[test_case("structure Record for Item {$id @smithy.protocols#idx(1) other: String}", "record"; "local resource elision")]
#[test_case("structure Record with [Keys] {$id @smithy.protocols#idx(1) other: String}", "record"; "local mixin elision")]
#[test_case("structure Record with [Keys] {@smithy.protocols#idx(1) other: String}", "keys"; "inherited resource elision")]
fn missing_index_marks_elision(body: &str, file: &str) {
    let header = "$version: \"2.0\"\nnamespace example\n";
    let source = format!("{header}{body}");
    let base = format!(
        "{header}resource Item {{identifiers: {{id: String}}}}\n@mixin structure Keys for Item {{$id}}"
    );
    let record = parse_document(&source).unwrap();
    let keys = parse_document(&base).unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[
        ("record", &record),
        ("keys", &keys),
        ("protocol", &protocol),
    ]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::MissingIndex("example#Record$id".into())
    );
    assert_eq!(error.primary.source, file);
    let input = if file == "record" { source } else { base };
    assert_eq!(&input[error.primary.span.clone()], "$id");
}

#[test_case("", "1"; "shorthand alone")]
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
fn overflow_is_located_before_protocol_validation(digits: &str) {
    let source = SHORT.replace("1. name", &format!("{digits}. name"));
    let doc = indexed(&source, digits);
    let report = assemble_with_diagnostics(&[("doc", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected overflow")
    };
    assert_eq!(error.kind, DiagnosticKind::InvalidMemberIndex);
    assert_eq!(&source[error.primary.span.clone()], digits);
}

#[test_case("2147483647"; "signed maximum outside wire range")]
#[test_case("65536"; "first index outside wire range")]
fn checks_shorthand_wire_range_after_lowering(digits: &str) {
    let source = SHORT.replace("1. name", &format!("{digits}. name"));
    let doc = indexed(&source, digits);
    let idx = parse_document(IDX).unwrap();
    let report = assemble_with_diagnostics(&[("idx", &idx), ("doc", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected range error")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::IndexRange("example#Record$name".into())
    );
    assert_eq!(&source[error.primary.span.clone()], digits);
}

#[test_case(include_str!("../../fixtures/protocol-index/duplicate.smithy"), &[DiagnosticKind::DuplicateIndex("example#Value$text".into(), 1)]; "duplicate by name")]
#[test_case(include_str!("../../fixtures/protocol-index/gap.smithy"), &[DiagnosticKind::IndexGap("example#Record$first".into(), 1, 1), DiagnosticKind::IndexGap("example#Record$next".into(), 3, 4)]; "two gaps")]
#[test_case(include_str!("../../fixtures/protocol-index/range.smithy"), &[DiagnosticKind::IndexRange("example#Record$name".into()), DiagnosticKind::IndexRange("example#Record$value".into())]; "range endpoints")]
#[test_case(include_str!("../../fixtures/protocol-index/mixin-selector.smithy"), &[DiagnosticKind::IndexTarget("example#Named$name".into())]; "mixin selector")]
#[test_case(include_str!("../../fixtures/protocol-index/mixin.smithy"), &[DiagnosticKind::MissingIndex("example#Record$name".into())]; "inherited member")]
#[test_case(include_str!("../../fixtures/protocol-index/missing.smithy"), &[DiagnosticKind::MissingIndex("example#Record$value".into())]; "missing member")]
#[test_case(include_str!("../../fixtures/protocol-index/success.smithy"), &[]; "out of order")]
#[test_case(include_str!("../../fixtures/protocol-index/service.smithy"), &[DiagnosticKind::MissingIndex("example#Value$text".into())]; "service through list")]
#[test_case(include_str!("../../fixtures/protocol-index/events.smithy"), &[]; "indexed event stream service")]
#[test_case(ELIDED, &[]; "indexed resource with consumed mixin")]
#[test_case(include_str!("../../fixtures/protocol-index/elided-mixin.smithy"), &[DiagnosticKind::IndexTarget("example#More$name".into())]; "index on elided mixin declaration")]
#[test_case(include_str!("../../fixtures/protocol-index/elided-invalid.smithy"), &[
    DiagnosticKind::DuplicateIndex("example#Duplicate$name".into(), 1),
    DiagnosticKind::IndexGap("example#Gap$name".into(), 1, 1),
    DiagnosticKind::MissingIndex("example#Missing$id".into())
]; "duplicate gap and missing on elisions")]
fn matches_java_protocol_diagnostics(source: &str, expected: &[DiagnosticKind]) {
    // The public parser still gates 2.1. Use equivalent explicit applications.
    let explicit = source
        .replace("\"2.1\"", "\"2.0\"")
        .replace("1. ", "@smithy.protocols#idx(1) ")
        .replace("2. ", "@smithy.protocols#idx(2) ")
        .replace("5. ", "@smithy.protocols#idx(5) ");
    let doc = parse_document(&explicit).unwrap();
    let idx = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[("idx", &idx), ("doc", &doc)]);
    assert_eq!(
        report.model.is_some(),
        expected.is_empty(),
        "{:?}",
        report.diagnostics
    );
    if let Some(model) = report.model {
        assert_eq!(
            rusty_smithy_serialization::from_json_ast(&to_json_ast(&model).unwrap()).unwrap(),
            model
        );
    }
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        expected
    );
}

#[test]
fn rejects_indexed_outside_service() {
    let doc =
        parse_document("namespace example\n@smithy.protocols#indexed structure Data {}").unwrap();
    let idx = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[("idx", &idx), ("doc", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::IndexedTarget("example#Data".into())
    );
}

#[test]
fn shorthand_requires_external_protocol_definition() {
    let doc = indexed(SHORT, "1");
    let report = assemble_with_diagnostics(&[("short", &doc)]);
    assert!(report.model.is_none());
    assert!(report.diagnostics.iter().any(|d| d.kind
        == DiagnosticKind::UnknownTrait("smithy.protocols#idx".into())
        && &SHORT[d.primary.span.clone()] == "1"));
}

#[test_case("@idx(1) string Name", "example#Name"; "root")]
#[test_case("list Values { @idx(1) member: String }", "example#Values$member"; "collection")]
#[test_case("enum Option { @idx(1) A }", "example#Option$A"; "enumeration")]
fn rejects_ineligible_index_targets(body: &str, id: &str) {
    let source = format!("$version: \"2.0\"\nnamespace example\nuse smithy.protocols#idx\n{body}");
    let doc = parse_document(&source).unwrap();
    let idx = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[("idx", &idx), ("doc", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert_eq!(error.kind, DiagnosticKind::IndexTarget(id.into()));
    assert_eq!(&source[error.primary.span.clone()], "@idx(1)");
}

#[test_case("@eventHeader header: String"; "header")]
#[test_case("@eventPayload body: String"; "payload")]
#[test_case("data: Data"; "streaming blob")]
#[test_case("stream: Events"; "streaming union")]
fn missing_index_exemptions(member: &str) {
    let source = format!(
        "$version: \"2.0\"\nnamespace example\nuse smithy.protocols#idx\n@streaming blob Data\n@streaming union Events {{ event: Record }}\nstructure Record {{ @idx(1) name: String {member} }}"
    );
    let doc = parse_document(&source).unwrap();
    let idx = parse_document(IDX).unwrap();
    let model = assemble(&[("idx", &idx), ("doc", &doc)]).unwrap();
    assert_eq!(
        rusty_smithy_serialization::from_json_ast(&to_json_ast(&model).unwrap()).unwrap(),
        model
    );
}

#[test]
fn missing_inherited_index_points_at_defining_file() {
    let base = "namespace base\n@mixin structure Fields { name: String }";
    let fields = parse_document(base).unwrap();
    let record = parse_document("namespace example\nstructure Record with [base#Fields] { @smithy.protocols#idx(1) value: String }").unwrap();
    let idx = parse_document(IDX).unwrap();
    let report =
        assemble_with_diagnostics(&[("idx", &idx), ("record", &record), ("fields", &fields)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected missing index")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::MissingIndex("example#Record$name".into())
    );
    assert_eq!(error.primary.source, "fields");
    assert_eq!(&base[error.primary.span.clone()], "name");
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
