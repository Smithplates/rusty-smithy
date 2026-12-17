//! Verify shape syntax and interchange through the public APIs.

use std::fmt::Write;

use rusty_smithy_ast::{Shape, ShapeKind, SimpleType, Statement, StatementKind, Target};
use rusty_smithy_interpreter::assemble;
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

fn declared_shape(statement: &Statement) -> &Shape {
    let StatementKind::Shape(shape) = &statement.kind else {
        panic!("expected shape at {:?}", statement.span);
    };
    shape
}

#[test_case("blob", SimpleType::Blob; "blob")]
#[test_case("boolean", SimpleType::Boolean; "boolean")]
#[test_case("document", SimpleType::Document; "document")]
#[test_case("string", SimpleType::String; "string")]
#[test_case("byte", SimpleType::Byte; "byte")]
#[test_case("short", SimpleType::Short; "short")]
#[test_case("integer", SimpleType::Integer; "integer")]
#[test_case("long", SimpleType::Long; "long")]
#[test_case("float", SimpleType::Float; "float")]
#[test_case("double", SimpleType::Double; "double")]
#[test_case("bigInteger", SimpleType::BigInteger; "big integer")]
#[test_case("bigDecimal", SimpleType::BigDecimal; "big decimal")]
#[test_case("timestamp", SimpleType::Timestamp; "timestamp")]
fn parses_simple_shape_keywords(keyword: &str, expected: SimpleType) {
    let source = format!("$version: \"2.0\"\nnamespace example\n{keyword} Example");
    let document = parse_document(&source).unwrap();
    assert_eq!(document.statements.len(), 3, "{keyword}");
    let statement = &document.statements[2];
    let shape = declared_shape(statement);
    assert_eq!(
        &source[statement.span.clone()],
        format!("{keyword} Example")
    );
    assert_eq!(shape.name.value, "Example");
    assert_eq!(&source[shape.name.span.clone()], "Example");
    assert_eq!(shape.kind, ShapeKind::Simple(expected), "{keyword}");
    let model = assemble(&[("example.smithy", &document)]).unwrap();
    let json = to_json_ast(&model).unwrap();
    assert_eq!(from_json_ast(&json).unwrap(), model, "{keyword}");
    let invalid = source.replace(keyword, &keyword.to_uppercase());
    let error = parse_document(&invalid).unwrap_err();
    assert_eq!(
        error.span,
        statement.span.start..statement.span.start + keyword.len()
    );
    assert_eq!(error.message, "expected supported shape type");
}

#[test]
fn wide_structure_preserves_declaration_order_through_both_writers() {
    let mut source = String::from("$version: \"2.0\"\r\nnamespace wide\r\nstructure Row {\r\n");
    for n in (0..4096).rev() {
        write!(source, "    c{n}: String\r\n").unwrap();
    }
    let end = source.len();
    source.push('}');
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("wide", &doc)]).unwrap();
    let members = model.shapes["wide#Row"].members();
    assert_eq!(members.len(), 4096);
    for (n, member) in members.iter().rev().enumerate() {
        assert_eq!(member.name, format!("c{n}"));
    }
    let json = to_json_ast(&model).unwrap();
    assert_eq!(from_json_ast(&json).unwrap(), model);
    let idl = to_idl(&model).unwrap();
    let reloaded = parse_document(&idl["wide.smithy"]).unwrap();
    assert_eq!(assemble(&[("wide", &reloaded)]).unwrap(), model);

    source.insert_str(end, "c4095: Integer\r\n");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, "duplicate member name");
    assert_eq!(error.span, end..end + "c4095".len());
}

#[test]
fn preserves_structure_order_and_byte_spans() {
    let source = "// café\nnamespace example\nstructure Empty {}\n\
                  structure Record {\n  first: Missing\n  second: example.other#Later\n  third: Later\n}\n\
                  string Later";
    let document = parse_document(source).unwrap();
    assert_eq!(document.statements.len(), 4);

    let empty_statement = &document.statements[1];
    assert_eq!(&source[empty_statement.span.clone()], "structure Empty {}");
    assert!(matches!(&declared_shape(empty_statement).kind,
        ShapeKind::Structure { members, .. } if members.is_empty()));

    let statement = &document.statements[2];
    assert_eq!(
        &source[statement.span.clone()],
        "structure Record {\n  first: Missing\n  second: example.other#Later\n  third: Later\n}"
    );
    let shape = declared_shape(statement);
    assert_eq!(shape.name.value, "Record");
    assert_eq!(&source[shape.name.span.clone()], "Record");
    let ShapeKind::Structure { members, .. } = &shape.kind else {
        panic!("expected structure");
    };
    assert_eq!(members.len(), 3);
    for (member, (name, target, absolute)) in members.iter().zip([
        ("first", "Missing", false),
        ("second", "example.other#Later", true),
        ("third", "Later", false),
    ]) {
        assert_eq!(member.name.value, name);
        assert_eq!(&source[member.name.span.clone()], name);
        assert_eq!(&source[member.span.clone()], format!("{name}: {target}"));
        let ((Target::Relative(text), false) | (Target::Absolute(text), true)) =
            (&member.target, absolute)
        else {
            panic!("unexpected target for {name}");
        };
        assert_eq!(text.value, target);
        assert_eq!(&source[text.span.clone()], target);
    }
    assert_eq!(declared_shape(&document.statements[3]).name.value, "Later");
}

#[test]
fn preserves_raw_documentation_among_structure_trivia() {
    let source = "namespace example\r\n\
                  structure Example\r\n\
                  /// before { café\r\n\
                  {\r\n\
                  /// first α\r\n\
                  first : Missing,,, // ordinary comment\r\n\
                  /// second\t \r\n\
                  second: example.types#Unknown,\r\n\
                  /// closing\r\n\
                  }\r\n";
    let document = parse_document(source).unwrap();
    assert_eq!(document.statements.len(), 2);
    let shape = declared_shape(&document.statements[1]);
    let ShapeKind::Structure {
        members,
        documentation,
    } = &shape.kind
    else {
        panic!("expected structure");
    };
    assert_eq!(members.len(), 2);
    let expected = [
        "/// before { café",
        "/// first α",
        "/// second\t ",
        "/// closing",
    ];
    assert_eq!(documentation.len(), expected.len());
    for (comment, raw) in documentation.iter().zip(expected) {
        assert_eq!(comment.value, raw);
        assert_eq!(&source[comment.span.clone()], raw);
    }
}
