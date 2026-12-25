use std::ops::Range;

use rusty_smithy_ast::{
    OperationIo, OperationProperty, OperationPropertyKind as Property, Shape, ShapeKind,
    SpannedText,
};

use super::{BlockChoices, Kind, ParseError, Parser};

impl Parser<'_> {
    pub(super) fn parse_operation(
        &mut self,
        name: &str,
        (input_suffix, output_suffix): (&str, &str),
        choices: &mut BlockChoices,
    ) -> Result<(ShapeKind, usize), ParseError> {
        let documentation_start = self.documentation.len();
        self.skip_whitespace();
        let _ = self.expect(Kind::LeftBrace, "expected opening brace for operation")?;
        let mut properties = Vec::new();
        let mut seen = 0_u8;
        loop {
            self.skip_whitespace();
            if self.current.kind == Kind::RightBrace {
                let documentation = self.documentation.split_off(documentation_start);
                return Ok((
                    ShapeKind::Operation {
                        properties,
                        documentation,
                    },
                    self.advance().end,
                ));
            }
            let key = self.expect(Kind::Identifier, "expected operation property or }")?;
            let keyword = &self.source[key.clone()];
            let flag = match keyword {
                "input" => 1,
                "output" => 2,
                "errors" => 4,
                _ => {
                    return Err(ParseError {
                        span: key,
                        message: "unknown operation property",
                    });
                }
            };
            if seen & flag != 0 {
                return Err(ParseError {
                    span: key,
                    message: "duplicate operation property",
                });
            }
            seen |= flag;
            self.skip_whitespace();
            let _ = self.expect(Kind::Colon, "expected colon after operation property")?;
            let start = key.start;
            let kind = match keyword {
                "input" => Property::Input(self.parse_io(name, input_suffix, key, choices)?),
                "output" => Property::Output(self.parse_io(name, output_suffix, key, choices)?),
                _ => Property::Errors(self.parse_errors()?),
            };
            if properties.is_empty() {
                properties.reserve_exact(2);
            }
            properties.push(OperationProperty {
                span: start..self.current.span.start,
                kind,
            });
        }
    }

    fn parse_io(
        &mut self,
        operation: &str,
        suffix: &str,
        key: Range<usize>,
        choices: &mut BlockChoices,
    ) -> Result<OperationIo, ParseError> {
        if self.current.kind != Kind::Equals {
            self.skip_whitespace();
            return self
                .parse_target_reference("expected operation target")
                .map(OperationIo::Named);
        }
        let _ = self.advance();
        let value = format!("{operation}{suffix}");
        if !crate::is_valid_identifier(&value) {
            return Err(ParseError {
                span: key,
                message: "invalid generated operation shape name",
            });
        }
        let documentation_start = self.documentation.len();
        self.skip_whitespace();
        let annotations = self.parse_annotations(choices)?;
        let resource = self.parse_resource_binding()?;
        let (mixins, _) = self.parse_mixins(key.end)?;
        let (kind, _) = self.parse_member_shape("structure", documentation_start, choices)?;
        Ok(OperationIo::Inline(Box::new(Shape {
            mixins,
            resource,
            name: SpannedText { value, span: key },
            annotations,
            kind,
        })))
    }

    fn parse_errors(&mut self) -> Result<Vec<SpannedText>, ParseError> {
        self.skip_whitespace();
        let _ = self.expect(Kind::LeftBracket, "expected [ before operation errors")?;
        self.parse_target_list("expected operation target")
            .map(|(errors, _)| errors)
    }
}

#[cfg(test)]
mod tests {
    use rusty_smithy_ast::NodeKind;
    use test_case::test_case;

    use super::{OperationIo, Property, ShapeKind};
    use crate::parser::parser_2_1;

    #[test_case("input", "[String]", "[]"; "list input")]
    #[test_case("output", "{Key: [String]}", "{}"; "map output")]
    fn preserves_inline_collection_and_default(role: &str, target: &str, default: &str) {
        let source = format!("{{ {role} := {{ names: {target} = {default}\n}} }}");
        let (ShapeKind::Operation { properties, .. }, _) = parser_2_1(&source)
            .with_block_choices(|parser, choices| {
                parser.parse_operation("Read", ("Input", "Output"), choices)
            })
            .unwrap()
        else {
            panic!()
        };
        let (Property::Input(OperationIo::Inline(shape))
        | Property::Output(OperationIo::Inline(shape))) = &properties[0].kind
        else {
            panic!()
        };
        let member = &shape.kind.members()[0];
        assert_eq!(&source[member.target.span().unwrap().clone()], target);
        assert_eq!(
            &source[member.default.as_ref().unwrap().span.clone()],
            default
        );
    }

    #[test_case("input"; "inline request")]
    #[test_case("output"; "inline response")]
    fn preserves_index_and_decodes_member_trait(role: &str) {
        let source = format!(
            r#"{{ {role} := {{ @pattern(#re "^\d+$") 1. code: String = #re "123"
        }} }}"#
        );
        let (ShapeKind::Operation { properties, .. }, _) = parser_2_1(&source)
            .with_block_choices(|parser, choices| {
                parser.parse_operation("Read", ("Input", "Output"), choices)
            })
            .unwrap()
        else {
            panic!()
        };
        let (Property::Input(OperationIo::Inline(shape))
        | Property::Output(OperationIo::Inline(shape))) = &properties[0].kind
        else {
            panic!()
        };
        let member = &shape.kind.members()[0];
        let index = member.index.as_ref().unwrap();
        assert_eq!(&source[index.span.clone()], "1");
        assert_eq!(
            member.default.as_ref().unwrap().kind,
            NodeKind::String("123".into())
        );
        assert_eq!(
            member.annotations.traits[0].value.as_ref().unwrap().kind,
            NodeKind::String(r"^\d+$".into())
        );
    }
}
