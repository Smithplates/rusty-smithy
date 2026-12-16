//! Verify header syntax and locations through the public parser API.

use rusty_smithy_ast::StatementKind;
use rusty_smithy_parser::parse_document;

#[test]
fn owns_header_values_and_preserves_source_locations() {
    let lines = [
        "// café",
        "$version: \"2.0\"",
        "namespace example.weather",
        "use example.types#First",
        "use example.types#Second",
    ];
    for newline in ["\n", "\r\n"] {
        let source = lines.join(newline);
        let document = parse_document(&source).unwrap();
        let mut values = Vec::new();
        for (index, statement) in document.statements.iter().enumerate() {
            assert_eq!(&source[statement.span.clone()], lines[index + 1]);
            let ((StatementKind::Version(value), 0)
            | (StatementKind::Namespace(value), 1)
            | (StatementKind::Use(value), 2 | 3)) = (&statement.kind, index)
            else {
                panic!("unexpected statement at {index}");
            };
            let spelling = &source[value.span.clone()];
            assert_eq!(spelling, lines[index + 1].split_once(' ').unwrap().1);
            values.push(value.value.as_str());
        }
        drop(source);
        assert_eq!(
            values,
            [
                "2.0",
                "example.weather",
                "example.types#First",
                "example.types#Second"
            ]
        );
    }
}
