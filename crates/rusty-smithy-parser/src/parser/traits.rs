use std::ops::Range;

use rusty_smithy_ast::{Annotations, SpannedText, Statement, StatementKind, Trait};

use super::{IdContext, Kind, ParseError, Parser};

impl Parser<'_> {
    pub(super) fn record_documentation(&mut self, span: &Range<usize>) {
        let prefix = self.source[..span.start].trim_end_matches([' ', '\t']);
        if !prefix.is_empty() && !prefix.ends_with('\n') {
            return;
        }
        if self.adjacent_documentation == Some(span.start)
            && let Some(group) = self.dangling_documentation.last_mut()
        {
            group.end = span.end;
        } else {
            self.dangling_documentation.push(span.clone());
        }
        self.adjacent_documentation = (self.current.kind == Kind::Newline).then(|| {
            let next_line = &self.source[self.current.span.end..];
            self.source.len() - next_line.trim_start_matches([' ', '\t']).len()
        });
    }

    pub(super) fn parse_annotations(
        &mut self,
        save: impl FnMut(SpannedText),
    ) -> Result<Annotations, ParseError> {
        let documentation = if self.adjacent_documentation.take() == Some(self.current.span.start) {
            self.dangling_documentation.pop().map(|span| {
                let value = self.source[span.clone()]
                    .lines()
                    .map(|line| {
                        let text = line
                            .trim_start_matches([' ', '\t'])
                            .strip_prefix("///")
                            .unwrap_or(line);
                        text.strip_prefix(' ').unwrap_or(text)
                    })
                    .collect::<Vec<_>>()
                    .join("\n");
                SpannedText { span, value }
            })
        } else {
            None
        };
        Ok(Annotations {
            documentation,
            traits: self.parse_traits(save)?,
        })
    }

    fn parse_traits(
        &mut self,
        mut save: impl FnMut(SpannedText),
    ) -> Result<Vec<Trait>, ParseError> {
        let mut traits = Vec::new();
        while self.current.kind == Kind::At {
            traits.push(self.parse_trait()?);
            self.skip_whitespace(&mut save);
        }
        Ok(traits)
    }

    fn parse_trait(&mut self) -> Result<Trait, ParseError> {
        let start = self.expect(Kind::At, "expected @ before trait")?.start;
        let first = self.expect(Kind::Identifier, "expected trait ID")?;
        let id = self.parse_shape_id(first, IdContext::RootOrMember)?;
        let value = if self.current.kind == Kind::LeftParen {
            let _ = self.advance();
            self.skip_whitespace(|_| {});
            let value = if self.current.kind == Kind::RightParen {
                None
            } else {
                Some(self.parse_trait_value()?)
            };
            self.skip_whitespace(|_| {});
            let _ = self.expect(Kind::RightParen, "expected ) after trait value")?;
            value
        } else {
            None
        };
        Ok(Trait {
            span: start..self.current.span.start,
            id: self.name(id),
            value,
        })
    }

    pub(super) fn parse_apply(
        &mut self,
        mut save_documentation: impl FnMut(SpannedText),
    ) -> Result<Statement, ParseError> {
        let start = self.advance().start;
        let _ = self.expect(Kind::Space, "expected space after apply")?;
        let first = self.expect(Kind::Identifier, "expected apply target")?;
        let target = self.parse_shape_id(first, IdContext::RootOrMember)?;
        if !self.current.kind.is_whitespace() {
            return Err(self.error("expected whitespace after apply target"));
        }
        self.skip_whitespace(&mut save_documentation);
        let is_block = self.current.kind == Kind::LeftBrace;
        let traits = if is_block {
            let _ = self.advance();
            self.skip_whitespace(&mut save_documentation);
            let traits = self.parse_traits(save_documentation)?;
            let _ = self.expect(Kind::RightBrace, "expected } after apply traits")?;
            traits
        } else {
            vec![self.parse_trait()?]
        };
        Ok(Statement {
            span: start..self.current.span.start,
            kind: StatementKind::Apply {
                target: self.name(target),
                is_block,
                traits,
            },
        })
    }
}
