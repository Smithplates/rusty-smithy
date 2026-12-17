use std::collections::HashSet;

use rusty_smithy_ast::{Node, NodeKind, SpannedText, Statement, StatementKind};

use super::{IdContext, Kind, ParseError, Parser};
use crate::lexer::{has_known_tagged_literal_prefix, tagged_literal_name};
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

    pub(super) fn decode_current_string(
        &self,
        message: &'static str,
    ) -> Result<String, ParseError> {
        if !matches!(self.current.kind, Kind::Quoted | Kind::TextBlock) {
            return Err(self.error(message));
        }
        decode_string(self.text()).ok_or_else(|| self.error(message))
    }

    fn parse_string(&mut self, message: &'static str) -> Result<SpannedText, ParseError> {
        let value = self.decode_current_string(message)?;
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
                let object = self.parse_object(depth + 1, Kind::RightBrace)?;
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
            // Only arrays allow another node here; a quote can start the next trait key.
            Kind::Identifier
                if is_array_element
                    && self.supports_2_1_syntax()
                    && has_known_tagged_literal_prefix(&self.source[self.current.span.end..]) =>
            {
                let span = self.advance();
                identifier_kind(&self.source[span])
            }
            Kind::Identifier => return self.parse_node_identifier(false),
            Kind::Hash if self.supports_2_1_syntax() => self.parse_tagged_literal()?,
            Kind::Hash if tagged_literal_name(&self.source[start..]).is_some() => {
                return Err(self.error("tagged string literals require Smithy 2.1"));
            }
            _ => return Err(self.error("expected node value")),
        };
        Ok(Node {
            span: start..self.current.span.start,
            kind,
        })
    }

    pub(super) fn parse_trait_value(&mut self) -> Result<Node, ParseError> {
        if matches!(self.current.kind, Kind::Identifier | Kind::Quoted)
            && self.is_followed_by_colon(self.current.span.end)
        {
            self.parse_object(1, Kind::RightParen)
        } else {
            self.parse_node(0, false)
        }
    }

    fn parse_object(&mut self, depth: usize, closing: Kind) -> Result<Node, ParseError> {
        let start = self.current.span.start;
        let mut end = start;
        let mut entries = Vec::new();
        let mut keys = HashSet::new();
        while self.current.kind != closing {
            let key = self.parse_unique_key(&mut keys, "duplicate object key")?;
            self.skip_whitespace();
            let _ = self.expect(Kind::Colon, "expected : after object key")?;
            self.skip_whitespace();
            let value = if closing == Kind::RightParen {
                self.parse_shorthand_value(depth)?
            } else {
                self.parse_node(depth, false)?
            };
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

    fn is_followed_by_colon(&self, end: usize) -> bool {
        let mut next = self.token_at(end);
        while next.kind.is_whitespace() {
            next = self.token_at(next.span.end);
        }
        next.kind == Kind::Colon
    }

    fn parse_shorthand_value(&mut self, depth: usize) -> Result<Node, ParseError> {
        if self.current.kind == Kind::Identifier {
            return self.parse_node_identifier(true);
        }
        if matches!(self.current.kind, Kind::Number | Kind::Invalid) {
            self.split_shorthand_exponent();
        }
        if self.current.kind == Kind::UnterminatedTextBlock {
            // An empty string may touch a quoted key whose first line is blank.
            let end = self.current.span.start + 2;
            let key = self.token_at(end);
            if key.kind == Kind::Quoted && self.is_followed_by_colon(key.span.end) {
                self.current.span.end = end;
                self.current.kind = Kind::Quoted;
            }
        }
        self.parse_node(depth, false)
    }

    fn split_shorthand_exponent(&mut self) {
        let Some((mantissa, exponent)) = self.text().split_once(['e', 'E']) else {
            return;
        };
        // Only a following colon makes the suffix the next key.
        if exponent.bytes().all(|byte| byte.is_ascii_digit())
            && crate::is_valid_number(mantissa)
            && self.is_followed_by_colon(self.current.span.end)
        {
            self.current.span.end = self.current.span.start + mantissa.len();
            self.current.kind = Kind::Number;
        }
    }

    fn parse_node_identifier(&mut self, shorthand: bool) -> Result<Node, ParseError> {
        let first = self.advance();
        let mut span = self.parse_shape_id(first, IdContext::RootOrMember)?;
        if shorthand
            && (self.current.kind == Kind::Colon
                || (self.current.kind.is_whitespace()
                    && self.is_followed_by_colon(self.current.span.end)))
            && let Some(boundary) = shorthand_id_boundary(&self.source[span.clone()])
        {
            span.end = span.start + boundary;
            self.current = self.token_at(span.end);
        }
        Ok(Node {
            span: span.start..self.current.span.start,
            kind: identifier_kind(&self.source[span]),
        })
    }
}

fn shorthand_id_boundary(id: &str) -> Option<usize> {
    let component = id.rsplit(['#', '$']).next()?;
    if component.len() == id.len()
        && let Some(keyword) = ["true", "false", "null"].into_iter().find(|keyword| {
            id.strip_prefix(keyword)
                .is_some_and(crate::is_valid_identifier)
        })
    {
        return Some(keyword.len());
    }

    // The final component is a validated ASCII identifier. Each side needs
    // a non-underscore character, and the key cannot start with a digit.
    let first = component.len() - component.trim_start_matches('_').len() + 1;
    let end = component.trim_end_matches('_').len();
    let mut boundaries =
        (first..end).filter(|&offset| !component.as_bytes()[offset].is_ascii_digit());
    let boundary = boundaries.next()?;
    // A separator is required when more than one split is possible.
    boundaries
        .next()
        .is_none()
        .then_some(id.len() - component.len() + boundary)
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
