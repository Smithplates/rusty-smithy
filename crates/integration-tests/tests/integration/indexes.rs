//! Member index assembly before the public 2.1 version gate opens.

use std::fmt::Write as _;

use rusty_smithy_ast::{
    Document, NodeKind, OperationIo, OperationPropertyKind as Property, ShapeKind, SpannedText,
    StatementKind,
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

#[test_case(false, ""; "private mixin provider first")]
#[test_case(true, ""; "private mixin provider last")]
#[test_case(false, "output:b#U"; "independent path provider first")]
#[test_case(true, "output:b#U"; "independent path provider last")]
fn requires_an_eligible_index_path(reverse: bool, output: &str) {
    let protocol = parse_document(PROTOCOL).unwrap();
    let provider =
        parse_document("namespace b\n@private @mixin structure Hide {}\nstructure P {}").unwrap();
    let other = parse_document("namespace b\nstructure P {x:String}").unwrap();
    let source = "namespace b\nstructure T with [Hide] {u:U}\nstructure U {x:String}";
    let target = parse_document(source).unwrap();
    let service = parse_document(&format!(
        "namespace a\n@smithy.protocols#indexed service S {{operations:[O]}}\n\
         operation O {{input:b#T {output}}}"
    ))
    .unwrap();
    let mut files = [
        ("provider", &provider),
        ("other", &other),
        ("target", &target),
        ("service", &service),
        ("protocol", &protocol),
    ];
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    let (local, indexes) = report.diagnostics.split_at(2);
    assert_eq!(local[0].kind, DiagnosticKind::UnknownTarget("b#T".into()));
    assert_eq!(
        local[1].kind,
        DiagnosticKind::IncompatibleShape("b#P".into())
    );
    assert_eq!(assemble(&files).unwrap_err(), local[0].clone().into());
    if output.is_empty() {
        assert!(indexes.is_empty(), "{report:?}");
    } else {
        let [missing] = indexes else {
            panic!("{report:?}")
        };
        assert_eq!(missing.kind, DiagnosticKind::MissingIndex("b#U$x".into()));
        assert_eq!(missing.primary.source, "target");
        assert_eq!(&source[missing.primary.span.clone()], "x");
    }
}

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

#[test_case("01", false, "@idx(1)"; "leading zero after declaration")]
#[test_case("01", true, "@idx(1)"; "leading zero before declaration")]
#[test_case("+1", false, "@idx(1)"; "leading plus after declaration")]
#[test_case("+1", true, "@idx(1)"; "leading plus before declaration")]
#[test_case("1e", false, "@idx(1)"; "incomplete exponent after declaration")]
#[test_case("1e", true, "@idx(1)"; "incomplete exponent before declaration")]
#[test_case("01", false, ""; "failed application suppresses missing index and gap")]
fn rejects_malformed_index_before_merge(spelling: &str, apply_first: bool, annotation: &str) {
    let protocol = parse_document(PROTOCOL).unwrap();
    let declaration = parse_document(&format!(
        "namespace example\nuse smithy.protocols#idx\n\
         structure Record {{ {annotation} name: String, @idx(2) other: String }}"
    ))
    .unwrap();
    let source =
        format!("namespace example\nuse smithy.protocols#idx\napply Record$name @idx({spelling})");
    let mut applied = parse_document(&source.replace(spelling, "10")).unwrap();
    let StatementKind::Apply { traits, .. } = &mut applied.statements.last_mut().unwrap().kind
    else {
        panic!("expected apply");
    };
    traits[0].value.as_mut().unwrap().kind = NodeKind::Number(spelling.into());
    let mut files = [
        ("protocol", &protocol),
        ("declaration", &declaration),
        ("apply", &applied),
    ];
    if apply_first {
        files.swap(1, 2);
    }
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::IndexRange("example#Record$name".into())
    );
    assert_eq!(error.primary.source, "apply");
    assert_eq!(
        &source[error.primary.span.clone()],
        format!("@idx({spelling})")
    );
}

#[test_case("structure Record { @idx(Missing) name: String, @idx(2) other: String }", None; "unresolved member index")]
#[test_case("@mixin structure Fields { name: String }\nstructure Record with [Fields] { @idx(2) other: String }\napply Record$name @idx(Missing)", None; "unresolved apply on inherited member")]
#[test_case("structure Record { 01. name: String, @idx(2) other: String }", Some("01"); "malformed shorthand")]
#[test_case("structure Record { 2147483648. name: String, @idx(2) other: String }", Some("2147483648"); "overflowing shorthand")]
fn failed_index_suppresses_only_dependent_continuity_errors(body: &str, digits: Option<&str>) {
    let source = format!(
        "namespace example\nuse smithy.protocols#idx\n\
         structure Independent {{ name: String, @idx(2) other: String }}\n{body}"
    );
    let (doc, expected, token) = if let Some(digits) = digits {
        (
            indexed(&source, digits),
            DiagnosticKind::InvalidMemberIndex,
            digits,
        )
    } else {
        (
            parse_document(&source).unwrap(),
            DiagnosticKind::UnknownTraitValueTarget("example#Missing".into()),
            "Missing",
        )
    };
    let protocol = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    let [failure, missing, gap] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(failure.kind, expected);
    assert_eq!(failure.primary.source, "doc");
    assert_eq!(&source[failure.primary.span.clone()], token);
    assert_eq!(
        missing.kind,
        DiagnosticKind::MissingIndex("example#Independent$name".into())
    );
    assert_eq!(
        gap.kind,
        DiagnosticKind::IndexGap("example#Independent$other".into(), 1, 1)
    );
}

#[test_case(include_str!("../../fixtures/protocol-index/recovery.smithy"),
    &DiagnosticKind::UnknownTraitValueTarget("example#Missing".into()); "unresolved first")]
#[test_case("namespace example\nuse smithy.protocols#idx\n\
    structure R { y: String, @idx(1) b: String, @idx(1) a: String, @idx(Missing) x: String }",
    &DiagnosticKind::UnknownTraitValueTarget("example#Missing".into()); "unresolved last")]
#[test_case(include_str!("../../fixtures/protocol-index/recovery-range.smithy"),
    &DiagnosticKind::IndexRange("example#R$x".into()); "zero first")]
#[test_case("namespace example\nuse smithy.protocols#idx\n\
    structure R { y: String, @idx(1) b: String, @idx(1) a: String, @idx(0) x: String }",
    &DiagnosticKind::IndexRange("example#R$x".into()); "zero last")]
#[test_case("namespace example\nuse smithy.protocols#idx\n\
    union R { @idx(1) b: String, @idx(1) a: String, @idx(\"bad\") x: String, y: String }",
    &DiagnosticKind::IndexRange("example#R$x".into()); "non numeric union index")]
fn failed_index_preserves_sibling_errors(source: &str, expected: &DiagnosticKind) {
    let protocol = parse_document(PROTOCOL).unwrap();
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    let [failure, missing, duplicate] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(&failure.kind, expected);
    assert_eq!(
        missing.kind,
        DiagnosticKind::MissingIndex("example#R$y".into())
    );
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateIndex("example#R$b".into(), 1)
    );
    assert_eq!(
        duplicate.primary.span.start,
        source.find("@idx(1) b").unwrap()
    );
}

#[test_case(false, "1"; "declaration before apply")]
#[test_case(true, "1"; "apply before declaration")]
#[test_case(false, "0"; "discarded zero")]
#[test_case(true, "0"; "retained zero")]
#[test_case(false, "1.0"; "discarded exact decimal")]
#[test_case(true, "1.0"; "retained exact decimal")]
#[test_case(false, "\"bad\""; "discarded non numeric value")]
#[test_case(true, "\"bad\""; "retained non numeric value")]
fn conflicting_index_is_unknown_for_continuity(apply_first: bool, value: &str) {
    let protocol = parse_document(PROTOCOL).unwrap();
    let declaration = parse_document(
        "namespace example\nuse smithy.protocols#idx\n\
         structure R { @idx(2) x: String, @idx(2) y: String }",
    )
    .unwrap();
    let source = format!("namespace example\nuse smithy.protocols#idx\napply R$x @idx({value})");
    let apply = parse_document(&source).unwrap();
    let mut files = [
        ("protocol", &protocol),
        ("declaration", &declaration),
        ("apply", &apply),
    ];
    if apply_first {
        files.swap(1, 2);
    }
    let report = assemble_with_diagnostics(&files);
    let [conflict, rest @ ..] = report.diagnostics.as_slice() else {
        panic!("expected conflicting indexes");
    };
    assert_eq!(
        conflict.kind,
        DiagnosticKind::TraitConflict {
            target: "example#R$x".into(),
            trait_id: "smithy.protocols#idx".into(),
        }
    );
    assert_eq!(conflict.primary.source, files[2].0);
    assert_eq!(conflict.related.as_ref().unwrap().source, files[1].0);
    if value == "1" {
        assert!(rest.is_empty(), "{rest:?}");
    } else {
        let [range] = rest else { panic!("{rest:?}") };
        assert_eq!(range.kind, DiagnosticKind::IndexRange("example#R$x".into()));
        assert_eq!(range.primary.source, "apply");
        assert_eq!(
            &source[range.primary.span.clone()],
            format!("@idx({value})")
        );
    }
}

#[test_case(false, "string S", true; "partial indexed object last")]
#[test_case(true, "string S", true; "partial indexed object first")]
#[test_case(false, "service S { operations: [Read] }\noperation Read { input: R }\nstructure R { x: String }", false; "partial policy last stays inactive")]
#[test_case(true, "service S { operations: [Read] }\noperation Read { input: R }\nstructure R { x: String }", false; "partial policy first stays inactive")]
fn partial_indexed_object_checks_eligibility(apply_first: bool, body: &str, misplaced: bool) {
    let application =
        "namespace example\nuse smithy.protocols#indexed\napply S @indexed(extra:Missing)";
    let findings = protocol_diagnostics(
        apply_first,
        &format!("namespace example\n{body}"),
        application,
    );
    assert_eq!(findings.len(), 2 + usize::from(misplaced), "{findings:?}");
    assert_eq!(
        findings[0].kind,
        DiagnosticKind::UnknownTraitValueTarget("example#Missing".into())
    );
    if misplaced {
        assert_eq!(
            findings[1].kind,
            DiagnosticKind::IndexedTarget("example#S".into())
        );
        assert_eq!(findings[1].primary.source, "apply");
        assert_eq!(
            &application[findings[1].primary.span.clone()],
            "@indexed(extra:Missing)"
        );
    }
    assert_eq!(
        findings.last().unwrap().kind,
        DiagnosticKind::UnknownTraitField(
            "example#S".into(),
            "smithy.protocols#indexed".into(),
            "$.extra".into()
        )
    );
}

#[test_case(false, true, "[Missing]"; "indexed wrong root declaration first")]
#[test_case(true, true, "[Missing]"; "indexed wrong root apply first")]
#[test_case(false, false, "[Missing]"; "idx wrong root declaration first")]
#[test_case(true, false, "[Missing]"; "idx wrong root apply first")]
#[test_case(false, true, "Missing"; "indexed unknown root declaration first")]
#[test_case(true, true, "Missing"; "indexed unknown root apply first")]
#[test_case(false, false, "Missing"; "idx unknown root declaration first")]
#[test_case(true, false, "Missing"; "idx unknown root apply first")]
fn partial_protocol_application_root(apply_first: bool, indexed: bool, value: &str) {
    let (body, target, name, invalid) = if indexed {
        (
            "@indexed service R { version: \"1\" }",
            "R",
            "indexed",
            DiagnosticKind::InvalidIndexedValue("example#R".into()),
        )
    } else {
        (
            "structure R { @idx(1) x: String }",
            "R$x",
            "idx",
            DiagnosticKind::IndexRange("example#R$x".into()),
        )
    };
    let trait_id = format!("smithy.protocols#{name}");
    let header = format!("namespace example\nuse {trait_id}\n");
    let annotation = format!("@{name}({value})");
    let application = format!("{header}apply {target} {annotation}");
    let findings = protocol_diagnostics(apply_first, &format!("{header}{body}"), &application);
    let unknown = DiagnosticKind::UnknownTraitValueTarget("example#Missing".into());
    if value == "Missing" {
        assert_eq!(findings.len(), 1, "{findings:?}");
        assert_eq!(findings[0].kind, unknown);
    } else {
        assert_eq!(findings.len(), 3, "{findings:?}");
        assert!(findings.iter().any(|d| d.kind == unknown), "{findings:?}");
        let conflict = DiagnosticKind::TraitConflict {
            target: format!("example#{target}"),
            trait_id,
        };
        let conflict = findings.iter().find(|d| d.kind == conflict).unwrap();
        assert_eq!(
            conflict.primary.source,
            if apply_first { "declaration" } else { "apply" }
        );
        let malformed = findings.iter().find(|d| d.kind == invalid).unwrap();
        assert_eq!(malformed.primary.source, "apply");
        assert_eq!(&application[malformed.primary.span.clone()], annotation);
    }
}

#[test_case(false, "@indexed service Api { operations: [Read] }"; "service declaration first")]
#[test_case(true, "@indexed service Api { operations: [Read] }"; "service apply first")]
#[test_case(false, "@mixin @indexed service Api {}\nservice Child with [Api] { operations: [Read] }"; "mixin declaration first")]
#[test_case(true, "@mixin @indexed service Api {}\nservice Child with [Api] { operations: [Read] }"; "mixin apply first")]
fn conflicting_policy_defers_activation(apply_first: bool, service: &str) {
    let body = format!("{service}\noperation Read {{ input: R }}\nstructure R {{ y: String }}");
    let rest = conflicting_protocol_applications(apply_first, &body, "Api", "indexed", "7");
    assert!(rest.is_empty(), "{rest:?}");
}

#[test_case(false, ""; "unknown field with declaration first")]
#[test_case(true, ""; "unknown field with apply first")]
#[test_case(false, "flag: Boolean"; "invalid field with declaration first")]
#[test_case(true, "flag: Boolean"; "invalid field with apply first")]
fn conflicting_policy_checks_schema(apply_first: bool, members: &str) {
    let declaration = parse_document(&format!(
        "namespace smithy.protocols\n@trait(selector: \"service\") structure indexed {{ {members} }}\n\
         @indexed service S {{ version: \"1\", operations: [Read] }}\n\
         operation Read {{ input: R }}\nstructure R {{ field: String }}"
    ))
    .unwrap();
    let source = "namespace smithy.protocols\napply S @indexed(flag: 7)";
    let apply = parse_document(source).unwrap();
    let mut files = [("declaration", &declaration), ("apply", &apply)];
    if apply_first {
        files.swap(0, 1);
    }

    let report = assemble_with_diagnostics(&files);
    let [conflict, finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    let target = "smithy.protocols#S";
    let trait_id = "smithy.protocols#indexed";
    assert_eq!(
        conflict.kind,
        DiagnosticKind::TraitConflict {
            target: target.into(),
            trait_id: trait_id.into(),
        }
    );
    assert_eq!(conflict.primary.source, files[1].0);
    assert_eq!(conflict.related.as_ref().unwrap().source, files[0].0);
    let expected = if members.is_empty() {
        DiagnosticKind::UnknownTraitField(target.into(), trait_id.into(), "$.flag".into())
    } else {
        DiagnosticKind::InvalidTraitValue {
            target: target.into(),
            trait_id: trait_id.into(),
            reason: "$.flag: expected boolean value for smithy.api#Boolean".into(),
        }
    };
    assert_eq!(finding.kind, expected);
    assert_eq!(finding.primary.source, "apply");
    assert_eq!(&source[finding.primary.span.clone()], "@indexed(flag: 7)");
}

#[test_case(false; "list declaration first")]
#[test_case(true; "list apply first")]
fn conflicting_index_preserves_selector(apply_first: bool) {
    let body = "list L { @idx(1) member: String }";
    let rest = conflicting_protocol_applications(apply_first, body, "L$member", "idx", "\"bad\"");
    let [selector] = rest.as_slice() else {
        panic!("{rest:?}")
    };
    assert_eq!(
        selector.kind,
        DiagnosticKind::IndexTarget("example#L$member".into())
    );
    assert_eq!(selector.primary.source, "declaration");
    assert_eq!(
        &format!("namespace example\nuse smithy.protocols#idx\n{body}")
            [selector.primary.span.clone()],
        "@idx(1)"
    );
}

#[test_case(false, true; "member declaration first")]
#[test_case(true, true; "member apply first")]
#[test_case(false, false; "root declaration first")]
#[test_case(true, false; "root apply first")]
fn disputed_mixin_selector_stays_on_declaration(apply_first: bool, member: bool) {
    let (body, target, name, bad, selector) = if member {
        (
            "@mixin structure M { @indexed x: String }",
            "M$x",
            "indexed",
            "7",
            DiagnosticKind::IndexedTarget("example#M$x".into()),
        )
    } else {
        (
            "@mixin @idx(1) structure M {}",
            "M",
            "idx",
            "\"bad\"",
            DiagnosticKind::IndexTarget("example#M".into()),
        )
    };
    let rest = conflicting_protocol_applications(
        apply_first,
        &format!("{body}\nstructure R with [M] {{}}"),
        target,
        name,
        bad,
    );
    let [error] = rest.as_slice() else {
        panic!("{rest:?}")
    };
    assert_eq!(error.kind, selector);
    assert_eq!(error.primary.source, "declaration");
}

#[test_case("eventHeader", false, false; "header declaration first")]
#[test_case("eventHeader", false, true; "header apply first")]
#[test_case("eventHeader", true, false; "inherited header declaration first")]
#[test_case("eventHeader", true, true; "inherited header apply first")]
#[test_case("eventPayload", false, false; "payload declaration first")]
#[test_case("eventPayload", false, true; "payload apply first")]
#[test_case("eventPayload", true, false; "inherited payload declaration first")]
#[test_case("eventPayload", true, true; "inherited payload apply first")]
#[test_case("streaming", false, false; "stream declaration first")]
#[test_case("streaming", false, true; "stream apply first")]
#[test_case("streaming", true, false; "inherited stream declaration first")]
#[test_case("streaming", true, true; "inherited stream apply first")]
fn disputed_exemption_defers_only_affected_member(name: &str, inherited: bool, apply_first: bool) {
    let (target, shapes) = match (name, inherited) {
        ("streaming", false) => ("Data", "@streaming blob Data\nstructure R { x: Data,".into()),
        ("streaming", true) => ("M", "@mixin @streaming blob M\n@mixin blob Mid with [M]\nblob Data with [Mid]\nstructure R { x: Data,".into()),
        (_, false) => ("R$x", format!("structure R {{ @{name} x: String,")),
        (_, true) => ("M$x", format!("@mixin structure M {{ @{name} x: String }}\n@mixin structure Mid with [M] {{}}\nstructure R with [Mid] {{")),
    };
    let declaration = format!(
        "namespace example\nuse smithy.protocols#idx\n{shapes} @idx(1) y: String, z: String }}"
    );
    let apply = format!("namespace example\napply {target} @{name}(7)");
    let errors = protocol_diagnostics(apply_first, &declaration, &apply);
    let [conflict, missing, malformed] = errors.as_slice() else {
        panic!("{errors:?}")
    };
    assert_eq!(malformed.kind, malformed_exemption(target, name));
    assert_eq!(malformed.primary.source, "apply");
    assert_eq!(
        &apply[malformed.primary.span.clone()],
        format!("@{name}(7)")
    );
    assert_eq!(
        conflict.kind,
        DiagnosticKind::TraitConflict {
            target: format!("example#{target}"),
            trait_id: format!("smithy.api#{name}"),
        }
    );
    assert_eq!(
        missing.kind,
        DiagnosticKind::MissingIndex("example#R$z".into())
    );
}

#[test_case("Good, Mid", "", false, false; "failed later policy declaration first")]
#[test_case("Good, Mid", "", true, false; "failed later policy apply first")]
#[test_case("Mid, Good", "", false, true; "valid later policy declaration first")]
#[test_case("Mid, Good", "", true, true; "valid later policy apply first")]
#[test_case("Mid", "@indexed", false, true; "local override declaration first")]
#[test_case("Mid", "@indexed", true, true; "local override apply first")]
fn disputed_policy_obeys_mixin_precedence(
    parents: &str,
    local: &str,
    apply_first: bool,
    activated: bool,
) {
    let declaration = format!(
        "namespace example\nuse smithy.protocols#indexed\n\
         @mixin @indexed service Good {{}}\n@mixin service M with [Good] {{}}\n\
         @mixin service Mid with [M] {{}}\n\
         {local} service Api with [{parents}] {{ operations: [Read] }}\n\
         operation Read {{ input: R }}\nstructure R {{ x: String }}"
    );
    let errors = protocol_diagnostics(
        apply_first,
        &declaration,
        "namespace example\napply M @smithy.protocols#indexed(Missing)",
    );
    assert_failed_override(errors, activated);
}

#[test_case(false, "", false; "unresolved declaration first")]
#[test_case(true, "", false; "unresolved apply first")]
#[test_case(false, "apply R$x @eventHeader(7)", true; "local override declaration first")]
#[test_case(true, "apply R$x @eventHeader(7)", true; "local override apply first")]
fn disputed_member_failure_propagates_until_overridden(
    apply_first: bool,
    local: &str,
    missing: bool,
) {
    let declaration = format!(
        "namespace example\nuse smithy.protocols#idx\n\
         @mixin structure M {{ x: String }}\n@mixin structure Mid with [M] {{}}\n\
         structure R with [Mid] {{ @idx(1) y: String }}\n{local}"
    );
    let mut errors = protocol_diagnostics(
        apply_first,
        &declaration,
        "namespace example\napply M$x @eventHeader(Missing)",
    );
    if missing {
        let malformed = errors.pop().unwrap();
        assert_eq!(malformed.kind, malformed_exemption("R$x", "eventHeader"));
        assert_eq!(malformed.primary.source, "declaration");
        assert_eq!(&declaration[malformed.primary.span], "@eventHeader(7)");
    }
    assert_failed_override(errors, missing);
}

fn malformed_exemption(target: &str, name: &str) -> DiagnosticKind {
    DiagnosticKind::InvalidTraitValue {
        target: format!("example#{target}"),
        trait_id: format!("smithy.api#{name}"),
        reason: format!("$: expected structure value for smithy.api#{name}"),
    }
}

fn assert_failed_override(errors: Vec<rusty_smithy_interpreter::Diagnostic>, missing: bool) {
    let mut expected = vec![DiagnosticKind::UnknownTraitValueTarget(
        "example#Missing".into(),
    )];
    if missing {
        expected.push(DiagnosticKind::MissingIndex("example#R$x".into()));
    }
    assert_eq!(
        errors
            .into_iter()
            .map(|error| error.kind)
            .collect::<Vec<_>>(),
        expected
    );
}

fn protocol_diagnostics(
    apply_first: bool,
    declaration: &str,
    apply: &str,
) -> Vec<rusty_smithy_interpreter::Diagnostic> {
    let protocol = parse_document(PROTOCOL).unwrap();
    let declaration = parse_document(declaration).unwrap();
    let apply = parse_document(apply).unwrap();
    let mut files = [
        ("protocol", &protocol),
        ("declaration", &declaration),
        ("apply", &apply),
    ];
    if apply_first {
        files.swap(1, 2);
    }
    assemble_with_diagnostics(&files).diagnostics
}

fn conflicting_protocol_applications(
    apply_first: bool,
    body: &str,
    target: &str,
    name: &str,
    value: &str,
) -> Vec<rusty_smithy_interpreter::Diagnostic> {
    let invalid: fn(String) -> DiagnosticKind = match name {
        "indexed" => DiagnosticKind::InvalidIndexedValue,
        _ => DiagnosticKind::IndexRange,
    };
    let trait_id = format!("smithy.protocols#{name}");
    let header = format!("namespace example\nuse {trait_id}\n");
    let annotation = format!("@{name}({value})");
    let source = format!("{header}apply {target} {annotation}");
    let errors = protocol_diagnostics(apply_first, &format!("{header}{body}"), &source);
    let [conflict, malformed, ..] = errors.as_slice() else {
        panic!("{errors:?}");
    };
    assert_eq!(
        conflict.kind,
        DiagnosticKind::TraitConflict {
            target: format!("example#{target}"),
            trait_id,
        }
    );
    assert_eq!(malformed.kind, invalid(format!("example#{target}")));
    assert_eq!(malformed.primary.source, "apply");
    assert_eq!(&source[malformed.primary.span.clone()], annotation);
    errors.into_iter().skip(2).collect()
}

#[test_case([0, 1, 2]; "consumer one two")]
#[test_case([0, 2, 1]; "consumer two one")]
#[test_case([1, 0, 2]; "one consumer two")]
#[test_case([2, 0, 1]; "two consumer one")]
#[test_case([1, 2, 0]; "one two consumer")]
#[test_case([2, 1, 0]; "two one consumer")]
fn conflicting_inherited_member_applies_preserve_sibling_errors(order: [usize; 3]) {
    let protocol = parse_document(PROTOCOL).unwrap();
    let consumer = parse_document(
        "namespace example\nuse smithy.protocols#idx\n\
         @mixin structure Fields { x: String, y: String }\n\
         structure R with [Fields] { @idx(2) a: String, @idx(2) b: String }",
    )
    .unwrap();
    let one = parse_document("namespace example\napply R$x @smithy.protocols#idx(1)").unwrap();
    let two = parse_document("namespace example\napply R$x @smithy.protocols#idx(2)").unwrap();
    let files = [("consumer", &consumer), ("one", &one), ("two", &two)];
    let [first, second, third] = order.map(|i| files[i]);
    let report = assemble_with_diagnostics(&[("protocol", &protocol), first, second, third]);
    let [conflict, missing, duplicate] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(
        conflict.kind,
        DiagnosticKind::TraitConflict {
            target: "example#R$x".into(),
            trait_id: "smithy.protocols#idx".into(),
        }
    );
    assert_eq!(
        missing.kind,
        DiagnosticKind::MissingIndex("example#R$y".into())
    );
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateIndex("example#R$b".into(), 2)
    );
}

#[test_case("Missing", false; "unresolved before consumer")]
#[test_case("Missing", true; "unresolved after consumer")]
#[test_case("0", false; "zero before consumer")]
#[test_case("0", true; "zero after consumer")]
fn failed_inherited_index_preserves_sibling_errors(value: &str, consumer_first: bool) {
    let protocol = parse_document(PROTOCOL).unwrap();
    let consumer = parse_document(
        "namespace example\nuse smithy.protocols#idx\n\
        @mixin structure Fields { x: String, y: String }\n\
        structure R with [Fields] { @idx(2) b: String, @idx(2) a: String }",
    )
    .unwrap();
    let apply = parse_document(&format!(
        "namespace example\nuse smithy.protocols#idx\napply R$x @idx({value})"
    ))
    .unwrap();
    let mut files = [
        ("protocol", &protocol),
        ("apply", &apply),
        ("consumer", &consumer),
    ];
    if consumer_first {
        files.swap(1, 2);
    }
    let report = assemble_with_diagnostics(&files);
    let [failure, missing, duplicate] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(failure.primary.source, "apply");
    assert_eq!(
        missing.kind,
        DiagnosticKind::MissingIndex("example#R$y".into())
    );
    assert_eq!(missing.primary.source, "consumer");
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateIndex("example#R$b".into(), 2)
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
    let explicit = explicit_protocol_indexes(source);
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

fn explicit_protocol_indexes(source: &str) -> String {
    // The public parser still gates 2.1. Use equivalent explicit applications.
    source
        .replace("\"2.1\"", "\"2.0\"")
        .replace("1. ", "@smithy.protocols#idx(1) ")
        .replace("2. ", "@smithy.protocols#idx(2) ")
        .replace("5. ", "@smithy.protocols#idx(5) ")
}

#[test_case("resources: [A]", r#", "resources": [{"target": "example#A"}]"#, &[DiagnosticKind::ResourceCycle("example#A".into()), DiagnosticKind::MissingIndex("example#Request$x".into())]; "cycle precedes missing index without a duplicate binding cascade")]
#[test_case("", "", &[DiagnosticKind::MissingIndex("example#Request$x".into())]; "acyclic closure still requires index")]
fn checks_containment_before_index_continuity(
    back_edge: &str,
    json_back_edge: &str,
    expected: &[DiagnosticKind],
) {
    let source = format!(
        "namespace example\nuse smithy.protocols#indexed\nuse smithy.protocols#idx\n\
         @indexed service Api {{ resources: [A] }}\n\
         resource A {{ resources: [B] }}\n\
         resource B {{ operations: [Read]\n{back_edge} }}\n\
         operation Read {{ input: Request }}\n\
         structure Request {{ x: String }}\n\
         structure Unrelated {{ @idx(2) y: String }}"
    );
    let doc = parse_document(&source).unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let files = [("protocol", &protocol), ("doc", &doc)];
    let first = assemble(&files).unwrap_err();
    assert_eq!(first.message, expected[0].to_string());

    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let (unrelated, closure) = report.diagnostics.split_last().unwrap();
    assert_eq!(
        unrelated.kind,
        DiagnosticKind::IndexGap("example#Unrelated$y".into(), 1, 1)
    );
    assert_eq!(&source[unrelated.primary.span.clone()], "@idx(2)");
    assert!(closure.iter().map(|d| &d.kind).eq(expected), "{closure:?}");
    assert_eq!(first.span, closure[0].primary.span);

    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{
            "smithy.protocols#indexed":{{"type":"structure","traits":{{"smithy.api#trait":{{}}}}}},
            "example#Api":{{"type":"service","resources":[{{"target":"example#A"}}],"traits":{{"smithy.protocols#indexed":{{}}}}}},
            "example#A":{{"type":"resource","resources":[{{"target":"example#B"}}]}},
            "example#B":{{"type":"resource","operations":[{{"target":"example#Read"}}]{json_back_edge}}},
            "example#Read":{{"type":"operation","input":{{"target":"example#Request"}}}},
            "example#Request":{{"type":"structure","members":{{"x":{{"target":"smithy.api#String"}}}}}}
        }}}}"#
    );
    assert_eq!(
        rusty_smithy_serialization::from_json_ast(&json).unwrap_err(),
        first.message
    );
}

#[test_case("eventHeader", "Update$key", "Update$key"; "numeric event header")]
#[test_case("eventPayload", "Update$body", "Update$body"; "numeric event payload")]
#[test_case("streaming", "SubscribeInput$data", "Data"; "numeric streaming blob")]
fn numeric_annotations_do_not_exempt_indexes(trait_name: &str, member: &str, trait_target: &str) {
    let source =
        explicit_protocol_indexes(include_str!("../../fixtures/protocol-index/events.smithy"));
    let protocol = parse_document(PROTOCOL).unwrap();
    let annotation = format!("@{trait_name}");
    let invalid = source.replacen(&annotation, &format!("{annotation}(42)"), 1);
    let doc = parse_document(&invalid).unwrap();
    let files = [("protocol", &protocol), ("events", &doc)];
    let expected = DiagnosticKind::MissingIndex(format!("example#{member}"));
    let error = assemble(&files).unwrap_err();
    assert_eq!(error.message, expected.to_string());
    assert_eq!(&invalid[error.span], member.split_once('$').unwrap().1);
    let report = assemble_with_diagnostics(&files);
    let [missing, malformed] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(missing.kind, expected);
    assert_eq!(
        malformed.kind,
        malformed_exemption(trait_target, trait_name)
    );
    assert_eq!(
        &invalid[malformed.primary.span.clone()],
        format!("{annotation}(42)")
    );

    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("protocol", &protocol), ("events", &doc)]).unwrap();
    let json = to_json_ast(&model).unwrap();
    let key = format!("\"smithy.api#{trait_name}\":");
    let valid = format!("{key}{{}}");
    assert!(json.contains(&valid));
    let json = json.replacen(&valid, &format!("{key}42"), 1);
    assert_eq!(
        rusty_smithy_serialization::from_json_ast(&json).unwrap_err(),
        expected.to_string()
    );
}

#[test_case("union", "eventHeader", "smithy.api#String", "", "", false; "header on union member")]
#[test_case("union", "eventPayload", "smithy.api#String", "", "", false; "payload on union member")]
#[test_case("structure", "eventHeader", "smithy.api#Double", "", "", false; "header targeting double")]
#[test_case("structure", "eventPayload", "smithy.api#Integer", "", "", false; "payload targeting integer")]
#[test_case("structure", "eventHeader", "example#Code", "intEnum Code { OK = 1\n}", r#","example#Code":{"type":"intEnum","members":{"OK":{"target":"smithy.api#Unit","traits":{"smithy.api#enumValue":1}}}}"#, true; "header targeting integer enum")]
#[test_case("structure", "eventPayload", "example#Code", "enum Code { OK }", r#","example#Code":{"type":"enum","members":{"OK":{"target":"smithy.api#Unit","traits":{"smithy.api#enumValue":"OK"}}}}"#, true; "payload targeting string enum")]
fn event_index_exemptions_follow_selectors(
    container: &str,
    annotation: &str,
    target: &str,
    definition: &str,
    json_definition: &str,
    exempt: bool,
) {
    let source = format!(
        "namespace example\nuse smithy.protocols#indexed\nuse smithy.protocols#idx\n\
         @indexed service Api {{ operations: [Read] }}\n\
         operation Read {{ input: Request }}\n\
         structure Request {{ @idx(1) value: Value }}\n\
         {container} Value {{ @{annotation} field: {target} }}\n{definition}"
    );
    let protocol = parse_document(PROTOCOL).unwrap();
    let doc = parse_document(&source).unwrap();
    let files = [("protocol", &protocol), ("doc", &doc)];
    let report = assemble_with_diagnostics(&files);

    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{
            "smithy.protocols#indexed":{{"type":"structure","traits":{{"smithy.api#trait":{{}}}}}},
            "smithy.protocols#idx":{{"type":"integer","traits":{{"smithy.api#trait":{{}}}}}},
            "example#Api":{{"type":"service","operations":[{{"target":"example#Read"}}],"traits":{{"smithy.protocols#indexed":{{}}}}}},
            "example#Read":{{"type":"operation","input":{{"target":"example#Request"}}}},
            "example#Request":{{"type":"structure","members":{{"value":{{"target":"example#Value","traits":{{"smithy.protocols#idx":1}}}}}}}},
            "example#Value":{{"type":"{container}","members":{{"field":{{"target":"{target}","traits":{{"smithy.api#{annotation}":{{}}}}}}}}}}
            {json_definition}
        }}}}"#
    );
    let decoded = rusty_smithy_serialization::from_json_ast(&json);
    if exempt {
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert!(decoded.is_ok(), "{decoded:?}");
    } else {
        let expected = DiagnosticKind::MissingIndex("example#Value$field".into());
        let [diagnostic, selector] = report.diagnostics.as_slice() else {
            panic!("{:?}", report.diagnostics);
        };
        assert!(
            matches!(&selector.kind, DiagnosticKind::InvalidTraitTarget {target, trait_id,..}
            if target == "example#Value$field" && trait_id == &format!("smithy.api#{annotation}"))
        );
        assert_eq!(
            &source[selector.primary.span.clone()],
            format!("@{annotation}")
        );
        assert_eq!(diagnostic.kind, expected);
        assert_eq!(diagnostic.primary.source, "doc");
        assert_eq!(&source[diagnostic.primary.span.clone()], "field");
        let error = assemble(&files).unwrap_err();
        assert_eq!(error.span, diagnostic.primary.span);
        assert_eq!(error.message, expected.to_string());
        assert_eq!(decoded.unwrap_err(), expected.to_string());
    }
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
#[test_case("namespace example\nuse smithy.protocols#indexed\n@mixin @indexed service Parent {}\nservice Child with [Parent] {}", "example#Parent"; "only at original mixin shape")]
#[test_case("namespace example\nuse smithy.protocols#indexed\n@mixin structure Z { @indexed x: String }\nstructure A with [Z] {}", "example#Z$x"; "only at original mixin member")]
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

#[test_case(r#"
    "example#Parent": {"type": "service", "traits": {"smithy.protocols#indexed": 7}}
"#, "example#Parent"; "direct service")]
#[test_case(r#"
    "example#Parent": {
        "type": "service",
        "traits": {"smithy.api#mixin": {}, "smithy.protocols#indexed": 7}
    },
    "example#Child": {"type": "service", "mixins": [{"target": "example#Parent"}]}
"#, "example#Parent"; "only at original mixin shape")]
#[test_case(r#"
    "example#Z": {
        "type": "structure",
        "traits": {"smithy.api#mixin": {}},
        "members": {
            "x": {"target": "smithy.api#String", "traits": {"smithy.protocols#indexed": 7}}
        }
    },
    "example#A": {"type": "structure", "mixins": [{"target": "example#Z"}]}
"#, "example#Z$x"; "only at original mixin member")]
fn rejects_numeric_indexed_in_json(shapes: &str, target: &str) {
    let json = format!(
        r#"{{
        "smithy": "2.0",
        "shapes": {{
            "smithy.protocols#indexed": {{
                "type": "structure",
                "traits": {{"smithy.api#trait": {{"selector": "service"}}}}
            }},
            {shapes}
        }}
    }}"#
    );
    assert_eq!(
        rusty_smithy_serialization::from_json_ast(&json).unwrap_err(),
        format!("indexed on {target} must be an object")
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

#[test_case("", "", "first", "first"; "inherited apply across files")]
#[test_case("apply Last$x @indexed", "", "last", "last"; "later parent wins through intermediate mixin")]
#[test_case("apply Last$x @indexed", "apply Record$x @indexed", "last", "consumer"; "local apply wins")]
fn inherited_indexed_selector_points_at_winning_apply(
    last_apply: &str,
    local_apply: &str,
    inherited: &str,
    winner: &str,
) {
    let definitions = "namespace example\n\
        @mixin structure First { x: String }\n\
        @mixin structure Last { x: String }\n\
        @mixin structure Fields with [First, Last, First] {}";
    let first = "namespace example\nuse smithy.protocols#indexed\napply First$x @indexed";
    let last = format!("namespace example\nuse smithy.protocols#indexed\n{last_apply}");
    let consumer = format!(
        "namespace example\nuse smithy.protocols#indexed\n\
         structure Record with [Fields] {{}}\n{local_apply}"
    );
    let sources = [
        ("protocol", PROTOCOL),
        ("definitions", definitions),
        ("first", first),
        ("last", last.as_str()),
        ("consumer", consumer.as_str()),
    ];
    let documents = sources.map(|(_, source)| parse_document(source).unwrap());
    let files: [_; 5] = std::array::from_fn(|i| (sources[i].0, &documents[i]));
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    for (target, origin) in [
        ("example#First$x", "first"),
        ("example#Fields$x", inherited),
        ("example#Record$x", winner),
    ] {
        let error = report
            .diagnostics
            .iter()
            .find(|d| d.kind == DiagnosticKind::IndexedTarget(target.into()))
            .unwrap();
        assert_eq!(error.primary.source, origin);
        let (_, source) = sources.iter().find(|(name, _)| *name == origin).unwrap();
        assert_eq!(&source[error.primary.span.clone()], "@indexed");
    }
}

#[test_case("@mixin", &["example#Base", "example#Record"]; "inherited shape selector")]
#[test_case("@mixin(localTraits: [indexed])", &["example#Base"]; "local shape trait stays on its application")]
fn indexed_shape_selector_preserves_application_span(mixin: &str, targets: &[&str]) {
    let source = format!(
        "namespace example\nuse smithy.protocols#indexed\n\
         {mixin} structure Base {{}}\nstructure Record with [Base] {{}}\napply Base @indexed"
    );
    let doc = parse_document(&source).unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    assert_eq!(report.diagnostics.len(), targets.len());
    let start = source.find("@indexed").unwrap();
    for (error, target) in report.diagnostics.iter().zip(targets) {
        assert_eq!(error.kind, DiagnosticKind::IndexedTarget((*target).into()));
        assert_eq!(error.primary.source, "doc");
        assert_eq!(error.primary.span, start..start + "@indexed".len());
    }
}

#[test_case("", &["example#Shared$name"]; "shared request reported once")]
#[test_case("@indexed", &["example#SecondOnly$name", "example#Shared$name"]; "later root adds its unique request")]
fn validates_union_of_indexed_service_closures(second_policy: &str, missing: &[&str]) {
    let source = format!(
        "namespace example\nuse smithy.protocols#indexed\nuse smithy.protocols#idx\n\
         @indexed service First {{ operations: [Read] }}\n\
         {second_policy} service Second {{ operations: [Read, Write] }}\n\
         operation Read {{ input: Shared }}\n\
         operation Write {{ input: SecondOnly }}\n\
         structure Shared {{ name: String }}\n\
         structure SecondOnly {{ name: String }}\n\
         structure Standalone {{ @idx(2) child: Unreachable }}\n\
         structure Unreachable {{ name: String }}"
    );
    let protocol = parse_document(PROTOCOL).unwrap();
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        missing
            .iter()
            .map(|id| DiagnosticKind::MissingIndex((*id).into()))
            .chain([DiagnosticKind::IndexGap(
                "example#Standalone$child".into(),
                1,
                1,
            )])
            .collect::<Vec<_>>()
    );
}

#[test_case("operations: [Data]", "", "operations"; "invalid service operation")]
#[test_case("resources: [Data]", "", "resources"; "invalid service resource")]
#[test_case("errors: [Data]", "", "errors"; "service error without error trait")]
#[test_case("resources: [Nested]", "resource Nested { read: Data }", "read"; "invalid resource lifecycle operation")]
fn invalid_entity_relationships_do_not_require_indexes(
    service: &str,
    extra: &str,
    property: &'static str,
) {
    let source = format!(
        "namespace example\nuse smithy.protocols#indexed\n\
         @indexed service Api {{ version: \"1\", {service} }}\n\
         structure Data {{ name: String }}\n{extra}"
    );
    let protocol = parse_document(PROTOCOL).unwrap();
    let doc = parse_document(&source).unwrap();
    let files = [("protocol", &protocol), ("doc", &doc)];
    let expected = DiagnosticKind::InvalidRelationship {
        property,
        target: "example#Data".into(),
    };
    let error = assemble(&files).unwrap_err();
    assert_eq!(error.message, expected.to_string());
    assert_eq!(&source[error.span], "Data");
    let report = assemble_with_diagnostics(&files);
    let [diagnostic] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(diagnostic.kind, expected);
}

#[test_case("input", "Data", "@error(\"client\")", false; "input rejects error")]
#[test_case("output", "Data", "@input", false; "output rejects dedicated input")]
#[test_case("errors", "[Data]", "", false; "errors reject ordinary structure")]
#[test_case("input", "Data", "@input", true; "input requires indexes")]
#[test_case("output", "Data", "@output", true; "output requires indexes")]
#[test_case("errors", "[Data]", "@error(\"client\")", true; "error requires indexes")]
fn indexed_service_checks_accepted_operation_targets(
    property: &'static str,
    target: &str,
    annotation: &str,
    accepted: bool,
) {
    let source = format!(
        "namespace example\nuse smithy.protocols#indexed\n\
         @indexed service Api {{ version: \"1\", operations: [Read] }}\n\
         operation Read {{ {property}: {target} }}\n\
         {annotation} structure Data {{ name: String }}"
    );
    let protocol = parse_document(PROTOCOL).unwrap();
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    let (expected, span) = if accepted {
        (
            DiagnosticKind::MissingIndex("example#Data$name".into()),
            "name",
        )
    } else {
        (
            DiagnosticKind::InvalidOperationTarget {
                property,
                target: "example#Data".into(),
            },
            "Data",
        )
    };
    assert_eq!(error.kind, expected);
    assert_eq!(error.primary.source, "doc");
    assert_eq!(&source[error.primary.span.clone()], span);
}

#[test_case(
    "@trait structure Target { name: String }",
    &DiagnosticKind::TraitTarget("example#Target".into());
    "trait target"
)]
#[test_case(
    "operation Target { output: Data }",
    &DiagnosticKind::InvalidMemberTarget("example#Target".into());
    "operation target"
)]
#[test_case(
    "map Target { key: Data, value: String }",
    &DiagnosticKind::InvalidMapKey("example#Data".into());
    "map key target"
)]
#[test_case(
    "list Target { member: String, extra: Data }",
    &DiagnosticKind::UnexpectedMember("example#Target$extra".into());
    "unexpected list member"
)]
#[test_case(
    "map Target { key: String, value: String, extra: Data }",
    &DiagnosticKind::UnexpectedMember("example#Target$extra".into());
    "unexpected map member"
)]
#[test_case(
    "map Target { key: String, value: Data }",
    &DiagnosticKind::MissingIndex("example#Data$name".into());
    "legal map value still requires indexes"
)]
fn rejected_member_edges_do_not_require_indexes(definition: &str, expected: &DiagnosticKind) {
    let source = format!(
        "namespace example\nuse smithy.protocols#indexed\nuse smithy.protocols#idx\n\
         @indexed service Api {{ operations: [Read] }}\n\
         operation Read {{ input: Request }}\n\
         structure Request {{ @idx(1) value: Target }}\n\
         structure Data {{ name: String }}\n{definition}"
    );
    let protocol = parse_document(PROTOCOL).unwrap();
    let doc = parse_document(&source).unwrap();
    let files = [("protocol", &protocol), ("doc", &doc)];
    let report = assemble_with_diagnostics(&files);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(&error.kind, expected);
    let first = assemble(&files).unwrap_err();
    assert_eq!(first.message, expected.to_string());
    assert_eq!(first.span, error.primary.span);
}

#[test_case("x", "X", "@idx(2) a: String, @idx(2) b: String, y: String"; "lowercase first")]
#[test_case("X", "x", "y: String, @idx(2) b: String, @idx(2) a: String"; "uppercase first")]
fn ambiguous_indexes_preserve_sibling_errors(first: &str, second: &str, siblings: &str) {
    let protocol = parse_document(PROTOCOL).unwrap();
    let doc = parse_document(&format!(
        "namespace example\nuse smithy.protocols#idx\n\
         structure R {{ @idx(1) {first}: String, @idx(1) {second}: String, {siblings} }}"
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    let [collision, missing, duplicate] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(
        collision.kind,
        DiagnosticKind::MemberCaseConflict(
            format!("example#R${second}"),
            format!("example#R${first}")
        )
    );
    assert_eq!(
        missing.kind,
        DiagnosticKind::MissingIndex("example#R$y".into())
    );
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateIndex("example#R$b".into(), 2)
    );
}

#[test_case(
    "structure Request { x: String, @idx(2) X: String, @idx(2) other: String }",
    "",
    &[DiagnosticKind::MemberCaseConflict("example#Request$X".into(), "example#Request$x".into())],
    "X"; "neither ambiguous spelling contributes missing duplicate or gap"
)]
#[test_case(
    "structure Request { @idx(2) X: String, x: String, @idx(2) other: String }",
    "",
    &[DiagnosticKind::MemberCaseConflict("example#Request$x".into(), "example#Request$X".into())],
    "x"; "neither ambiguous spelling contributes in reverse order"
)]
#[test_case(
    "structure Request { @idx(1) x: String, @idx(1) X: Extra }",
    "",
    &[DiagnosticKind::MemberCaseConflict("example#Request$X".into(), "example#Request$x".into())],
    "X"; "collision suppresses duplicate index and rejected edge"
)]
#[test_case(
    "@mixin structure Fields { x: String }\n\
     structure Request with [Fields] { @idx(1) X: Extra }\napply Request$x @idx(1)",
    "",
    &[DiagnosticKind::MemberCaseConflict("example#Request$X".into(), "example#Request$x".into())],
    "X"; "effective collision with inherited member"
)]
#[test_case(
    "structure Request { @idx(1) x: String, @idx(2) distinct: Extra }",
    "",
    &[DiagnosticKind::MissingIndex("example#Extra$y".into())],
    "y"; "distinct indexed member requires target indexes"
)]
#[test_case(
    "structure Request { @idx(1) x: Extra, @idx(1) X: Rejected }",
    "structure Rejected { y: String }\nstructure Standalone { @idx(2) x: String }",
    &[
        DiagnosticKind::MemberCaseConflict("example#Request$X".into(), "example#Request$x".into()),
        DiagnosticKind::MissingIndex("example#Extra$y".into()),
        DiagnosticKind::IndexGap("example#Standalone$x".into(), 1, 1),
    ],
    "X"; "accepted edge and standalone index still checked"
)]
fn member_case_collisions_precede_index_validation(
    request: &str,
    extra: &str,
    expected: &[DiagnosticKind],
    first_span: &str,
) {
    let source = format!(
        "$version: \"2.0\"\nnamespace example\nuse smithy.protocols#indexed\n\
         use smithy.protocols#idx\n\
         @indexed service Api {{ operations: [Read] }}\n\
         operation Read {{ input: Request }}\n\
         structure Extra {{ y: String }}\n{request}\n{extra}"
    );
    let protocol = parse_document(PROTOCOL).unwrap();
    let doc = parse_document(&source).unwrap();
    let files = [("protocol", &protocol), ("doc", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    assert_eq!(
        report
            .diagnostics
            .iter()
            .map(|d| &d.kind)
            .collect::<Vec<_>>(),
        expected.iter().collect::<Vec<_>>()
    );
    let first = assemble(&files).unwrap_err();
    assert_eq!(first.message, expected[0].to_string());
    assert_eq!(first.span, report.diagnostics[0].primary.span);
    assert_eq!(&source[first.span], first_span);
}

#[test_case(
    "Integer", "structure Request with [A, B] { @idx(2) x: String }\napply Request$value @idx(1)",
    &[DiagnosticKind::MixinConflict("example#Request$value".into())];
    "failed expansion defers orphan check"
)]
#[test_case(
    "Integer",
    "@mixin structure Fields with [A, B] {}\n\
     structure Request with [Fields] { @idx(0) x: String }\napply Request$value @idx(1)",
    &[
        DiagnosticKind::MixinConflict("example#Fields$value".into()),
        DiagnosticKind::IndexRange("example#Request$x".into()),
    ];
    "failed ancestor defers orphans but known members still check range"
)]
#[test_case(
    "String", "structure Request with [A, B] { @idx(2) x: String }\napply Request$value @idx(1)",
    &[]; "successful expansion supplies the applied index"
)]
#[test_case(
    "String",
    "@mixin structure Loop with [Loop] {}\nstructure Request with [Loop] { @idx(2) x: String }",
    &[DiagnosticKind::MixinCycle("example#Loop".into())];
    "cycle blocked expansion defers continuity"
)]
fn indexes_use_complete_mixin_members(
    other_target: &str,
    request: &str,
    expected: &[DiagnosticKind],
) {
    let source = format!(
        "namespace example\nuse smithy.protocols#idx\n\
         @mixin structure A {{ value: String }}\n\
         @mixin structure B {{ value: {other_target} }}\n\
         {request}\n\
         structure Standalone {{ @idx(2) y: String }}"
    );
    let doc = parse_document(&source).unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    let (unrelated, request) = report.diagnostics.split_last().unwrap();
    assert_eq!(
        unrelated.kind,
        DiagnosticKind::IndexGap("example#Standalone$y".into(), 1, 1)
    );
    assert!(request.iter().map(|d| &d.kind).eq(expected), "{request:?}");
}

#[test_case("@idx(Missing) field: String, other: String", "", &[
    DiagnosticKind::UnknownTraitValueTarget("example#Missing".into()),
    DiagnosticKind::MissingIndex("example#Request$other".into()),
]; "indexed service requires sibling despite unresolved index")]
#[test_case("other: String, @idx(0) field: String", "", &[
    DiagnosticKind::IndexRange("example#Request$field".into()),
    DiagnosticKind::MissingIndex("example#Request$other".into()),
]; "indexed service requires sibling despite invalid range")]
#[test_case("@eventHeader field: Speling", "string Spelling", &[DiagnosticKind::UnknownTarget("example#Speling".into())]; "unresolved header target")]
#[test_case("@eventHeader field: Spelling", "string Spelling", &[]; "resolved header target is exempt")]
#[test_case("@eventHeader field: Spelling", "float Spelling", &[
    DiagnosticKind::MissingIndex("example#Request$field".into()),
    DiagnosticKind::InvalidTraitTarget {
        target: "example#Request$field".into(), trait_id: "smithy.api#eventHeader".into(),
        selector: "structure >\n:test(member > :test(boolean, byte, short, integer, long, blob, string, timestamp))".into(),
    },
]; "resolved ineligible header requires index")]
#[test_case("@eventPayload field: Payload", "operation Payload {}", &[DiagnosticKind::InvalidMemberTarget("example#Payload".into())]; "operation is rejected as payload")]
#[test_case("@eventPayload field: Payload", "string Payload", &[]; "accepted payload is exempt")]
#[test_case("field: Payload", "string Payload", &[DiagnosticKind::MissingIndex("example#Request$field".into())]; "accepted target without payload still requires index")]
#[test_case("field: Target", "service Target {}", &[DiagnosticKind::InvalidMemberTarget("example#Target".into())]; "rejected service target")]
#[test_case("field: Target", "resource Target {}", &[DiagnosticKind::InvalidMemberTarget("example#Target".into())]; "rejected resource target")]
#[test_case("field: Target", "@input structure Target { nested: String }", &[DiagnosticKind::InvalidMemberTarget("example#Target".into())]; "rejected dedicated input is not traversed")]
#[test_case("field: Target", "@output structure Target { nested: String }", &[DiagnosticKind::InvalidMemberTarget("example#Target".into())]; "rejected dedicated output is not traversed")]
#[test_case("field: Target", "@trait structure Target { nested: String }", &[DiagnosticKind::TraitTarget("example#Target".into())]; "rejected local trait target")]
#[test_case("field: smithy.api#required", "", &[DiagnosticKind::TraitTarget("smithy.api#required".into())]; "rejected prelude trait target")]
#[test_case("field: smithy.api#NonEmptyString", "", &[DiagnosticKind::UnknownTarget("smithy.api#NonEmptyString".into())]; "rejected private prelude target")]
#[test_case("field: Target", "@mixin structure Target { nested: String }", &[DiagnosticKind::MixinTarget("example#Target".into())]; "rejected mixin target")]
#[test_case("field: Unit", "", &[DiagnosticKind::UnitTarget("example#Request$field".into())]; "rejected structure Unit target")]
#[test_case("@idx(0) field: Target", "operation Target {}", &[
    DiagnosticKind::InvalidMemberTarget("example#Target".into()),
    DiagnosticKind::IndexRange("example#Request$field".into()),
]; "rejected operation target still checks explicit index range")]
#[test_case("field: Target, other: String", "operation Target {}", &[
    DiagnosticKind::InvalidMemberTarget("example#Target".into()),
    DiagnosticKind::MissingIndex("example#Request$other".into()),
]; "rejected operation target does not suppress valid sibling")]
#[test_case("@idx(0) field: Speling", "string Spelling", &[
    DiagnosticKind::UnknownTarget("example#Speling".into()),
    DiagnosticKind::IndexRange("example#Request$field".into()),
]; "unresolved target still checks explicit index range")]
#[test_case("field: Speling, other: String", "string Spelling", &[
    DiagnosticKind::UnknownTarget("example#Speling".into()),
    DiagnosticKind::MissingIndex("example#Request$other".into()),
]; "unresolved target does not suppress resolved sibling")]
fn indexed_service_checks_only_eligible_members(
    members: &str,
    definition: &str,
    expected: &[DiagnosticKind],
) {
    let source = format!(
        "namespace example\nuse smithy.protocols#indexed\nuse smithy.protocols#idx\n\
         @indexed service Api {{ operations: [Read] }}\n\
         operation Read {{ input: Request }}\n\
         structure Request {{ {members} }}\n{definition}"
    );
    let doc = parse_document(&source).unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    assert_eq!(report.model.is_some(), expected.is_empty());
    assert!(
        report.diagnostics.iter().map(|d| &d.kind).eq(expected),
        "{:?}",
        report.diagnostics
    );
}

#[test_case("", None; "reachable enum needs no indexes")]
#[test_case("@idx(1)", Some(DiagnosticKind::IndexTarget("example#Option$A".into())); "reachable enum still rejects explicit index")]
fn indexed_service_enum_members(annotation: &str, expected: Option<DiagnosticKind>) {
    let source = format!(
        "$version: \"2.0\"\nnamespace example\nuse smithy.protocols#indexed\n\
         use smithy.protocols#idx\n\
         @indexed service Api {{ operations: [Read] }}\n\
         operation Read {{ input: Request }}\n\
         structure Request {{ @idx(1) option: Option }}\n\
         enum Option {{ {annotation} A }}"
    );
    let protocol = parse_document(PROTOCOL).unwrap();
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    if let Some(expected) = expected {
        let [error] = report.diagnostics.as_slice() else {
            panic!("{:?}", report.diagnostics);
        };
        assert_eq!(error.kind, expected);
        assert_eq!(&source[error.primary.span.clone()], annotation);
    } else {
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        let model = report.model.unwrap();
        assert_eq!(model.validate_indexes(), Ok(()));
        assert_eq!(
            rusty_smithy_serialization::from_json_ast(&to_json_ast(&model).unwrap()).unwrap(),
            model
        );
    }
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

#[test_case("example#Absent$x", "0"; "missing container")]
#[test_case("example#Record$typo", "1"; "missing member of existing container")]
fn constructed_model_rejects_orphaned_indexes(target: &str, index: &str) {
    let doc = parse_document("namespace example\nstructure Record { x: String }").unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let mut model = assemble(&[("protocol", &protocol), ("doc", &doc)]).unwrap();
    assert_eq!(model.validate_indexes(), Ok(()));
    let previous = model.traits.entry(target.into()).or_default().insert(
        "smithy.protocols#idx".into(),
        MetadataValue::Number(index.into()),
    );
    assert!(previous.is_none());

    assert_eq!(
        to_json_ast(&model).unwrap_err(),
        format!("unknown trait target {target}")
    );
    assert_eq!(
        model.validate_indexes(),
        Err(DiagnosticKind::IndexTarget(target.into()))
    );
}

#[test_case("+1"; "leading plus")]
#[test_case("01"; "leading zero")]
fn constructed_model_rejects_invalid_index_spelling(index: &str) {
    let doc = parse_document("namespace example\nstructure Record { x: String }").unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let mut model = assemble(&[("protocol", &protocol), ("doc", &doc)]).unwrap();
    let target = "example#Record$x";
    let previous = model.traits.entry(target.into()).or_default().insert(
        "smithy.protocols#idx".into(),
        MetadataValue::Number(index.into()),
    );
    assert!(previous.is_none());

    assert!(
        to_json_ast(&model)
            .unwrap_err()
            .contains("invalid node number")
    );
    assert_eq!(
        model.validate_indexes(),
        Err(DiagnosticKind::IndexRange(target.into()))
    );
}

#[test_case("1e", false; "missing exponent digits")]
#[test_case("1.", false; "missing fractional digits")]
#[test_case("01.0", false; "decimal with leading zero")]
#[test_case("1.0", true; "exact decimal")]
fn constructed_mixin_index_inheritance(index: &str, inherited: bool) {
    let doc = parse_document(
        "$version: \"2.0\"\nnamespace example\n@mixin structure Z {}\nstructure A {}",
    )
    .unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let mut model = assemble(&[("protocol", &protocol), ("doc", &doc)]).unwrap();
    let idx = "smithy.protocols#idx";
    let value = MetadataValue::Number(index.into());
    let previous = model
        .traits
        .entry("example#Z".into())
        .or_default()
        .insert(idx.into(), value.clone());
    assert!(previous.is_none());
    model
        .expand_mixins(&[("example#A".into(), vec!["example#Z".into()])].into())
        .unwrap();

    let expected = if inherited {
        DiagnosticKind::IndexTarget("example#A".into())
    } else {
        DiagnosticKind::IndexRange("example#Z".into())
    };
    assert_eq!(model.validate_indexes(), Err(expected));
    assert_eq!(
        model
            .traits
            .get("example#A")
            .and_then(|traits| traits.get(idx)),
        inherited.then_some(&value)
    );
}

#[test_case("@idx(65536) string Value", "example#Value", "@idx(65536)"; "root above maximum")]
#[test_case("@idx(-0) string Value", "example#Value", "@idx(-0)"; "root negative zero")]
#[test_case("list Values { @idx(0) member: String }", "example#Values$member", "@idx(0)"; "list member below minimum")]
#[test_case("@mixin structure Fields { @idx(0) x: String }\nstructure Record with [Fields] {}", "example#Fields$x", "@idx(0)"; "mixin member remains on declaration")]
fn ineligible_index_reports_selector_and_range(body: &str, id: &str, application: &str) {
    let source = format!("namespace example\nuse smithy.protocols#idx\n{body}");
    let doc = parse_document(&source).unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let files = [("protocol", &protocol), ("doc", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [selector, range] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert_eq!(selector.kind, DiagnosticKind::IndexTarget(id.into()));
    assert_eq!(range.kind, DiagnosticKind::IndexRange(id.into()));
    assert_eq!(selector.primary, range.primary);
    assert_eq!(selector.primary.source, "doc");
    assert_eq!(&source[selector.primary.span.clone()], application);

    let first = assemble(&files).unwrap_err();
    assert_eq!(first.message, selector.kind.to_string());
    assert_eq!(first.span, selector.primary.span);
}

#[test_case(r#""bad""#, false, true; "string")]
#[test_case("1.000000000000000000001", false, true; "fraction cannot round to integer")]
#[test_case("2147483648", false, true; "above signed maximum")]
#[test_case("-2147483649", false, true; "below signed minimum")]
#[test_case("-2147483648", true, true; "signed minimum")]
#[test_case("2147483647", true, true; "signed maximum")]
#[test_case("0", true, true; "below wire minimum")]
#[test_case("1", true, false; "wire minimum")]
#[test_case("65535", true, false; "wire maximum")]
#[test_case("65536", true, true; "above wire maximum")]
#[test_case("1.0", true, true; "exact decimal still fails integer node validation")]
#[test_case("214748364700e-2", true, true; "exponent at signed maximum")]
#[test_case("214748364800e-2", false, true; "exponent above signed maximum")]
#[test_case("100e-0002", true, true; "negative padded exponent at one")]
#[test_case("1e-0000", true, true; "negative zero exponent at one")]
fn root_mixin_index_inheritance(value: &str, constructible: bool, invalid_wire_index: bool) {
    let application = format!("@idx({value})");
    let source = format!(
        "$version: \"2.0\"\nnamespace example\nuse smithy.protocols#idx\n\
         @mixin {application} structure Z {{}}\nstructure A with [Z] {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let files = [("protocol", &protocol), ("doc", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());

    let mut expected = Vec::new();
    if constructible {
        for id in ["example#A", "example#Z"] {
            expected.push(DiagnosticKind::IndexTarget(id.into()));
            if invalid_wire_index {
                expected.push(DiagnosticKind::IndexRange(id.into()));
            }
        }
    } else {
        expected.push(DiagnosticKind::IndexRange("example#Z".into()));
    }
    let span_start = source.find(&application).unwrap();
    assert_eq!(
        report.diagnostics.len(),
        expected.len(),
        "{:?}",
        report.diagnostics
    );
    for (error, kind) in report.diagnostics.iter().zip(&expected) {
        assert_eq!(&error.kind, kind);
        assert_eq!(error.primary.source, "doc");
        assert_eq!(
            error.primary.span,
            span_start..span_start + application.len()
        );
    }
    let first = expected[0].to_string();
    assert_eq!(assemble(&files).unwrap_err().message, first);

    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{
            "smithy.protocols#idx":{{"type":"integer","traits":{{"smithy.api#trait":{{}}}}}},
            "example#Z":{{"type":"structure",
                "traits":{{"smithy.api#mixin":{{}},"smithy.protocols#idx":{value}}}}},
            "example#A":{{"type":"structure","mixins":[{{"target":"example#Z"}}]}}
        }}}}"#
    );
    assert_eq!(
        rusty_smithy_serialization::from_json_ast(&json).unwrap_err(),
        first
    );
}

#[test_case("", "@mixin", Some(("last", "@idx(65536)", true)); "later parent wins through intermediate mixin")]
#[test_case("@idx(65535)", "@mixin", Some(("record", "@idx(65535)", false)); "local application wins at maximum")]
#[test_case("", "@mixin(localTraits: [idx]) @idx(0)", None; "local trait is not inherited")]
fn inherited_root_index_reports_winning_application(
    local: &str,
    middle: &str,
    expected: Option<(&str, &str, bool)>,
) {
    let first = "namespace example\nuse smithy.protocols#idx\n@mixin @idx(0) structure First {}";
    let last = "namespace example\nuse smithy.protocols#idx\n@mixin structure Last {}\n\
                apply Last @idx(65536)";
    let record = format!(
        "namespace example\nuse smithy.protocols#idx\n\
         {middle} structure Middle with [First, Last, First] {{}}\n\
         {local} structure Record with [Middle] {{}}"
    );
    let sources = [
        ("protocol", PROTOCOL),
        ("first", first),
        ("last", last),
        ("record", &record),
    ];
    let docs = sources.map(|(_, source)| parse_document(source).unwrap());
    let files: [_; 4] = std::array::from_fn(|i| (sources[i].0, &docs[i]));
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let mut expected_errors = vec![
        ("example#First", "first", "@idx(0)", true),
        ("example#Last", "last", "@idx(65536)", true),
    ];
    if middle == "@mixin" {
        expected_errors.push(("example#Middle", "last", "@idx(65536)", true));
    } else {
        expected_errors.push(("example#Middle", "record", "@idx(0)", true));
    }
    if let Some((origin, annotation, range)) = expected {
        expected_errors.push(("example#Record", origin, annotation, range));
    }
    let mut diagnostics = report.diagnostics.iter();
    for (id, origin, annotation, range) in expected_errors {
        let selector = diagnostics.next().unwrap();
        assert_eq!(selector.kind, DiagnosticKind::IndexTarget(id.into()));
        assert_eq!(selector.primary.source, origin);
        let (_, source) = sources.iter().find(|(name, _)| *name == origin).unwrap();
        let start = source.find(annotation).unwrap();
        assert_eq!(selector.primary.span, start..start + annotation.len());
        if range {
            let range = diagnostics.next().unwrap();
            assert_eq!(range.kind, DiagnosticKind::IndexRange(id.into()));
            assert_eq!(range.primary, selector.primary);
        }
    }
    assert!(diagnostics.next().is_none(), "{:?}", report.diagnostics);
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

#[test_case("with [base#A]", "", "first"; "single parent")]
#[test_case("with [base#A, base#B, base#A]", "", "second"; "repeated parent preserves later distinct span")]
#[test_case("with [base#B]", "", "second"; "inherited local override wins")]
#[test_case("with [base#A, base#B, base#A]", "name: String", "record"; "local override wins")]
#[test_case("", "name: String", "record"; "local member without a mixin")]
fn missing_index_points_at_effective_member(mixins: &str, local: &str, expected_source: &str) {
    let first = "namespace base\n@mixin structure A { name: String }";
    let second = "namespace base\n@mixin structure B with [A] {\n    name: String\n}";
    assert_missing_index_location(
        IDX,
        &format!(
            "namespace example\nstructure Record {mixins} {{ @smithy.protocols#idx(1) value: String\n{local} }}"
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
    let good = "namespace data\nstring Key\nresource R {identifiers: {id: Key}}\n\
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
    let [index] = locations.as_slice() else {
        panic!("{locations:?}")
    };
    assert_eq!(index.kind, DiagnosticKind::MissingIndex("api#S$id".into()));
    let start = source(expected_source).rfind(token).unwrap();
    assert_eq!(index.primary.source, expected_source);
    assert_eq!(index.primary.span, start..start + token.len());
}

#[test_case("id: Missing", "$id @idx(1) other: String", true, ("mixin", "id"), &DiagnosticKind::MissingIndex("example#S$id".into()); "failed resource elision uses defining span")]
#[test_case("id: String", "$id @idx(1) other: String", false, ("doc", "$id"), &DiagnosticKind::MissingIndex("example#S$id".into()); "successful resource elision keeps local span")]
#[test_case("other: String", "$id @idx(1) other: String", false, ("doc", "$id"), &DiagnosticKind::MissingIndex("example#S$id".into()); "successful mixin elision keeps local span")]
#[test_case("id: Missing", "@idx(2) $id @idx(1) other: String", true, ("mixin", "id"), &DiagnosticKind::MissingIndex("example#S$id".into()); "failed resource elision rejects local index")]
#[test_case("other: String", "id: Missing @idx(1) other: String", true, ("mixin", "id"), &DiagnosticKind::MissingIndex("example#S$id".into()); "failed explicit override uses defining span")]
#[test_case("other: String", "@idx(1) other: String id: String", false, ("doc", "id"), &DiagnosticKind::MissingIndex("example#S$id".into()); "successful explicit override keeps local span")]
#[test_case("other: String", "@idx(2) id: Missing @idx(1) other: String", true, ("mixin", "id"), &DiagnosticKind::MissingIndex("example#S$id".into()); "failed explicit override rejects local index")]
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
    assert_eq!(privacy.kind, DiagnosticKind::UnknownTarget(target.into()));
    assert_eq!(privacy.primary.source, "api");
    assert_eq!(&source[privacy.primary.span.clone()], target);
    if inherited_target == "Key" {
        assert_eq!(
            index.kind,
            DiagnosticKind::PrivateInheritedTarget {
                member: "api#S$id".into(),
                target: target.into(),
            }
        );
        assert_eq!(&source[index.primary.span.clone()], "data#Fields");
        return;
    }
    assert_eq!(index.kind, DiagnosticKind::MissingIndex("api#S$id".into()));
    assert_eq!(index.primary.source, "data");
    assert_eq!(&data[index.primary.span.clone()], "$id");
}

#[test_case("", true; "rejected local index does not cover the inherited member")]
#[test_case("apply Request$x @idx(1)", false; "apply indexes the recovered inherited member")]
fn rejects_index_on_failed_mixin_override(apply: &str, missing_index: bool) {
    let source = format!(
        "namespace example\nuse smithy.protocols#indexed\nuse smithy.protocols#idx\n\
         @indexed service Api {{ operations: [Read] }}\n\
         operation Read {{ input: Request }}\n\
         @mixin structure Fields {{ x: String }}\n\
         structure Request with [Fields] {{ @idx(0) x: Missing }}\n{apply}"
    );
    let doc = parse_document(&source).unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    let (first, rest) = report.diagnostics.split_first().unwrap();
    assert_eq!(
        first.kind,
        DiagnosticKind::UnknownTarget("example#Missing".into())
    );
    assert_eq!(&source[first.primary.span.clone()], "Missing");
    if missing_index {
        let [diagnostic] = rest else {
            panic!("{rest:?}");
        };
        assert_eq!(
            diagnostic.kind,
            DiagnosticKind::MissingIndex("example#Request$x".into())
        );
        let start = source.find("x: String").unwrap();
        assert_eq!(diagnostic.primary.span, start..start + 1);
    } else {
        assert!(rest.is_empty(), "{rest:?}");
    }
}

#[test]
fn locates_all_missing_indexes_in_wide_inline_input() {
    let count = 2048;
    let mut source = String::from(
        "namespace example\nuse smithy.protocols#indexed\n\
         @indexed service Api { operations: [Read] }\n\
         operation Read { input := {\n",
    );
    for index in 0..count {
        writeln!(source, "    field{index:04}: String").unwrap();
    }
    source.push_str("} }");
    let doc = parse_document(&source).unwrap();
    let protocol = parse_document(PROTOCOL).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("api", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(report.diagnostics.len(), count);
    for (index, error) in report.diagnostics.iter().enumerate() {
        let name = format!("field{index:04}");
        assert_eq!(
            error.kind,
            DiagnosticKind::MissingIndex(format!("example#ReadInput${name}"))
        );
        assert_eq!(error.primary.source, "api");
        assert_eq!(&source[error.primary.span.clone()], name);
    }
}

#[test_case("@mixin", "@indexed", "@idx(1)", None; "consumer apply completes inherited service closure")]
#[test_case("@mixin", "@indexed", "@idx(2)", Some(("@idx(2)", DiagnosticKind::IndexGap("example#Request$name".into(), 1, 1))); "consumer apply locates inherited member gap")]
#[test_case("@mixin", "@indexed", "", Some(("name", DiagnosticKind::MissingIndex("example#Request$name".into()))); "indexed service checks inherited operation")]
#[test_case("@mixin @indexed", "", "", Some(("name", DiagnosticKind::MissingIndex("example#Request$name".into()))); "inherited indexed activates consumer closure")]
#[test_case("@mixin(localTraits: [indexed]) @indexed", "", "", None; "local indexed does not activate inherited operation")]
fn checks_indexes_through_inherited_service_operation(
    policy: &str,
    consumer: &str,
    annotation: &str,
    expected: Option<(&str, DiagnosticKind)>,
) {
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
{policy} service Policy {{}}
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

#[test_case("{}", r#","example#Request$name":{"type":"apply","traits":{"smithy.protocols#idx":1}}"#, None; "apply completes inherited service closure")]
#[test_case("{}", "", Some("missing idx on example#Request$name"); "inherited policy requires an index")]
#[test_case(r#"{"localTraits":["smithy.protocols#indexed"]}"#, "", None; "local policy does not require an index")]
fn json_checks_indexes_after_mixin_and_apply_expansion(
    mixin: &str,
    application: &str,
    expected: Option<&str>,
) {
    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{
            "smithy.protocols#idx":{{"type":"integer","traits":{{"smithy.api#trait":{{}}}}}},
            "smithy.protocols#indexed":{{"type":"structure","traits":{{"smithy.api#trait":{{}}}}}},
            "example#Fields":{{"type":"structure","traits":{{"smithy.api#mixin":{{}}}},
                "members":{{"name":{{"target":"smithy.api#String"}}}}}},
            "example#Request":{{"type":"structure","mixins":[{{"target":"example#Fields"}}]}},
            "example#Read":{{"type":"operation","input":{{"target":"example#Request"}}}},
            "example#Policy":{{"type":"service",
                "traits":{{"smithy.api#mixin":{mixin},"smithy.protocols#indexed":{{}}}}}},
            "example#Api":{{"type":"service","mixins":[{{"target":"example#Policy"}}],
                "operations":[{{"target":"example#Read"}}]}}{application}
        }}}}"#
    );
    let result = rusty_smithy_serialization::from_json_ast(&json);
    if let Some(expected) = expected {
        assert_eq!(result.unwrap_err(), expected);
    } else {
        let model = result.unwrap();
        let index = model
            .traits
            .get("example#Request$name")
            .and_then(|traits| traits.get("smithy.protocols#idx"));
        let expected_index = (!application.is_empty()).then(|| MetadataValue::Number("1".into()));
        assert_eq!(index, expected_index.as_ref());
    }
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

#[test]
fn reports_trait_conflict_before_index_overflow() {
    assert_trait_error_before_index_overflow_and_unknown_target(
        "structure Record",
        "name: Missing",
        "",
        "@documentation(\"first\") @documentation(\"second\")",
        "@documentation(\"second\")",
        &DiagnosticKind::TraitConflict {
            target: "example#Record$name".into(),
            trait_id: "smithy.api#documentation".into(),
        },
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
    let report = assemble_with_diagnostics(&files);
    let [annotation, overflow, target] = report.diagnostics.as_slice() else {
        panic!("expected trait error, overflow and unknown target")
    };
    assert_eq!(&annotation.kind, trait_error);
    assert_eq!(error, annotation.clone().into());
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
