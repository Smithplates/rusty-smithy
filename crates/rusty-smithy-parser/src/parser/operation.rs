use std::collections::HashSet;
use std::ops::Range;

use rusty_smithy_ast::{
    Document, OperationIo, OperationProperty, OperationPropertyKind as Property, Shape, ShapeKind,
    SpannedText,
};

use super::{IdContext, Kind, ParseError, Parser};

impl Parser<'_> {
    pub(super) fn parse_operation(
        &mut self,
        name: &str,
        document: &Document,
    ) -> Result<(ShapeKind, usize), ParseError> {
        self.skip_whitespace(|_| {});
        let _ = self.expect(Kind::LeftBrace, "expected opening brace for operation")?;
        let mut properties = Vec::new();
        let mut seen = HashSet::new();
        loop {
            self.skip_whitespace(|_| {});
            if self.current.kind == Kind::RightBrace {
                return Ok((ShapeKind::Operation(properties), self.advance().end));
            }
            let key = self.expect(Kind::Identifier, "expected operation property or }")?;
            let keyword = &self.source[key.clone()];
            if !matches!(keyword, "input" | "output" | "errors") {
                return Err(ParseError {
                    span: key,
                    message: "unknown operation property",
                });
            }
            if !seen.insert(keyword) {
                return Err(ParseError {
                    span: key,
                    message: "duplicate operation property",
                });
            }
            self.skip_whitespace(|_| {});
            let _ = self.expect(Kind::Colon, "expected colon after operation property")?;
            let start = key.start;
            let kind = match keyword {
                "input" => {
                    Property::Input(self.parse_io(name, document.operation_input_suffix(), key)?)
                }
                "output" => Property::Output(self.parse_io(
                    name,
                    document.operation_output_suffix(),
                    key,
                )?),
                _ => Property::Errors(self.parse_errors()?),
            };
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
    ) -> Result<OperationIo, ParseError> {
        if self.current.kind != Kind::Equals {
            self.skip_whitespace(|_| {});
            return self.operation_target().map(OperationIo::Named);
        }
        let _ = self.advance();
        let value = format!("{operation}{suffix}");
        if !crate::is_valid_identifier(&value) {
            return Err(ParseError {
                span: key,
                message: "invalid generated operation shape name",
            });
        }
        self.skip_whitespace(|_| {});
        let annotations = self.parse_annotations(|_| {})?;
        let resource = self.parse_resource_binding()?;
        let (mixins, _) = self.parse_mixins(key.end)?;
        let (kind, _) = self.parse_member_shape("structure")?;
        Ok(OperationIo::Inline(Box::new(Shape {
            mixins,
            resource,
            name: SpannedText { value, span: key },
            annotations,
            kind,
        })))
    }

    fn parse_errors(&mut self) -> Result<Vec<SpannedText>, ParseError> {
        self.skip_whitespace(|_| {});
        let _ = self.expect(Kind::LeftBracket, "expected [ before operation errors")?;
        let mut errors = Vec::new();
        loop {
            self.skip_whitespace(|_| {});
            if self.current.kind == Kind::RightBracket {
                let _ = self.advance();
                return Ok(errors);
            }
            errors.push(self.operation_target()?);
        }
    }

    fn operation_target(&mut self) -> Result<SpannedText, ParseError> {
        let first = self.expect(Kind::Identifier, "expected operation target")?;
        let span = self.parse_shape_id(first, IdContext::Target)?;
        Ok(self.name(span))
    }
}

#[cfg(test)]
mod tests {
    use rusty_smithy_ast::NodeKind;
    use test_case::test_case;

    use super::{OperationIo, Property, ShapeKind};
    use crate::{parse_document, parser::preview};

    #[test_case("input", "[String]", "[]"; "list input")]
    #[test_case("output", "{Key: [String]}", "{}"; "map output")]
    fn preview_preserves_inline_collection_and_default(role: &str, target: &str, default: &str) {
        let source = format!("{{ {role} := {{ names: {target} = {default}\n}} }}");
        let document = parse_document("namespace example").unwrap();
        let (ShapeKind::Operation(properties), _) =
            preview(&source).parse_operation("Read", &document).unwrap()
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
    fn preview_preserves_index_and_decodes_member_trait(role: &str) {
        let source = format!(
            r#"{{ {role} := {{ @pattern(#re "^\d+$") 1. code: String = #re "123"
        }} }}"#
        );
        let document = parse_document("namespace example").unwrap();
        let (ShapeKind::Operation(properties), _) =
            preview(&source).parse_operation("Read", &document).unwrap()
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
