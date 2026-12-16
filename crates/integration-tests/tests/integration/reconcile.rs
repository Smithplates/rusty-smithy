use rusty_smithy_interpreter::{
    DiagnosticKind as Kind, MetadataValue, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::to_json_ast;
use test_case::test_case;

const HEADER: &str = "$version: \"2.0\"\nnamespace example\n";

#[test_case(false; "import first")]
#[test_case(true; "qualified first")]
fn matches_java_merged_traits_and_targets(reverse: bool) {
    let imported =
        parse_document(include_str!("../../fixtures/reconcile/imported.smithy")).unwrap();
    let qualified =
        parse_document(include_str!("../../fixtures/reconcile/qualified.smithy")).unwrap();
    let types = parse_document(include_str!("../../fixtures/reconcile/types.smithy")).unwrap();
    let mut files = [
        ("imported", &imported),
        ("qualified", &qualified),
        ("types", &types),
    ];
    if reverse {
        files.reverse();
    }
    let model = assemble(&files).unwrap();
    assert_eq!(
        to_json_ast(&model).unwrap(),
        include_str!("../../fixtures/reconcile/model.json")
    );
}

#[test_case("structure S { z: String a: Integer }", "structure S { a: Integer z: String }"; "structure")]
#[test_case("map S { value: Integer key: String }", "map S { key: String value: Integer }"; "map")]
#[test_case("union S { z: String a: Unit }", "union S { a: Unit z: String }"; "union")]
#[test_case("enum S { Z A }", "enum S { A Z }"; "enum")]
#[test_case("intEnum S { Z = 1\nA = 2\n}", "intEnum S { A = 2\nZ = 1\n}"; "int enum")]
fn preserves_first_member_order(left: &str, right: &str) {
    let a = parse_document(&format!("{HEADER}{left}")).unwrap();
    let b = parse_document(&format!("{HEADER}{right}")).unwrap();
    let forward = assemble(&[("a", &a), ("b", &b)]).unwrap();
    let reverse = assemble(&[("b", &b), ("a", &a)]).unwrap();
    assert_eq!(forward, assemble(&[("a", &a)]).unwrap());
    assert_eq!(reverse, assemble(&[("b", &b)]).unwrap());
    assert_ne!(forward.shapes, reverse.shapes);
}

#[test_case("string S", "integer S"; "simple kind")]
#[test_case("structure S { x: String }", "union S { x: String }"; "aggregate kind")]
#[test_case("structure S { x: String }", "structure S {}"; "missing member")]
#[test_case("structure S { x: String }", "structure S { y: String }"; "member identity")]
#[test_case("list S { member: String }", "list S { member: Integer }"; "list target")]
#[test_case("use a#T\nstructure S { x: T }", "use b#T\nstructure S { x: T }"; "file local imports")]
#[test_case("use b#T\nstructure S { x: T }", "use a#T\nstructure S { x: T }"; "reversed imports")]
#[test_case("operation S {}", "operation S { input: I }\nstructure I {}"; "operation input")]
#[test_case("operation S {}", "operation S { errors: [E] }\n@error(\"client\") structure E {}"; "operation errors")]
fn reports_both_incompatible_names(left: &str, right: &str) {
    let first = format!("{HEADER}{left}");
    let second = format!("{HEADER}{right}");
    let a = parse_document(&first).unwrap();
    let b = parse_document(&second).unwrap();
    let one = parse_document("$version: \"2.0\"\nnamespace a\nstring T").unwrap();
    let two = parse_document("$version: \"2.0\"\nnamespace b\nstring T").unwrap();
    let report = assemble_with_diagnostics(&[("a", &a), ("b", &b), ("one", &one), ("two", &two)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(error.kind, Kind::IncompatibleShape("example#S".into()));
    assert_eq!(error.primary.source, "b");
    assert_eq!(&second[error.primary.span.clone()], "S");
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "a");
    assert_eq!(&first[related.span.clone()], "S");
}

#[test]
fn counts_dedicated_io_once_and_resolves_operation_defaults() {
    let a = parse_document(&format!(
        "{HEADER}@input structure I {{}}\noperation S {{ input: I }}"
    ))
    .unwrap();
    let b = parse_document(&format!(
        "{HEADER}operation S {{ output: Unit input: example#I }}"
    ))
    .unwrap();
    assert_eq!(
        assemble(&[("a", &a), ("b", &b)]).unwrap(),
        assemble(&[("a", &a)]).unwrap()
    );
}

#[test]
fn appends_trait_arrays_once_per_declaration() {
    let a = parse_document(&format!("{HEADER}@tags([\"a\"]) string S")).unwrap();
    let b = parse_document(&format!("{HEADER}@tags([\"b\"]) string S")).unwrap();
    let model = assemble(&[("a", &a), ("b", &b)]).unwrap();
    assert_eq!(
        model.traits["example#S"]["smithy.api#tags"],
        MetadataValue::Array(vec![
            MetadataValue::String("a".into()),
            MetadataValue::String("b".into()),
        ])
    );
}

#[test_case("@documentation(\"one\") string S", "@documentation(\"two\") string S", "example#S"; "root trait")]
#[test_case("enum S { A = \"one\"\n}", "enum S { A = \"two\"\n}", "example#S$A"; "member value")]
fn locates_trait_conflicts(left: &str, right: &str, expected: &str) {
    let a = parse_document(&format!("{HEADER}{left}")).unwrap();
    let b = parse_document(&format!("{HEADER}{right}")).unwrap();
    let report = assemble_with_diagnostics(&[("a", &a), ("b", &b)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(&error.kind, Kind::TraitConflict { target, .. } if target == expected));
    assert_eq!(error.primary.source, "b");
    assert_eq!(error.related.as_ref().unwrap().source, "a");
}

#[test_case("Example\nstring s", "Example#s"; "namespace and name")]
#[test_case("example\nstring s", "example#s"; "name only")]
fn compares_full_ids_without_case(body: &str, later: &str) {
    let a = parse_document(&format!("{HEADER}string S")).unwrap();
    let b = parse_document(&format!("$version: \"2.0\"\nnamespace {body}")).unwrap();
    let report = assemble_with_diagnostics(&[("a", &a), ("b", &b)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        Kind::ShapeIdConflict(later.into(), "example#S".into())
    );
    assert_eq!(error.related.as_ref().unwrap().source, "a");
}

#[test_case("structure S { a: String A: String }"; "structure members")]
#[test_case("enum S { a A }"; "enum members")]
fn locates_case_colliding_members(body: &str) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("file", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        Kind::ShapeIdConflict("example#S$A".into(), "example#S$a".into())
    );
    assert_eq!(&source[error.primary.span.clone()], "A");
    assert_eq!(&source[error.related.as_ref().unwrap().span.clone()], "a");
}

#[test_case("smithy.api", "New", &Kind::ReservedNamespace("smithy.api#New".into()); "new prelude declaration")]
#[test_case("Smithy.Api", "string", &Kind::ShapeIdConflict("Smithy.Api#string".into(), "smithy.api#String".into()); "public prelude")]
#[test_case("smithy.api", "traitdiffrule", &Kind::ShapeIdConflict("smithy.api#traitdiffrule".into(), "smithy.api#TraitDiffRule".into()); "private prelude")]
fn rejects_reserved_id(namespace: &str, name: &str, expected: &Kind) {
    let source = format!("$version: \"2.0\"\nnamespace {namespace}\nstring {name}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("file", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(&report.diagnostics[0].kind, expected);
}

#[test_case("smithy.protocols"; "protocol model")]
#[test_case("smithy.example"; "examples")]
#[test_case("smithy.api.extra"; "separate namespace")]
fn permits_other_namespaces(namespace: &str) {
    let source = format!("$version: \"2.0\"\nnamespace {namespace}\nstring String");
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("file", &doc)]).unwrap();
    assert!(model.shapes.contains_key(&format!("{namespace}#String")));
}

#[test_case(false; "inline first")]
#[test_case(true; "explicit first")]
fn rejects_even_equivalent_generated_name_collisions(reverse: bool) {
    let api = parse_document(&format!("{HEADER}operation O {{ input := {{}} }}")).unwrap();
    let types = parse_document(&format!("{HEADER}structure OInput {{}}")).unwrap();
    let mut files = [("api", &api), ("types", &types)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(error.kind, Kind::DuplicateShape("example#OInput".into()));
    assert_eq!(error.primary.source, files[1].0);
    assert_eq!(error.related.as_ref().unwrap().source, files[0].0);
}
