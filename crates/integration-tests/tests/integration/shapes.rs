//! Verify shape syntax and interchange through the public APIs.

use rusty_smithy_ast::{Shape, ShapeKind, SimpleType, Statement, StatementKind, Target};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_json_ast};

fn declared_shape(statement: &Statement) -> &Shape {
    let StatementKind::Shape(shape) = &statement.kind else {
        panic!("expected shape at {:?}", statement.span);
    };
    shape
}

#[test]
fn parses_simple_shape_keywords() {
    let cases = [
        ("blob", SimpleType::Blob),
        ("boolean", SimpleType::Boolean),
        ("document", SimpleType::Document),
        ("string", SimpleType::String),
        ("byte", SimpleType::Byte),
        ("short", SimpleType::Short),
        ("integer", SimpleType::Integer),
        ("long", SimpleType::Long),
        ("float", SimpleType::Float),
        ("double", SimpleType::Double),
        ("bigInteger", SimpleType::BigInteger),
        ("bigDecimal", SimpleType::BigDecimal),
        ("timestamp", SimpleType::Timestamp),
    ];
    for (keyword, expected) in cases {
        let source = format!("namespace example\n{keyword} Example");
        let document = parse_document(&source).unwrap();
        assert_eq!(document.statements.len(), 2, "{keyword}");
        let statement = &document.statements[1];
        let shape = declared_shape(statement);
        assert_eq!(
            &source[statement.span.clone()],
            format!("{keyword} Example")
        );
        assert_eq!(shape.name.value, "Example");
        assert_eq!(&source[shape.name.span.clone()], "Example");
        assert_eq!(shape.kind, ShapeKind::Simple(expected), "{keyword}");
        let model = rusty_smithy_interpreter::assemble(&[("example.smithy", &document)]).unwrap();
        let json = to_json_ast(&model).unwrap();
        assert_eq!(from_json_ast(&json).unwrap(), model, "{keyword}");
    }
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
