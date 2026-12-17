//! Verify metadata nodes through the public parser API.

use rusty_smithy_ast::{NodeKind, StatementKind};
use rusty_smithy_parser::parse_document;
use test_case::test_case;

#[test_case(r#"#re "x""#; "regex")]
#[test_case(r#"#b "x""#; "binary")]
#[test_case(r#"#hex "ff""#; "hex")]
#[test_case(r#"#timestamp "1970-01-01T00:00:00Z""#; "timestamp")]
fn rejects_tagged_values_in_smithy_2_0(literal: &str) {
    let prefix = "$version: \"2.0\"\nmetadata x=";
    let error = parse_document(&format!("{prefix}{literal}")).unwrap_err();
    assert_eq!(error.span, prefix.len()..prefix.len() + 1);
    assert_eq!(error.message, "tagged string literals require Smithy 2.1");
}

#[test_case("2.1"; "explicit minor")]
#[test_case("2"; "latest minor")]
fn tagged_metadata_matches_java(version: &str) {
    let source = include_str!("../../fixtures/tagged/values.smithy").replacen("2.1", version, 1);
    let doc = parse_document(&source).unwrap();
    let ordinary = parse_document(
        r#"metadata quoted=["^\\d+\\\"$","iVBORw0KGgo=","iVBORw0KGgo=",1704067200.123]
metadata blocks=["^\\d+$","w6nwn5iACg==","gcH7",-0.001]"#,
    )
    .unwrap();
    let model = |doc| rusty_smithy_interpreter::assemble(&[("values", doc)]).unwrap();
    assert_eq!(model(&doc), model(&ordinary));
}

#[test_case("2.1", "hex", " \"hello\""; "hex and following string")]
#[test_case("2", "hex", "\t\"hello\""; "bare major hex and following string")]
#[test_case("2.1", "b", "\t\"hello\""; "binary and following string")]
#[test_case("2", "b", " \"hello\""; "bare major binary and following string")]
#[test_case("2.1", "re", " \"\"\"\nhello\"\"\""; "regex and following block")]
fn preserves_qualified_ids_before_separate_strings(version: &str, name: &str, body: &str) {
    let source = format!(
        "$version: \"{version}\"\nmetadata x = [demo#{name}{body}]\nnamespace demo\nstring {name}"
    );
    let doc = parse_document(&source).unwrap();
    let StatementKind::Metadata { value, .. } = &doc.statements[1].kind else {
        panic!("expected metadata");
    };
    let NodeKind::Array(items) = &value.kind else {
        panic!("expected array");
    };
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].kind, NodeKind::ShapeId(format!("demo#{name}")));
    assert_eq!(&source[items[0].span.clone()], format!("demo#{name}"));
    assert_eq!(items[1].kind, NodeKind::String("hello".into()));
    let model = rusty_smithy_interpreter::assemble(&[("ids", &doc)]).unwrap();
    assert!(model.shapes.contains_key(&format!("demo#{name}")));
}

#[test_case(r#"#re "\d""#, r"\d"; "regex escape")]
#[test_case(r#"#hex "61 # \d""#, "YQ=="; "hex comment escape")]
#[test_case("#b\t\"\\x00\"", "AA=="; "binary escape")]
#[test_case("#re \"\"\"\n  \\d\"\"\"", r"\d"; "raw block escape")]
fn spaced_tag_after_identifier_decodes_raw_only_escapes(tagged: &str, expected: &str) {
    let source = format!("$version: \"2.1\"\nmetadata x = [String{tagged}]");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Metadata { value, .. } = &doc.statements[1].kind else {
        panic!("expected metadata");
    };
    let NodeKind::Array(items) = &value.kind else {
        panic!("expected array");
    };
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].kind, NodeKind::ShapeId("String".into()));
    assert_eq!(&source[items[1].span.clone()], tagged);
    assert_eq!(items[1].kind, NodeKind::String(expected.into()));
}

#[test_case("String", &NodeKind::ShapeId("String".into()), ""; "after identifier")]
#[test_case("1e2", &NodeKind::Number("1e2".into()), ""; "after exponent")]
#[test_case("String", &NodeKind::ShapeId("String".into()), NEXT_BLOCK; "retry after identifier")]
#[test_case("1e2", &NodeKind::Number("1e2".into()), NEXT_BLOCK; "retry after exponent")]
fn spaced_tag_splits_apparent_block(prefix: &str, first: &NodeKind, tail: &str) {
    let source = format!("$version:\"2.1\"\nmetadata x=[{prefix}#re \"\"\"\nnext\"{tail}]");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Metadata { value, .. } = &doc.statements[1].kind else {
        panic!("expected metadata");
    };
    let NodeKind::Array(items) = &value.kind else {
        panic!("expected array");
    };
    assert_eq!(items.len(), 3 + usize::from(!tail.is_empty()));
    assert_eq!(&items[0].kind, first);
    assert_eq!(&source[items[1].span.clone()], "#re \"\"");
    assert_eq!(items[1].kind, NodeKind::String(String::new()));
    assert_eq!(items[2].kind, NodeKind::String("\nnext".into()));
    if !tail.is_empty() {
        assert_eq!(items[3].kind, NodeKind::String("x: \"y\n".into()));
    }
}

const NEXT_BLOCK: &str = " \"\"\"\nx: \"y\n\"\"\"";

#[test_case("String"; "identifier")]
#[test_case("1e2"; "exponent namespace")]
fn spaced_tag_prefers_complete_ordinary_block(prefix: &str) {
    let source = format!("metadata x=[{prefix}#re \"\"\"\nnext\" \"\"\" \"last\"]");
    let legacy = parse_document(&format!("$version:\"2.0\"\n{source}")).unwrap();
    let latest = parse_document(&format!("$version:\"2.1\"\n{source}")).unwrap();
    assert_eq!(latest.statements[1], legacy.statements[1]);
}

#[test_case("2.1", "e2#hex", " ", "61"; "spaced valid hex")]
#[test_case("2.1", "e2#hex", " ", "hello"; "spaced ordinary string")]
#[test_case("2", "e", "#re", "x"; "lowercase id before adjacent tag")]
#[test_case("2.1", "E", "#re", "x"; "uppercase id before adjacent tag")]
fn preserves_exponent_like_id_before_string(version: &str, id: &str, separator: &str, body: &str) {
    let source = format!("$version:\"{version}\"\nmetadata x=[1{id}{separator}\"{body}\"]");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Metadata { value, .. } = &doc.statements[1].kind else {
        panic!("expected metadata");
    };
    let NodeKind::Array(items) = &value.kind else {
        panic!("expected array");
    };
    assert_eq!(items.len(), 3);
    assert_eq!(items[0].kind, NodeKind::Number("1".into()));
    assert_eq!(items[1].kind, NodeKind::ShapeId(id.into()));
    assert_eq!(&source[items[1].span.clone()], id);
    assert_eq!(items[2].kind, NodeKind::String(body.into()));
}

#[test_case("1", "example#City"; "namespace begins with e")]
#[test_case("1", "E_ns#City"; "underscore after E")]
#[test_case("1", "e.ns#City"; "dotted namespace")]
#[test_case("1", "E#City"; "single letter namespace")]
#[test_case("1", "e$member"; "single letter root")]
#[test_case("1", "e2#City"; "exponent like namespace")]
#[test_case("-1.5", "E23.ns#City"; "fraction before dotted namespace")]
#[test_case("1", "e2$member"; "exponent like root")]
#[test_case("1", "e2__#City"; "trailing underscores")]
#[test_case("1e2", "_ns#City"; "exponent before underscore")]
#[test_case("1e2", "example#City"; "exponent before namespace")]
#[test_case("-1.2E+3", "E#City$member"; "signed exponent before member")]
fn distinguishes_exponents_from_adjacent_shape_ids(number: &str, id: &str) {
    let source = format!("metadata x=[{number}{id}]");
    let document = parse_document(&source).unwrap_or_else(|error| panic!("{source}: {error}"));
    let StatementKind::Metadata { value, .. } = &document.statements[0].kind else {
        panic!("expected metadata");
    };
    let NodeKind::Array(items) = &value.kind else {
        panic!("expected array");
    };
    let [number_node, id_node] = items.as_slice() else {
        panic!("expected two values in {source}");
    };
    assert_eq!(
        number_node.kind,
        NodeKind::Number(number.into()),
        "{source}"
    );
    assert_eq!(id_node.kind, NodeKind::ShapeId(id.into()), "{source}");
}

#[test]
fn parses_nested_metadata_with_byte_spans_and_literal_keys() {
    let source = concat!(
        "// café\nmetadata \"a.b#c\" = { ",
        "plain: [\"雪\", true, false, null, True, FALSE, Null], \"quoted key\": {} }",
    );
    let document = parse_document(source).unwrap();
    let [statement] = document.statements.as_slice() else {
        panic!("expected one metadata statement");
    };
    assert_eq!(
        &source[statement.span.clone()],
        &source["// café\n".len()..]
    );
    let StatementKind::Metadata { key, value } = &statement.kind else {
        panic!("expected metadata");
    };
    assert_eq!(key.value, "a.b#c");
    assert_eq!(&source[key.span.clone()], "\"a.b#c\"");
    assert_eq!(
        &source[value.span.clone()],
        "{ plain: [\"雪\", true, false, null, True, FALSE, Null], \"quoted key\": {} }"
    );
    let NodeKind::Object(entries) = &value.kind else {
        panic!("expected object");
    };
    let [(first_key, array), (second_key, empty)] = entries.as_slice() else {
        panic!("expected two entries");
    };
    assert_eq!(first_key.value, "plain");
    assert_eq!(&source[first_key.span.clone()], "plain");
    assert_eq!(second_key.value, "quoted key");
    assert_eq!(&source[second_key.span.clone()], "\"quoted key\"");
    assert_eq!(&source[empty.span.clone()], "{}");
    assert_eq!(empty.kind, NodeKind::Object(vec![]));
    assert_eq!(
        &source[array.span.clone()],
        "[\"雪\", true, false, null, True, FALSE, Null]"
    );
    let NodeKind::Array(items) = &array.kind else {
        panic!("expected array");
    };
    let expected = [
        ("\"雪\"", NodeKind::String("雪".into())),
        ("true", NodeKind::Boolean(true)),
        ("false", NodeKind::Boolean(false)),
        ("null", NodeKind::Null),
        ("True", NodeKind::ShapeId("True".into())),
        ("FALSE", NodeKind::ShapeId("FALSE".into())),
        ("Null", NodeKind::ShapeId("Null".into())),
    ];
    assert_eq!(items.len(), expected.len());
    for (item, (spelling, kind)) in items.iter().zip(expected) {
        assert_eq!(&source[item.span.clone()], spelling);
        assert_eq!(item.kind, kind);
    }
    assert_eq!(items[0].span.start, source.find("\"雪\"").unwrap());
}

#[test]
fn preserves_metadata_order_and_unresolved_node_spellings() {
    let source = concat!(
        "$version: \"2.0\"\n",
        "metadata first = [Foo, Foo$member, example.ns#Foo$member, \"Foo\"]\n",
        "metadata second = -123456789012345678901234567890.123456789e+999\n",
        "namespace example.ns\n",
        "string Name\n",
    );
    let document = parse_document(source).unwrap();
    let [version, first, second, namespace, shape] = document.statements.as_slice() else {
        panic!("expected statements in source order");
    };
    assert!(matches!(version.kind, StatementKind::Version(_)));
    assert!(matches!(namespace.kind, StatementKind::Namespace(_)));
    assert!(matches!(shape.kind, StatementKind::Shape(_)));
    let StatementKind::Metadata { key, value } = &first.kind else {
        panic!("expected first metadata");
    };
    assert_eq!(key.value, "first");
    let NodeKind::Array(items) = &value.kind else {
        panic!("expected array");
    };
    let expected = [
        ("Foo", NodeKind::ShapeId("Foo".into())),
        ("Foo$member", NodeKind::ShapeId("Foo$member".into())),
        (
            "example.ns#Foo$member",
            NodeKind::ShapeId("example.ns#Foo$member".into()),
        ),
        ("\"Foo\"", NodeKind::String("Foo".into())),
    ];
    assert_eq!(items.len(), expected.len());
    for (item, (spelling, kind)) in items.iter().zip(expected) {
        assert_eq!(&source[item.span.clone()], spelling);
        assert_eq!(item.kind, kind);
    }
    let StatementKind::Metadata { key, value } = &second.kind else {
        panic!("expected second metadata");
    };
    assert_eq!(key.value, "second");
    let number = "-123456789012345678901234567890.123456789e+999";
    assert_eq!(&source[value.span.clone()], number);
    assert_eq!(value.kind, NodeKind::Number(number.into()));
}
