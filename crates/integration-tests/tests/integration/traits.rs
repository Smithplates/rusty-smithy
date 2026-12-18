use std::{collections::BTreeMap, ops::Range};

use rusty_smithy_ast::{NodeKind, ShapeKind, StatementKind};
use rusty_smithy_interpreter::{
    DiagnosticKind, MetadataValue as Value, Severity, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

const SOURCE: &str = include_str!("../../fixtures/traits/annotations.smithy");
const HEADER: &str = "$version: \"2.0\"\nnamespace example.traits\n";
const NO_DOCUMENTATION: [Range<usize>; 0] = [];

#[test]
fn attaches_documentation_before_explicit_traits() {
    let doc = parse_document(SOURCE).unwrap();
    assert_eq!(doc.dangling_documentation, NO_DOCUMENTATION);
    let [_, _, _, _, _, declaration, _, _] = doc.statements.as_slice() else {
        panic!("expected three raw documentation lines");
    };
    let StatementKind::Shape(shape) = &declaration.kind else {
        panic!("expected Record")
    };
    let docs = shape.annotations.documentation.as_ref().unwrap();
    assert_eq!(docs.value, "Café\n\n  details");
    assert_eq!(&SOURCE[docs.span.clone()], "/// Café\n///\n///   details");
    let [deprecated] = shape.annotations.traits.as_slice() else {
        panic!("expected deprecated")
    };
    assert_eq!(&SOURCE[deprecated.span.clone()], "@deprecated()");
    assert_eq!(declaration.span.start, deprecated.span.start);
    assert_eq!(deprecated.value, None);
    let ShapeKind::Structure {
        members,
        documentation,
    } = &shape.kind
    else {
        panic!("expected structure")
    };
    let [member] = members.as_slice() else {
        panic!("expected name")
    };
    assert_eq!(&SOURCE[member.span.clone()], "@required name: String");
    let label = member.annotations.documentation.as_ref().unwrap();
    assert_eq!(label.value, "Label");
    assert_eq!(label.span, documentation[0].span);
    assert_eq!(member.annotations.traits[0].id.value, "required");
    assert_eq!(member.annotations.traits[0].value, None);
}

#[test]
fn preserves_singular_and_block_apply_in_order() {
    let doc = parse_document(SOURCE).unwrap();
    let [.., single, block] = doc.statements.as_slice() else {
        panic!("expected apply")
    };
    let StatementKind::Apply {
        target,
        traits,
        is_block: false,
    } = &single.kind
    else {
        panic!("expected single")
    };
    assert_eq!(
        &SOURCE[single.span.clone()],
        r#"apply Record @tags(["top"])"#
    );
    assert_eq!(target.value, "Record");
    assert_eq!(traits[0].id.value, "tags");
    let NodeKind::Array(tags) = &traits[0].value.as_ref().unwrap().kind else {
        panic!("expected tags")
    };
    assert_eq!(tags[0].kind, NodeKind::String("top".into()));
    let StatementKind::Apply {
        target,
        traits,
        is_block: true,
    } = &block.kind
    else {
        panic!("expected block")
    };
    assert_eq!(
        &SOURCE[block.span.clone()],
        SOURCE[single.span.end..].trim()
    );
    assert_eq!(target.value, "example.traits#Record$name");
    assert_eq!(&SOURCE[target.span.clone()], target.value);
    let [length, deprecated] = traits.as_slice() else {
        panic!("expected two traits")
    };
    assert_eq!(&SOURCE[deprecated.span.clone()], "@deprecated");
    assert_eq!(&SOURCE[length.id.span.clone()], "smithy.api#length");
    let value = length.value.as_ref().unwrap();
    assert_eq!(&SOURCE[value.span.clone()], r#"min: 1, "max": 20"#);
    let NodeKind::Object(entries) = &value.kind else {
        panic!("expected shorthand")
    };
    let [(min, one), (max, twenty)] = entries.as_slice() else {
        panic!("expected length bounds")
    };
    assert_eq!(min.value, "min");
    assert_eq!(one.kind, NodeKind::Number("1".into()));
    assert_eq!(&SOURCE[max.span.clone()], "\"max\"");
    assert_eq!(max.value, "max");
    assert_eq!(&SOURCE[twenty.span.clone()], "20");
}

#[test_case("apply S /// café\r\n@deprecated", &["/// café"]; "single")]
#[test_case("apply S /// café\r\n{ @deprecated /// after trait\r\n}", &["/// café", "/// after trait"]; "block")]
#[test_case("apply S @deprecated(/// before key\r\nmessage /// before colon\r\n: \"test\" /// after value\r\n)", &[
    "/// before key", "/// before colon", "/// after value"
]; "shorthand argument")]
fn preserves_inline_apply_documentation(body: &str, expected: &[&str]) {
    let source = format!("{HEADER}string S\n{body}\nstring T");
    let doc = parse_document(&source).unwrap();
    let [_, _, _, apply, comments @ .., next] = doc.statements.as_slice() else {
        panic!("expected apply, raw documentation and following shape");
    };
    assert!(matches!(apply.kind, StatementKind::Apply { .. }));
    assert_eq!(&source[apply.span.clone()], body);
    let raw: Vec<_> = comments
        .iter()
        .map(|comment| {
            let StatementKind::Documentation(text) = &comment.kind else {
                panic!("expected raw documentation");
            };
            let start = source.find(text).unwrap();
            assert_eq!(comment.span, start..start + text.len());
            text.as_str()
        })
        .collect();
    assert_eq!(raw, expected);
    assert_eq!(doc.dangling_documentation, NO_DOCUMENTATION);
    let StatementKind::Shape(shape) = &next.kind else {
        panic!("expected T");
    };
    assert_eq!(shape.annotations.documentation, None);
}

#[test]
fn preserves_nested_documentation_in_member_traits() {
    let source = format!(
        "{HEADER}structure S {{\n @t([{{/// before entry\n x: [\n /// café\n 1]}}])\n a: String\n b: String\n}}"
    );
    let doc = parse_document(&source).unwrap();
    let [_, _, declaration] = doc.statements.as_slice() else {
        panic!("expected S");
    };
    let StatementKind::Shape(shape) = &declaration.kind else {
        panic!("expected structure");
    };
    let ShapeKind::Structure {
        members,
        documentation,
    } = &shape.kind
    else {
        panic!("expected structure");
    };
    let [entry, value] = documentation.as_slice() else {
        panic!("expected both raw comments");
    };
    assert_eq!(entry.value, "/// before entry");
    assert_eq!(value.value, "/// café");
    for comment in documentation {
        let start = source.find(&comment.value).unwrap();
        assert_eq!(comment.span, start..start + comment.value.len());
    }
    assert_eq!(
        doc.dangling_documentation.as_slice(),
        std::slice::from_ref(&value.span)
    );
    assert!(
        members
            .iter()
            .all(|member| member.annotations.documentation.is_none())
    );
}

#[test_case("@t", None; "omitted")]
#[test_case("@t( , )", None; "empty")]
#[test_case("@t(null)", Some(&NodeKind::Null); "explicit null")]
#[test_case("@t(false)", Some(&NodeKind::Boolean(false)); "boolean")]
#[test_case("@t(truey)", Some(&NodeKind::ShapeId("truey".into())); "keyword prefix in positional ID")]
#[test_case("@t(a.b#C$d)", Some(&NodeKind::ShapeId("a.b#C$d".into())); "member ID")]
#[test_case("@t(\"C$d\")", Some(&NodeKind::String("C$d".into())); "quoted member")]
#[test_case("@t({})", Some(&NodeKind::Object(vec![])); "explicit object")]
fn preserves_argument(annotation: &str, expected: Option<&NodeKind>) {
    let source = format!("{HEADER}{annotation} string S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let t = &shape.annotations.traits[0];
    assert_eq!(&source[t.span.clone()], annotation);
    assert_eq!(t.value.as_ref().map(|node| &node.kind), expected);
}

#[test]
fn permits_adjacent_shorthand_pairs_and_comments_before_colon() {
    let source = format!("{HEADER}@t(\"x\" // key\n: []y: {{}})@t string S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let [first, second] = shape.annotations.traits.as_slice() else {
        panic!("expected duplicate traits")
    };
    assert_eq!(first.id.value, second.id.value);
    let NodeKind::Object(entries) = &first.value.as_ref().unwrap().kind else {
        panic!("expected shorthand")
    };
    assert_eq!(entries.len(), 2);
}

#[test_case("1e:", &NodeKind::Number("1".into()), "1", "e"; "bare exponent marker as key")]
#[test_case("1E2:", &NodeKind::Number("1".into()), "1", "E2"; "unsigned exponent as key")]
#[test_case("-1.5E2, // key\n:", &NodeKind::Number("-1.5".into()), "-1.5", "E2"; "trivia before exponent key colon")]
#[test_case("1E2next:", &NodeKind::Number("1E2".into()), "1E2", "next"; "prefer viable exponent")]
#[test_case("1e+2 next:", &NodeKind::Number("1e+2".into()), "1e+2", "next"; "signed exponent")]
#[test_case("truey:", &NodeKind::Boolean(true), "true", "y"; "true before adjacent key")]
#[test_case("false_y, // key\n:", &NodeKind::Boolean(false), "false", "_y"; "false before adjacent key and trivia")]
#[test_case("nully:", &NodeKind::Null, "null", "y"; "null before adjacent key")]
#[test_case("Ab:", &NodeKind::ShapeId("A".into()), "A", "b"; "relative ID before adjacent key")]
#[test_case("p.q#Ab:", &NodeKind::ShapeId("p.q#A".into()), "p.q#A", "b"; "absolute ID before adjacent key")]
#[test_case("A$mb:", &NodeKind::ShapeId("A$m".into()), "A$m", "b"; "relative member before adjacent key")]
#[test_case("p#A$mb:", &NodeKind::ShapeId("p#A$m".into()), "p#A$m", "b"; "absolute member before adjacent key")]
#[test_case("__1b:", &NodeKind::ShapeId("__1".into()), "__1", "b"; "underscore ID prefix needs a digit or letter")]
#[test_case("A_1, // key\n:", &NodeKind::ShapeId("A".into()), "A", "_1"; "underscore key before digit and trivia")]
#[test_case("Ab__:", &NodeKind::ShapeId("A".into()), "A", "b__"; "underscore only key suffixes are invalid")]
#[test_case("false$mb:", &NodeKind::ShapeId("false$m".into()), "false$m", "b"; "keyword root of member ID")]
#[test_case("Ab b:", &NodeKind::ShapeId("Ab".into()), "Ab", "b"; "whole ID before separate key")]
#[test_case("truey y:", &NodeKind::ShapeId("truey".into()), "truey", "y"; "whole ID without colon")]
#[test_case("truey#S y:", &NodeKind::ShapeId("truey#S".into()), "truey#S", "y"; "whole qualified ID")]
fn parses_shorthand_key_boundaries(pair: &str, kind: &NodeKind, text: &str, key: &str) {
    let source = format!("{HEADER}@t(x:{pair}false) string S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S");
    };
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand");
    };
    let [(first, value), (second, flag)] = entries.as_slice() else {
        panic!("expected two pairs");
    };
    assert_eq!(first.value, "x");
    assert_eq!(&value.kind, kind);
    assert_eq!(&source[value.span.clone()], text);
    assert_eq!(second.value, key);
    assert_eq!(&source[second.span.clone()], key);
    assert_eq!(flag.kind, NodeKind::Boolean(false));
}

#[test_case("\n", "", "false", &NodeKind::Boolean(false); "LF")]
#[test_case("\r\n", " \t", "false", &NodeKind::Boolean(false); "CRLF with opening whitespace")]
#[test_case("\n", "", "\"\"\"\nfoo: // text\"\"\"", &NodeKind::String("foo: // text".into()); "comment-like block before shape statement")]
#[test_case("\n", "", "\"\"\"\nfoo: [// text\"\"\"", &NodeKind::String("foo: [// text".into()); "unmatched bracket and comment in block")]
#[test_case("\n", "", "\"\"\"\nfoo: \"text\"\"\"", &NodeKind::String("foo: \"text".into()); "unmatched quote in block")]
#[test_case("\n", "", "\"\"\"\n) !\n\"\"\"", &NodeKind::String(") !\n".into()); "provisional close before invalid token")]
#[test_case("\n", "", "\"\"\"\n) @other string !\n\"\"\"", &NodeKind::String(") @other string !\n".into()); "provisional close before incomplete annotated shape")]
#[test_case("\n", "", "\"\"\"\n) string T !\n\"\"\"", &NodeKind::String(") string T !\n".into()); "provisional close before invalid statement end")]
fn parses_adjacent_empty_string_and_multiline_key(
    line_break: &str,
    space: &str,
    raw: &str,
    expected: &NodeKind,
) {
    let key = format!("{space}{line_break}y");
    let quoted_key = format!("\"{key}\"");
    let source = format!("{HEADER}@t(x:\"\"{quoted_key}:{raw})\nstring S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S");
    };
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand");
    };
    let [(first, value), (second, flag)] = entries.as_slice() else {
        panic!("expected two pairs");
    };
    assert_eq!(first.value, "x");
    assert_eq!(value.kind, NodeKind::String(String::new()));
    assert_eq!(&source[value.span.clone()], "\"\"");
    assert_eq!(second.value, key.replace("\r\n", "\n"));
    assert_eq!(&source[second.span.clone()], quoted_key);
    assert_eq!(&flag.kind, expected);
}

#[test_case("0 z:", ""; "later block")]
#[test_case("0 z:[[", "]]"; "later nested array block")]
#[test_case("[", "]"; "array block in adjacent pair")]
fn retries_multiline_key_before_block(before: &str, after: &str) {
    let source =
        format!("{HEADER}@t(x:\"\"\"\ny\":{before}\"\"\"\nfoo: !\n\"\"\"{after}) string S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand")
    };
    assert_eq!(entries[0].1.string_value(), Some(""));
    assert_eq!(entries[1].0.value, "\ny");
    let mut value = &entries.last().unwrap().1;
    for _ in after.chars() {
        let NodeKind::Array(values) = &value.kind else {
            panic!("expected array")
        };
        value = &values[0];
    }
    assert_eq!(value.string_value(), Some("foo: !\n"));
}

#[test]
fn splits_multiline_keys_on_both_sides_of_complete_block() {
    let source = format!(
        "{HEADER}@t(a:\"\"\"\nb\":0 c:\"\"\"\nfoo: !\n\"\"\"\n\
         d:\"\"\"\ne\":1\n\"\"\"\n\
         f:\"\"\"\ng\":2 h:\"\"\"\nbar: !\n\"\"\") string S"
    );
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand")
    };
    let keys: Vec<_> = entries.iter().map(|(key, _)| key.value.as_str()).collect();
    assert_eq!(keys, ["a", "\nb", "c", "d", "f", "\ng", "h"]);
    assert_eq!(entries[3].1.string_value(), Some("e\":1\n"));
}

#[test_case(7, "d"; "seven unrelated alternatives")]
#[test_case(80, "\"\\u0064\""; "decoded duplicate beyond retry budget")]
fn retries_block_that_exposed_original_key(count: usize, duplicate: &str) {
    use std::fmt::Write as _;

    let mut source = format!("{HEADER}@t(x:\"\"\"\ny\":0 z:\"\"\"\nd:0 // \"\"\"\n");
    for i in 0..count {
        writeln!(
            source,
            "a{i}:\"\"\"\nb{i}\":0 c{i}:\"\"\"\nd{i}:0 // \"\"\""
        )
        .unwrap();
    }
    write!(source, "{duplicate}:1) string S").unwrap();
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand")
    };
    assert_eq!(entries.len(), 4 + 2 * count);
    assert_eq!(entries[0].1.string_value(), Some(""));
    assert_eq!(entries[2].1.string_value(), Some("d:0 //"));
    assert_eq!(entries.last().unwrap().0.value, "d");
}

#[test]
fn retries_second_duplicate_when_first_block_cannot_split() {
    let source = format!(
        "{HEADER}/// attached\n@t(a:\"\"\"\nb\":!\n\"\"\" d:0 x:\"\"\"\ny\":0 z:\"\"\"\nd:1 // \"\"\"\n) string S"
    );
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[3].kind else {
        panic!("expected S")
    };
    assert_eq!(
        shape.annotations.documentation.as_ref().unwrap().value,
        "attached"
    );
    assert_eq!(doc.dangling_documentation, []);
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand")
    };
    assert_eq!(entries[0].1.string_value(), Some("b\":!\n"));
    assert_eq!(entries[2].1.string_value(), Some(""));
    assert_eq!(entries[4].1.string_value(), Some("d:1 //"));
}

#[test_case("apply S ", ""; "single apply")]
#[test_case("apply S { ", " }"; "apply block")]
#[test_case("structure S { ", " member: String }"; "structure member")]
fn checks_enclosing_trait_boundary(prefix: &str, suffix: &str) {
    let source = format!("{HEADER}{prefix}@t(x:\"\"\"\ny\":\"\"\"\n) !\n\"\"\"){suffix}");
    let doc = parse_document(&source).unwrap();
    let traits = match &doc.statements[2].kind {
        StatementKind::Apply { traits, .. } => traits,
        StatementKind::Shape(shape) => {
            let ShapeKind::Structure { members, .. } = &shape.kind else {
                panic!("expected structure")
            };
            &members[0].annotations.traits
        }
        _ => panic!("expected apply or structure"),
    };
    let NodeKind::Object(entries) = &traits[0].value.as_ref().unwrap().kind else {
        panic!("expected shorthand")
    };
    assert_eq!(entries[1].1.string_value(), Some(") !\n"));
}

#[test_case("!"; "invalid next statement")]
#[test_case("string T\n!"; "complete statement before invalid token")]
#[test_case("/// not documentation\nstring T"; "apparent documented declaration")]
fn retries_block_after_provisional_statement(content: &str) {
    let source = format!("{HEADER}apply S @t(x:\"\"\"\ny\":\"\"\"\n)\n{content}\n\"\"\")");
    let doc = parse_document(&source).unwrap();
    let [_, _, statement] = doc.statements.as_slice() else {
        panic!("unexpected statements: {:?}", doc.statements);
    };
    let StatementKind::Apply { traits, .. } = &statement.kind else {
        panic!("expected apply");
    };
    let NodeKind::Object(entries) = &traits[0].value.as_ref().unwrap().kind else {
        panic!("expected shorthand");
    };
    assert_eq!(
        entries[1].1.string_value(),
        Some(format!(")\n{content}\n").as_str())
    );
    assert_eq!(doc.dangling_documentation, []);
}

#[test]
fn shorthand_retry_discards_provisional_documentation() {
    let source =
        format!("{HEADER}@t(x:\"\"\"\ny\":\"\"\"\nfoo:\n/// literal\n[// text\"\"\")\nstring S");
    let doc = parse_document(&source).unwrap();
    assert_eq!(doc.dangling_documentation, []);
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S");
    };
    assert!(shape.annotations.documentation.is_none());
}

#[test]
fn complete_shorthand_blocks_with_key_like_content() {
    let source = format!("{HEADER}@t(x:\"\"\"\ny\":\n\"\"\"\nz:\"\"\"\nfoo: !\n\"\"\") string S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand")
    };
    let [(first, a), (second, b)] = entries.as_slice() else {
        panic!("expected two pairs")
    };
    assert_eq!(first.value, "x");
    assert_eq!(a.kind, NodeKind::String("y\":\n".into()));
    assert_eq!(second.value, "z");
    assert_eq!(b.kind, NodeKind::String("foo: !\n".into()));
}

#[test_case("false", "", 1; "end of trait")]
#[test_case("false", "\nz:\"\"\"w\":0", 3; "adjacent empty string and key after block")]
#[test_case("", "\nz:\"\"\"w\":0", 3; "trailing colon before adjacent empty string and key")]
#[test_case("!", "\n// \"\"\")\nz:0", 2; "triple quotes inside trailing comment")]
#[test_case("!", "\nz: // \"\"\")\n\"ok\"", 2; "comment before later value")]
#[test_case("!", "\nz:[// \"\"\")\n\"ok\"]", 2; "comment before later array value")]
#[test_case("", "\nz: // \"\"\")\n\"ok\"", 2; "trailing colon and comment before value")]
#[test_case("!", "\nz // \"\"\")\n:0", 2; "comment before colon")]
#[test_case("", "\n\"z\" // \"\"\")\n:0", 2; "comment after quoted key")]
#[test_case("", "\nz:{k // \"\"\")\n:0}", 2; "comment after nested key")]
#[test_case("!", "\nz:\"\"\"w:foo\":0", 3; "colon inside following quoted key")]
#[test_case("!", "\nz:[\"\"\")\"]", 2; "adjacent array strings inside later pair")]
#[test_case("", "\nz:[\"\"\")\"]", 2; "adjacent array strings after trailing colon")]
fn prefers_complete_shorthand_text_block(content: &str, suffix: &str, count: usize) {
    let block = format!("\"\"\"\ny\":{content}\n\"\"\"");
    let source = format!("{HEADER}@t(x:{block}{suffix}) string S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S");
    };
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand");
    };
    assert_eq!(entries.len(), count);
    let (key, value) = &entries[0];
    assert_eq!(key.value, "x");
    assert_eq!(value.kind, NodeKind::String(format!("y\":{content}\n")));
    assert_eq!(&source[value.span.clone()], block);
}

#[test_case("@t(x:", "1e", ")"; "incomplete shorthand exponent")]
#[test_case("@t(x:", "1e+", ":true)"; "incomplete signed exponent")]
#[test_case("@t(x:", "01E2", ":true)"; "leading zero")]
#[test_case("@t(x:[", "1e", ":true])"; "nested array exponent")]
#[test_case("@t({x:1E2", ":", "true})"; "explicit object requires separator")]
#[test_case("@t(x:true1", ":", "false)"; "invalid keyword suffix")]
#[test_case("@t({x:truey", ":", "false})"; "explicit object does not split keyword")]
#[test_case("@t({x:Ab", ":", "false})"; "explicit object does not split ID")]
#[test_case("@t(x:{a:p#A$mb", ":", "false})"; "object nested in shorthand does not split member ID")]
#[test_case("@t(x:Abc", ":", "false)"; "ambiguous ID split")]
#[test_case("@t(x:A__1", ":", "false)"; "ambiguous underscore key splits")]
#[test_case("@t(x:p#A$trueb", ":", "false)"; "member name has no keyword precedence")]
#[test_case("@t(x:A1", ":", "false)"; "ID has no valid key split")]
#[test_case("@t(x:", "\"\"\"\ny\" false)", ""; "multiline key requires colon")]
#[test_case("@t({x:", "\"\"\"\ny\":false})", ""; "explicit object does not split quotes")]
#[test_case("@t(x:", "\"\"\"\ny\":false\u{0}\"\"\"", ")"; "closed invalid text block does not split")]
fn rejects_invalid_value_boundaries(before: &str, bad: &str, after: &str) {
    let prefix = format!("{HEADER}{before}");
    let error = parse_document(&format!("{prefix}{bad}{after}")).unwrap_err();
    assert_eq!(error.span, prefix.len()..prefix.len() + bad.len());
}

#[test]
fn counts_shorthand_toward_node_depth() {
    let prefix = format!("{HEADER}@t(x: {}", "[".repeat(63));
    let suffix = format!("{}) string S", "]".repeat(63));
    assert!(parse_document(&format!("{prefix}null{suffix}")).is_ok());
    let error = parse_document(&format!("{prefix}[]{suffix}")).unwrap_err();
    assert_eq!(error.span, prefix.len()..prefix.len() + 1);
}

#[test]
fn ignores_inline_and_separates_non_adjacent_groups() {
    let source = format!(
        "{HEADER}string S /// inline\r\n/// old\r\n\r\n  /// current\r\n\t///\tmore\r\n@t\r\n/// late\r\nstructure T {{ /// inline\r\n a: S }}"
    );
    let doc = parse_document(&source).unwrap();
    let [.., declaration, late_comment] = doc.statements.as_slice() else {
        panic!("expected T and its prefix trivia");
    };
    let StatementKind::Shape(shape) = &declaration.kind else {
        panic!("expected T")
    };
    assert_eq!(
        &source[declaration.span.clone()],
        "@t\r\n/// late\r\nstructure T { /// inline\r\n a: S }"
    );
    assert_eq!(
        late_comment.kind,
        StatementKind::Documentation("/// late".into())
    );
    assert!(
        doc.statements
            .is_sorted_by_key(|statement| statement.span.start)
    );
    assert_eq!(
        shape.annotations.documentation.as_ref().unwrap().value,
        "current\n\tmore"
    );
    let ShapeKind::Structure { members, .. } = &shape.kind else {
        panic!("expected structure")
    };
    assert!(members[0].annotations.documentation.is_none());
    let [old, late] = doc.dangling_documentation.as_slice() else {
        panic!("expected two groups")
    };
    assert_eq!(&source[old.clone()], "/// old");
    assert_eq!(&source[late.clone()], "/// late");
    assert_eq!(late_comment.span, *late);
}

#[test_case(",/// docs,\nstring S", "/// docs,", "docs,"; "comma before comment")]
#[test_case("/// docs\n,string S", "/// docs", "docs"; "comma before shape")]
#[test_case("/// first\r\n \t,/// ,second\r\n,string S", "/// first\r\n \t,/// ,second", "first\n,second"; "comma before continuation")]
fn attaches_documentation_across_comma_whitespace(body: &str, raw: &str, expected: &str) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    assert_eq!(doc.dangling_documentation, NO_DOCUMENTATION);
    let StatementKind::Shape(shape) = &doc.statements.last().unwrap().kind else {
        panic!("expected S");
    };
    let docs = shape.annotations.documentation.as_ref().unwrap();
    assert_eq!(docs.value, expected);
    assert_eq!(&source[docs.span.clone()], raw);
}

#[test_case("\n"; "LF")]
#[test_case("\r\n"; "CRLF")]
fn retains_one_dangling_group_before_members(newline: &str) {
    let orphan = format!("/// café{newline}\t/// orphan");
    let source = format!(
        "{HEADER}structure S {{{newline}\t{orphan}{newline} \t{newline} a: String{newline} b: String{newline}}}"
    );

    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S");
    };
    let ShapeKind::Structure { members, .. } = &shape.kind else {
        panic!("expected structure");
    };
    assert_eq!(members.len(), 2);
    assert!(
        members
            .iter()
            .all(|member| member.annotations.documentation.is_none())
    );
    let report = assemble_with_diagnostics(&[("test", &doc)]);
    assert!(report.model.is_some());
    let [warning] = report.diagnostics.as_slice() else {
        panic!("expected a single dangling group");
    };
    assert_eq!(warning.kind, DiagnosticKind::DanglingDocumentation);
    let start = source.find(&orphan).unwrap();
    assert_eq!(warning.primary.span, start..start + orphan.len());
}

#[test]
fn reports_unattached_member_and_shape_documentation() {
    let source = include_str!("../../fixtures/traits/dangling.smithy");
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("dangling", &doc)]);
    assert!(report.model.is_some());
    let [member, shape] = report.diagnostics.as_slice() else {
        panic!("expected warnings")
    };
    assert_eq!(member.kind, DiagnosticKind::DanglingDocumentation);
    assert_eq!(shape.severity(), Severity::Warning);
    assert_eq!(&source[member.primary.span.clone()], "/// No member");
    assert_eq!(&source[shape.primary.span.clone()], "/// No shape");
}

#[test_case("@t string S", "t", DiagnosticKind::UnknownTrait("example.traits#t".into()); "shape")]
#[test_case("structure S { @t name: String }", "t", DiagnosticKind::UnknownTrait("example.traits#t".into()); "member")]
#[test_case("apply S @tags", "S", DiagnosticKind::UnknownApplyTarget("example.traits#S".into()); "single")]
#[test_case("structure S {}\napply S$name { @required }", "S$name", DiagnosticKind::UnknownApplyTarget("example.traits#S$name".into()); "block")]
#[test_case("apply String @tags", "String", DiagnosticKind::ImmutablePrelude("smithy.api#String".into()); "immutable prelude")]
#[test_case("@String string S", "String", DiagnosticKind::NotATrait("smithy.api#String".into()); "prelude data")]
#[test_case("apply smithy.api#TraitDiffRule @tags", "smithy.api#TraitDiffRule", DiagnosticKind::UnknownApplyTarget("smithy.api#TraitDiffRule".into()); "private prelude apply outside defining namespace")]
#[test_case("@smithy.api#TraitDiffRule string S", "smithy.api#TraitDiffRule", DiagnosticKind::UnknownTrait("smithy.api#TraitDiffRule".into()); "private prelude trait outside defining namespace")]
#[test_case("@S string S", "S", DiagnosticKind::NotATrait("example.traits#S".into()); "user data")]
#[test_case("@trait structure T {}\nstructure S { x: T }", "T", DiagnosticKind::TraitTarget("example.traits#T".into()); "trait as data")]
#[test_case("@trait list T { member: String }\nmap M { key: T value: String }", "T", DiagnosticKind::TraitTarget("example.traits#T".into()); "list trait as map key")]
#[test_case("union U { a: String }\napply U$b @deprecated", "U$b", DiagnosticKind::UnknownApplyTarget("example.traits#U$b".into()); "missing union alternative")]
#[test_case("@tags([Ghost]) string S", "Ghost", DiagnosticKind::UnknownTraitValueTarget("example.traits#Ghost".into()); "unknown trait argument")]
fn rejects_invalid_applications(body: &str, expected: &str, kind: DiagnosticKind) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let files = [("test", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        [kind]
    );
    assert_eq!(&source[assemble(&files).unwrap_err().span], expected);
}

#[test_case("tags", "[]", ""; "list")]
#[test_case("notes", "[]", "@trait list notes { member: String }"; "custom list")]
#[test_case("attrs", "{}", "@trait map attrs { key: String value: String }"; "custom map")]
#[test_case("note", "{}", "structure note {}\napply note @trait"; "structure")]
#[test_case("marker", "null", "@trait document marker"; "document")]
fn omitted_trait_matches_explicit_value(id: &str, value: &str, declaration: &str) {
    let source = format!(
        "{HEADER}@{id}\nstring A\n@{id}()\nstring B\n@{id}({value})\nstring C\n{declaration}"
    );
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("input", &doc)]).unwrap();
    assert_eq!(
        model.traits["example.traits#A"],
        model.traits["example.traits#C"]
    );
    assert_eq!(
        model.traits["example.traits#B"],
        model.traits["example.traits#C"]
    );
}

#[test]
fn applies_before_definition_and_resolves_argument_in_applying_file() {
    let caller = parse_document("$version: \"2.0\"\nnamespace client\nuse example.traits#S\napply S$field @example.traits#marker(S$field)").unwrap();
    let definitions = parse_document(&format!(
        "{HEADER}@trait document marker\nstructure S {{ field: String }}"
    ))
    .unwrap();
    let model = assemble(&[("caller", &caller), ("definitions", &definitions)]).unwrap();
    assert_eq!(
        model.traits["example.traits#S$field"]["example.traits#marker"],
        Value::String("example.traits#S$field".into())
    );
}

#[test_case("use defs#S\n", "S"; "imported root")]
#[test_case("", "defs#S"; "absolute root")]
fn applies_to_the_named_member_of_a_forward_declaration(import: &str, root: &str) {
    let caller = parse_document(&format!(
        "{HEADER}{import}apply {root}$second @required\n\
         apply Local$second @documentation(\"local\")\n\
         structure Local {{ second: String }}"
    ))
    .unwrap();
    let defs =
        parse_document("namespace defs\nstructure S { first: String, second: String }").unwrap();
    let model = assemble(&[("caller", &caller), ("defs", &defs)]).unwrap();
    assert_eq!(
        model.traits.keys().map(String::as_str).collect::<Vec<_>>(),
        ["defs#S$second", "example.traits#Local$second"]
    );
    assert!(model.traits["defs#S$second"].contains_key("smithy.api#required"));
    assert_eq!(
        model.traits["example.traits#Local$second"]["smithy.api#documentation"],
        Value::String("local".into())
    );
}

#[test]
fn resolves_imported_root_and_member_in_trait_arguments() {
    let caller = parse_document(&format!(
        "{HEADER}use defs#Data\n@trait document note\n@note([Data, Data$field]) string S"
    ))
    .unwrap();
    let defs = parse_document("namespace defs\nstructure Data { field: String }").unwrap();
    let model = assemble(&[("caller", &caller), ("defs", &defs)]).unwrap();
    assert_eq!(
        model.traits["example.traits#S"]["example.traits#note"],
        Value::Array(vec![
            Value::String("defs#Data".into()),
            Value::String("defs#Data$field".into()),
        ])
    );
}

#[test_case("/// café"; "documentation comment")]
#[test_case("@documentation(\"first\")"; "explicit documentation")]
fn conflicting_documentation_reports_both_sources(annotation: &str) {
    let first = format!("{HEADER}{annotation}\nstring S");
    let second = format!("{HEADER}apply S @documentation(\"other\")");
    let a = parse_document(&first).unwrap();
    let b = parse_document(&second).unwrap();
    let files = [("a", &a), ("b", &b)];
    let report = assemble_with_diagnostics(&files);
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected conflict")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::TraitConflict {
            target: "example.traits#S".into(),
            trait_id: "smithy.api#documentation".into()
        }
    );
    let original = error.related.as_ref().unwrap();
    assert_eq!(original.source, "a");
    assert_eq!(&first[original.span.clone()], annotation);
    assert_eq!(error.primary.source, "b");
    assert_eq!(
        &second[error.primary.span.clone()],
        "@documentation(\"other\")"
    );
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.source, error.primary.source);
    assert_eq!(strict.span, error.primary.span);
    assert_eq!(
        strict.message,
        format!(
            "conflicting trait smithy.api#documentation on example.traits#S; first defined in a at bytes {}..{}",
            original.span.start, original.span.end
        )
    );
}

#[test_case("example.traits#marker", "[1.0]", "[1e0]", &Value::Array(vec![Value::Number("1.0".into())]); "equal document arrays coalesce")]
#[test_case("smithy.api#tags", "[\"a\"]", "[\"b\", \"a\"]", &Value::Array(vec![Value::String("a".into()), Value::String("b".into()), Value::String("a".into())]); "list arrays concatenate in input order")]
fn merges_repeated_trait_values(id: &str, first: &str, second: &str, expected: &Value) {
    let declaration = parse_document(&format!(
        "{HEADER}@trait document marker\n@{id}({first}) string S"
    ))
    .unwrap();
    let application = parse_document(&format!("{HEADER}apply S @{id}({second})")).unwrap();
    let model = assemble(&[("declaration", &declaration), ("application", &application)]).unwrap();
    assert_eq!(&model.traits["example.traits#S"][id], expected);
}

#[test_case("string T", "T", None; "ordinary target")]
#[test_case("operation Read { input := {} }", "ReadInput", Some("smithy.api#input"); "inline input")]
fn coalesces_large_repeated_applications(declaration: &str, target: &str, marker: Option<&str>) {
    let declaration = parse_document(&format!("{HEADER}{declaration}")).unwrap();
    let text = "x".repeat(4 * 1024 * 1024);
    let application = parse_document(&format!(
        r#"{HEADER}apply {target} @documentation("{text}")"#
    ))
    .unwrap();
    // Reuse one parsed document so the test stresses assembly rather than parsing.
    let sources: Vec<_> = (0..64).map(|index| format!("apply-{index}")).collect();
    let mut files: Vec<_> = sources
        .iter()
        .map(|source| (source.as_str(), &application))
        .collect();
    files.push(("declaration", &declaration));
    let model = assemble(&files).unwrap();
    let traits = &model.traits[&format!("example.traits#{target}")];
    assert_eq!(traits["smithy.api#documentation"], Value::String(text));
    assert_eq!(traits.len(), 1 + usize::from(marker.is_some()));
    if let Some(marker) = marker {
        assert_eq!(traits[marker], Value::Object(BTreeMap::new()));
    }
}

#[test]
fn unequal_document_arrays_conflict_across_files() {
    let first = format!("{HEADER}@trait document marker\n@marker([1]) string S");
    let second = format!("{HEADER}apply S @marker([2])");
    let declaration = parse_document(&first).unwrap();
    let application = parse_document(&second).unwrap();
    let report = assemble_with_diagnostics(&[("first", &declaration), ("second", &application)]);
    assert!(report.model.is_none());
    let [conflict] = report.diagnostics.as_slice() else {
        panic!("expected one trait conflict");
    };
    assert_eq!(
        conflict.kind,
        DiagnosticKind::TraitConflict {
            target: "example.traits#S".into(),
            trait_id: "example.traits#marker".into(),
        }
    );
    assert_eq!(conflict.primary.source, "second");
    assert_eq!(&second[conflict.primary.span.clone()], "@marker([2])");
    let original = conflict.related.as_ref().unwrap();
    assert_eq!(original.source, "first");
    assert_eq!(&first[original.span.clone()], "@marker([1])");
}

#[test_case("smithy.api#tags", r#"["inline"]"#, r#"["external"]"#, r#"["external","inline"]"#; "list concatenates in document order")]
#[test_case("example.traits#note", "[1.0]", "[1e0]", "[1e0]"; "equal document arrays retain first spelling")]
#[test_case("smithy.api#documentation", r#""text""#, r#""text""#, r#""text""#; "equal scalar values coalesce")]
fn merges_external_json_member_traits(id: &str, inline: &str, external: &str, effective: &str) {
    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{
            "example.traits#S$m":{{"type":"apply","traits":{{"{id}":{external}}}}},
            "example.traits#S":{{"type":"structure","members":{{
                "m":{{"target":"smithy.api#String","traits":{{"{id}":{inline}}}}}
            }}}},
            "example.traits#note":{{"type":"document","traits":{{"smithy.api#trait":{{}}}}}}
        }}}}"#
    );
    let model = from_json_ast(&json).unwrap();
    let source = format!(
        "{HEADER}@trait document note\napply S$m @{id}({external})\nstructure S {{ @{id}({inline}) m: String }}"
    );
    let doc = parse_document(&source).unwrap();
    assert_eq!(assemble(&[("input", &doc)]).unwrap(), model);
    let output = to_json_ast(&model).unwrap();
    assert!(output.contains(&format!(r#""{id}":{effective}"#)));
    assert!(!output.contains("example.traits#S$m"));
    assert_eq!(from_json_ast(&output).unwrap(), model);
    let files = to_idl(&model).unwrap();
    let doc = parse_document(&files["example.traits.smithy"]).unwrap();
    assert_eq!(assemble(&[("output", &doc)]).unwrap(), model);
}

#[test_case("ns#S$m", r#""traits":{"ns#note":[2]}"#, "conflicting trait ns#note"; "unequal document arrays conflict")]
#[test_case("ns#S$m", r#""traits":{"smithy.api#required":{},"smithy.api#\u0072equired":{}}"#, "duplicate key"; "duplicate external trait")]
#[test_case("ns#S$m", r#""members":{}"#, "unknown field \"members\""; "apply only accepts traits")]
#[test_case("ns#S$missing", r#""traits":{}"#, "unknown trait target ns#S$missing"; "empty apply to missing member")]
#[test_case("S$m", r#""traits":{"smithy.api#required":{}}"#, "unknown trait target S$m"; "relative target")]
#[test_case("ns#S$m", r#""traits":{"ns#S":{}}"#, "invalid trait ID ns#S"; "non trait application")]
fn rejects_invalid_external_json_traits(target: &str, field: &str, expected: &str) {
    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{
            "ns#S":{{"type":"structure","members":{{
                "m":{{"target":"smithy.api#String","traits":{{"ns#note":[1]}}}}
            }}}},
            "ns#note":{{"type":"document","traits":{{"smithy.api#trait":{{}}}}}},
            "{target}":{{"type":"apply",{field}}}
        }}}}"#
    );
    let error = from_json_ast(&json).unwrap_err();
    assert!(error.contains(expected), "{error}");
}

#[test]
fn ignores_empty_external_json_trait_set_for_existing_member() {
    let json = r#"{"smithy":"2.0","shapes":{
        "ns#S":{"type":"structure","members":{"m":{"target":"smithy.api#String"}}},
        "ns#S$m":{"type":"apply","traits":{}}
    }}"#;
    let model = from_json_ast(json).unwrap();
    assert!(model.traits.is_empty());
    assert!(!to_json_ast(&model).unwrap().contains("ns#S$m"));
}

#[test_case("example.traits", "Data", "string Data", "example.traits#Data"; "duplicate well formed data")]
#[test_case("smithy.api", "String", "", "smithy.api#String"; "reserved prelude data")]
fn ignores_trait_marker_on_rejected_declarations(
    namespace: &str,
    name: &str,
    declaration: &str,
    id: &str,
) {
    let valid =
        parse_document(&format!("{HEADER}{declaration}\nstructure S {{ m: {id} }}")).unwrap();
    let duplicate = format!("$version: \"2.0\"\nnamespace {namespace}\n@trait string {name}");
    let rejected = parse_document(&duplicate).unwrap();
    let files = [("valid", &valid), ("rejected", &rejected)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    assert_eq!(
        report
            .diagnostics
            .iter()
            .map(|d| &d.kind)
            .collect::<Vec<_>>(),
        [&DiagnosticKind::DuplicateShape(id.into())]
    );
    let diagnostic = &report.diagnostics[0];
    let error = assemble(&files).unwrap_err();
    assert_eq!(error.source, diagnostic.primary.source);
    assert_eq!(&duplicate[error.span], name);
    assert_eq!(
        diagnostic
            .related
            .as_ref()
            .map(|range| range.source.as_str()),
        (!declaration.is_empty()).then_some("valid")
    );
}

#[test]
fn rejected_members_do_not_contribute_traits_but_explicit_apply_does() {
    let valid = parse_document(&format!(
        "{HEADER}structure S {{ @documentation(\"accepted\") m: String }}"
    ))
    .unwrap();
    let source = format!(
        "{HEADER}apply S$m @documentation(\"external\")\n\
         structure S {{ @documentation(\"rejected\") m: String }}"
    );
    let rejected = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("valid", &valid), ("rejected", &rejected)]);
    let [duplicate, conflict] = report.diagnostics.as_slice() else {
        panic!(
            "expected a duplicate and explicit conflict: {:?}",
            report.diagnostics
        );
    };
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateShape("example.traits#S".into())
    );
    assert_eq!(
        conflict.kind,
        DiagnosticKind::TraitConflict {
            target: "example.traits#S$m".into(),
            trait_id: "smithy.api#documentation".into(),
        }
    );
    assert_eq!(conflict.primary.source, "rejected");
    assert_eq!(
        &source[conflict.primary.span.clone()],
        "@documentation(\"external\")"
    );
    assert_eq!(conflict.related.as_ref().unwrap().source, "valid");
}

#[test_case("structure S { accepted: String }"; "accepted structure lacks member")]
#[test_case("string S"; "accepted simple shape has no members")]
fn external_apply_cannot_find_a_member_of_a_rejected_declaration(accepted: &str) {
    let source = format!("{HEADER}use defs#S\napply S$onlyRejected @required");
    let caller = parse_document(&source).unwrap();
    let defs = parse_document(&format!(
        "namespace defs\n{accepted}\nstructure Other {{ onlyRejected: String }}"
    ))
    .unwrap();
    let rejected = parse_document("namespace defs\nstructure S { onlyRejected: String }").unwrap();
    let report = assemble_with_diagnostics(&[
        ("caller", &caller),
        ("defs", &defs),
        ("rejected", &rejected),
    ]);
    assert!(report.model.is_none());
    let [duplicate, unknown] = report.diagnostics.as_slice() else {
        panic!("expected a duplicate shape and unknown apply target");
    };
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateShape("defs#S".into())
    );
    assert_eq!(duplicate.primary.source, "rejected");
    assert_eq!(duplicate.related.as_ref().unwrap().source, "defs");
    assert_eq!(
        unknown.kind,
        DiagnosticKind::UnknownApplyTarget("defs#S$onlyRejected".into())
    );
    assert_eq!(unknown.primary.source, "caller");
    assert_eq!(&source[unknown.primary.span.clone()], "S$onlyRejected");
    let import = unknown.related.as_ref().unwrap();
    assert_eq!(import.source, "caller");
    assert_eq!(&source[import.span.clone()], "defs#S");
}

#[test_case("string Data", "Data", "example.traits#Data", ("caller", "Data"); "local non trait points to declaration")]
#[test_case("", "defs#Data", "defs#Data", ("defs", "Data"); "absolute non trait points to cross-file declaration")]
#[test_case("use defs#Data", "Data", "defs#Data", ("caller", "defs#Data"); "imported non trait points to import")]
#[test_case("structure S { field: String }", "S$field", "example.traits#S$field", ("caller", "field"); "local member points to member name")]
#[test_case("", "defs#S$m", "defs#S$m", ("defs", "m"); "absolute member points to cross-file member name")]
#[test_case("use defs#S", "S$m", "defs#S$m", ("caller", "defs#S"); "imported member points to import")]
fn incompatible_non_traits_report_each_use_without_conflicts(
    prefix: &str,
    reference: &str,
    id: &str,
    (related_source, related_text): (&str, &str),
) {
    let source = format!("{HEADER}{prefix}\n@{reference}(1) @{reference}(2) string T");
    let defs_source = "$version: \"2.0\"\nnamespace defs\nstring Data\nstructure S { m: String }";
    let caller = parse_document(&source).unwrap();
    let defs = parse_document(defs_source).unwrap();
    let files = [("caller", &caller), ("defs", &defs)];
    let related_start = if related_source == "caller" {
        source.find(related_text)
    } else {
        defs_source.rfind(related_text)
    }
    .unwrap();
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let actual: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| {
            assert_eq!(d.kind, DiagnosticKind::NotATrait(id.into()));
            assert_eq!(d.primary.source, "caller");
            let related = d.related.as_ref().expect("non-trait provenance");
            assert_eq!(related.source, related_source);
            assert_eq!(
                related.span,
                related_start..related_start + related_text.len()
            );
            d.primary.span.clone()
        })
        .collect();
    let expected: Vec<_> = source
        .match_indices(&format!("@{reference}"))
        .map(|(start, text)| start + 1..start + text.len())
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(assemble(&files).unwrap_err().span, expected[0]);
}

#[test_case("use smithy.api#trait\napply Data @trait"; "imported marker")]
#[test_case("string trait\napply Data @smithy.api#trait"; "absolute marker bypasses local shadow")]
fn later_marker_resolves_in_its_own_file(body: &str) {
    let caller = parse_document(&format!("{HEADER}@Data(\"ok\") string S\nstring Data")).unwrap();
    let marker =
        parse_document(&format!("namespace other\nuse example.traits#Data\n{body}")).unwrap();
    let model = assemble(&[("caller", &caller), ("marker", &marker)]).unwrap();
    assert!(model.is_trait("example.traits#Data"));
}

#[test_case("apply Data @trait(selector: Missing)", &DiagnosticKind::UnknownTraitValueTarget("other#Missing".into()); "unresolved marker argument")]
#[test_case("string trait\napply Data @trait", &DiagnosticKind::NotATrait("other#trait".into()); "shadowed marker")]
fn ineffective_later_marker_preserves_file_diagnostic_order(body: &str, last: &DiagnosticKind) {
    let caller = parse_document(&format!(
        "{HEADER}use missing#X\n@Data string S\nstring Data"
    ))
    .unwrap();
    let marker =
        parse_document(&format!("namespace other\nuse example.traits#Data\n{body}")).unwrap();
    let files = [("caller", &caller), ("marker", &marker)];
    let report = assemble_with_diagnostics(&files);
    let [import, usage, marker_error] = report.diagnostics.as_slice() else {
        panic!("unexpected diagnostics: {:?}", report.diagnostics);
    };
    assert_eq!(
        import.kind,
        DiagnosticKind::UnknownImport("missing#X".into())
    );
    assert_eq!(
        usage.kind,
        DiagnosticKind::NotATrait("example.traits#Data".into())
    );
    assert_eq!(&marker_error.kind, last);
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.source, "caller");
    assert_eq!(strict.span, import.primary.span);
}

#[test_case("1.0", false; "later marker enables equal applications")]
#[test_case("2", true; "later marker enables real conflicts")]
fn later_external_trait_marker_enables_merge(value: &str, conflicts: bool) {
    let first = format!("{HEADER}apply S @Data(1e0)\nstring S\nbigDecimal Data");
    let last = format!("{HEADER}apply S @Data({value})\napply Data @trait");
    let caller = parse_document(&first).unwrap();
    let marker = parse_document(&last).unwrap();
    let report = assemble_with_diagnostics(&[("caller", &caller), ("marker", &marker)]);
    if conflicts {
        assert!(report.model.is_none());
        let [d] = report.diagnostics.as_slice() else {
            panic!("expected one conflict: {:?}", report.diagnostics)
        };
        assert_eq!(
            d.kind,
            DiagnosticKind::TraitConflict {
                target: "example.traits#S".into(),
                trait_id: "example.traits#Data".into(),
            }
        );
        assert_eq!(d.primary.source, "marker");
        assert_eq!(&last[d.primary.span.clone()], format!("@Data({value})"));
        let original = d.related.as_ref().unwrap();
        assert_eq!(original.source, "caller");
        assert_eq!(&first[original.span.clone()], "@Data(1e0)");
    } else {
        assert_eq!(report.diagnostics, []);
        assert_eq!(
            report.model.unwrap().traits["example.traits#S"]["example.traits#Data"],
            Value::Number("1e0".into())
        );
    }
}

#[test_case("", "TraitDiffRule", "smithy.api#TraitDiffRule"; "relative")]
#[test_case("", "smithy.api#TraitDiffRule$change", "smithy.api#TraitDiffRule$change"; "absolute member")]
#[test_case("use smithy.api#TraitDiffRule\n", "TraitDiffRule", "smithy.api#TraitDiffRule"; "imported root")]
#[test_case("use smithy.api#TraitDiffRule\n", "TraitDiffRule$change", "smithy.api#TraitDiffRule$change"; "imported member")]
fn resolves_private_prelude_trait_arguments_in_defining_namespace(
    import: &str,
    reference: &str,
    expected: &str,
) {
    let source =
        format!("namespace smithy.api\n{import}@trait document note\n@note({reference}) string S");
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("test", &doc)]).unwrap();
    assert_eq!(
        model.traits["smithy.api#S"]["smithy.api#note"],
        Value::String(expected.into())
    );
}

#[test_case("apply TraitDiffRule @documentation(\"extra\")", "TraitDiffRule", &DiagnosticKind::ImmutablePrelude("smithy.api#TraitDiffRule".into()); "apply to shape")]
#[test_case("apply TraitDiffRule$change @documentation(\"extra\")", "TraitDiffRule$change", &DiagnosticKind::ImmutablePrelude("smithy.api#TraitDiffRule$change".into()); "apply to member")]
#[test_case("@TraitDiffRule string S", "TraitDiffRule", &DiagnosticKind::NotATrait("smithy.api#TraitDiffRule".into()); "use as trait")]
#[test_case("apply TraitDiffRule$missing @documentation(\"extra\")", "TraitDiffRule$missing", &DiagnosticKind::UnknownApplyTarget("smithy.api#TraitDiffRule$missing".into()); "apply to missing member")]
fn diagnoses_imported_private_prelude_applications(
    body: &str,
    reference: &str,
    expected: &DiagnosticKind,
) {
    let import = "smithy.api#TraitDiffRule";
    let source = format!("namespace smithy.api\nuse {import}\n{body}");
    let doc = parse_document(&source).unwrap();
    let files = [("test", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected a single application diagnostic");
    };
    assert_eq!(&error.kind, expected);
    assert_eq!(error.primary.source, "test");
    assert_eq!(&source[error.primary.span.clone()], reference);
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "test");
    assert_eq!(&source[related.span.clone()], import);
    let first = assemble(&files).unwrap_err();
    assert_eq!(first, error.clone().into());
}

#[test_case(
    "defs#Data", "@Data", "Data", &[DiagnosticKind::NotATrait("defs#Data".into())];
    "imported user data is not a trait"
)]
#[test_case(
    "defs#Missing", "@note(Missing)", "Missing", &[
        DiagnosticKind::UnknownImport("defs#Missing".into()),
        DiagnosticKind::UnknownTraitValueTarget("defs#Missing".into()),
    ];
    "unresolved imported argument"
)]
#[test_case(
    "defs#Missing", "@note(Missing$field)", "Missing$field", &[
        DiagnosticKind::UnknownImport("defs#Missing".into()),
        DiagnosticKind::UnknownTraitValueTarget("defs#Missing$field".into()),
    ];
    "qualified argument with unresolved import"
)]
#[test_case(
    "defs#Data", "@note(Data$field)", "Data$field", &[
        DiagnosticKind::UnknownTraitValueTarget("defs#Data$field".into()),
    ];
    "missing member of resolved import"
)]
#[test_case(
    "smithy.api#TraitDiffRule", "@note(TraitDiffRule)", "TraitDiffRule", &[
        DiagnosticKind::UnknownImport("smithy.api#TraitDiffRule".into()),
        DiagnosticKind::UnknownTraitValueTarget("smithy.api#TraitDiffRule".into()),
    ];
    "private prelude argument outside defining namespace"
)]
fn preserves_trait_reference_import_spans(
    import: &str,
    annotation: &str,
    reference: &str,
    expected: &[DiagnosticKind],
) {
    let source = format!("{HEADER}use {import}\n@trait document note\n{annotation} string S");
    let caller = parse_document(&source).unwrap();
    let defs = parse_document("namespace defs\nstring Data").unwrap();
    let report = assemble_with_diagnostics(&[("caller", &caller), ("defs", &defs)]);
    assert!(report.model.is_none());
    assert!(report.diagnostics.iter().map(|d| &d.kind).eq(expected));
    let error = report.diagnostics.last().unwrap();
    assert_eq!(error.primary.source, "caller");
    assert_eq!(&source[error.primary.span.clone()], reference);
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "caller");
    assert_eq!(&source[related.span.clone()], import);
    if let [missing_import, _] = report.diagnostics.as_slice() {
        assert_eq!(&missing_import.primary, related);
    }
}

#[test_case("@t string S\n/// trailing", &[
    (DiagnosticKind::UnknownTrait("example.traits#t".into()), "t"),
    (DiagnosticKind::DanglingDocumentation, "/// trailing"),
]; "annotation before trailing warning")]
#[test_case("structure S {\n a: Missing\n /// orphan\n\n @t b: String\n}\napply S @t", &[
    (DiagnosticKind::UnknownTarget("example.traits#Missing".into()), "Missing"),
    (DiagnosticKind::DanglingDocumentation, "/// orphan"),
    (DiagnosticKind::UnknownTrait("example.traits#t".into()), "t"),
    (DiagnosticKind::UnknownTrait("example.traits#t".into()), "t"),
]; "target before later member and apply")]
#[test_case("structure S { x: Missing }\n/// trailing", &[
    (DiagnosticKind::UnknownTarget("example.traits#Missing".into()), "Missing"),
    (DiagnosticKind::DanglingDocumentation, "/// trailing"),
]; "target before trailing documentation")]
#[test_case("string Data\n@Data @Missing string S", &[
    (DiagnosticKind::NotATrait("example.traits#Data".into()), "Data"),
    (DiagnosticKind::UnknownTrait("example.traits#Missing".into()), "Missing"),
]; "deferred user trait before unknown trait")]
#[test_case("structure S {\n @t\n /// late\n a: Missing\n}", &[
    (DiagnosticKind::UnknownTrait("example.traits#t".into()), "t"),
    (DiagnosticKind::DanglingDocumentation, "/// late"),
    (DiagnosticKind::UnknownTarget("example.traits#Missing".into()), "Missing"),
]; "member prefix warning before target")]
#[test_case("/// orphan\n\nuse other#Missing\n@t string S\nstring S", &[
    (DiagnosticKind::DuplicateShape("example.traits#S".into()), "S"),
    (DiagnosticKind::UnknownImport("other#Missing".into()), "other#Missing"),
    (DiagnosticKind::DanglingDocumentation, "/// orphan"),
    (DiagnosticKind::UnknownTrait("example.traits#t".into()), "t"),
]; "declaration and import precedence")]
fn reports_trait_diagnostics_in_syntax_order(body: &str, expected: &[(DiagnosticKind, &str)]) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let files = [("test", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let actual: Vec<_> = report
        .diagnostics
        .iter()
        .map(|diagnostic| {
            (
                diagnostic.kind.clone(),
                &source[diagnostic.primary.span.clone()],
            )
        })
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(
        assemble(&files).unwrap_err().span,
        report.diagnostics[0].primary.span
    );
}

#[test]
fn reports_first_file_target_before_second_file_import() {
    let first = format!("{HEADER}structure S {{ x: Missing }}");
    let a = parse_document(&first).unwrap();
    let b = parse_document("namespace other\nuse other#Missing").unwrap();
    let files = [("a", &a), ("b", &b)];
    let report = assemble_with_diagnostics(&files);
    let [target, import] = report.diagnostics.as_slice() else {
        panic!("expected target then import");
    };
    assert_eq!(target.primary.source, "a");
    assert_eq!(
        target.kind,
        DiagnosticKind::UnknownTarget("example.traits#Missing".into())
    );
    assert_eq!(import.primary.source, "b");
    assert_eq!(
        import.kind,
        DiagnosticKind::UnknownImport("other#Missing".into())
    );
    assert_eq!(assemble(&files).unwrap_err().span, target.primary.span);
}

#[test]
fn stops_at_first_target_before_lowering_later_tag_arrays() {
    let first = format!("{HEADER}structure S {{ m: Missing }}");
    let target = parse_document(&first).unwrap();
    let tags = "\"tag\",".repeat(16_384);
    let application = parse_document(&format!("{HEADER}apply S @tags([{tags}])")).unwrap();
    let names: Vec<_> = (0..64).map(|index| format!("tags-{index}")).collect();
    let files: Vec<_> = std::iter::once(("first", &target))
        .chain(names.iter().map(|name| (name.as_str(), &application)))
        .collect();
    let error = assemble(&files).unwrap_err();
    assert_eq!(error.source, "first");
    assert_eq!(&first[error.span], "Missing");
}

#[test_case("mixin", ""; "unused mixin without operations")]
#[test_case("mixin", "operation Read { input: Request }\nstructure Request {}"; "unused mixin with an operation")]
#[test_case("input", ""; "unused input")]
#[test_case("output", ""; "unused output")]
#[test_case("trait", ""; "unused trait definition")]
#[test_case("private", ""; "unused private")]
#[test_case("error", ""; "unused error")]
fn stops_at_first_target_before_lowering_relationship_arrays(marker: &str, operation: &str) {
    let local_traits = "\"smithy.api#documentation\",".repeat(16_384);
    let application = format!("@{marker}(localTraits: [{local_traits}])");
    check_unused_relationships(operation, &application);
}

#[test_case("trait"; "unused trait annotations")]
#[test_case("input"; "unused input annotations")]
fn stops_before_resolving_unused_annotation_blocks(marker: &str) {
    let annotations = format!("@{marker}\n").repeat(16_384);
    check_unused_relationships("", &format!("{{\n{annotations}}}"));
}

fn check_unused_relationships(operation: &str, annotations: &str) {
    let first = format!("{HEADER}structure S {{ m: Missing }}");
    let target = parse_document(&first).unwrap();
    let application = parse_document(&format!("{HEADER}apply T {annotations}")).unwrap();
    let declaration = parse_document(&format!("{HEADER}structure T {{}}\n{operation}")).unwrap();
    // Reuse the parsed application to stress lowering independently of parsing.
    let mut files = vec![("first", &target), ("declaration", &declaration)];
    files.extend(std::iter::repeat_n(("apply", &application), 64));
    let error = assemble(&files).unwrap_err();
    assert_eq!(error.source, "first");
    assert_eq!(&first[error.span], "Missing");
}

#[test_case("input", false; "unresolvable input is absent")]
#[test_case("output", true; "later resolvable output is visible")]
#[test_case("trait", true; "later resolvable trait is visible")]
fn relationship_presence_requires_resolvable_trait_values(marker: &str, has_later_marker: bool) {
    let first = format!("{HEADER}structure S {{ m: T }}\nstructure T {{}}");
    let middle = format!("{HEADER}apply T @{marker}(extra: [Missing])");
    let last = if has_later_marker {
        format!("{HEADER}apply T @{marker}")
    } else {
        HEADER.into()
    };
    let first = parse_document(&first).unwrap();
    let middle = parse_document(&middle).unwrap();
    let last = parse_document(&last).unwrap();
    let files = [("first", &first), ("middle", &middle), ("last", &last)];
    let report = assemble_with_diagnostics(&files);
    let kinds: Vec<_> = report.diagnostics.iter().map(|d| d.kind.clone()).collect();
    let unresolved = DiagnosticKind::UnknownTraitValueTarget("example.traits#Missing".into());
    let mut expected = match marker {
        "output" => vec![
            DiagnosticKind::InvalidMemberTarget("example.traits#T".into()),
            unresolved,
        ],
        "trait" => vec![
            DiagnosticKind::TraitTarget("example.traits#T".into()),
            unresolved,
        ],
        _ => vec![unresolved],
    };
    let trait_id = format!("smithy.api#{marker}");
    if has_later_marker {
        expected.push(DiagnosticKind::TraitConflict {
            target: "example.traits#T".into(),
            trait_id: trait_id.clone(),
        });
    }
    expected.push(DiagnosticKind::UnknownTraitField(
        "example.traits#T".into(),
        trait_id,
        "$.extra".into(),
    ));
    assert_eq!(kinds, expected);
    assert_eq!(
        assemble(&files).unwrap_err(),
        report.diagnostics[0].clone().into()
    );
}

#[test_case("@mixin(localTraits: [\"smithy.api#documentation\"])", true; "equal values coalesce")]
#[test_case("@mixin", false; "different values retain the first location")]
fn deferred_mixin_preserves_cross_file_application_order(annotation: &str, valid: bool) {
    let source = format!("{HEADER}apply T @mixin(localTraits: [\"smithy.api#documentation\"])");
    let application = parse_document(&source).unwrap();
    let definition_source =
        format!("{HEADER}@documentation(\"local\") {annotation} structure T {{}}");
    let definition = parse_document(&definition_source).unwrap();
    let files = [("apply", &application), ("definition", &definition)];
    if valid {
        let model = assemble(&files).unwrap();
        assert_eq!(
            model.traits["example.traits#T"]["smithy.api#mixin"],
            Value::Object(BTreeMap::from([(
                "localTraits".into(),
                Value::Array(vec![Value::String("smithy.api#documentation".into())]),
            )]))
        );
    } else {
        let report = assemble_with_diagnostics(&files);
        let [finding] = report.diagnostics.as_slice() else {
            panic!("{report:?}");
        };
        assert_eq!(
            finding.kind,
            DiagnosticKind::TraitConflict {
                target: "example.traits#T".into(),
                trait_id: "smithy.api#mixin".into(),
            }
        );
        assert_eq!(finding.primary.source, "definition");
        assert_eq!(&definition_source[finding.primary.span.clone()], annotation);
        let related = finding.related.as_ref().unwrap();
        assert_eq!(related.source, "apply");
        assert_eq!(
            &source[related.span.clone()],
            &source[source.find('@').unwrap()..]
        );
        assert_eq!(assemble(&files).unwrap_err(), finding.clone().into());
    }
}

#[test]
fn rejects_duplicate_decoded_argument() {
    let source = include_str!("../../fixtures/traits/duplicate.smithy");
    let error = parse_document(source).unwrap_err();
    assert_eq!(error.message, "duplicate object key");
    assert_eq!(&source[error.span], r#""m\u0069n""#);
}

#[test_case(r#"@t("\q" // key
:0)"#, r#""\q""#, "expected identifier or quoted key"; "shorthand key")]
#[test_case(r#"@t("\q")"#, r#""\q""#, "invalid string literal"; "positional string")]
#[test_case("@t(a#B:0)", ":", "expected ) after trait value"; "qualified ID is not a key")]
#[test_case("@t(x:1e, /// : café\r\n \"unterminated", "1e", "expected node value"; "invalid exponent before unrelated quote")]
fn preserves_trait_argument_errors(annotation: &str, bad: &str, message: &str) {
    let source = format!("{HEADER}{annotation} string S");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(&source[error.span], bad);
}

#[test_case("@t(1, ", "2", ") string S"; "two positional")]
#[test_case("@t(x: true, ", "1", ") string S"; "mixed arguments")]
#[test_case("@t(x:", ")", " string S"; "missing value")]
#[test_case("@t(42", "", ""; "missing close")]
#[test_case("@t ", "(", ") string S"; "space before parentheses")]
#[test_case("@", " ", "t string S"; "space after at")]
#[test_case("@t ", "apply", " S @t"; "annotated apply")]
#[test_case("apply S", "@", "t"; "missing target separator")]
#[test_case("apply S$", " ", "@t"; "missing member name")]
#[test_case("apply S @a ", "@", "b"; "second singular trait")]
#[test_case("apply S { ", "string", " T }"; "declaration in block")]
#[test_case("structure S { @t ", "}", ""; "missing member")]
#[test_case("@tstring ", "S", ""; "trait ID consumes shape keyword")]
#[test_case("structure S { @ta", ":", " String }"; "trait ID consumes member name")]
#[test_case("apply S @t\n", "use", " a#T"; "late import")]
fn rejects_invalid_traits(before: &str, bad: &str, after: &str) {
    let prefix = format!("{HEADER}{before}");
    let error = parse_document(&format!("{prefix}{bad}{after}")).unwrap_err();
    assert_eq!(error.span, prefix.len()..prefix.len() + bad.len());
}

#[test_case("@t()string S"; "shape after closing paren")]
#[test_case("structure S { @t()a: String }"; "member after closing paren")]
fn accepts_traits_without_whitespace_at_token_boundaries(body: &str) {
    assert!(parse_document(&format!("{HEADER}{body}")).is_ok());
}

#[test]
fn requires_namespace_before_apply() {
    assert_eq!(parse_document("apply S @t").unwrap_err().span, 0..5);
}
