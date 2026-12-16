//! Check lexical boundaries before assembly discards source positions.

use rusty_smithy_ast::{NodeKind, StatementKind};
use rusty_smithy_interpreter::assemble;
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::to_json_ast;

#[test]
fn matches_java_across_line_endings_and_adjacent_nodes() {
    let fixture = include_str!("../../fixtures/assembly/lexical.smithy");
    for newline in ["\n", "\r\n"] {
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
}

#[test]
fn incomplete_decimal_stops_at_the_dot() {
    let source = include_str!("../../fixtures/assembly/incomplete-decimal.smithy");
    let error = parse_document(source).unwrap_err();
    let dot = source.find("1.\n").unwrap() + 1;
    assert_eq!(error.span, dot..dot + 1);
    assert_eq!(error.message, "expected a line break");
}

#[test]
fn reports_invalid_separators_and_literals_at_utf8_boundaries() {
    let prefix = "$version: \"2.0\"\r\n// café\r\n";
    for (before, bad, after) in [
        ("metadata", "// gap", "\r\nx = 1"),
        ("metadata k\t", "\r\n", "=1"),
        ("metadata k=1\t", ",", "\r\n"),
        ("metadata k=", "\"\\u0é\"", ""),
        ("metadata ", "\"\\q\"", "=1"),
        ("metadata k=", "\"\"\"\r\n  \\q\r\n  \"\"\"", ""),
        ("metadata k=[1 // 💧", "", ""),
        ("metadata k={a:1", "", ""),
        ("namespace x\r\nstructure S {a:", "/// gap", "\r\nString}"),
        ("namespace x\r\nstring\t__9", "é", ""),
    ] {
        let source = format!("{prefix}{before}{bad}{after}");
        let start = prefix.len() + before.len();
        assert_eq!(
            parse_document(&source).unwrap_err().span,
            start..start + bad.len(),
            "{source:?}"
        );
    }
}

#[test]
fn comments_end_statements_but_only_documentation_is_retained() {
    for (comment, count) in [("// café", 0), ("/// café", 2)] {
        let source =
            format!("$version: \"2.0\"\r\nnamespace\tx\t{comment}\r\n,,string\t__9\t{comment}");
        let document = parse_document(&source).unwrap();
        let docs: Vec<_> = document
            .statements
            .iter()
            .filter(|s| matches!(s.kind, StatementKind::Documentation(_)))
            .map(|s| &source[s.span.clone()])
            .collect();
        assert_eq!(docs, vec![comment; count]);
    }
}
