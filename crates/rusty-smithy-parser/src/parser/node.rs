use std::collections::HashSet;

use rusty_smithy_ast::{Node, NodeKind, SpannedText, Statement, StatementKind};

use super::{Kind, ParseError, Parser, next_token};
use crate::lexer::{after_trivia, has_known_tagged_literal_prefix, tagged_literal_name};
use crate::literal::decode_string;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NodeContext {
    ArrayElement,
    Ordinary,
    TraitShorthand { split_blocks: bool },
    OperationSuffix,
}

impl Parser<'_> {
    pub(super) fn parse_metadata(&mut self) -> Result<Statement, ParseError> {
        let start = self.advance().start;
        let _ = self.expect(Kind::Space, "expected space after metadata")?;
        let key = self.decode_current_key()?;
        let _ = self.advance();
        self.skip_space();
        let _ = self.expect(Kind::Equals, "expected = after metadata key")?;
        self.skip_space();
        let value = self.parse_node(0, NodeContext::Ordinary)?;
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
        context: NodeContext,
    ) -> Result<Node, ParseError> {
        const EXPECTED_SUFFIX: &str = "expected string for operation suffix";
        if matches!(context, NodeContext::TraitShorthand { .. }) {
            self.split_shorthand_token(context);
        }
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
                    values.push(self.parse_node(depth + 1, NodeContext::ArrayElement)?);
                    self.skip_whitespace();
                }
                NodeKind::Array(values)
            }
            Kind::LeftBrace => {
                let _ = self.advance();
                self.skip_whitespace();
                self.parse_object(depth + 1, NodeContext::Ordinary)?.kind
            }
            Kind::Quoted | Kind::TextBlock => {
                NodeKind::String(self.decode_current_string("invalid string literal")?)
            }
            Kind::Number if context == NodeContext::OperationSuffix => {
                return Err(self.error(EXPECTED_SUFFIX));
            }
            Kind::Number => NodeKind::Number(self.text().to_owned()),
            Kind::Identifier
                if context == NodeContext::ArrayElement
                    && self.supports_2_1_syntax()
                    && has_known_tagged_literal_prefix(&self.source[self.current.span.end..]) =>
            {
                identifier_kind(self.text())
            }
            Kind::Identifier => {
                let mut id = self.parse_root_or_member_id("expected node value")?;
                if matches!(context, NodeContext::TraitShorthand { .. })
                    && self.is_followed_by_colon(id.end)
                    && let Some(boundary) = shorthand_id_boundary(&self.source[id.clone()])
                {
                    id.end = id.start + boundary;
                    self.current.span.end = id.end;
                }
                identifier_kind(&self.source[id])
            }
            Kind::Hash if self.supports_2_1_syntax() => self.parse_tagged_literal(context)?,
            Kind::Hash if tagged_literal_name(&self.source[start..]).is_some() => {
                return Err(self.error("tagged string literals require Smithy 2.1"));
            }
            _ => return Err(self.error("expected node value")),
        };
        let node = Node {
            span: start..self.current.span.end,
            kind,
        };
        if context == NodeContext::OperationSuffix && node.string_value().is_none() {
            return Err(ParseError {
                span: node.span,
                message: EXPECTED_SUFFIX,
            });
        }
        let _ = self.advance();
        Ok(node)
    }

    pub(super) fn parse_trait_value(&mut self) -> Result<Node, ParseError> {
        if matches!(self.current.kind, Kind::Identifier | Kind::Quoted)
            && self.is_followed_by_colon(self.current.span.end)
        {
            self.parse_shorthand()
        } else {
            self.parse_node(0, NodeContext::Ordinary)
        }
    }

    // Only a trait's outer argument can use shorthand. Prefer complete
    // blocks, then retry once if the apparent closing quotes instead open
    // the next key's block. Nested node objects never start another retry.
    fn parse_shorthand(&mut self) -> Result<Node, ParseError> {
        let start = self.current.span.start;
        let docs = self.documentation.len();
        let dangling = self.dangling_documentation.len();
        let adjacent = self.adjacent_documentation;
        let first = self.parse_object(
            1,
            NodeContext::TraitShorthand {
                split_blocks: false,
            },
        );
        if first.is_ok() || !self.source[start..self.current.span.end].contains("\"\"\"") {
            return first;
        }
        self.documentation.truncate(docs);
        self.dangling_documentation.truncate(dangling);
        self.adjacent_documentation = adjacent;
        self.current = next_token(self.source, start, self.supports_2_1_syntax());
        self.parse_object(1, NodeContext::TraitShorthand { split_blocks: true })
            .or(first)
    }

    fn parse_object(&mut self, depth: usize, context: NodeContext) -> Result<Node, ParseError> {
        let closing = if matches!(context, NodeContext::TraitShorthand { .. }) {
            Kind::RightParen
        } else {
            Kind::RightBrace
        };
        let start = self.current.span.start;
        let mut end = start;
        let mut entries = Vec::new();
        let mut keys = HashSet::new();
        while self.current.kind != closing {
            let key = self.parse_unique_key(&mut keys, "duplicate object key")?;
            self.skip_whitespace();
            let _ = self.expect(Kind::Colon, "expected : after object key")?;
            self.skip_whitespace();
            let value = self.parse_node(depth, context)?;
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
        after_trivia(&self.source[end..]).starts_with(':')
    }

    fn split_shorthand_token(&mut self, context: NodeContext) {
        if matches!(self.current.kind, Kind::Number | Kind::Invalid) {
            self.split_shorthand_exponent();
        } else if matches!(
            self.current.kind,
            Kind::TextBlock | Kind::UnterminatedTextBlock
        ) {
            let _ = self.split_empty_string(context);
        }
    }

    // Called at an ambiguous run of at least three opening quotes.
    pub(super) fn split_empty_string(&mut self, context: NodeContext) -> bool {
        if !matches!(
            context,
            NodeContext::TraitShorthand { .. } | NodeContext::ArrayElement
        ) {
            return false;
        }
        let end = self.current.span.start + 2;
        let next = next_token(self.source, end, self.supports_2_1_syntax());
        if context == NodeContext::ArrayElement {
            // Preserve complete blocks and the error for paired malformed
            // triple delimiters. A colon cannot follow an array element.
            if !matches!(next.kind, Kind::Quoted | Kind::TextBlock)
                || self.source[next.span.end..]
                    .strip_prefix("\"\"")
                    .is_some_and(|tail| !tail.starts_with('"'))
                || self.is_followed_by_colon(next.span.end)
                || (self.current.kind == Kind::TextBlock && !self.starts_later_array_block())
            {
                return false;
            }
        } else if let NodeContext::TraitShorthand { split_blocks } = context
            && (next.kind != Kind::Quoted || !self.adjacent_key(next.span.end, split_blocks))
        {
            return false;
        }
        self.current.span.end = end;
        self.current.kind = Kind::Quoted;
        true
    }

    fn adjacent_key(&self, end: usize, split_blocks: bool) -> bool {
        let Some(value) = after_trivia(&self.source[end..]).strip_prefix(':') else {
            return false;
        };
        if self.current.kind != Kind::TextBlock || !self.shorthand_boundary(self.current.span.end) {
            return true;
        }
        split_blocks && self.source.len() - after_trivia(value).len() == self.current.span.end - 3
    }

    // Look ahead one block from the ambiguous delimiter, not one value
    // from the empty string: intervening array elements are permitted.
    fn starts_later_array_block(&self) -> bool {
        let token = |start| next_token(self.source, start, self.supports_2_1_syntax());
        let block = token(self.current.span.end - 3);
        if block.kind != Kind::TextBlock {
            return false;
        }
        // Prefer the complete block when its continuation can consume
        // the delimiter as trivia, another block, or an adjacent key.
        let closer = block.span.end - 3;
        let mut offset = self.current.span.end;
        let mut nested = 0_usize;
        while offset < closer {
            offset = self.source.len() - after_trivia(&self.source[offset..]).len();
            if offset > closer {
                return matches!(token(offset).kind, Kind::Eof | Kind::At | Kind::Invalid);
            }
            if offset >= closer {
                break;
            }
            let next = token(offset);
            match next.kind {
                Kind::LeftBracket | Kind::LeftBrace => nested += 1,
                Kind::RightBracket | Kind::RightBrace => nested = nested.saturating_sub(1),
                _ => {}
            }
            offset = next.span.end;
        }
        if offset != closer || token(closer).kind == Kind::TextBlock {
            return false;
        }
        let key = token(closer + 2);
        // Inside a later array the apparent delimiter may be an empty
        // string touching a second string, without a shorthand colon.
        key.kind != Kind::Quoted || nested == 0
    }

    fn shorthand_boundary(&self, end: usize) -> bool {
        let rest = after_trivia(&self.source[end..]);
        let next = next_token(
            self.source,
            self.source.len() - rest.len(),
            self.supports_2_1_syntax(),
        );
        (next.kind == Kind::RightParen
            && !after_trivia(&self.source[next.span.end..]).starts_with("\"\"\""))
            || (matches!(next.kind, Kind::Identifier | Kind::Quoted)
                && self.is_followed_by_colon(next.span.end))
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
