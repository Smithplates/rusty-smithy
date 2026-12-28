//! Named Smithy 2.0 aggregates through the public parse, assemble and interchange APIs.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::fs;

use rusty_smithy_ast::{ShapeKind, SimpleType, StatementKind};
use rusty_smithy_build as _;
use rusty_smithy_build_executable as _;
use rusty_smithy_interpreter::{
    DiagnosticKind, MetadataValue, Model, ModelVisitor, ResolvedMember, ResolvedShape, Traits,
    assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use rusty_smithy_smithplates as _;
use serde_json as _;
use tempfile as _;
use test_case::test_case;

const EXPECTED: &str = include_str!("../fixtures/aggregates/expected/model.json");

fn load(files: impl IntoIterator<Item = (String, String)>) -> Model {
    let documents: Vec<_> = files
        .into_iter()
        .map(|(name, text)| (name, parse_document(&text).unwrap()))
        .collect();
    let inputs: Vec<_> = documents
        .iter()
        .map(|(name, doc)| (name.as_str(), doc))
        .collect();
    assemble(&inputs).unwrap()
}

#[test_case(["data", "keys"]; "import before declaration")]
#[test_case(["keys", "data"]; "declaration before import")]
fn matches_java_and_reloads(names: [&str; 2]) {
    let model = load(names.map(|name| {
        let path = format!("fixtures/aggregates/{name}.smithy");
        let source = fs::read_to_string(&path).unwrap();
        (path, source)
    }));
    assert_eq!(to_json_ast(&model).unwrap(), EXPECTED);
    assert_eq!(from_json_ast(EXPECTED).unwrap(), model);
    assert_eq!(load(to_idl(&model).unwrap()), model);
}

#[test]
fn reloads_java_idl() {
    let model = load(["example", "keys", "metadata"].map(|name| {
        let path = format!("fixtures/aggregates/expected/idl/{name}.smithy");
        let source = fs::read_to_string(&path).unwrap();
        assert!(source.starts_with("$version: \"2.1\"\n"));
        (path, source)
    }));
    assert_eq!(to_json_ast(&model).unwrap(), EXPECTED);
}

#[test]
fn preserves_value_first_map_order_and_trivia() {
    let source =
        "$version: \"2.0\"\r\nnamespace a\r\nmap M {\r\n/// café\r\nvalue: String, key: String }";
    let doc = parse_document(source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected shape")
    };
    let ShapeKind::Map {
        members,
        documentation,
    } = &shape.kind
    else {
        panic!("expected map")
    };
    assert_eq!(&source[documentation[0].span.clone()], "/// café");
    assert_eq!(&source[members[0].span.clone()], "value: String");
    assert_eq!(members[1].name.value, "key");
    let model = assemble(&[("a", &doc)]).unwrap();
    assert_eq!(model.shapes["a#M"].members()[0].name, "value");
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    assert_eq!(load(to_idl(&model).unwrap()), model);
}

#[test_case("key", "Integer", "Target"; "non string map key")]
#[test_case("unit", "Unit", "UnitType"; "unit outside union")]
#[test_case("cycle", "Rows", "ShapeRecursion"; "mutual collection recursion")]
#[test_case("required", "Root", "ShapeRecursion"; "required structure cycle without prefix")]
#[test_case("blocked", "Choice", "ShapeRecursion"; "union requires itself through structure")]
#[test_case("empty", "Choice", "Union"; "no alternatives")]
fn matches_java_errors(name: &str, first: &str, event: &str) {
    let path = format!("fixtures/aggregates/{name}.smithy");
    let input = fs::read_to_string(&path).unwrap();
    let expected = fs::read_to_string(format!("fixtures/aggregates/expected/{name}.txt")).unwrap();
    let doc = parse_document(&input).unwrap();
    let report = assemble_with_diagnostics(&[(&path, &doc)]);
    assert!(report.model.is_none());
    assert_eq!(&input[report.diagnostics[0].primary.span.clone()], first);
    assert_eq!(report.diagnostics.len(), expected.lines().count());
    for (diagnostic, line) in report.diagnostics.iter().zip(expected.lines()) {
        assert_eq!(diagnostic.primary.source, path);
        let category = match diagnostic.kind {
            DiagnosticKind::InvalidMapKey(_) => "Target",
            DiagnosticKind::UnitTarget(_) => "UnitType",
            DiagnosticKind::InvalidRecursion(_) => "ShapeRecursion",
            DiagnosticKind::EmptyUnion(_) => "Union",
            _ => panic!("{diagnostic:?}"),
        };
        assert_eq!(category, event);
        let row = input[..diagnostic.primary.span.start].matches('\n').count() + 1;
        assert!(line.starts_with(&format!("{} {category} {row}:", diagnostic.severity())));
    }
}

#[test_case("list L {}", "L", "missing member a#L$member"; "missing list member")]
#[test_case("list L { member: String, extra: Integer }", "extra", "unexpected member"; "extra list member")]
#[test_case("map M { value: Integer }", "M", "missing member a#M$key"; "missing key")]
#[test_case("map M { key: String }", "M", "missing member a#M$value"; "missing value")]
#[test_case("map M { key: String value: Integer extra: String }", "extra", "unexpected member"; "extra map member")]
#[test_case("map M { key: String value: Integer }\ninteger String", "String", "map key"; "shadowed string")]
#[test_case("map M { key: String value: Unit }", "Unit", "only union"; "unit map value")]
#[test_case("structure S { x: Unit }", "Unit", "only union"; "unit structure target")]
#[test_case("union U { a: required }", "required", "trait definition"; "trait target")]
#[test_case("list L { member: Missing }", "Missing", "unknown target"; "unknown list target")]
#[test_case("list A { member: B }\nlist B { member: B }", "B", "invalid shape recursion in a#B"; "acyclic prefix excluded")]
#[test_case("union A { next: B }\nunion B { next: A }", "A", "invalid shape recursion"; "no terminating union branch")]
#[test_case("union U { next: S }\nstructure S { @required next: U }", "U", "invalid shape recursion in a#U"; "required union structure cycle")]
#[test_case("union U { next: S }\nstructure S { next: U }\napply S$next @required", "U", "invalid shape recursion in a#U"; "required cycle via apply")]
#[test_case("structure S { @required next: S }", "S", "invalid shape recursion in a#S"; "required structure cycle")]
#[test_case("union U { next: S }\nstructure S { @required exit: String @required loop: U }", "U", "invalid shape recursion in a#U"; "structure requires every target")]
#[test_case("union U { item: String Item: Integer }", "Item", "case-insensitive member ID collision: a#U$Item"; "case only union collision")]
#[test_case("structure S { item: String Item: Integer }", "Item", "case-insensitive member ID collision: a#S$Item"; "case only structure collision")]
#[test_case("list Rows { member: String }\nunion rows { alt: String }", "rows", "case-insensitive shape ID collision: a#rows and a#Rows"; "case only root collision")]
#[test_case("union U { next: A again: U }\nstructure A { @required item: Empty }\nunion Empty {}", "Empty", "union a#Empty requires at least one member"; "empty union suppresses recursion cascade")]
#[test_case("string PreLUDE\nlist L { member: Prelude }", "Prelude", "unknown target"; "references keep exact casing")]
#[test_case("union U { next: String }\napply U$Next @documentation(\"text\")", "U$Next", "unknown apply target a#U$Next"; "apply keeps exact casing")]
#[test_case("union U { @default(\"x\") next: String }", "next", "smithy.api#default cannot apply to a#U$next"; "union member default")]
#[test_case("union U { next: String }\napply U$next @default(\"x\")", "next", "smithy.api#default cannot apply to a#U$next"; "union member default via apply")]
#[test_case("union U { next: String }\napply U @default(null)", "U", "smithy.api#default cannot apply to a#U"; "union shape default via apply")]
#[test_case("list L { @default(\"x\") member: String }", "member", "smithy.api#default cannot apply to a#L$member"; "list member default")]
#[test_case("union U { next: String }\nstructure S { @default(null) alt: U }", "alt", "smithy.api#default cannot apply to a#S$alt"; "structure member default targeting union")]
fn rejects_invalid_aggregate(body: &str, token: &str, reason: &str) {
    let source = format!("$version: \"2.0\"\nnamespace a\n{body}");
    let doc = parse_document(&source).unwrap();
    let error = assemble(&[("a", &doc)]).unwrap_err();
    assert_eq!(&source[error.span.clone()], token);
    assert!(error.message.contains(reason), "{error}");
}

#[test_case("U$next", "next", ""; "cross file union member")]
#[test_case("U", "U", ""; "cross file union shape")]
#[test_case("U$next", "next", "\napply U$next @default(\"x\")"; "first of equal applications")]
fn relates_invalid_default_to_effective_application(target: &str, name: &str, extra: &str) {
    let declaration = "namespace a\nunion U { next: String }";
    let application = format!("namespace a\napply {target} @default(\"x\")");
    let shapes = parse_document(declaration).unwrap();
    let applied = parse_document(&application).unwrap();
    let later = parse_document(&format!("namespace a{extra}")).unwrap();
    let report = assemble_with_diagnostics(&[
        ("shapes", &shapes),
        ("applied", &applied),
        ("later", &later),
    ]);
    assert_eq!(report.diagnostics.len(), 1);
    let diagnostic = &report.diagnostics[0];
    assert_eq!(
        diagnostic.kind,
        DiagnosticKind::InvalidDefaultTarget(format!("a#{target}"))
    );
    assert_eq!(diagnostic.primary.source, "shapes");
    assert_eq!(&declaration[diagnostic.primary.span.clone()], name);
    let related = diagnostic.related.as_ref().unwrap();
    assert_eq!(related.source, "applied");
    assert_eq!(&application[related.span.clone()], "@default(\"x\")");
}

#[test_case(
    "structure Wrapper { @required item: Loop }\nstructure Loop { @required next: Loop }",
    &["Loop"]; "acyclic required wrapper"
)]
#[test_case(
    "union Wrapper { only: Loop }\nunion Loop { next: Loop }",
    &["Loop"]; "acyclic union wrapper"
)]
#[test_case(
    "union First { again: First onward: Bridge }\nstructure Bridge { @required next: Last }\nunion Last { again: Last }",
    &["First", "Last"]; "acyclic bridge between cycles"
)]
#[test_case(
    "union U { @documentation(\"recursive\") next: S }\nstructure S { next: U }\napply S$next @required",
    &["U"]; "applied required closes cycle through traited union alternative"
)]
fn reports_only_recursive_shapes(body: &str, expected: &[&str]) {
    let source = format!("$version: \"2.0\"\nnamespace a\n{body}");
    let doc = parse_document(&source).unwrap();
    let first = assemble(&[("a", &doc)]).unwrap_err();
    assert_eq!(
        first.message,
        format!("invalid shape recursion in a#{}", expected[0])
    );
    assert_eq!(&source[first.span], expected[0]);
    let report = assemble_with_diagnostics(&[("a", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(report.diagnostics.len(), expected.len());
    for (diagnostic, name) in report.diagnostics.iter().zip(expected) {
        assert_eq!(
            diagnostic.kind,
            DiagnosticKind::InvalidRecursion(format!("a#{name}"))
        );
        assert_eq!(&source[diagnostic.primary.span.clone()], *name);
    }
}

#[test_case("a", "union U { next: S }\nstructure S { next: U }"; "optional structure exit")]
#[test_case("a", "union U { next: S stop: Unit }\nstructure S { @required left: U @required right: U }"; "union exit satisfies both required members")]
#[test_case("a", "union U { @documentation(\"recursive\") next: S stop: Unit }\nstructure S { next: U }\napply S$next @required"; "unit alternative breaks applied required cycle")]
#[test_case("a", "union U { next: S }\nstructure S { @required next: L }\nlist L { member: U }"; "empty collection exit")]
#[test_case("a", "structure S { child: S }"; "optional self edge")]
#[test_case("a", "structure S { @required items: L }\nlist L { member: S }"; "required list exits through empty list")]
#[test_case("a", "structure S { @required x: T @required y: T }\nstructure T { back: S }\nunion U { a: S b: S again: U }"; "repeated union target with shared required target")]
#[test_case("a", "@default([])\nlist L { member: String }\n@default({})\nmap M { key: String value: String }\nstructure S { @default([]) values: L }"; "legal collection defaults")]
#[test_case("a", "union U { Item: String }\napply U$Item @documentation(\"text\")"; "spelled union member and apply")]
#[test_case("smithy.api", "map Counts { key: Severity value: Integer }"; "private catalog enum key in its namespace")]
#[test_case("smithy.api", r#"structure Report { @default("ERROR") reason: Severity }"#; "catalog enum default")]
fn reloads_valid_aggregate(namespace: &str, body: &str) {
    let model = load([(
        "a".into(),
        format!("$version: \"2.0\"\nnamespace {namespace}\n{body}"),
    )]);
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    assert_eq!(load(to_idl(&model).unwrap()), model);
}

#[test_case("smithy.api", "TraitDiffRule", &DiagnosticKind::InvalidMapKey("smithy.api#TraitDiffRule".into()); "visible private structure")]
#[test_case("example", "TraitDiffRule", &DiagnosticKind::UnknownTarget("smithy.api#TraitDiffRule".into()); "invisible private structure")]
#[test_case("example", "Severity", &DiagnosticKind::UnknownTarget("smithy.api#Severity".into()); "invisible private enum")]
fn checks_map_key_visibility_before_type(namespace: &str, key: &str, expected: &DiagnosticKind) {
    let source = format!("namespace {namespace}\nmap M {{ key: smithy.api#{key} value: String }}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("map", &doc)]);
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(&report.diagnostics[0].kind, expected);
}

#[test_case("smithy.api", &DiagnosticKind::InvalidDefaultTarget("smithy.api#S$field".into()); "visible private default target")]
#[test_case("example", &DiagnosticKind::UnknownTarget("smithy.api#TraitDiffRule".into()); "invisible private default target")]
fn checks_default_target_visibility_before_type(namespace: &str, expected: &DiagnosticKind) {
    let source = format!(
        "namespace {namespace}\nstructure S {{ @default(null) field: smithy.api#TraitDiffRule }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("a", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(&report.diagnostics[0].kind, expected);
}

#[test_case(
    "@trait union U { next: S }\nstructure S { @required next: U }",
    &[(DiagnosticKind::TraitTarget("a#U".into()), "U")]; "required union structure cycle"
)]
#[test_case(
    "list L { member: M }\nmap M { key: String value: L }\napply L @trait",
    &[(DiagnosticKind::TraitTarget("a#L".into()), "L")]; "collection cycle through applied trait"
)]
#[test_case(
    "@trait structure T {}\nstructure S { @default(null) field: T }",
    &[(DiagnosticKind::TraitTarget("a#T".into()), "T")]; "structure member default"
)]
#[test_case(
    "@trait union U { next: S }\nstructure S { @required next: U }\nunion Loop { next: Loop }",
    &[
        (DiagnosticKind::TraitTarget("a#U".into()), "U"),
        (DiagnosticKind::InvalidRecursion("a#Loop".into()), "Loop"),
    ]; "independent cycle still reported"
)]
#[test_case(
    "union A { next: I again: A }\n@input structure I { @required next: Loop }\n\
     structure Loop { @required next: Loop }",
    &[
        (DiagnosticKind::InvalidMemberTarget("a#I".into()), "I"),
        (DiagnosticKind::InvalidRecursion("a#Loop".into()), "Loop"),
    ]; "rejected union alternative"
)]
#[test_case(
    "union A { next: S }\nstructure S { @required next: I }\n\
     @input structure I { @required next: S }",
    &[(DiagnosticKind::InvalidMemberTarget("a#I".into()), "I")]; "rejected required edge"
)]
#[test_case(
    "operation O { input := { @required back: A } }\nstructure A { @required field: OInput }\nunion Loop { next: Loop }",
    &[
        (DiagnosticKind::InvalidMemberTarget("a#OInput".into()), "OInput"),
        (DiagnosticKind::InvalidRecursion("a#Loop".into()), "Loop"),
    ]; "inline input edge excluded and independent cycle retained"
)]
#[test_case(
    "operation O { input := {} }\nmap M { key: OInput, value: String }",
    &[(DiagnosticKind::InvalidMemberTarget("a#OInput".into()), "OInput")]; "inline input map key"
)]
#[test_case(
    "operation O {}\nmap M { key: O, value: String }",
    &[(DiagnosticKind::InvalidMemberTarget("a#O".into()), "O")]; "operation map key"
)]
#[test_case(
    "operation O { output: Result }\nstructure Result {}\napply Result @output\nstructure S { @default(null) field: Result }",
    &[(DiagnosticKind::InvalidMemberTarget("a#Result".into()), "Result")]; "applied output structure member default"
)]
#[test_case(
    "@mixin structure M { next: String }\nstructure S with [M] { @required NEXT: T }\n\
     structure T { @required next: S }",
    &[(DiagnosticKind::MemberCaseConflict("a#S$NEXT".into(), "a#S$next".into()), "NEXT")];
    "case conflict with inherited member rejects required edge"
)]
#[test_case(
    "@mixin structure M { next: String }\n\
     structure S with [M] { @required NEXT: T @required loop: S }\n\
     structure T { @required next: S }",
    &[
        (DiagnosticKind::MemberCaseConflict("a#S$NEXT".into(), "a#S$next".into()), "NEXT"),
        (DiagnosticKind::InvalidRecursion("a#S".into()), "S"),
    ]; "case conflict preserves accepted required cycle on same shape"
)]
#[test_case(
    "@mixin structure M { next: String }\nstructure S with [M] { @required NEXT: T }\n\
     structure T { @required next: S }\nunion Loop { again: Loop }",
    &[
        (DiagnosticKind::MemberCaseConflict("a#S$NEXT".into(), "a#S$next".into()), "NEXT"),
        (DiagnosticKind::InvalidRecursion("a#Loop".into()), "Loop"),
    ]; "case conflict preserves independent union cycle"
)]
#[test_case(
    "structure S { First: String FIRST: String first: String }",
    &[
        (DiagnosticKind::MemberCaseConflict("a#S$FIRST".into(), "a#S$First".into()), "FIRST"),
        (DiagnosticKind::MemberCaseConflict("a#S$first".into(), "a#S$First".into()), "first"),
    ]; "small structure retains first spelling"
)]
#[test_case(
    "structure S { First: String a: String b: String c: String d: String e: String f: String \
     g: String h: String i: String j: String k: String l: String m: String n: String \
     FIRST: String first: String }",
    &[
        (DiagnosticKind::MemberCaseConflict("a#S$FIRST".into(), "a#S$First".into()), "FIRST"),
        (DiagnosticKind::MemberCaseConflict("a#S$first".into(), "a#S$First".into()), "first"),
    ]; "large structure retains first spelling"
)]
#[test_case(
    "@mixin union M { next: S }\nunion U with [M] { NEXT: String }\n\
     structure S { @required next: U }",
    &[
        (DiagnosticKind::MemberCaseConflict("a#U$NEXT".into(), "a#U$next".into()), "NEXT"),
        (DiagnosticKind::InvalidRecursion("a#U".into()), "U"),
    ]; "rejected case conflicting alternative is not a union exit"
)]
fn avoids_cascading_aggregate_diagnostics(body: &str, expected: &[(DiagnosticKind, &str)]) {
    let source = format!("$version: \"2.0\"\nnamespace a\n{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("a", &doc)]);
    assert!(report.model.is_none());
    let actual: Vec<_> = report
        .diagnostics
        .iter()
        .map(|diagnostic| (&diagnostic.kind, &source[diagnostic.primary.span.clone()]))
        .collect();
    assert_eq!(
        actual,
        expected
            .iter()
            .map(|(kind, token)| (kind, *token))
            .collect::<Vec<_>>()
    );
}

#[test_case("list L { member: String member: String }", "member"; "repeated member")]
#[test_case("map M { key: String key: String }", "key"; "repeated key")]
#[test_case("union U { alt: String alt: Integer }", "alt"; "repeated alternative")]
#[test_case("union U { alt: String = \"x\" }", "="; "union default")]
#[test_case("list L { member: [String] }", "["; "inline list remains gated")]
#[test_case("union U { alt: U$alt }", "$"; "member as target")]
fn rejects_aggregate_syntax(body: &str, token: &str) {
    let source = format!("$version: \"2.0\"\nnamespace a\n{body}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.span.start, source.rfind(token).unwrap());
    assert_eq!(&source[error.span], token);
}

#[test_case(r#""type":"list""#, "missing member"; "missing direct member")]
#[test_case(r#""type":"union","members":{}"#, "requires at least one"; "empty union")]
#[test_case(r#""type":"map","key":{"target":"smithy.api#Integer"},"value":{"target":"smithy.api#String"}"#, "map key"; "non string key")]
#[test_case(r#""type":"list","member":{"target":"a#S"}"#, "invalid shape recursion"; "list cycle")]
#[test_case(r#""type":"list","member":{"target":"smithy.api#String"},"extra":{}"#, r#"unknown field "extra""#; "unknown list field")]
#[test_case(r#""type":"map","value":{"target":"smithy.api#String"},"key":{"target":"smithy.api#String"},"members":{},"extra":{}"#, r#"unknown field "members""#; "first unknown map field")]
#[test_case(r#""type":"union","members":{"item":{"target":"smithy.api#String"},"Item":{"target":"smithy.api#Integer"}}"#, "case-insensitive member ID collision: a#S$Item"; "case only union collision")]
#[test_case(r#""type":"structure","members":{"item":{"target":"smithy.api#String"},"Item":{"target":"smithy.api#Integer"}}"#, "case-insensitive member ID collision: a#S$Item"; "case only structure collision")]
#[test_case(r#""type":"union","members":{"next":{"target":"smithy.api#String","traits":{"smithy.api#default":"x"}}}"#, "smithy.api#default cannot apply to a#S$next"; "union member default")]
#[test_case(r#""type":"map","key":{"target":"smithy.api#String"},"value":{"target":"smithy.api#String","traits":{"smithy.api#default":null}}"#, "smithy.api#default cannot apply to a#S$value"; "map value default")]
fn rejects_invalid_json(fields: &str, reason: &str) {
    let json = format!(r#"{{"smithy":"2.0","shapes":{{"a#S":{{{fields}}}}}}}"#);
    let error = from_json_ast(&json).unwrap_err();
    assert!(error.contains(reason), "{error}");
}

#[test_case(
    r#""a#Rows":{"type":"list","member":{"target":"smithy.api#String"}},
       "a#rows":{"type":"union","members":{"alt":{"target":"smithy.api#String"}}}"#,
    "case-insensitive shape ID collision: a#rows and a#Rows"; "case only root collision"
)]
#[test_case(
    r#""a#A":{"type":"structure","members":{"item":{"target":"a#Empty","traits":{"smithy.api#required":{}}}}},
       "a#Empty":{"type":"union","members":{}}"#,
    "union a#Empty requires at least one member"; "empty union is not recursive"
)]
#[test_case(
    r#""a#A":{"type":"structure","members":{"item":{"target":"a#Loop","traits":{"smithy.api#required":{}}}}},
       "a#Loop":{"type":"structure","members":{"item":{"target":"a#Loop","traits":{"smithy.api#required":{}}}}}"#,
    "invalid shape recursion in a#Loop"; "acyclic required wrapper"
)]
#[test_case(
    r#""a#AWrapper":{"type":"union","members":{"only":{"target":"a#Loop"}}},
       "a#Loop":{"type":"union","members":{"next":{"target":"a#Loop"}}}"#,
    "invalid shape recursion in a#Loop"; "acyclic union wrapper"
)]
fn rejects_invalid_json_shape_sets(shapes: &str, reason: &str) {
    let json = format!(r#"{{"smithy":"2.0","shapes":{{{shapes}}}}}"#);
    let error = from_json_ast(&json).unwrap_err();
    assert!(error.contains(reason), "{error}");
}

#[test]
fn rejects_case_only_roots_across_files() {
    let upper_source = "namespace Example\nlist Rows { member: String }";
    let upper = parse_document(upper_source).unwrap();
    let lower_source =
        "namespace example\nunion Rows { alt: String }\nlist UsesRows { member: Rows }";
    let lower = parse_document(lower_source).unwrap();
    let report = assemble_with_diagnostics(&[("upper", &upper), ("lower", &lower)]);
    let [diagnostic] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert_eq!(
        diagnostic.kind,
        DiagnosticKind::ShapeCaseCollision("example#Rows".into(), "Example#Rows".into())
    );
    assert_eq!(diagnostic.primary.source, "lower");
    assert_eq!(&lower_source[diagnostic.primary.span.clone()], "Rows");
    let original = diagnostic.related.as_ref().unwrap();
    assert_eq!(original.source, "upper");
    assert_eq!(&upper_source[original.span.clone()], "Rows");
    assert!(report.model.is_none());
}

#[test]
fn rejects_case_only_prelude_root_in_idl() {
    let source = "namespace Smithy.Api\nstring string\nlist Text { member: string }";
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("alias", &doc)]);
    let [collision, unknown] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert_eq!(
        collision.kind,
        DiagnosticKind::ShapeCaseCollision("Smithy.Api#string".into(), "smithy.api#String".into())
    );
    assert!(collision.related.is_none());
    assert_eq!(
        unknown.kind,
        DiagnosticKind::UnknownTarget("Smithy.Api#string".into())
    );
    assert!(report.model.is_none());
}

#[test]
fn interchange_rejects_required_union_structure_cycle() {
    let optional = r#"{"smithy":"2.0","shapes":{
        "a#U":{"type":"union","members":{"next":{"target":"a#S"}}},
        "a#S":{"type":"structure","members":{"next":{"target":"a#U"}}}
    }}"#;
    let required = optional.replace(
        r#""target":"a#U""#,
        r#""target":"a#U","traits":{"smithy.api#required":{}}"#,
    );
    assert!(
        from_json_ast(&required)
            .unwrap_err()
            .contains("invalid shape recursion")
    );

    let mut model = from_json_ast(optional).unwrap();
    drop(model.traits.insert(
        "a#S$next".into(),
        Traits::from([(
            "smithy.api#required".into(),
            MetadataValue::Object(BTreeMap::new()),
        )]),
    ));
    assert!(
        to_json_ast(&model)
            .unwrap_err()
            .contains("invalid shape recursion")
    );
    assert!(
        to_idl(&model)
            .unwrap_err()
            .contains("invalid shape recursion")
    );
}

#[test]
fn legacy_visitor_receives_ordered_structures() {
    #[derive(Default)]
    struct LegacyVisitor<'a>(Vec<(&'a str, &'a [ResolvedMember])>);

    impl<'a> ModelVisitor<'a> for LegacyVisitor<'a> {
        type Error = std::convert::Infallible;

        fn visit_metadata(&mut self, _: &'a str, _: &'a MetadataValue) -> Result<(), Self::Error> {
            Ok(())
        }

        fn visit_simple(&mut self, _: &'a str, _: SimpleType) -> Result<(), Self::Error> {
            Ok(())
        }

        fn visit_structure(
            &mut self,
            id: &'a str,
            members: &'a [ResolvedMember],
        ) -> Result<(), Self::Error> {
            self.0.push((id, members));
            Ok(())
        }
    }

    let model = load([(
        "a".into(),
        "namespace a\nstructure S { z: String a: Integer }\nunion U { alt: S }".into(),
    )]);
    let mut visitor = LegacyVisitor::default();
    model.visit(&mut visitor).unwrap();
    let [(id, [first, second])] = visitor.0.as_slice() else {
        panic!("expected one structure with two members")
    };
    assert_eq!(
        (*id, first.name.as_str(), second.name.as_str()),
        ("a#S", "z", "a")
    );
}

#[test_case(" stop: Unit", true; "deep cycle with exit")]
#[test_case("", false; "deep cycle without exit")]
fn checks_deep_recursive_unions(exit: &str, terminates: bool) {
    let mut source = String::from("$version: \"2.0\"\nnamespace a\n");
    for i in 0..4096 {
        writeln!(source, "union U{i} {{ next: U{} }}", i + 1).unwrap();
    }
    write!(source, "union U4096 {{ back: U0{exit} }}").unwrap();
    let doc = parse_document(&source).unwrap();
    let result = assemble(&[("deep", &doc)]);
    if terminates {
        assert_eq!(result.unwrap().shapes.len(), 4097);
    } else {
        assert_eq!(
            result.unwrap_err().message,
            "invalid shape recursion in a#U0"
        );
    }
}

#[test]
fn recursion_uses_cross_file_required_apply() {
    let definition =
        parse_document("$version: \"2.0\"\nnamespace a\nstructure S { next: S }").unwrap();
    let applications =
        parse_document("$version: \"2.0\"\nnamespace b\napply a#S$next @required").unwrap();
    let report = assemble_with_diagnostics(&[
        ("applications.smithy", &applications),
        ("definition.smithy", &definition),
    ]);
    assert!(report.model.is_none());
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        [DiagnosticKind::InvalidRecursion("a#S".into())]
    );
}

#[test]
fn required_cycles_use_effective_traits_and_exclude_incoming_paths() {
    let mut source = String::from("$version: \"2.0\"\nnamespace a\n");
    for i in 0..4096 {
        writeln!(source, "structure S{i} {{ @required next: S{} }}", i + 1).unwrap();
    }
    source.push_str("structure S4096 { back: S4095 }\napply S4096$back @required");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("deep", &doc)]);
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        [
            DiagnosticKind::InvalidRecursion("a#S4095".into()),
            DiagnosticKind::InvalidRecursion("a#S4096".into()),
        ]
    );
}

#[test]
fn required_cycles_report_each_shape_once_with_overlapping_reverse_edges() {
    let mut source =
        String::from("$version: \"2.0\"\nnamespace a\nstructure Entry { @required next: S0 }\n");
    let count = 32;
    for i in 0..count {
        writeln!(source, "structure S{i} {{").unwrap();
        for j in (0..count).filter(|&j| j != i) {
            writeln!(source, "    @required edge{j}: S{j}").unwrap();
        }
        source.push_str("}\n");
    }
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("dense", &doc)]);
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        (0..count)
            .map(|i| DiagnosticKind::InvalidRecursion(format!("a#S{i}")))
            .collect::<Vec<_>>()
    );
}

#[test_case("L$value"; "missing list member")]
#[test_case("M$member"; "missing map member")]
#[test_case("U$other"; "missing alternative")]
fn checks_metadata_member_existence(member: &str) {
    let source = format!(
        "$version: \"2.0\"\nmetadata ref = a#{member}\nnamespace a\n\
         list L {{ member: String }}\nmap M {{ key: String value: L }}\nunion U {{ some: M }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("a", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(
        report.diagnostics[0].kind,
        DiagnosticKind::UnknownMetadataTarget(format!("a#{member}"))
    );
}

#[test]
fn writers_reject_invalid_programmatic_map_key() {
    let model = Model {
        shapes: BTreeMap::from([(
            "a#M".into(),
            ResolvedShape::Map(vec![
                ResolvedMember {
                    name: "key".into(),
                    target: "smithy.api#Integer".into(),
                },
                ResolvedMember {
                    name: "value".into(),
                    target: "smithy.api#String".into(),
                },
            ]),
        )]),
        ..Model::default()
    };
    let expected = "map key must target a string, found smithy.api#Integer";
    assert_eq!(to_idl(&model).unwrap_err(), expected);
    assert_eq!(to_json_ast(&model).unwrap_err(), expected);
}
