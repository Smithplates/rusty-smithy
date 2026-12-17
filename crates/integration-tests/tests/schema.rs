//! Smithy 2.0 effective trait values across assembly and interchange.

use rusty_smithy_interpreter::{
    DiagnosticKind, MetadataValue, Severity, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use serde_json as _;
use test_case::test_case;

const HEADER: &str = "$version: \"2.0\"\nnamespace example.schema\n";
const SCHEMA: &str = include_str!("../fixtures/traits/schema.smithy");

#[test]
fn validates_length_after_concatenating_applications() {
    let doc = parse_document(SCHEMA).unwrap();
    let model = assemble(&[("schema", &doc)]).unwrap();
    let MetadataValue::Array(records) = &model.traits["example.schema#S"]["example.schema#records"]
    else {
        panic!("expected merged records");
    };
    assert_eq!(records.len(), 2);
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
}

#[test_case("@mixin structure Fields { @required label: String }\n@trait structure note with [Fields] {}"; "inherited member")]
#[test_case("@trait @mixin structure Fields { @required label: String }\nstructure note with [Fields] {}"; "inherited trait marker")]
#[test_case("@mixin structure Fields { label: String }\n@trait structure note with [Fields] { @required $label }"; "required on elided mixin member")]
#[test_case("resource R { identifiers: { label: String } }\n@trait structure note for R { @required $label }"; "required on elided resource identifier")]
fn checks_expanded_trait_on_service(definition: &str) {
    let source = format!("{HEADER}{definition}\n@note service Api {{ version: \"1\" }}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert!(
        matches!(&finding.kind, DiagnosticKind::InvalidTraitValue {target, reason, ..}
        if target == "example.schema#Api" && reason.contains("missing required member label"))
    );
    let valid =
        parse_document(&source.replace("@note service", "@note(label: \"hi\") service")).unwrap();
    let model = assemble(&[("api", &valid)]).unwrap();
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
}

#[test]
fn reports_inherited_service_application_once_at_its_origin() {
    let base = format!("{HEADER}@trait string note\n@note(1) @mixin service Base {{}}");
    let doc = parse_document(&base).unwrap();
    let api = parse_document(&format!(
        "{HEADER}service Api with [Base] {{version:\"1\"}}"
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("api", &api), ("base", &doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert_eq!(finding.primary.source, "base");
    assert_eq!(&base[finding.primary.span.clone()], "@note(1)");
    assert!(
        matches!(&finding.kind, DiagnosticKind::InvalidTraitValue {target, ..}
        if target == "example.schema#Base")
    );
}

#[test]
fn distinguishes_protocol_markers_on_one_target() {
    let protocol =
        parse_document(include_str!("../fixtures/protocol-index/indexed.smithy")).unwrap();
    let source = format!("{HEADER}@smithy.protocols#indexed @smithy.protocols#idx(1) string S");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("protocol", &protocol), ("doc", &doc)]);
    let [indexed, idx] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert_eq!(
        &source[indexed.primary.span.clone()],
        "@smithy.protocols#indexed"
    );
    assert_eq!(
        &source[idx.primary.span.clone()],
        "@smithy.protocols#idx(1)"
    );
}

#[test]
fn matches_java_severities_for_trait_fields_and_omitted_map() {
    let source = include_str!("../fixtures/traits/errors.smithy");
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("errors", &doc)]);
    assert!(report.model.is_none());
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| (d.severity(), &source[d.primary.span.clone()]))
        .collect();
    assert_eq!(
        findings,
        [
            (Severity::Error, "@note"),
            (Severity::Error, "@note(choice: {other: true})"),
            (
                Severity::Warning,
                r#"@note(choice: {text: "ok"}, extra: 1)"#
            ),
            (Severity::Error, "@externalDocumentation"),
        ]
    );
}

#[test_case("@externalDocumentation", "length min 1"; "omitted prelude map")]
#[test_case("@externalDocumentation({})", "length min 1"; "explicit empty prelude map")]
#[test_case(r#"@externalDocumentation({"":"https://example.org"})"#, "(key): smithy.api#length"; "private map key")]
#[test_case(r#"@http(method: "", uri: "/")"#, "$.method: smithy.api#length"; "private nonempty string")]
#[test_case(r#"@http(method: "GET", uri: "/", code: 1000)"#, "range max 999"; "prelude member range")]
#[test_case(r#"@error("CLIENT")"#, "enum value"; "prelude enum wire spelling")]
#[test_case(r#"@trait(structurallyExclusive: "both")"#, "enum value"; "private enum")]
#[test_case("@trait string t\n@t", "expected string"; "omitted scalar")]
#[test_case("@trait byte t\n@t(-129)", "expected byte"; "byte underflow")]
#[test_case("@trait long t\n@t(9223372036854775808)", "expected long"; "long overflow")]
#[test_case("@trait integer t\n@t(1.0)", "expected integer"; "decimal integer")]
#[test_case("@trait boolean t\n@t(1)", "expected boolean"; "wrong scalar type")]
#[test_case("@trait list t { member: String }\n@t({})", "expected list"; "wrong collection type")]
#[test_case("@trait list t { member: Document }\n@t([null])", "non-sparse list"; "dense list")]
#[test_case("@trait map t { key: String value: String }\n@t(a: null)", "non-sparse map"; "dense map")]
#[test_case("@trait structure t { @required v: Document }\n@t(v: null)", "$.v: unexpected null"; "required null")]
#[test_case("@trait structure t { v: U }\nunion U { a: String }\n@t(v: {})", "exactly one"; "empty union")]
#[test_case("@trait structure t { v: U }\nunion U { a: String b: Byte }\n@t(v: {a:\"x\" b:1})", "exactly one"; "two alternatives")]
#[test_case("@trait structure t { v: U }\nunion U { a: String }\n@t(v: {b:1})", "unknown union member"; "unknown alternative")]
#[test_case("@trait structure t { v: E }\nintEnum E { A = 1\n}\n@t(v: 2)", "intEnum value"; "integer enum")]
#[test_case("@trait list t { member: E }\nenum E { A = \"x\"\n}\n@t([\"A\"])", "enum value"; "string enum wire value")]
#[test_case("@trait @range(max: 1.000000000000000001) bigDecimal t\n@t(1.000000000000000002)", "range max"; "decimal precision")]
#[test_case("@trait @range(min: -1e100000000000000000000) bigDecimal t\n@t(-1e100000000000000000001)", "range min"; "huge negative magnitude")]
#[test_case("@trait structure t { @range(min:0) v: Num }\n@range(max:2) integer Num\n@t(v:3)", "range max"; "member and target constraints")]
fn rejects_invalid_values(body: &str, reason: &str) {
    let source = format!("{HEADER}{body} string S");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert!(
        matches!(&error.kind, DiagnosticKind::InvalidTraitValue {target, reason: detail, ..}
        if target == "example.schema#S" && detail.contains(reason)),
        "{error:?}"
    );
}

#[test_case("@trait @sparse list t { member: String }\n@t([null])"; "sparse list")]
#[test_case("@trait @sparse map t { key: String value: Boolean }\n@t(a:null)"; "sparse map")]
#[test_case("@trait @length(max:1) string t\n@t(\"🌷\")"; "unicode scalar length")]
#[test_case("@trait @range(min:-2.5 max:-2.5) bigDecimal t\n@t(-25e-1)"; "inclusive decimal bounds")]
#[test_case("@trait structure t { child: Child }\nstructure Child { child: Child }\n@t(child:{child:{}})"; "finite recursive value")]
fn accepts_valid_values(body: &str) {
    let doc = parse_document(&format!("{HEADER}{body} string S")).unwrap();
    let model = assemble(&[("input", &doc)]).unwrap();
    assert!(model.traits.contains_key("example.schema#S"));
}

#[test]
fn traverses_recursive_schema_to_node_depth_limit() {
    let depth = rusty_smithy_ast::MAX_NODE_DEPTH;
    let value = format!(
        "{}{{}}{}",
        "{child:".repeat(depth - 1),
        "}".repeat(depth - 1)
    );
    accepts_valid_values(&format!(
        "@trait structure t {{ child: Child }}\nstructure Child {{ child: Child }}\n@t({value})"
    ));
}

#[test_case("count: 2", Severity::Error, "$[1].count"; "invalid member after merge")]
#[test_case("extra: 2", Severity::Warning, "$[1].extra"; "unknown field after merge")]
fn locates_merged_elements(field: &str, severity: Severity, path: &str) {
    let first = parse_document(SCHEMA.split_once("apply S").unwrap().0).unwrap();
    let annotation = format!("@records([{{choice: {{flag: true}}, {field}}}])");
    let source = format!("{HEADER}apply S {annotation}");
    let second = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("first", &first), ("second", &second)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert_eq!(finding.primary.source, "second");
    assert_eq!(&source[finding.primary.span.clone()], annotation);
    assert_eq!(finding.severity(), severity);
    assert!(finding.kind.to_string().contains(path));
    assert_eq!(report.model.is_some(), severity == Severity::Warning);
    if let Some(model) = report.model {
        assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
        assert!(to_idl(&model).unwrap()["example.schema.smithy"].contains("extra"));
    }
}

#[test]
fn interchange_rechecks_user_schema() {
    let doc = parse_document(SCHEMA).unwrap();
    let mut model = assemble(&[("schema", &doc)]).unwrap();
    let json = to_json_ast(&model)
        .unwrap()
        .replace("\"count\":1", "\"count\":2");
    assert!(from_json_ast(&json).unwrap_err().contains("range max 1"));
    let traits = model.traits.get_mut("example.schema#S").unwrap();
    drop(traits.insert(
        "example.schema#records".into(),
        MetadataValue::Array(Vec::new()),
    ));
    assert!(to_json_ast(&model).unwrap_err().contains("length min 2"));
    assert!(to_idl(&model).unwrap_err().contains("length min 2"));
}
