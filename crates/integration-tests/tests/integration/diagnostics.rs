//! Check structured diagnostics through the public assembly APIs.

use std::fmt::Write;
use std::fs;

use rusty_smithy_ast::StatementKind;
use rusty_smithy_interpreter::{
    DiagnosticKind as Kind, Severity, SourceRange, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use test_case::test_case;

pub(super) fn position(source: &str, offset: usize) -> String {
    let prefix = &source[..offset];
    let line = prefix.matches('\n').count() + 1;
    let column = prefix.rsplit('\n').next().unwrap().chars().count() + 1;
    format!("{line}:{column}")
}

#[test_case("unused", true; "unused missing import permits a model")]
#[test_case("used", false; "missing import shadows prelude")]
#[test_case("target", false; "invalid member target")]
#[test_case("metadata", false; "missing syntactic id")]
fn matches_java_severity_and_location(case: &str, usable: bool) {
    let path = format!("fixtures/assembly/diagnostics/{case}");
    let source = fs::read_to_string(format!("{path}.smithy")).unwrap();
    let mut document = parse_document(&source).unwrap();
    let files = [(case, &document)];
    let report = assemble_with_diagnostics(&files);
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.span, report.diagnostics[0].primary.span);
    let expected_model = usable.then(|| {
        document
            .statements
            .retain(|statement| !matches!(statement.kind, StatementKind::Use(_)));
        assemble(&[(case, &document)]).unwrap()
    });
    assert_eq!(report.model, expected_model);
    let mut projection = String::new();
    for diagnostic in &report.diagnostics {
        let span = &diagnostic.primary.span;
        assert_eq!(diagnostic.primary.source, case);
        let (category, offset) = match &diagnostic.kind {
            Kind::UnknownImport(id) => {
                assert_eq!(&source[span.clone()], id);
                ("Model", span.start)
            }
            Kind::UnknownMetadataTarget(id) => {
                assert_eq!(&source[span.clone()], id);
                ("SyntacticShapeIdTarget", span.start)
            }
            Kind::UnknownTarget(id) => {
                let expected = if case == "used" {
                    "missing#String"
                } else {
                    "demo#Ghost"
                };
                assert_eq!(id, expected);
                assert_eq!(&source[span.clone()], expected.split_once('#').unwrap().1);
                if case == "used" {
                    assert_eq!(
                        diagnostic.related.as_ref(),
                        Some(&report.diagnostics[0].primary)
                    );
                }
                // Java anchors these single-member fixtures at the member name.
                let member = source.find("x: ").unwrap();
                assert_eq!(span.start, member + "x: ".len());
                ("Target.UnresolvedShape", member)
            }
            other => panic!("unexpected finding {other:?}"),
        };
        writeln!(
            projection,
            "{} {category} {}",
            diagnostic.severity(),
            position(&source, offset)
        )
        .unwrap();
    }
    assert_eq!(
        projection,
        fs::read_to_string(format!("{path}.txt")).unwrap()
    );
}

#[test_case("string Name\nstring Name", "Name", "Name"; "repeated declaration")]
#[test_case("use one#Name\nuse two#Name", "one#Name", "two#Name"; "conflicting imports")]
#[test_case("use one#Name\nstring Name", "one#Name", "Name"; "import and declaration")]
fn links_name_collisions_to_the_first_binding(body: &str, original: &str, repeated: &str) {
    let source = format!("$version: \"2.0\"\nnamespace test\n{body}");
    let document = parse_document(&source).unwrap();
    let one = parse_document("$version: \"2.0\"\nnamespace one\nstring Name").unwrap();
    let two = parse_document("$version: \"2.0\"\nnamespace two\nstring Name").unwrap();
    let report = assemble_with_diagnostics(&[("test", &document), ("one", &one), ("two", &two)]);
    let [collision] = report.diagnostics.as_slice() else {
        panic!("expected one collision")
    };
    assert!(report.model.is_none());
    let first = source.find(original).unwrap();
    let last = source.rfind(repeated).unwrap();
    assert_eq!(collision.primary.span, last..last + repeated.len());
    assert_eq!(
        collision.related.as_ref().unwrap().span,
        first..first + original.len()
    );
}

#[test]
fn conflict_preserves_both_value_ranges_after_utf8() {
    let first = "$version: \"2.0\"\n// café\nmetadata \"α\" = \"💧\"";
    let second = "$version: \"2.0\"\r\nmetadata \"α\" = false";
    let a = parse_document(first).unwrap();
    let b = parse_document(second).unwrap();
    let report = assemble_with_diagnostics(&[("a", &a), ("b", &b)]);
    assert!(report.model.is_none());
    let [conflict] = report.diagnostics.as_slice() else {
        panic!("expected one conflict")
    };
    assert_eq!(conflict.kind, Kind::MetadataConflict("α".into()));
    assert_eq!(conflict.severity(), Severity::Error);
    assert_eq!(
        conflict.primary,
        SourceRange {
            source: "b".into(),
            span: second.len() - 5..second.len()
        }
    );
    assert_eq!(
        conflict.related,
        Some(SourceRange {
            source: "a".into(),
            span: first.len() - "\"💧\"".len()..first.len()
        })
    );
}

#[test]
fn rejected_prelude_shape_cannot_define_a_metadata_target() {
    let a = parse_document(
        "$version: \"2.0\"\nmetadata ref = smithy.api#String$fake\nnamespace smithy.api\nstructure String { fake: Integer }",
    )
    .unwrap();
    let b = parse_document("$version: \"2.0\"\nmetadata ref = true").unwrap();
    let files = [("a", &a), ("b", &b)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [duplicate, unknown] = report.diagnostics.as_slice() else {
        panic!("expected a duplicate shape and a missing metadata target");
    };
    assert_eq!(
        duplicate.kind,
        Kind::DuplicateShape("smithy.api#String".into())
    );
    assert_eq!(duplicate.severity(), Severity::Error);
    assert_eq!(
        duplicate.primary,
        SourceRange {
            source: "a".into(),
            span: 85..91
        }
    );
    assert!(duplicate.related.is_none());
    assert_eq!(
        unknown.kind,
        Kind::UnknownMetadataTarget("smithy.api#String$fake".into())
    );
    assert_eq!(unknown.severity(), Severity::Danger);
    assert_eq!(
        unknown.primary,
        SourceRange {
            source: "a".into(),
            span: 31..53
        }
    );
    assert!(unknown.related.is_none());

    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.source, duplicate.primary.source);
    assert_eq!(strict.span, duplicate.primary.span);
    assert_eq!(strict.message, "duplicate shape ID smithy.api#String");
}

#[test]
fn reports_independent_failures_in_pass_and_input_order() {
    let a = parse_document("$version: \"2.0\"\nmetadata m = [Missing {a: demo#Other}]\nnamespace demo\nstructure S { z: Z a: A }").unwrap();
    let b = parse_document(
        "$version: \"2.0\"\nmetadata m = true\nnamespace other\nstructure T { b: B }",
    )
    .unwrap();
    let files = [("z", &a), ("a", &b)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    assert_eq!(report, assemble_with_diagnostics(&files));
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        [
            Kind::UnknownTarget("demo#Z".into()),
            Kind::UnknownTarget("demo#A".into()),
            Kind::UnknownTarget("other#B".into()),
            Kind::UnknownMetadataTarget("smithy.api#Missing".into()),
            Kind::UnknownMetadataTarget("demo#Other".into()),
        ]
    );
}
