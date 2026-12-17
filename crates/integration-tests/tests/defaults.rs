//! Smithy 2.0 defaults through the public parser, assembler and interchange APIs.

use rusty_smithy_ast::{NodeKind, StatementKind};
use rusty_smithy_interpreter::{
    DiagnosticKind as Kind, MetadataValue, Model, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use serde_json as _;
use test_case::test_case;

const DATA: &str = include_str!("../fixtures/defaults/data.smithy");
const JSON: &str = include_str!("../fixtures/defaults/expected/model.json");
const JAVA_IDL: &str = include_str!("../fixtures/defaults/expected/idl/example.smithy");

#[test]
fn preserves_assignment_and_omission() {
    let input =
        "$version: \"2.0\"\nnamespace a\nstructure S { @required a: String = null,\r\n b: String }";
    let doc = parse_document(input).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let fields = shape.kind.members();
    assert_eq!(&input[fields[0].span.clone()], "@required a: String = null");
    let node = fields[0].default.as_ref().unwrap();
    assert_eq!(node.kind, NodeKind::Null);
    assert_eq!(&input[node.span.clone()], "null");
    assert!(fields[1].default.is_none());
}

fn model(source: &str) -> Model {
    let doc = parse_document(source).unwrap();
    assemble(&[("example.smithy", &doc)]).unwrap()
}

#[test]
fn matches_java_blob_warning_without_losing_model() {
    let source = include_str!("../fixtures/defaults/blob.smithy");
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("blob.smithy", &doc)]);
    let [warning] = report.diagnostics.as_slice() else {
        panic!("expected one warning")
    };
    assert!(matches!(warning.kind, Kind::InvalidBlobEncoding(_)));
    let prefix = &source[..warning.primary.span.start];
    let line = prefix.matches('\n').count() + 1;
    let column = prefix.rsplit('\n').next().unwrap().len() + 1;
    assert_eq!(
        format!("{} DefaultTrait {line}:{column}\n", warning.severity()),
        include_str!("../fixtures/defaults/blob.txt")
    );
    let assembled = report.model.unwrap();
    assert_eq!(
        from_json_ast(&to_json_ast(&assembled).unwrap()).unwrap(),
        assembled
    );
}

#[test_case(DATA; "assignments and apply")]
#[test_case(&JAVA_IDL.replacen("\"2.1\"", "\"2.0\"", 1); "java idl with fixture header adaptation")]
fn matches_java(source: &str) {
    let assembled = model(source);
    assert_eq!(to_json_ast(&assembled).unwrap(), JSON);
    assert_eq!(from_json_ast(JSON).unwrap(), assembled);
    assert_eq!(
        model(&to_idl(&assembled).unwrap()["example.smithy"]),
        assembled
    );
}

#[test_case("2020-01-01T23:59:60Z"; "unrecorded leap second")]
#[test_case("2020-01-01t23:59:60Z"; "lowercase separator")]
fn preserves_timestamp_default_interchange(timestamp: &str) {
    let assembled = model(&format!(
        "namespace example\n@default(\"{timestamp}\") timestamp S"
    ));
    assert_eq!(
        assembled.traits["example#S"]["smithy.api#default"],
        MetadataValue::String(timestamp.into())
    );
    assert_eq!(
        from_json_ast(&to_json_ast(&assembled).unwrap()).unwrap(),
        assembled
    );
    assert_eq!(
        model(&to_idl(&assembled).unwrap()["example.smithy"]),
        assembled
    );
}

#[test_case(0, "missing"; "missing inherited value")]
#[test_case(1, "4"; "disagrees with root")]
#[test_case(2, "\"3\""; "wrong scalar")]
fn matches_java_errors(index: usize, token: &str) {
    let input = include_str!("../fixtures/defaults/invalid.smithy");
    let expected = include_str!("../fixtures/defaults/invalid.txt");
    let doc = parse_document(input).unwrap();
    let report = assemble_with_diagnostics(&[("invalid.smithy", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(report.diagnostics.len(), expected.lines().count());
    let error = &report.diagnostics[index];
    let line = input[..error.primary.span.start].matches('\n').count() + 1;
    assert_eq!(&input[error.primary.span.clone()], token);
    assert!(
        expected
            .lines()
            .nth(index)
            .unwrap()
            .starts_with(&format!("{} DefaultTrait {line}:", error.severity()))
    );
    match &error.kind {
        Kind::DefaultMismatch(_) => assert_eq!(
            &input[error.related.as_ref().unwrap().span.clone()],
            "@default(3)"
        ),
        Kind::InvalidDefaultValue(_) => assert!(error.related.is_none()),
        other => panic!("{other:?}"),
    }
}

#[test_case("value: N", "", "value"; "local member after inherited slot")]
#[test_case("", "", "S"; "inherited member falls back to shape")]
#[test_case("", "apply S$value @default(2)", "@default(2)"; "explicit application on inherited member")]
fn locates_mixed_default_mismatch(local: &str, application: &str, primary: &str) {
    let inherited = if local.is_empty() {
        "value: N"
    } else {
        "base: String"
    };
    let source = format!(
        "namespace example\n@default(1) integer N\n\
         @mixin structure M {{ {inherited} }}\nstructure S with [M] {{ {local} }}\n{application}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed-default", &doc)]);
    let diagnostic = report
        .diagnostics
        .iter()
        .find(|d| d.kind == Kind::DefaultMismatch("example#S$value".into()))
        .unwrap();
    assert!(report.model.is_none());
    assert_eq!(&source[diagnostic.primary.span.clone()], primary);
    assert_eq!(
        &source[diagnostic.related.as_ref().unwrap().span.clone()],
        "@default(1)"
    );
}

#[test_case("String", "S"; "resolved reference")]
#[test_case("Boolean", "false"; "boolean")]
#[test_case("Long", "-9223372036854775808"; "signed boundary")]
#[test_case("BigInteger", "922337203685477580812345"; "arbitrary integer")]
#[test_case("BigDecimal", "1.25e50"; "decimal")]
#[test_case("Float", "\"NaN\""; "special float")]
#[test_case("Timestamp", "\"2020-01-01T00:00:00Z\""; "timestamp")]
#[test_case("Timestamp", "0.123"; "epoch")]
#[test_case("Blob", "\"AA==\""; "blob")]
#[test_case("Blob", "\"AA\""; "unpadded blob")]
#[test_case("Document", "{}"; "document object")]
#[test_case("L", "[]"; "empty list")]
#[test_case("M", "{}"; "empty map")]
#[test_case("PrimitiveInteger", "null"; "primitive override")]
fn equivalent_to_annotation(target: &str, value: &str) {
    let header = "$version: \"2.0\"\nnamespace a\nlist L { member: String }\nmap M { key: String value: L }\nstructure S";
    let assigned = model(&format!(
        "{header} {{ field: {target}={value}, // value\r\n}}"
    ));
    let annotated = model(&format!("{header} {{ @default({value}) field: {target} }}"));
    assert_eq!(assigned, annotated);
    assert!(assigned.traits["a#S$field"].contains_key("smithy.api#default"));
}

#[test_case("structure S { field: Byte = 128\n}"; "byte overflow")]
#[test_case("structure S { field: Short = -32769\n}"; "short underflow")]
#[test_case("structure S { field: Integer = 1.0\n}"; "decimal integer")]
#[test_case("structure S { field: Long = 9223372036854775808\n}"; "long overflow")]
#[test_case("structure S { field: BigInteger = 1e3\n}"; "exponent integer")]
#[test_case("structure S { field: Double = \"1\"\n}"; "quoted number")]
#[test_case("structure S { field: Timestamp = \"bad\"\n}"; "timestamp")]
#[test_case("structure S { field: Timestamp = \"2020-01-01T00:00:00+01:00\"\n}"; "timestamp offset")]
#[test_case("@default(\"2020-01-01T00:00:00z\") timestamp S"; "timestamp lowercase utc")]
#[test_case("@default(\"2020-01-01 00:00:00Z\") timestamp S"; "timestamp space separator")]
#[test_case("structure S { field: Document = [1]\n}"; "nonempty document")]
#[test_case("@default(null) string A"; "null root")]
#[test_case("@default([1]) list L { member: Integer }"; "nonempty list")]
#[test_case("@default({x: 1}) map M { key: String value: Integer }"; "nonempty map")]
#[test_case("structure S { field: PrimitiveByte }"; "primitive omitted")]
#[test_case("structure S { field: PrimitiveBoolean = true\n}"; "primitive mismatch")]
#[test_case("@default({}) structure S {}"; "structure root")]
#[test_case("structure S { field: S = null\n}"; "structure target")]
#[test_case("union U { a: String }\nstructure S { field: U = null\n}"; "union target")]
#[test_case("list L { @default(null) member: String }"; "list member")]
#[test_case("map M { key: String @default(1) value: Integer }"; "map member")]
#[test_case("union U { a: String }\napply U$a @default(null)"; "union apply")]
#[test_case("@default(\"A\") enum E { A = \"abc\"\n}"; "enum variant name is not its value")]
#[test_case("@default(3) intEnum E { A = 2\n}"; "unknown root intEnum value")]
#[test_case("enum E { @default(\"A\") A }"; "enum member")]
#[test_case("@default(null) operation Read {}"; "operation root")]
#[test_case("intEnum E { A = 2\n}\noperation Run { output := { value: E = 2.0\n} }"; "decimal intEnum response")]
#[test_case("enum E { A }\noperation Run { input := { value: E = \"B\"\n} }"; "unknown enum request")]
#[test_case("@default(\"A\") enum E { A }\noperation Run { input := { value: E } }"; "missing inline override")]
#[test_case("operation Run { output := { value: Integer } }\napply RunOutput$value @default(false)"; "incompatible applied response")]
fn rejects_invalid_defaults(body: &str) {
    let doc = parse_document(&format!("$version: \"2.0\"\nnamespace a\n{body}")).unwrap();
    let report = assemble_with_diagnostics(&[("invalid", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(report.diagnostics.len(), 1, "{:?}", report.diagnostics);
    assert!(matches!(
        report.diagnostics[0].kind,
        Kind::InvalidDefaultTarget(_) | Kind::InvalidDefaultValue(_) | Kind::DefaultMismatch(_)
    ));
}

#[test_case("input", "Request"; "custom request suffix")]
#[test_case("output", "Response"; "custom response suffix")]
fn checks_effective_enum_values_after_apply(role: &str, suffix: &str) {
    let source = format!(
        "$version: \"2.0\"\n$operationInputSuffix: \"Request\"\n$operationOutputSuffix: \"Response\"\n\
         namespace a\noperation Run {{ {role} := {{ state: State = \"ready\"\n code: Code = 0\n }} }}\n\
         @default(\"ready\") enum State {{ READY }}\n@default(0) intEnum Code {{ ZERO = -0\n}}"
    );
    let doc = parse_document(&source).unwrap();
    let apps =
        parse_document("$version: \"2.0\"\nnamespace a\napply State$READY @enumValue(\"ready\")")
            .unwrap();
    let assembled = assemble(&[("io", &doc), ("apply", &apps)]).unwrap();
    assert_eq!(
        assembled.traits[&format!("a#Run{suffix}$state")]["smithy.api#default"],
        MetadataValue::String("ready".into())
    );
    assert_eq!(model(&to_idl(&assembled).unwrap()["a.smithy"]), assembled);
}

#[test_case("+1", false; "leading plus")]
#[test_case("01", false; "leading zero")]
#[test_case("-00", false; "negative leading zero")]
#[test_case("1.0", false; "decimal")]
#[test_case("1e0", false; "exponent")]
#[test_case("-2147483649", false; "underflow")]
#[test_case("2147483648", false; "overflow")]
#[test_case("2", false; "undeclared value")]
#[test_case("-2147483648", true; "minimum")]
#[test_case("2147483647", true; "maximum")]
#[test_case("-0", true; "signed zero")]
fn validates_constructed_int_enum_default(number: &str, valid: bool) {
    let mut assembled = model(
        "namespace a\n@default(1) intEnum Code {\n\
         MIN = -2147483648\n ZERO = 0\n ONE = 1\n MAX = 2147483647\n}",
    );
    *assembled
        .traits
        .get_mut("a#Code")
        .unwrap()
        .get_mut("smithy.api#default")
        .unwrap() = MetadataValue::Number(number.into());
    let expected = if valid {
        Ok(())
    } else {
        Err(Kind::InvalidDefaultValue("a#Code".into()))
    };
    assert_eq!(assembled.validate_defaults(), expected);
}

#[test_case("list L { member: String = null\n}", "="; "list assignment")]
#[test_case("map M { key: String = null\n value: String }", "="; "map assignment")]
#[test_case("union U { a: String = null\n}", "="; "union assignment")]
#[test_case("structure S { a: String = null }", "}"; "required line break")]
#[test_case("structure S { a: String =\n}", "\n"; "missing node")]
#[test_case("structure S { a: Blob = #hex \"ff\"\n}", "#"; "preview syntax gated")]
fn rejects_syntax(body: &str, token: &str) {
    let source = format!("$version: \"2.0\"\nnamespace a\n{body}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(&source[error.span], token);
}

#[test_case("1.00"; "equal decimal")]
#[test_case("null"; "explicit null")]
fn merges_cross_file_applications(value: &str) {
    let root =
        parse_document("$version: \"2.0\"\nnamespace a\ndouble D\napply D @default(1.0)").unwrap();
    let input = format!(
        "$version: \"2.0\"\nnamespace b\nuse a#D\nstructure S {{ @default({value}) a: D = {value}\n}}"
    );
    let doc = parse_document(&input).unwrap();
    let assembled = assemble(&[("member", &doc), ("root", &root)]).unwrap();
    let actual = &assembled.traits["b#S$a"]["smithy.api#default"];
    assert_eq!(*actual == MetadataValue::Null, value == "null");
}

#[test_case("@default(2) a: Integer = 1\n}"; "annotation")]
#[test_case("a: Integer = 1\n}\napply S$a @default(null)"; "apply")]
fn reports_both_conflicting_applications(body: &str) {
    let source = format!("$version: \"2.0\"\nnamespace a\nstructure S {{ {body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("conflict", &doc)]);
    let error = &report.diagnostics[0];
    assert!(
        matches!(&error.kind, Kind::TraitConflict { target, trait_id } if target == "a#S$a" && trait_id == "smithy.api#default")
    );
    assert!(error.related.is_some());
    assert!(report.model.is_none());
}

#[test_case("3", "4"; "mismatched inherited value")]
#[test_case("true", "\"true\""; "boolean type")]
#[test_case("\"fast\"", "\"QUICK\""; "string enum root")]
#[test_case("1", "2"; "intEnum response")]
fn validates_json_defaults(original: &str, replacement: &str) {
    let invalid = JSON.replacen(
        &format!("\"smithy.api#default\":{original}"),
        &format!("\"smithy.api#default\":{replacement}"),
        1,
    );
    assert!(from_json_ast(&invalid).unwrap_err().contains("default"));
}
