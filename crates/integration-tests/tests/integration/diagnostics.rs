//! Check structured diagnostics through the public assembly APIs.

use std::fmt::Write;
use std::fs;

use rusty_smithy_ast::{NodeKind, StatementKind, Target};
use rusty_smithy_interpreter::{
    DiagnosticKind as Kind, Severity, SourceRange, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use test_case::test_case;

/// Project a Rust byte offset to Java's one-based line and UTF-16 column.
pub(super) fn position(source: &str, offset: usize) -> String {
    let prefix = &source[..offset];
    let line = prefix.matches('\n').count() + 1;
    let column = prefix.rsplit('\n').next().unwrap().encode_utf16().count() + 1;
    format!("{line}:{column}")
}

#[test_case(0, "@default(\"z\")"; "root pattern")]
#[test_case(1, "\"é\""; "inherited Unicode length")]
#[test_case(2, "0"; "inherited zero warning")]
#[test_case(3, "3"; "member range")]
#[test_case(4, "\"\""; "member blob length")]
fn matches_java_default_constraints(index: usize, token: &str) {
    let source = include_str!("../../fixtures/defaults/constraints.smithy");
    let expected = include_str!("../../fixtures/defaults/constraints.txt");
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("constraints", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(report.diagnostics.len(), expected.lines().count());
    let finding = &report.diagnostics[index];
    let event = expected.lines().nth(index).unwrap();
    assert_eq!(&source[finding.primary.span.clone()], token);
    assert!(event.starts_with(&format!("{} DefaultTrait", finding.severity())));
    assert!(event.ends_with(&format!(
        " {}",
        position(source, finding.primary.span.start)
    )));
    assert!(matches!(
        finding.kind,
        Kind::DefaultConstraint(..) | Kind::ZeroDefaultOutOfRange(..)
    ));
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
                let members = document
                    .statements
                    .iter()
                    .find_map(|statement| {
                        let StatementKind::Shape(shape) = &statement.kind else {
                            return None;
                        };
                        let members = shape.kind.members();
                        (!members.is_empty()).then_some(members)
                    })
                    .unwrap();
                let [member] = members else {
                    panic!("expected one member");
                };
                let Target::Relative(target) = &member.target else {
                    panic!("expected a relative target");
                };
                assert_eq!(*span, target.span);
                ("Target.UnresolvedShape", member.name.span.start)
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
#[test_case("use smithy.api#String\nuse other#String", "smithy.api#String", "other#String"; "conflicting imports")]
#[test_case("use smithy.api#String\nstring String", "smithy.api#String", "String"; "import and declaration")]
fn links_name_collisions_to_the_first_binding(body: &str, original: &str, repeated: &str) {
    let source = format!("$version: \"2.0\"\nnamespace test\n{body}");
    let document = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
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
fn rejects_member_import_matching_a_malformed_public_ast_declaration() {
    let prefix = "$version: \"2.0\"\n// café\nnamespace consumer\nuse ";
    let mut consumer = parse_document(&format!("{prefix}provider#Data")).unwrap();
    let mut provider =
        parse_document("$version: \"2.0\"\nnamespace provider\nstring Data").unwrap();
    let files = [
        ("consumer.smithy", &consumer),
        ("provider.smithy", &provider),
    ];
    assert!(assemble(&files).is_ok());

    let StatementKind::Use(import) = &mut consumer.statements.last_mut().unwrap().kind else {
        panic!("expected an import");
    };
    import.value.push_str("$member");
    let StatementKind::Shape(shape) = &mut provider.statements.last_mut().unwrap().kind else {
        panic!("expected a shape declaration");
    };
    shape.name.value.push_str("$member");

    let files = [
        ("consumer.smithy", &consumer),
        ("provider.smithy", &provider),
    ];
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.source, "consumer.smithy");
    assert_eq!(
        strict.span,
        prefix.len()..prefix.len() + "provider#Data".len()
    );
    assert_eq!(strict.message, "cannot import member provider#Data$member");

    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected one diagnostic, got {report:?}");
    };
    assert_eq!(
        error.kind,
        Kind::MemberImport("provider#Data$member".into())
    );
    assert_eq!(error.severity(), Severity::Error);
    assert_eq!(error.primary.source, strict.source);
    assert_eq!(error.primary.span, strict.span);
    assert!(error.related.is_none());
}

#[test]
fn links_each_use_of_a_missing_import_to_one_warning() {
    let source = "$version: \"2.0\"\nnamespace test\nuse missing#String\nstructure S { a: String b: String }";
    let document = parse_document(source).unwrap();
    let files = [("test", &document)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [warning, first, second] = report.diagnostics.as_slice() else {
        panic!("expected one warning and two target errors");
    };
    let id = "missing#String";
    let start = source.find(id).unwrap();
    assert_eq!(warning.kind, Kind::UnknownImport(id.into()));
    assert_eq!(warning.severity(), Severity::Warning);
    assert_eq!(warning.primary.source, "test");
    assert_eq!(warning.primary.span, start..start + id.len());
    assert!(warning.related.is_none());
    for (error, member) in [(first, "a: "), (second, "b: ")] {
        let start = source.find(member).unwrap() + member.len();
        assert_eq!(error.kind, Kind::UnknownTarget(id.into()));
        assert_eq!(error.severity(), Severity::Error);
        assert_eq!(error.primary.source, "test");
        assert_eq!(error.primary.span, start..start + "String".len());
        assert_eq!(error.related.as_ref(), Some(&warning.primary));
    }
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.source, warning.primary.source);
    assert_eq!(strict.span, warning.primary.span);
    assert_eq!(strict.message, "unknown import missing#String");
}

#[test]
fn conflicting_import_keeps_the_first_unresolved_binding() {
    let source = "$version: \"2.0\"\nnamespace test\nuse missing#String\nuse smithy.api#String\nstructure S { a: String }";
    let document = parse_document(source).unwrap();
    let files = [("test", &document)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [warning, collision, target] = report.diagnostics.as_slice() else {
        panic!("expected one warning, one collision, and one target error");
    };
    assert_eq!(warning.kind, Kind::UnknownImport("missing#String".into()));
    assert_eq!(warning.severity(), Severity::Warning);
    assert_eq!(
        collision.kind,
        Kind::ConflictingImports("smithy.api#String".into(), "missing#String".into())
    );
    assert_eq!(collision.severity(), Severity::Error);
    assert_eq!(collision.related.as_ref(), Some(&warning.primary));
    assert_eq!(target.kind, Kind::UnknownTarget("missing#String".into()));
    assert_eq!(target.severity(), Severity::Error);
    assert_eq!(target.related.as_ref(), Some(&warning.primary));
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.span, warning.primary.span);
    assert_eq!(strict.message, "unknown import missing#String");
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
fn preserves_malformed_metadata_target_spelling_in_public_ast() {
    let prefix = "$version: \"2.0\"\n// café\nmetadata ref = ";
    let mut document = parse_document(&format!("{prefix}String")).unwrap();
    let StatementKind::Metadata { value, .. } = &mut document.statements.last_mut().unwrap().kind
    else {
        panic!("expected metadata");
    };
    let NodeKind::ShapeId(id) = &mut value.kind else {
        panic!("expected shape ID");
    };
    id.push_str("$bad#member");

    let report = assemble_with_diagnostics(&[("test.smithy", &document)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected one diagnostic, got {report:?}");
    };
    assert_eq!(
        error.kind,
        Kind::UnknownMetadataTarget("String$bad#member".into())
    );
    assert_eq!(error.primary.source, "test.smithy");
    assert_eq!(
        error.primary.span,
        prefix.len()..prefix.len() + "String".len()
    );
    assert!(error.related.is_none());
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
