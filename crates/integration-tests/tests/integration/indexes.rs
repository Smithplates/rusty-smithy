//! Member index assembly before the public 2.1 version gate opens.

use rusty_smithy_ast::{
    Document, OperationIo, OperationPropertyKind as Property, ShapeKind, SpannedText, StatementKind,
};
use rusty_smithy_interpreter::{
    DiagnosticKind, MetadataValue, ResolvedShape, assemble, assemble_with_diagnostics,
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

#[test_case(false, false; "disconnected input last")]
#[test_case(true, false; "disconnected input first")]
#[test_case(false, true; "reachable member last")]
#[test_case(true, true; "reachable member first")]
fn requires_a_concrete_index_path(reverse: bool, reachable: bool) {
    let protocol = parse_document(PROTOCOL).unwrap();
    let header = "$version: \"2.0\"\nnamespace example\n";
    let doc = |body: &str| parse_document(&format!("{header}{body}")).unwrap();
    let full = "structure I {x: String}";
    let (a, b) = if reachable {
        (
            doc(
                "@smithy.protocols#indexed service S {operations: [O]}\noperation O {input: I}\nstructure I {}",
            ),
            doc(full),
        )
    } else {
        (
            doc("@smithy.protocols#indexed service S {operations: [O]}\noperation O {}"),
            doc("service S {}\noperation O {input: I}\nstructure I {x: String}"),
        )
    };
    let mut files = [("a", &a), ("b", &b), ("protocol", &protocol)];
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    assert_eq!(report.diagnostics.len(), 2, "{report:?}");
    let errors: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.kind == DiagnosticKind::MissingIndex("example#I$x".into()))
        .collect();
    assert_eq!(errors.len(), usize::from(reachable), "{report:?}");
    if reachable {
        assert_eq!(errors[0].primary.source, "b");
        assert_eq!(
            &format!("{header}{full}")[errors[0].primary.span.clone()],
            "x"
        );
    }
}

#[test_case("S", false; "indexed service grows on repeat")]
#[test_case("S", true; "indexed service shrinks on repeat")]
#[test_case("O", false; "operation gains indexed input")]
#[test_case("O", true; "operation loses indexed input")]
fn checks_indexes_in_both_service_closures(repeated: &str, reverse: bool) {
    let protocol = parse_document(PROTOCOL).unwrap();
    let header = "$version: \"2.0\"\nnamespace example\n";
    let (empty, service) = if repeated == "S" {
        (
            "@smithy.protocols#indexed service S {}",
            "service S {operations: [O]}",
        )
    } else {
        (
            "@smithy.protocols#indexed service S {operations: [O]}\noperation O {}",
            "",
        )
    };
    let empty = parse_document(&format!("{header}{empty}")).unwrap();
    let source =
        format!("{header}{service}\noperation O {{input: Input}}\nstructure Input {{x: String}}");
    let full = parse_document(&source).unwrap();
    let mut files = [("empty", &empty), ("full", &full), ("protocol", &protocol)];
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    let [incompatible, missing] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        incompatible.kind,
        DiagnosticKind::IncompatibleShape(format!("example#{repeated}"))
    );
    assert_eq!(
        missing.kind,
        DiagnosticKind::MissingIndex("example#Input$x".into())
    );
    assert_eq!(missing.primary.source, "full");
    assert_eq!(&source[missing.primary.span.clone()], "x");
}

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

#[test_case(false; "resolved target")]
#[test_case(true; "empty target")]
fn constructed_model_requires_index_with_or_without_target(empty: bool) {
    let doc = parse_document(
        "namespace example\nstructure S { @smithy.protocols#idx(1) id: String \
         @smithy.protocols#idx(2) other: String }",
    )
    .unwrap();
    let idx = parse_document(IDX).unwrap();
    let mut model = assemble(&[("idx", &idx), ("doc", &doc)]).unwrap();
    drop(model.traits.remove("example#S$other"));
    if empty {
        let Some(ResolvedShape::Structure(members)) = model.shapes.get_mut("example#S") else {
            panic!("expected structure");
        };
        members[1].target.clear();
    }
    assert_eq!(
        model.validate_indexes(),
        Err(DiagnosticKind::MissingIndex("example#S$other".into()))
    );
}

#[test_case("Missing", &DiagnosticKind::UnknownTarget("example#Missing".into()); "unknown field target")]
#[test_case("Op", &DiagnosticKind::InvalidRelationship { property: "identifiers", target: "example#Op".into() }; "operation field target")]
fn unresolved_resource_field_does_not_require_index(target: &str, expected: &DiagnosticKind) {
    let source = format!(
        "namespace example\nuse smithy.protocols#idx\noperation Op {{}}\n\
         resource R {{ identifiers: {{ id: {target} }} }}\n\
         structure S for R {{ $id @idx(1) other: String }}"
    );
    let doc = parse_document(&source).unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let files = [("protocol", &protocol), ("doc", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(&error.kind, expected);
    assert_eq!(error.primary.source, "doc");
    assert_eq!(&source[error.primary.span.clone()], target);
    assert_eq!(assemble(&files).unwrap_err(), error.clone().into());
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
    assert_missing_index_location(
        PROTOCOL,
        &source,
        &[("keys", &base)],
        "example#Record$id",
        (file, "$id"),
    );
}

#[test_case(""; "shorthand alone")]
#[test_case("@smithy.protocols#idx(1)"; "equal absolute application")]
#[test_case("@idx(1)"; "equal imported application")]
fn coalesces_matching_indexes(annotation: &str) {
    let source = EXPLICIT
        .replace("@required", annotation)
        .replace("@idx(1)\n    name", "1. name");
    let doc = indexed(&source, "1");
    let idx = parse_document(IDX).unwrap();
    let model = assemble(&[("idx", &idx), ("doc", &doc)]).unwrap();
    assert_eq!(
        model.traits["example#Record$name"]["smithy.protocols#idx"],
        MetadataValue::Number("1".into())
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

#[test_case(include_str!("../../fixtures/protocol-index/service.smithy"), "example#Catalog"; "before checking service closure")]
#[test_case("namespace example\nuse smithy.protocols#indexed\n@mixin @indexed service Parent {}\nservice Child with [Parent] {}", "example#Parent"; "only at original mixin")]
fn rejects_numeric_indexed_in_idl(source: &str, target: &str) {
    let source = source.replace("@indexed", "@indexed(7)");
    let doc = parse_document(&source).unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::InvalidIndexedValue(target.into())
    );
    assert_eq!(error.primary.source, "doc");
    assert_eq!(&source[error.primary.span.clone()], "@indexed(7)");
}

#[test_case("", ""; "direct service")]
#[test_case(r#""smithy.api#mixin": {},"#, r#","example#Child": {"type": "service", "mixins": [{"target": "example#Parent"}]}"#; "only at original mixin")]
fn rejects_numeric_indexed_in_json(mixin: &str, consumer: &str) {
    let json = format!(
        r#"{{
        "smithy": "2.0",
        "shapes": {{
            "smithy.protocols#indexed": {{
                "type": "structure",
                "traits": {{"smithy.api#trait": {{"selector": "service"}}}}
            }},
            "example#Parent": {{
                "type": "service",
                "traits": {{{mixin} "smithy.protocols#indexed": 7}}
            }}{consumer}
        }}
    }}"#
    );
    assert_eq!(
        rusty_smithy_serialization::from_json_ast(&json).unwrap_err(),
        "indexed on example#Parent must be an object"
    );
}

#[test]
fn locates_overlapping_index_traits_independently() {
    let source = "$version: \"2.0\"\nnamespace example\nuse smithy.protocols#idx\nuse smithy.protocols#indexed\nstructure S { @idx(0) @indexed name: String }";
    let doc = parse_document(source).unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    let [selector, range] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(
        selector.kind,
        DiagnosticKind::IndexedTarget("example#S$name".into())
    );
    assert_eq!(&source[selector.primary.span.clone()], "@indexed");
    assert_eq!(
        range.kind,
        DiagnosticKind::IndexRange("example#S$name".into())
    );
    assert_eq!(&source[range.primary.span.clone()], "@idx(0)");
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

#[test_case("", "@eventHeader header: String"; "header")]
#[test_case("", "@eventPayload body: String"; "payload")]
#[test_case("@eventHeader header: String", ""; "inherited header")]
#[test_case("@eventPayload body: String", ""; "inherited payload")]
#[test_case("", "data: Data"; "streaming blob")]
#[test_case("", "stream: Events"; "streaming union")]
fn missing_index_exemptions(inherited: &str, local: &str) {
    let source = format!(
        "$version: \"2.0\"\nnamespace example\nuse smithy.protocols#idx\n@streaming blob Data\n@streaming union Events {{ event: Record }}\n@mixin structure Fields {{ {inherited} }}\nstructure Record with [Fields] {{ @idx(1) name: String {local} }}"
    );
    let doc = parse_document(&source).unwrap();
    let idx = parse_document(IDX).unwrap();
    let model = assemble(&[("idx", &idx), ("doc", &doc)]).unwrap();
    assert_eq!(
        rusty_smithy_serialization::from_json_ast(&to_json_ast(&model).unwrap()).unwrap(),
        model
    );
}

#[test_case("", "x: String", "y: String", "", &[]; "mixin alone")]
#[test_case("", "x: String", "@idx(1) y: String", "", &[DiagnosticKind::MissingIndex("example#A$x".into())]; "consumer index")]
#[test_case("", "x: String", "y: String", "operation Read { input: A }\n@indexed service Api { version: \"1\", operations: [Read] }", &[DiagnosticKind::MissingIndex("example#A$x".into()), DiagnosticKind::MissingIndex("example#A$y".into())]; "indexed service")]
#[test_case("for R", "$x", "y: String", "", &[]; "elided mixin alone")]
#[test_case("for R", "$x", "@idx(1) y: String", "", &[DiagnosticKind::MissingIndex("example#A$x".into())]; "elided mixin with consumer index")]
fn idl_mixin_index_stays_on_its_declaration(
    binding: &str,
    target: &str,
    member: &str,
    service: &str,
    missing: &[DiagnosticKind],
) {
    let source = format!(
        "namespace example\nuse smithy.protocols#idx\nuse smithy.protocols#indexed\n\
         resource R {{ identifiers: {{ x: String }} }}\n\
         @mixin structure Z {binding} {{ @idx(1) {target} }}\nstructure A with [Z] {{ {member} }}\n{service}"
    );
    let doc = parse_document(&source).unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    assert!(report.model.is_none());
    let (selector, missing_indexes) = report.diagnostics.split_last().unwrap();
    assert_eq!(
        selector.kind,
        DiagnosticKind::IndexTarget("example#Z$x".into())
    );
    assert_eq!(selector.primary.span.start, source.find("@idx(1)").unwrap());
    assert_eq!(&source[selector.primary.span.clone()], "@idx(1)");
    assert_eq!(
        missing_indexes
            .iter()
            .map(|d| d.kind.clone())
            .collect::<Vec<_>>(),
        missing
    );
}

fn assert_missing_index_location(
    protocol: &str,
    source: &str,
    mixins: &[(&str, &str)],
    member: &str,
    (file, token): (&str, &str),
) {
    let record = parse_document(source).unwrap();
    let protocol = parse_document(protocol).unwrap();
    let parsed: Vec<_> = mixins
        .iter()
        .map(|&(name, input)| (name, parse_document(input).unwrap()))
        .collect();
    let mut files = vec![("protocol", &protocol), ("record", &record)];
    files.extend(parsed.iter().map(|(name, doc)| (*name, doc)));
    let report = assemble_with_diagnostics(&files);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(error.kind, DiagnosticKind::MissingIndex(member.into()));
    assert_eq!(error.primary.source, file);
    let input = if file == "record" {
        source
    } else {
        mixins.iter().find(|(name, _)| *name == file).unwrap().1
    };
    let start = input.rfind(token).unwrap();
    assert_eq!(error.primary.span, start..start + token.len());
}

#[test]
fn json_mixin_index_does_not_activate_consumer() {
    let json = r#"{
        "smithy": "2.0",
        "shapes": {
            "smithy.protocols#idx": {
                "type": "integer",
                "traits": {"smithy.api#trait": {"selector": "structure > member"}}
            },
            "example#Z": {
                "type": "structure",
                "traits": {"smithy.api#mixin": {}},
                "members": {
                    "x": {"target": "smithy.api#String", "traits": {"smithy.protocols#idx": 1}}
                }
            },
            "example#A": {
                "type": "structure",
                "mixins": [{"target": "example#Z"}],
                "members": {"y": {"target": "smithy.api#String"}}
            }
        }
    }"#;
    assert_eq!(
        rusty_smithy_serialization::from_json_ast(json).unwrap_err(),
        "idx cannot target example#Z$x"
    );
}

#[test_case("base#A", "first"; "single parent")]
#[test_case("base#A, base#B, base#A", "second"; "repeated parent preserves later distinct span")]
fn missing_inherited_index_points_at_defining_file(parents: &str, expected_source: &str) {
    let first = "namespace base\n@mixin structure A { name: String }";
    let second = "namespace base\n@mixin structure B {\n    name: String\n}";
    assert_missing_index_location(
        IDX,
        &format!(
            "namespace example\nstructure Record with [{parents}] {{ @smithy.protocols#idx(1) value: String }}"
        ),
        &[("first", first), ("second", second)],
        "example#Record$name",
        (expected_source, "name"),
    );
}

#[test_case("data#Good broken#Bad", "", Some(("bad", "broken")), "good", "$id"; "unresolved later parent")]
#[test_case("broken#Bad data#Good", "", Some(("bad", "broken")), "good", "$id"; "unresolved earlier parent")]
#[test_case("data#Nested", "@mixin structure Nested with [Good broken#Bad] {}", Some(("bad", "broken")), "good", "$id"; "transitive recovery")]
#[test_case("data#Nested", "@mixin structure Nested with [Good] {id: Missing}", Some(("nested", "data")), "good", "$id"; "transitive unresolved local override")]
#[test_case("data#Nested", "@mixin structure Nested with [Good] {id: Key}", None, "nested", "id"; "transitive agreeing local override")]
#[test_case("data#Nested", "resource Bad {identifiers: {id: Missing}}\n@mixin structure Nested for Bad with [Good] {$id}", Some(("nested", "data")), "good", "$id"; "transitive failed resource elision")]
#[test_case("data#Nested", "@mixin structure Nested with [Good] {$id}", None, "nested", "$id"; "transitive successful mixin elision")]
#[test_case("data#Nested", "resource Other {identifiers: {other: String}}\n@mixin structure Nested for Other with [Good] {$id}", None, "nested", "$id"; "transitive mixin elision without matching resource field")]
#[test_case("data#Nested", "@mixin structure Nested for R with [Good] {$id}", None, "nested", "$id"; "transitive agreeing resource elision")]
#[test_case("data#Good data#Agree", "", None, "agree", "id"; "agreeing later parent")]
#[test_case("data#Agree data#Good", "", None, "good", "$id"; "reversed agreeing parents")]
fn diagnostics_follow_effective_member_origin(
    parents: &str,
    nested: &str,
    unknown: Option<(&str, &str)>,
    expected_source: &str,
    token: &str,
) {
    let record = format!(
        "namespace api\nstructure S with [{parents}] {{ @smithy.protocols#idx(1) value: String }}"
    );
    let good = "namespace data\n@private string Key\nresource R {identifiers: {id: Key}}\n\
                @mixin structure Good for R {$id}";
    let agree = "namespace data\n@mixin structure Agree {id: Key}";
    let bad = "namespace broken\n@mixin structure Bad {id: Missing}";
    let nested_source = format!("namespace data\n{nested}");
    let mut sources = vec![
        ("idx", IDX),
        ("record", &record),
        ("good", good),
        ("agree", agree),
    ];
    if unknown.is_some_and(|(file, _)| file == "bad") {
        sources.push(("bad", bad));
    }
    if !nested.is_empty() {
        sources.push(("nested", &nested_source));
    }
    let parsed: Vec<_> = sources
        .iter()
        .map(|&(name, source)| (name, parse_document(source).unwrap()))
        .collect();
    let files: Vec<_> = parsed.iter().map(|(name, doc)| (*name, doc)).collect();
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let mut locations = report.diagnostics;
    let source = |file| sources.iter().find(|(name, _)| *name == file).unwrap().1;
    if let Some((file, namespace)) = unknown {
        let kind = DiagnosticKind::UnknownTarget(format!("{namespace}#Missing"));
        let position = locations
            .iter()
            .position(|error| error.kind == kind)
            .unwrap();
        let error = locations.remove(position);
        assert_eq!(error.primary.source, file);
        assert_eq!(&source(file)[error.primary.span.clone()], "Missing");
    }
    let [privacy, index] = locations.as_slice() else {
        panic!("{locations:?}")
    };
    assert_eq!(
        privacy.kind,
        DiagnosticKind::PrivateTarget("data#Key".into())
    );
    assert_eq!(index.kind, DiagnosticKind::MissingIndex("api#S$id".into()));
    assert_eq!(index.primary, privacy.primary);
    let start = source(expected_source).rfind(token).unwrap();
    assert_eq!(privacy.primary.source, expected_source);
    assert_eq!(privacy.primary.span, start..start + token.len());
}

#[test_case("id: Missing", "$id @idx(1) other: String", true, ("mixin", "id"), &DiagnosticKind::MissingIndex("example#S$id".into()); "failed resource elision uses defining span")]
#[test_case("id: String", "$id @idx(1) other: String", false, ("doc", "$id"), &DiagnosticKind::MissingIndex("example#S$id".into()); "successful resource elision keeps local span")]
#[test_case("other: String", "$id @idx(1) other: String", false, ("doc", "$id"), &DiagnosticKind::MissingIndex("example#S$id".into()); "successful mixin elision keeps local span")]
#[test_case("id: Missing", "@idx(2) $id", true, ("doc", "@idx(2)"), &DiagnosticKind::IndexGap("example#S$id".into(), 1, 1); "failed resource elision keeps explicit index span")]
#[test_case("other: String", "id: Missing @idx(1) other: String", true, ("mixin", "id"), &DiagnosticKind::MissingIndex("example#S$id".into()); "failed explicit override uses defining span")]
#[test_case("other: String", "@idx(1) other: String id: String", false, ("doc", "id"), &DiagnosticKind::MissingIndex("example#S$id".into()); "successful explicit override keeps local span")]
#[test_case("other: String", "@idx(2) id: Missing", true, ("doc", "@idx(2)"), &DiagnosticKind::IndexGap("example#S$id".into(), 1, 1); "failed explicit override keeps explicit index span")]
fn direct_override_index_diagnostic_location(
    field: &str,
    members: &str,
    missing_target: bool,
    (file, token): (&str, &str),
    kind: &DiagnosticKind,
) {
    let source = format!(
        "namespace example\nuse smithy.protocols#idx\nresource R {{ identifiers: {{ {field} }} }}\n\
         structure S for R with [data#Good] {{ {members} }}"
    );
    let mixin = "namespace data\n@mixin structure Good { id: String }";
    let doc = parse_document(&source).unwrap();
    let good = parse_document(mixin).unwrap();
    let idx = parse_document(IDX).unwrap();
    let report = assemble_with_diagnostics(&[("idx", &idx), ("doc", &doc), ("mixin", &good)]);
    assert!(report.model.is_none());
    let (index, targets) = report.diagnostics.split_last().unwrap();
    if missing_target {
        let [error] = targets else {
            panic!("{report:?}");
        };
        assert_eq!(
            error.kind,
            DiagnosticKind::UnknownTarget("example#Missing".into())
        );
        assert_eq!(error.primary.source, "doc");
        assert_eq!(&source[error.primary.span.clone()], "Missing");
    } else {
        assert!(targets.is_empty(), "{report:?}");
    }
    assert_eq!(&index.kind, kind);
    assert_eq!(index.primary.source, file);
    let input = if file == "doc" { &source } else { mixin };
    let start = input.rfind(token).unwrap();
    assert_eq!(index.primary.span, start..start + token.len());
}

#[test_case("Key"; "agreeing private fallback")]
#[test_case("String"; "different public fallback")]
fn private_explicit_override_preserves_index_origin(inherited_target: &str) {
    let target = "data#Key";
    let source = format!(
        "namespace api\nstructure S for data#R with [data#Fields] {{\
         id: {target} @smithy.protocols#idx(1) other: String }}"
    );
    let data = format!(
        "namespace data\n@private string Key\nresource R {{identifiers: {{id: {inherited_target}}}}}\n\
         @mixin structure Fields for R {{$id}}"
    );
    let doc = parse_document(&source).unwrap();
    let fields = parse_document(&data).unwrap();
    let idx = parse_document(IDX).unwrap();
    let report = assemble_with_diagnostics(&[("idx", &idx), ("api", &doc), ("data", &fields)]);
    let [privacy, index] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(privacy.kind, DiagnosticKind::PrivateTarget(target.into()));
    assert_eq!(privacy.primary.source, "api");
    assert_eq!(&source[privacy.primary.span.clone()], target);
    assert_eq!(index.kind, DiagnosticKind::MissingIndex("api#S$id".into()));
    assert_eq!(index.primary.source, "data");
    assert_eq!(&data[index.primary.span.clone()], "$id");
}

#[test_case(false, "@idx(1)", None; "consumer apply completes inherited service closure")]
#[test_case(false, "@idx(2)", Some(("@idx(2)", DiagnosticKind::IndexGap("example#Request$name".into(), 1, 1))); "consumer apply locates inherited member gap")]
#[test_case(false, "", Some(("name", DiagnosticKind::MissingIndex("example#Request$name".into()))); "indexed service checks inherited operation")]
#[test_case(true, "", Some(("name", DiagnosticKind::MissingIndex("example#Request$name".into()))); "inherited indexed activates consumer closure")]
fn checks_indexes_through_inherited_service_operation(
    inherit_indexed: bool,
    annotation: &str,
    expected: Option<(&str, DiagnosticKind)>,
) {
    let (policy, consumer) = if inherit_indexed {
        ("@indexed", "")
    } else {
        ("", "@indexed")
    };
    let application = if annotation.is_empty() {
        String::new()
    } else {
        format!("apply Request$name {annotation}")
    };
    let source = format!(
        r#"$version: "2.0"
namespace example
use smithy.protocols#idx
use smithy.protocols#indexed
@mixin structure Fields {{ name: String }}
structure Request with [Fields] {{}}
operation Read {{ input: Request }}
@mixin {policy} service Policy {{}}
@mixin service Routes {{ operations: [Read] }}
{consumer} service Api with [Policy, Routes] {{}}
{application}"#
    );
    let doc = parse_document(&source).unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    if let Some((span, kind)) = expected {
        assert!(report.model.is_none());
        let [error] = report.diagnostics.as_slice() else {
            panic!("{:?}", report.diagnostics);
        };
        assert_eq!(error.kind, kind);
        assert_eq!(error.primary.source, "doc");
        assert_eq!(&source[error.primary.span.clone()], span);
    } else {
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        let model = report.model.unwrap();
        assert_eq!(
            rusty_smithy_serialization::from_json_ast(&to_json_ast(&model).unwrap()).unwrap(),
            model
        );
    }
}

#[test_case(r#","example#Request$name":{"type":"apply","traits":{"smithy.protocols#idx":1}}"#, None; "apply completes inherited service closure")]
#[test_case("", Some("missing idx on example#Request$name"); "inherited policy requires an index")]
fn json_checks_indexes_after_mixin_and_apply_expansion(application: &str, expected: Option<&str>) {
    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{
            "smithy.protocols#idx":{{"type":"integer","traits":{{"smithy.api#trait":{{}}}}}},
            "smithy.protocols#indexed":{{"type":"structure","traits":{{"smithy.api#trait":{{}}}}}},
            "example#Fields":{{"type":"structure","traits":{{"smithy.api#mixin":{{}}}},
                "members":{{"name":{{"target":"smithy.api#String"}}}}}},
            "example#Request":{{"type":"structure","mixins":[{{"target":"example#Fields"}}]}},
            "example#Read":{{"type":"operation","input":{{"target":"example#Request"}}}},
            "example#Policy":{{"type":"service",
                "traits":{{"smithy.api#mixin":{{}},"smithy.protocols#indexed":{{}}}}}},
            "example#Api":{{"type":"service","mixins":[{{"target":"example#Policy"}}],
                "operations":[{{"target":"example#Read"}}]}}{application}
        }}}}"#
    );
    let result = rusty_smithy_serialization::from_json_ast(&json);
    if let Some(expected) = expected {
        assert_eq!(result.unwrap_err(), expected);
    } else {
        let model = result.unwrap();
        assert_eq!(
            model.traits["example#Request$name"]["smithy.protocols#idx"],
            MetadataValue::Number("1".into())
        );
    }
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
