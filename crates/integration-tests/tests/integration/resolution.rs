//! Verify shape resolution and diagnostics through the public assembly API.

use rusty_smithy_ast::{ShapeKind, SimpleType, StatementKind, Target};
use rusty_smithy_interpreter::{
    DiagnosticKind, ResolvedShape, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use test_case::test_case;

#[test]
fn rejects_member_target_in_public_ast_with_root_import() {
    let source = "$version: \"2.0\"\n// café\nnamespace demo\nuse smithy.api#String\n\
                  structure S { value: String }";
    let mut document = parse_document(source).unwrap();
    let StatementKind::Shape(shape) = &mut document.statements.last_mut().unwrap().kind else {
        panic!("expected shape");
    };
    let ShapeKind::Structure { members, .. } = &mut shape.kind else {
        panic!("expected structure");
    };
    let Target::Relative(text) = &mut members[0].target else {
        panic!("expected relative target");
    };
    text.value.push_str("$member");

    let report = assemble_with_diagnostics(&[("test.smithy", &document)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected one diagnostic, got {report:?}");
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::UnknownTarget("demo#String$member".into())
    );
    let start = source.rfind("String").unwrap();
    assert_eq!(error.primary.source, "test.smithy");
    assert_eq!(error.primary.span, start..start + "String".len());
    assert_eq!(error.related, None);
    assert!(report.model.is_none());
}

#[test]
fn rejects_imported_trait_as_data_target() {
    let source = "$version: \"2.0\"\n// café\nnamespace demo\nuse smithy.api#required\n\
                  structure Record { value: required }";
    let document = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("trait.smithy", &document)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected one diagnostic, got {report:?}");
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::TraitTarget("smithy.api#required".into())
    );
    assert_eq!(&source[error.primary.span.clone()], "required");
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "trait.smithy");
    assert_eq!(&source[related.span.clone()], "smithy.api#required");
    assert!(report.model.is_none());
}

#[test_case("demo#Record$absent"; "member belongs to another root")]
#[test_case("demo#Text$field"; "scalar has no members")]
#[test_case("demo#Missing$field"; "unknown root")]
fn resolves_member_only_on_the_selected_root(id: &str) {
    let source = format!("$version: \"2.0\"\nmetadata ref = {id}");
    let references = parse_document(&source).unwrap();
    let types = parse_document("$version: \"2.0\"\nnamespace demo\nstring Text\nstructure Record { field: Text }\nstructure Other { absent: Text }").unwrap();
    let error = assemble(&[("refs", &references), ("types", &types)]).unwrap_err();
    assert_eq!(error.source, "refs");
    assert_eq!(&source[error.span], id);
}

#[test]
fn rejected_declarations_cannot_expose_private_prelude_roots() {
    let root = "TraitDiffRule";
    let id = format!("smithy.api#{root}");
    let source = format!(
        "$version: \"2.0\"\nmetadata ref = {id}\nnamespace smithy.api\nstructure {root} {{}}"
    );
    let document = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("collision", &document)]);
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        [
            DiagnosticKind::DuplicateShape(id.clone()),
            DiagnosticKind::UnknownMetadataTarget(id),
        ]
    );
}

#[test]
fn resolves_imports_before_namespace_and_prelude() {
    let definitions =
        parse_document("namespace example\nstring Choice\nstring String\nstring Local").unwrap();
    let imported = parse_document("namespace other\ninteger Choice").unwrap();
    let references = parse_document(
        "namespace example\nuse other#Choice\n\
         structure Record { imported: Choice, shadowed: String, local: Local, absolute: example#Choice }",
    )
    .unwrap();
    let model = assemble(&[
        ("references.smithy", &references),
        ("definitions.smithy", &definitions),
        ("imported.smithy", &imported),
    ])
    .unwrap();
    let ResolvedShape::Structure(members) = &model.shapes["example#Record"] else {
        panic!("expected structure");
    };
    for (member, (name, target)) in members.iter().zip([
        ("imported", "other#Choice"),
        ("shadowed", "example#String"),
        ("local", "example#Local"),
        ("absolute", "example#Choice"),
    ]) {
        assert_eq!(
            (member.name.as_str(), member.target.as_str()),
            (name, target)
        );
    }
    assert_eq!(members.len(), 4);
    assert!(matches!(
        model.shapes["example#String"],
        ResolvedShape::Simple(SimpleType::String)
    ));
}

#[test]
fn resolves_prelude_aliases_and_unit() {
    for target in [
        "String",
        "PrimitiveBoolean",
        "PrimitiveByte",
        "PrimitiveShort",
        "PrimitiveInteger",
        "PrimitiveLong",
        "PrimitiveFloat",
        "PrimitiveDouble",
        "Unit",
    ] {
        let source = format!("namespace example\nstructure Record {{ value: {target} }}");
        let document = parse_document(&source).unwrap();
        let model = assemble(&[("test.smithy", &document)]).unwrap();
        let ResolvedShape::Structure(members) = &model.shapes["example#Record"] else {
            panic!("expected structure for {target}");
        };
        assert_eq!(members.len(), 1, "{target}");
        assert_eq!(members[0].target, format!("smithy.api#{target}"));
        assert_eq!(model.shapes.len(), 1, "{target}");
    }
}

#[test]
fn imports_are_file_local() {
    let definitions = parse_document("namespace other\nstring Shared").unwrap();
    let importing =
        parse_document("namespace example\nuse other#Shared\nstructure First { value: Shared }")
            .unwrap();
    let source = "// café\nnamespace example\nstructure Second { value: Shared }";
    let unrelated = parse_document(source).unwrap();
    let error = assemble(&[
        ("definitions.smithy", &definitions),
        ("importing.smithy", &importing),
        ("unrelated.smithy", &unrelated),
    ])
    .unwrap_err();
    assert_eq!(error.source, "unrelated.smithy");
    assert_eq!(&source[error.span], "Shared");
    assert!(
        error.message.contains("example#Shared"),
        "{}",
        error.message
    );
}

#[test]
fn reports_unknown_targets_and_unused_imports_at_byte_spans() {
    let cases = [
        (
            "// café\nnamespace example\nstructure Record { value: Missing }",
            "Missing",
            "example#Missing",
        ),
        (
            "// café\nnamespace example\nstructure Record { value: other#Missing }",
            "other#Missing",
            "other#Missing",
        ),
        (
            "// café\nnamespace example\nuse other#Missing\nstring Present",
            "other#Missing",
            "other#Missing",
        ),
        (
            "// café\nnamespace example\nuse other#String\nstructure Record { value: String }",
            "other#String",
            "other#String",
        ),
    ];
    for (source, spelling, attempted_id) in cases {
        let document = parse_document(source).unwrap();
        let error = assemble(&[("test.smithy", &document)]).unwrap_err();
        assert_eq!(error.source, "test.smithy");
        assert_eq!(&source[error.span.clone()], spelling);
        assert_eq!(error.span.start, source.find(spelling).unwrap());
        assert!(error.message.contains(attempted_id), "{}", error.message);
    }
}

#[test]
fn reports_duplicate_declarations_and_import_collisions_at_names() {
    let cases = [
        ("// café\nnamespace other\nstring Same", "Same"),
        (
            "// café\nnamespace example\nuse other#Same\nuse other#Same",
            "other#Same",
        ),
        (
            "// café\nnamespace example\nuse other#String\nuse smithy.api#String",
            "smithy.api#String",
        ),
        (
            "// café\nnamespace example\nuse other#Same\nstring Same",
            "Same",
        ),
    ];
    let definitions = parse_document("namespace other\nstring Same\nstring String").unwrap();
    for (source, name) in cases {
        let document = parse_document(source).unwrap();
        let error = assemble(&[
            ("definitions.smithy", &definitions),
            ("test.smithy", &document),
        ])
        .unwrap_err();
        assert_eq!(error.source, "test.smithy");
        assert_eq!(&source[error.span.clone()], name);
        assert_eq!(error.span.start, source.rfind(name).unwrap());
    }
}
