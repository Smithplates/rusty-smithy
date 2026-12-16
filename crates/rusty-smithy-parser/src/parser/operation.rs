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
        let (kind, _) = self.parse_member_shape("structure")?;
        Ok(OperationIo::Inline(Box::new(Shape {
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
