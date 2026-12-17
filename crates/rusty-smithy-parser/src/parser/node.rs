use std::collections::HashSet;

use rusty_smithy_ast::{Node, NodeKind, SpannedText, Statement, StatementKind};

use super::{Kind, ParseError, Parser, next_token};
use crate::literal::decode_string;

impl Parser<'_> {
    pub(super) fn parse_metadata(&mut self) -> Result<Statement, ParseError> {
        let start = self.advance().start;
        let _ = self.expect(Kind::Space, "expected space after metadata")?;
        let key = self.decode_current_key()?;
        let _ = self.advance();
        self.skip_space();
        let _ = self.expect(Kind::Equals, "expected = after metadata key")?;
        self.skip_space();
        let value = self.parse_node(0, false)?;
        Ok(Statement {
            span: start..value.span.end,
            kind: StatementKind::Metadata { key, value },
        })
    }

    fn decode_current_key(&self) -> Result<SpannedText, ParseError> {
        const EXPECTED_KEY: &str = "expected identifier or quoted key";
        let span = self.current.span.clone();
        match self.current.kind {
            Kind::Identifier => Ok(self.name(span)),
            Kind::Quoted => Ok(SpannedText {
                value: self.decode_current_string(EXPECTED_KEY)?,
                span,
            }),
            _ => Err(self.error(EXPECTED_KEY)),
        }
    }

    pub(super) fn parse_unique_key(
        &mut self,
        keys: &mut HashSet<String>,
        duplicate_message: &'static str,
    ) -> Result<SpannedText, ParseError> {
        let key = self.decode_current_key()?;
        if !keys.insert(key.value.clone()) {
            return Err(ParseError {
                span: key.span,
                message: duplicate_message,
            });
        }
        let _ = self.advance();
        Ok(key)
    }

    pub(super) fn decode_current_string(
        &self,
        message: &'static str,
    ) -> Result<String, ParseError> {
        if !matches!(self.current.kind, Kind::Quoted | Kind::TextBlock) {
            return Err(self.error(message));
        }
        decode_string(self.text()).ok_or_else(|| self.error(message))
    }

    pub(super) fn parse_node(
        &mut self,
        depth: usize,
        requires_string: bool,
    ) -> Result<Node, ParseError> {
        const EXPECTED_SUFFIX: &str = "expected string for operation suffix";
        let start = self.current.span.start;
        let kind = match self.current.kind {
            Kind::LeftBrace | Kind::LeftBracket if depth >= rusty_smithy_ast::MAX_NODE_DEPTH => {
                return Err(self.error("node nesting exceeds 64 containers"));
            }
            Kind::LeftBracket => {
                let _ = self.advance();
                let mut values = Vec::new();
                self.skip_whitespace(|_| {});
                while self.current.kind != Kind::RightBracket {
                    values.push(self.parse_node(depth + 1, false)?);
                    self.skip_whitespace(|_| {});
                }
                NodeKind::Array(values)
            }
            Kind::LeftBrace => self.parse_object(depth + 1)?,
            Kind::Quoted | Kind::TextBlock => {
                NodeKind::String(self.decode_current_string("invalid string literal")?)
            }
            Kind::Number if requires_string => return Err(self.error(EXPECTED_SUFFIX)),
            Kind::Number => NodeKind::Number(self.text().to_owned()),
            Kind::Identifier => self.parse_node_identifier()?,
            Kind::Hash if !self.supports_2_1_syntax() && self.is_tagged_string_prefix() => {
                return Err(self.error("tagged string literals require Smithy 2.1"));
            }
            _ => return Err(self.error("expected node value")),
        };
        let node = Node {
            span: start..self.current.span.end,
            kind,
        };
        if requires_string && node.string_value().is_none() {
            return Err(ParseError {
                span: node.span,
                message: EXPECTED_SUFFIX,
            });
        }
        let _ = self.advance();
        Ok(node)
    }

    fn is_tagged_string_prefix(&self) -> bool {
        let offset = self.current.span.end;
        if !matches!(
            self.source.as_bytes().get(offset),
            Some(b'a'..=b'z' | b'A'..=b'Z' | b'_')
        ) {
            return false;
        }
        let tag = next_token(self.source, offset);
        tag.kind == Kind::Identifier
            && self.source[tag.span.end..]
                .trim_start_matches([' ', '\t'])
                .starts_with('"')
    }

    fn parse_object(&mut self, depth: usize) -> Result<NodeKind, ParseError> {
        let _ = self.advance();
        let mut entries = Vec::new();
        let mut keys = HashSet::new();
        self.skip_whitespace(|_| {});
        while self.current.kind != Kind::RightBrace {
            let key = self.parse_unique_key(&mut keys, "duplicate object key")?;
            self.skip_whitespace(|_| {});
            let _ = self.expect(Kind::Colon, "expected : after object key")?;
            self.skip_whitespace(|_| {});
            let value = self.parse_node(depth, false)?;
            let end = value.span.end;
            entries.push((key, value));
            self.skip_whitespace(|_| {});
            if self.current.span.start == end && self.current.kind != Kind::RightBrace {
                return Err(self.error("expected whitespace or } after object value"));
            }
        }
        Ok(NodeKind::Object(entries))
    }

    fn parse_node_identifier(&mut self) -> Result<NodeKind, ParseError> {
        let start = self.current.span.start;
        if self.source[self.current.span.end..].starts_with(['.', '#']) {
            let first = self.advance();
            let _ = self.parse_absolute_root_id(first, "expected shape name")?;
        }
        if self.source[self.current.span.end..].starts_with('$') {
            let _ = self.advance();
            let _ = self.advance();
            self.require(Kind::Identifier, "expected member name after $")?;
        }
        Ok(match &self.source[start..self.current.span.end] {
            "true" => NodeKind::Boolean(true),
            "false" => NodeKind::Boolean(false),
            "null" => NodeKind::Null,
            id => NodeKind::ShapeId(id.to_owned()),
        })
    }
}

#[cfg(test)]
mod tests {
    use crate::parse_document;
    use test_case::test_case;

    #[test_case("b.T", "", ""; "dotted relative name at EOF")]
    #[test_case("b.T", "\n", ""; "dotted relative name at newline")]
    #[test_case("b#T$", "", ""; "missing member name at EOF")]
    #[test_case("b#T$", "\n", ""; "missing member name at newline")]
    #[test_case("T$x", "$", "y"; "second dollar")]
    #[test_case("b#T$x", ".", "y"; "dotted member")]
    fn rejects_malformed_metadata_shape_id(before: &str, token: &str, after: &str) {
        let prefix = format!("$version: \"2.0\"\n// café\nmetadata ref = {before}");
        let error = parse_document(&format!("{prefix}{token}{after}")).unwrap_err();
        assert_eq!(error.span, prefix.len()..prefix.len() + token.len());
    }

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
