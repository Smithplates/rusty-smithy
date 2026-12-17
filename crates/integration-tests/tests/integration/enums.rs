use std::ops::Range;

use rusty_smithy_ast::{NodeKind, ShapeKind, StatementKind, Target};
use rusty_smithy_interpreter::{
    DiagnosticKind, ENUM_VALUE, MetadataValue, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

const SOURCE: &str = include_str!("../../fixtures/enums/values.smithy");
const JAVA: &str = include_str!("../../fixtures/enums/model.json");
const HEADER: &str = "$version: \"2.0\"\nnamespace ns\n";

#[test]
fn matches_java_and_round_trips_member_order_and_traits() {
    let document = parse_document(SOURCE).unwrap();
    let model = assemble(&[("values.smithy", &document)]).unwrap();
    assert_eq!(to_json_ast(&model).unwrap(), JAVA);
    assert_eq!(from_json_ast(JAVA).unwrap(), model);
    let files = to_idl(&model).unwrap();
    let source = &files["example.enums.smithy"];
    assert!(source.contains("    RED\n"));
    assert!(source.contains("    BLUE = \"ocean\"\n"));
    let round_trip = parse_document(source).unwrap();
    assert_eq!(assemble(&[("output", &round_trip)]).unwrap(), model);
}

#[test]
fn rejects_integer_enum_map_key() {
    let source = SOURCE.replace("key: Color", "key: Offset");
    let doc = parse_document(&source).unwrap();
    let error = assemble(&[("map", &doc)]).unwrap_err();
    assert!(error.message.contains("map key"));
    assert_eq!(&source[error.span], "Offset");
}

#[test]
fn distinguishes_assignment_from_annotations_and_preserves_spelling() {
    let source =
        format!("{HEADER}intEnum N {{ @deprecated NegZero = -0, // comment\n @enumValue(1) ONE }}");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected shape")
    };
    let ShapeKind::Enum { members, .. } = &shape.kind else {
        panic!("expected enum")
    };
    assert_eq!(&source[members[0].span.clone()], "@deprecated NegZero = -0");
    let Target::EnumValue(Some(value)) = &members[0].target else {
        panic!("expected assignment")
    };
    assert_eq!(value.kind, NodeKind::Number("-0".into()));
    assert_eq!(members[1].target, Target::EnumValue(None));
    let model = assemble(&[("example", &doc)]).unwrap();
    assert_eq!(
        model.traits["ns#N$NegZero"][ENUM_VALUE],
        MetadataValue::Number("-0".into())
    );
}

#[test_case(true; "apply before declaration")]
#[test_case(false; "apply after declaration")]
fn applies_value_across_files(first: bool) {
    let defs = parse_document(&format!(
        "{HEADER}intEnum N {{ ZERO }}\nstructure Use {{ n: N }}"
    ))
    .unwrap();
    let apps = parse_document("$version: \"2.0\"\nmetadata ref = ns#N$ZERO\nnamespace other\nuse ns#N\napply N$ZERO @enumValue(0)").unwrap();
    let mut files = [("defs", &defs), ("apps", &apps)];
    if first {
        files.reverse();
    }
    let model = assemble(&files).unwrap();
    assert_eq!(
        model.traits["ns#N$ZERO"][ENUM_VALUE],
        MetadataValue::Number("0".into())
    );
    assert_eq!(
        model.metadata["ref"],
        MetadataValue::String("ns#N$ZERO".into())
    );
}

#[test_case("enum E { A A }", "duplicate member name", None; "string name")]
#[test_case("intEnum E { A = 1\nA = 2\n}", "duplicate member name", None; "integer name")]
#[test_case("enum E {}", "expected enum member", Some(37..38); "empty enum")]
#[test_case("enum E { A = #hex \"aa\"\n}", "tagged string literals require Smithy 2.1", None; "assignment respects tag gate")]
#[test_case("intEnum E {}", "expected enum member", Some(40..41); "empty int enum")]
#[test_case("enum E { A = \"x\" }", "expected a line break", None; "assignment before brace")]
#[test_case("intEnum E { A = 1, B = 2\n}", "expected a line break", None; "comma without break")]
fn rejects_syntax(body: &str, message: &str, expected_span: Option<Range<usize>>) {
    let error = parse_document(&format!("{HEADER}{body}")).unwrap_err();
    assert_eq!(error.message, message);
    if let Some(span) = expected_span {
        assert_eq!(error.span, span);
    }
}

#[test_case("enum E { A = 0\n}", "nonempty string"; "integer in string enum")]
#[test_case("enum E { A a }", "case-insensitive"; "case collision")]
#[test_case("enum E { A }\napply E$A @default(\"x\")", "default cannot apply"; "applied member default")]
#[test_case("enum E { A = \"\"\n}", "nonempty string"; "empty string")]
#[test_case("enum E { @enumValue(null) A }", "nonempty string"; "null annotation")]
#[test_case("enum E { A = true\n}", "nonempty string"; "boolean")]
#[test_case("intEnum E { A }", "signed 32-bit"; "absent integer")]
#[test_case("intEnum E { A = \"1\"\n}", "signed 32-bit"; "quoted integer")]
#[test_case("intEnum E { A = 1.0\n}", "signed 32-bit"; "decimal")]
#[test_case("intEnum E { A = 1e2\n}", "signed 32-bit"; "exponent")]
#[test_case("intEnum E { A = 2147483648\n}", "signed 32-bit"; "above maximum")]
#[test_case("intEnum E { A = 18446744073709551616\n}", "signed 32-bit"; "beyond Java long")]
#[test_case("intEnum E { @enumValue(-2147483649) A }", "signed 32-bit"; "below minimum")]
#[test_case("enum E { @enumValue(\"a\") A = \"b\"\n}", "conflicting trait"; "conflicting explicit values")]
fn rejects_invalid_values(body: &str, reason: &str) {
    let doc = parse_document(&format!("{HEADER}{body}")).unwrap();
    let error = assemble(&[("invalid", &doc)]).unwrap_err();
    assert!(error.message.contains(reason), "{error}");
}

#[test_case("enum E { A B = \"\\u0041\"\n}", "A", "\"\\u0041\""; "decoded and inferred")]
#[test_case("intEnum E { A = -0\nB = 0\n}", "-0", "0"; "signed zero")]
#[test_case("enum E { A B }\napply E$B @enumValue(\"A\")", "A", "@enumValue(\"A\")"; "applied duplicate")]
#[test_case("@mixin enum M { A }\nenum E with [M] { B = \"A\"\n}", "E", "\"A\""; "inherited first value")]
#[test_case("@mixin enum M { BASE }\nenum E with [M] { A B }\napply E$B @enumValue(\"A\")", "A", "@enumValue(\"A\")"; "local first value and explicit apply after inheritance")]
fn locates_both_duplicate_values(body: &str, first: &str, second: &str) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("duplicates", &doc)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(&error.kind, DiagnosticKind::DuplicateEnumValue(id) if id == "ns#E$B"));
    assert_eq!(&source[error.primary.span.clone()], second);
    assert_eq!(&source[error.related.as_ref().unwrap().span.clone()], first);
}

#[test_case("smithy.api#Unit", "ns#Offset", "expected smithy.api#Unit"; "wrong target")]
#[test_case("2147483647", "2147483648", "signed 32-bit"; "overflow")]
#[test_case("2147483647", "-2147483648", "duplicate enum value"; "duplicate integer")]
#[test_case("ocean", "RED", "duplicate enum value"; "duplicate string")]
#[test_case("\"BLUE\":", "\"red\":", "case-insensitive"; "case collision")]
#[test_case("smithy.api#documentation", "smithy.api#default", "default cannot apply"; "member default")]
#[test_case("target\":\"example.enums#Color", "target\":\"example.enums#Offset", "map key"; "integer enum as map key")]
#[test_case("\"smithy.api#enumValue\":0", "", "signed 32-bit"; "missing integer")]
fn validates_json_enums(original: &str, replacement: &str, reason: &str) {
    let error = from_json_ast(&JAVA.replacen(original, replacement, 1)).unwrap_err();
    assert!(error.contains(reason), "{error}");
}

#[test]
fn infers_omitted_string_trait_in_json() {
    let json = JAVA.replace(",\"smithy.api#enumValue\":\"RED\"", "");
    assert_eq!(to_json_ast(&from_json_ast(&json).unwrap()).unwrap(), JAVA);
}
