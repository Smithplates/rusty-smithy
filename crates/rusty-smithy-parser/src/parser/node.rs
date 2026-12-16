use std::collections::HashSet;

use rusty_smithy_ast::{Node, NodeKind, SpannedText, Statement, StatementKind};

use super::{IdContext, Kind, ParseError, Parser};
use crate::lexer::has_tagged_literal_prefix;
use crate::literal::decode_string;

impl Parser<'_> {
    pub(super) fn parse_metadata(&mut self) -> Result<Statement, ParseError> {
        let start = self.advance().start;
        let _ = self.expect(Kind::Space, "expected space after metadata")?;
        let key = self.parse_key()?;
        self.skip_space();
        let _ = self.expect(Kind::Equals, "expected = after metadata key")?;
        self.skip_space();
        let value = self.parse_node(0, false)?;
        Ok(Statement {
            span: start..value.span.end,
            kind: StatementKind::Metadata { key, value },
        })
    }

    fn parse_key(&mut self) -> Result<SpannedText, ParseError> {
        const EXPECTED_KEY: &str = "expected identifier or quoted key";
        match self.current.kind {
            Kind::Identifier => {
                let span = self.advance();
                Ok(self.name(span))
            }
            Kind::Quoted => self.parse_string(EXPECTED_KEY),
            _ => Err(self.error(EXPECTED_KEY)),
        }
    }

    pub(super) fn parse_unique_key(
        &mut self,
        keys: &mut HashSet<String>,
        duplicate_message: &'static str,
    ) -> Result<SpannedText, ParseError> {
        let key = self.parse_key()?;
        if !keys.insert(key.value.clone()) {
            return Err(ParseError {
                span: key.span,
                message: duplicate_message,
            });
        }
        Ok(key)
    }

    pub(super) fn parse_string(
        &mut self,
        message: &'static str,
    ) -> Result<SpannedText, ParseError> {
        if !matches!(self.current.kind, Kind::Quoted | Kind::TextBlock) {
            return Err(self.error(message));
        }
        let value = decode_string(self.text()).ok_or_else(|| self.error(message))?;
        Ok(SpannedText {
            value,
            span: self.advance(),
        })
    }

    pub(super) fn parse_node(
        &mut self,
        depth: usize,
        is_array_element: bool,
    ) -> Result<Node, ParseError> {
        let start = self.current.span.start;
        let kind = match self.current.kind {
            Kind::LeftBrace | Kind::LeftBracket if depth >= rusty_smithy_ast::MAX_NODE_DEPTH => {
                return Err(self.error("node nesting exceeds 64 containers"));
            }
            Kind::LeftBracket => {
                let _ = self.advance();
                let mut values = Vec::new();
                self.skip_whitespace();
                while self.current.kind != Kind::RightBracket {
                    values.push(self.parse_node(depth + 1, true)?);
                    self.skip_whitespace();
                }
                let _ = self.advance();
                NodeKind::Array(values)
            }
            Kind::LeftBrace => {
                let _ = self.advance();
                self.skip_whitespace();
                let object = self.parse_object(depth + 1, Kind::RightBrace, None)?;
                let _ = self.advance();
                object.kind
            }
            Kind::Quoted | Kind::TextBlock => {
                NodeKind::String(self.parse_string("invalid string literal")?.value)
            }
            Kind::Number => {
                let value = self.text().to_owned();
                let _ = self.advance();
                NodeKind::Number(value)
            }
            Kind::Identifier => self.parse_node_identifier(is_array_element)?,
            Kind::Hash if self.supports_2_1_syntax() => self.parse_tagged_literal()?,
            Kind::Hash if self.is_tagged_string_prefix() => {
                return Err(self.error("tagged string literals require Smithy 2.1"));
            }
            _ => return Err(self.error("expected node value")),
        };
        Ok(Node {
            span: start..self.current.span.start,
            kind,
        })
    }

    fn is_tagged_string_prefix(&self) -> bool {
        let tag = self.token_at(self.current.span.end);
        tag.kind == Kind::Identifier
            && self.source[tag.span.end..]
                .trim_start_matches([' ', '\t'])
                .starts_with('"')
    }

    pub(super) fn parse_trait_value(&mut self) -> Result<Node, ParseError> {
        let token_kind = self.current.kind;
        let first_end = self.current.span.end;
        let span = match token_kind {
            Kind::Identifier => {
                let first = self.advance();
                self.parse_shape_id(first, IdContext::RootOrMember)?
            }
            Kind::Quoted => self.advance(),
            _ => return self.parse_node(0, false),
        };

        self.skip_whitespace();
        let is_shorthand = span.end == first_end && self.current.kind == Kind::Colon;
        let text = &self.source[span.clone()];
        let quoted = if token_kind == Kind::Quoted {
            Some(decode_string(text).ok_or_else(|| ParseError {
                span: span.clone(),
                message: if is_shorthand {
                    "expected identifier or quoted key"
                } else {
                    "invalid string literal"
                },
            })?)
        } else {
            None
        };
        if is_shorthand {
            let value = quoted.unwrap_or_else(|| text.to_owned());
            return self.parse_object(1, Kind::RightParen, Some(SpannedText { span, value }));
        }
        let kind = quoted.map_or_else(|| identifier_kind(text), NodeKind::String);
        Ok(Node { span, kind })
    }

    fn parse_object(
        &mut self,
        depth: usize,
        closing: Kind,
        mut first_key: Option<SpannedText>,
    ) -> Result<Node, ParseError> {
        let start = first_key
            .as_ref()
            .map_or(self.current.span.start, |key| key.span.start);
        let mut end = start;
        let mut entries = Vec::new();
        let mut keys = HashSet::new();
        while self.current.kind != closing {
            let key = if let Some(key) = first_key.take() {
                let _ = keys.insert(key.value.clone());
                key
            } else {
                self.parse_unique_key(&mut keys, "duplicate object key")?
            };
            self.skip_whitespace();
            let _ = self.expect(Kind::Colon, "expected : after object key")?;
            self.skip_whitespace();
            if closing == Kind::RightParen {
                self.split_shorthand_exponent();
            }
            let value = self.parse_node(depth, false)?;
            end = value.span.end;
            entries.push((key, value));
            self.skip_whitespace();
            // TraitStructure permits adjacent pairs; NodeObject requires WS.
            if closing == Kind::RightBrace
                && self.current.span.start == end
                && self.current.kind != closing
            {
                return Err(self.error("expected whitespace or } after object value"));
            }
        }
        Ok(Node {
            span: start..end,
            kind: NodeKind::Object(entries),
        })
    }

    fn parse_node_identifier(&mut self, is_array_element: bool) -> Result<NodeKind, ParseError> {
        let first = self.advance();
        // Only arrays allow a second node here; a quote can start the next object key.
        let span = if is_array_element
            && self.current.kind == Kind::Hash
            && self.supports_2_1_syntax()
            && has_tagged_literal_prefix(&self.source[first.end..])
        {
            first
        } else {
            self.parse_shape_id(first, IdContext::RootOrMember)?
        };
        Ok(identifier_kind(&self.source[span]))
    }

    fn split_shorthand_exponent(&mut self) {
        if !matches!(self.current.kind, Kind::Number | Kind::Invalid) {
            return;
        }
        let Some((mantissa, exponent)) = self.text().split_once(['e', 'E']) else {
            return;
        };
        if !exponent.bytes().all(|byte| byte.is_ascii_digit()) || !crate::is_valid_number(mantissa)
        {
            return;
        }
        // A colon after an unsigned exponent suffix makes that suffix the next key.
        let mut next = self.token_at(self.current.span.end);
        while next.kind.is_whitespace() {
            next = self.token_at(next.span.end);
        }
        if next.kind == Kind::Colon {
            self.current.span.end = self.current.span.start + mantissa.len();
            self.current.kind = Kind::Number;
        }
    }
}

fn identifier_kind(text: &str) -> NodeKind {
    match text {
        "true" => NodeKind::Boolean(true),
        "false" => NodeKind::Boolean(false),
        "null" => NodeKind::Null,
        id => NodeKind::ShapeId(id.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use crate::parse_document;

    #[test]
    fn rejects_malformed_metadata_at_the_first_bad_token() {
        for (before, bad, after) in [
            ("metadata", ",", "x=1"),
            ("metadata x", "\n", "=1"),
            ("metadata x=", "\n", "1"),
            ("metadata x=", "+", "1"),
            ("metadata x=", ".", "5"),
            ("metadata x=1", ".", ""),
            ("metadata x=[", "01", "]"),
            ("metadata x=", "1e+", ""),
            ("metadata x=[1e+2", "#", "City]"),
            ("metadata x=[", "1E-", "example#City]"),
            ("metadata x=", r#""\q""#, ""),
            ("metadata x=\"\"", "\"hello\"", ""),
            ("metadata x=", "#", "hex \"01\""),
            ("metadata x=foo.bar", "", ""),
            ("metadata x=a#B$", "", ""),
            ("metadata x=[1", "", ""),
            ("metadata x={a:", "}", ""),
            ("metadata x={a:1 ", r#""\u0061""#, ":2}"),
            ("metadata x={a:[]", "b", ":0}"),
            ("metadata x=1", ",", "\n"),
            ("namespace x\n", "metadata", " k=1"),
            ("metadata a=1\n", "$", "version: \"2\""),
        ] {
            let prefix = format!("// café\n{before}");
            let source = format!("{prefix}{bad}{after}");
            let error = parse_document(&source).unwrap_err();
            assert_eq!(
                error.span,
                prefix.len()..prefix.len() + bad.len(),
                "{source}"
            );
        }
    }

    #[test]
    fn accepts_adjacent_array_values_and_text_blocks() {
        let source =
            "metadata x=[1true-2\"\"\"hello\" // comment\n\"\"\" \t\r\n  hello\r\n  \"\"\"]";
        let document = parse_document(source).unwrap();
        let super::StatementKind::Metadata { value, .. } = &document.statements[0].kind else {
            panic!("expected metadata");
        };
        let super::NodeKind::Array(values) = &value.kind else {
            panic!("expected array");
        };
        assert_eq!(values.len(), 6);
        assert_eq!(values[3].kind, super::NodeKind::String(String::new()));
        assert_eq!(values[4].kind, super::NodeKind::String("hello".into()));
        assert_eq!(values[5].kind, super::NodeKind::String("hello\n".into()));
    }

    #[test]
    fn bounds_mixed_container_depth() {
        let prefix = format!("metadata x={}", "[{a:".repeat(32));
        let suffix = "}]".repeat(32);
        assert!(parse_document(&format!("{prefix}null{suffix}")).is_ok());
        let error = parse_document(&format!("{prefix}[]{suffix}")).unwrap_err();
        assert_eq!(error.span, prefix.len()..prefix.len() + 1);
    }
}
