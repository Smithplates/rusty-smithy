use std::ops::Range;

use rusty_smithy_ast::{Annotations, SpannedText, Statement, StatementKind, Trait};

use super::{Kind, ParseError, Parser, node::BlockChoices};

const DOCUMENTATION_INDENT: [char; 3] = [' ', '\t', ','];

impl Parser<'_> {
    pub(super) fn record_documentation(&mut self, span: &Range<usize>) {
        let prefix = self.source[..span.start].trim_end_matches(DOCUMENTATION_INDENT);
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
            self.source.len() - next_line.trim_start_matches(DOCUMENTATION_INDENT).len()
        });
    }

    pub(super) fn parse_annotations(
        &mut self,
        choices: &mut BlockChoices,
    ) -> Result<Annotations, ParseError> {
        let documentation = if self.adjacent_documentation.take() == Some(self.current.span.start) {
            self.dangling_documentation.pop().map(|span| {
                let value = self.source[span.clone()]
                    .lines()
                    .map(|line| {
                        let text = line
                            .trim_start_matches(DOCUMENTATION_INDENT)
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
            traits: self.parse_traits(choices)?,
        })
    }

    fn parse_traits(&mut self, choices: &mut BlockChoices) -> Result<Vec<Trait>, ParseError> {
        let mut traits = Vec::new();
        while self.current.kind == Kind::At {
            let annotation = self.parse_trait(choices)?;
            self.skip_whitespace();
            if traits.is_empty() && self.current.kind != Kind::At {
                return Ok(vec![annotation]);
            }
            traits.push(annotation);
        }
        Ok(traits)
    }

    fn parse_trait(&mut self, choices: &mut BlockChoices) -> Result<Trait, ParseError> {
        let start = self.expect(Kind::At, "expected @ before trait")?.start;
        let id = self.parse_root_or_member_id("expected trait ID")?;
        let _ = self.advance();
        let value = if self.current.kind == Kind::LeftParen {
            let _ = self.advance();
            self.skip_whitespace();
            let value = if self.current.kind == Kind::RightParen {
                None
            } else {
                Some(self.parse_trait_value(choices)?)
            };
            self.skip_whitespace();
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

    pub(super) fn parse_apply(&mut self) -> Result<Statement, ParseError> {
        let start = self.advance().start;
        let _ = self.expect(Kind::Space, "expected space after apply")?;
        let target = self.parse_root_or_member_id("expected apply target")?;
        let _ = self.advance();
        if !self.current.kind.is_whitespace() {
            return Err(self.error("expected whitespace after apply target"));
        }
        self.skip_whitespace();
        let is_block = self.current.kind == Kind::LeftBrace;
        self.with_block_choices(|parser, choices| {
            let traits = if is_block {
                let _ = parser.advance();
                parser.skip_whitespace();
                let traits = parser.parse_traits(choices)?;
                let _ = parser.expect(Kind::RightBrace, "expected } after apply traits")?;
                traits
            } else {
                vec![parser.parse_trait(choices)?]
            };
            Ok(Statement {
                span: start..parser.current.span.start,
                kind: StatementKind::Apply {
                    target: parser.name(target.clone()),
                    is_block,
                    traits,
                },
            })
        })
    }
}
