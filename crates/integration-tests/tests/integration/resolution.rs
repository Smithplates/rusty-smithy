//! Verify shape resolution and diagnostics through the public assembly API.

use rusty_smithy_ast::SimpleType;
use rusty_smithy_interpreter::{ResolvedShape, assemble};
use rusty_smithy_parser::parse_document;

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
