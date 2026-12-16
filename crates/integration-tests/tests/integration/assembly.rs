//! Compare the public parse and assembly pipeline with the pinned Java model.

use std::fmt::Write;

use rusty_smithy_ast::SimpleType;
use rusty_smithy_interpreter::{MetadataValue, ResolvedShape, assemble};
use rusty_smithy_parser::parse_document;

#[test]
fn matches_java_in_either_file_order() {
    let weather = parse_document(include_str!("../../fixtures/assembly/weather.smithy")).unwrap();
    let types = parse_document(include_str!("../../fixtures/assembly/types.smithy")).unwrap();
    let a = ("weather.smithy", &weather);
    let b = ("types.smithy", &types);
    for files in [[a, b], [b, a]] {
        let model = assemble(&files).unwrap();
        let mut projection = String::new();
        let MetadataValue::Array(references) = &model.metadata["references"] else {
            panic!("expected references array");
        };
        for reference in references {
            let MetadataValue::String(value) = reference else {
                panic!("expected string reference");
            };
            writeln!(projection, "reference {value}").unwrap();
        }
        for (id, shape) in model.shapes {
            match shape {
                ResolvedShape::Simple(kind) => {
                    let keyword = match kind {
                        SimpleType::String => "string",
                        SimpleType::Integer => "integer",
                        _ => panic!("unexpected type for {id}: {kind:?}"),
                    };
                    writeln!(projection, "{keyword} {id}").unwrap();
                }
                ResolvedShape::Structure(members) => {
                    writeln!(projection, "structure {id}").unwrap();
                    for member in members {
                        writeln!(projection, "  {}: {}", member.name, member.target).unwrap();
                    }
                }
            }
        }
        assert_eq!(
            projection,
            include_str!("../../fixtures/assembly/expected.txt")
        );
    }
}
