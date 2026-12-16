//! Check lexical boundaries before assembly discards source positions.

use rusty_smithy_ast::{NodeKind, StatementKind};
use rusty_smithy_interpreter::assemble;
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::to_json_ast;
use test_case::test_case;

#[test_case("\n"; "lf")]
#[test_case("\r\n"; "crlf")]
fn matches_java_across_line_endings_and_adjacent_nodes(newline: &str) {
    let fixture = include_str!("../../fixtures/assembly/lexical.smithy");
    let source = fixture.replace('\n', newline);
    let document = parse_document(&source).unwrap();
    let model = assemble(&[("lexical.smithy", &document)]).unwrap();
    assert_eq!(
        to_json_ast(&model).unwrap(),
        include_str!("../../fixtures/assembly/lexical.json")
    );

    let StatementKind::Version(version) = &document.statements[0].kind else {
        panic!("expected a version");
    };
    assert_eq!(version.value, "2.0");
    assert_eq!(
        &source[version.span.clone()],
        format!("\"\"\"{newline}    2.0\"\"\"")
    );
    let StatementKind::Metadata { value, .. } = &document.statements[1].kind else {
        panic!("expected metadata");
    };
    let NodeKind::Object(entries) = &value.kind else {
        panic!("expected an object")
    };
    let NodeKind::Array(items) = &entries[0].1.kind else {
        panic!("expected an array")
    };
    let start = source.find("1\"two\"").unwrap();
    assert_eq!(items[0].span, start..start + 1);
    assert_eq!(items[1].span, start + 1..start + 6);
    let block =
        format!("\"\"\"{newline}        first{newline}          second{newline}      \"\"\"");
    let start = source.find(&block).unwrap();
    assert_eq!(entries[1].1.span, start..start + block.len());
}

#[test]
fn incomplete_decimal_stops_at_the_dot() {
    let source = include_str!("../../fixtures/assembly/incomplete-decimal.smithy");
    let error = parse_document(source).unwrap_err();
    let dot = source.find("1.\n").unwrap() + 1;
    assert_eq!(error.span, dot..dot + 1);
    assert_eq!(error.message, "expected a line break");
}

#[test_case("metadata", "// gap", "\r\nx = 1"; "comment instead of required space")]
#[test_case("metadata k\t", "\r\n", "=1"; "line break before equals")]
#[test_case("metadata k=1\t", ",", "\r\n"; "comma before statement break")]
#[test_case("metadata k=", "\"\\u0é\"", ""; "non hex unicode escape")]
#[test_case("metadata ", "\"\\q\"", "=1"; "invalid key escape")]
#[test_case("metadata k=", "\"\"\"\r\n  \\q\r\n  \"\"\"", ""; "invalid text block escape")]
#[test_case("metadata k=[1 // 💧", "", ""; "array ends in comment")]
#[test_case("metadata k={a:1", "", ""; "unclosed object")]
#[test_case("namespace x\r\nstructure S {a:", "/// gap", "\r\nString}"; "comment before target")]
#[test_case("namespace x\r\nstring\t__9", "é", ""; "non ascii identifier suffix")]
fn reports_invalid_separators_and_literals_at_utf8_boundaries(
    before: &str,
    bad: &str,
    after: &str,
) {
    let prefix = "$version: \"2.0\"\r\n// café\r\n";
    let source = format!("{prefix}{before}{bad}{after}");
    let start = prefix.len() + before.len();
    assert_eq!(
        parse_document(&source).unwrap_err().span,
        start..start + bad.len(),
        "{source:?}"
    );
}

const RETAINED: &[&str] = &["/// café", "/// EOF"];

#[test_case("\r\n  ", "///", RETAINED; "IDL line start")]
#[test_case("\t", "///", RETAINED; "Java raw token exception inline")]
#[test_case("\t", "//", &[]; "ordinary inline")]
#[test_case("\r\n  ", "//", &[]; "ordinary indented")]
fn retains_raw_triple_slash_tokens_without_attaching_traits(
    gap: &str,
    marker: &str,
    expected: &[&str],
) {
    let source = format!(
        "$version: \"2.0\"\r\nnamespace\tx{gap}{marker} café\r\n,,string\t__9{gap}{marker} EOF"
    );
    let document = parse_document(&source).unwrap();
    let docs: Vec<_> = document
        .statements
        .iter()
        .filter_map(|s| match &s.kind {
            StatementKind::Documentation(raw) => {
                assert_eq!(raw, &source[s.span.clone()]);
                Some(raw.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(docs, expected);
}
