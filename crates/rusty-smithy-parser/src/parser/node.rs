use std::collections::{HashMap, hash_map::Entry};

use rusty_smithy_ast::{Node, NodeKind, SpannedText, Statement, StatementKind};

use super::{Kind, ParseError, Parser, next_token};
use crate::lexer::{adjacent_tag, after_trivia, tagged_literal_name};
use crate::literal::decode_string;

pub(super) const MAX_RETRIES: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum NodeContext {
    ArrayElement,
    Ordinary,
    TraitShorthand,
    OperationSuffix,
}

#[derive(Default)]
pub(super) struct BlockChoices {
    splits: Vec<usize>,
    alternative: Option<usize>,
    preferred: Option<usize>,
    deferred: Vec<(usize, usize)>,
}

impl BlockChoices {
    fn should_split(&mut self, start: usize) -> bool {
        if self.splits.binary_search(&start).is_ok() {
            return true;
        }
        self.alternative = Some(start);
        false
    }

    // A duplicate can disappear by hiding either occurrence. Try the block
    // that exposed the first key before enumerating unrelated later splits.
    pub(super) fn retry(&mut self) -> bool {
        let next = self.alternative.take();
        let preferred = self.preferred.take();
        if let Some(&(first, later)) = self.deferred.last()
            && next.is_none_or(|start| start < first)
        {
            // Backtracking past the first key: try hiding the second one
            // before touching any earlier blocks.
            let _ = self.deferred.pop();
            self.splits.retain(|&offset| offset < first);
            self.splits.push(later);
        } else if let Some(start) = next {
            if let Some(first) = preferred
                && first < start
                && self.splits.last().is_none_or(|&last| last < first)
            {
                self.deferred.push((first, start));
                self.splits.push(first);
            } else {
                self.splits.retain(|&offset| offset < start);
                self.splits.push(start);
            }
        } else {
            return false;
        }
        true
    }
}

impl Parser<'_> {
    pub(super) fn retry_statement(&mut self) -> bool {
        while let Some(mut entry) = self.alternatives.last_entry() {
            if entry.get_mut().retry() {
                return true;
            }
            drop(entry.remove());
        }
        false
    }

    pub(super) fn parse_metadata(&mut self) -> Result<Statement, ParseError> {
        let start = self.advance().start;
        let _ = self.expect(Kind::Space, "expected space after metadata")?;
        let key = self.decode_current_key()?;
        let _ = self.advance();
        self.skip_space();
        let _ = self.expect(Kind::Equals, "expected = after metadata key")?;
        self.skip_space();
        let value = self.parse_node(NodeContext::Ordinary)?;
        Ok(Statement {
            span: start..value.span.end,
            kind: StatementKind::Metadata { key, value },
        })
    }

    pub(super) fn decode_current_key(&self) -> Result<SpannedText, ParseError> {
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

    pub(super) fn decode_current_string(
        &self,
        message: &'static str,
    ) -> Result<String, ParseError> {
        if !matches!(self.current.kind, Kind::Quoted | Kind::TextBlock) {
            return Err(self.error(message));
        }
        decode_string(self.text()).ok_or_else(|| self.error(message))
    }

    pub(super) fn parse_node(&mut self, context: NodeContext) -> Result<Node, ParseError> {
        self.with_block_choices(|parser, choices| parser.parse_value(0, context, choices))
    }

    // Keep alternatives until the enclosing statement parses. Members,
    // traits and nested arrays all share the same retry budget.
    pub(super) fn with_block_choices<T>(
        &mut self,
        parse: impl Fn(&mut Self, &mut BlockChoices) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        let start = self.current.span.start;
        let docs = self.documentation.len();
        // An annotation can consume the last pending documentation group.
        let dangling = self.dangling_documentation.len().saturating_sub(1);
        let last = self.dangling_documentation.last().cloned();
        let adjacent = self.adjacent_documentation;
        let had_control_error = self.control_error.is_some();
        let mut choices = self.alternatives.remove(&start).unwrap_or_default();
        let mut first_failure: Option<(ParseError, Option<ParseError>)> = None;
        let mut retries = 0;
        loop {
            let result = parse(self, &mut choices).and_then(|value| {
                if choices.alternative.is_some() || !choices.deferred.is_empty() {
                    self.require_statement_end()?;
                    if after_trivia(&self.source[self.current.span.start..]).starts_with("\"\"\"") {
                        return Err(self.error("unexpected text block after statement"));
                    }
                }
                Ok(value)
            });
            let error = match result {
                Ok(value) => {
                    if !had_control_error
                        && self.control_error.is_some()
                        && let Some((error, deferred)) = first_failure
                    {
                        self.control_error = Some(deferred.unwrap_or(error));
                    }
                    if choices.alternative.is_some()
                        || !choices.deferred.is_empty()
                        || !choices.splits.is_empty()
                    {
                        drop(self.alternatives.insert(start, choices));
                    }
                    return Ok(value);
                }
                Err(error) => error,
            };
            if retries == MAX_RETRIES || !choices.retry() {
                if let Some((first, deferred)) = first_failure {
                    if !had_control_error {
                        self.control_error = deferred;
                    }
                    return Err(first);
                }
                return Err(error);
            }
            retries += 1;
            let deferred = if had_control_error {
                None
            } else {
                self.control_error.take()
            };
            let _ = first_failure.get_or_insert((error, deferred));
            self.documentation.truncate(docs);
            self.dangling_documentation.truncate(dangling);
            self.dangling_documentation.extend(last.clone());
            self.adjacent_documentation = adjacent;
            self.current = next_token(self.source, start, self.supports_2_1_syntax());
        }
    }

    pub(super) fn parse_value(
        &mut self,
        depth: usize,
        context: NodeContext,
        choices: &mut BlockChoices,
    ) -> Result<Node, ParseError> {
        if context == NodeContext::TraitShorthand {
            self.split_shorthand_token(choices);
        }
        let start = self.current.span.start;
        let kind = self.parse_value_kind(depth, context, choices)?;
        let node = Node {
            span: start..self.current.span.end,
            kind,
        };
        if context == NodeContext::OperationSuffix && node.string_value().is_none() {
            self.defer_control_error(ParseError {
                span: node.span.clone(),
                message: "expected string for operation suffix",
            })?;
        }
        let _ = self.advance();
        Ok(node)
    }

    pub(super) fn parse_value_kind(
        &mut self,
        depth: usize,
        context: NodeContext,
        choices: &mut BlockChoices,
    ) -> Result<NodeKind, ParseError> {
        let kind = match self.current.kind {
            Kind::LeftBrace | Kind::LeftBracket if depth >= rusty_smithy_ast::MAX_NODE_DEPTH => {
                return Err(self.error("node nesting exceeds 64 containers"));
            }
            Kind::LeftBracket => {
                let _ = self.advance();
                let mut values = Vec::new();
                let mut opener = None;
                self.skip_whitespace();
                while self.current.kind != Kind::RightBracket {
                    let token = self.current.kind;
                    let value = self.parse_value(depth + 1, NodeContext::ArrayElement, choices)?;
                    let end = value.span.end;
                    // A malformed tagged block can expose valid nodes between
                    // its embedded quotes. Check the closing run on this array's
                    // parsed values, not by scanning through nested containers.
                    if matches!(token, Kind::Hash | Kind::Quoted)
                        && let Some((_, body)) = self.source[value.span.clone()].split_once('"')
                    {
                        let tail = &self.source[end..];
                        // Only exact triples pair. Four quotes can be two empty values.
                        if let Some(start) = opener {
                            if !body.starts_with('"')
                                && tail.starts_with("\"\"")
                                && !tail.starts_with("\"\"\"")
                            {
                                self.defer_control_error(super::tagged::invalid_block_opening(
                                    start,
                                ))?;
                                opener = None;
                            }
                        } else if token == Kind::Hash
                            && body == "\""
                            && tail.starts_with('"')
                            && !tail.starts_with("\"\"")
                        {
                            opener = Some(end - 2);
                        }
                    }
                    values.push(value);
                    self.skip_whitespace();
                    if self.current.span.start != end {
                        opener = None;
                    }
                }
                NodeKind::Array(values)
            }
            Kind::LeftBrace => {
                let _ = self.advance();
                self.skip_whitespace();
                self.parse_object(depth + 1, NodeContext::Ordinary, choices)?
                    .kind
            }
            Kind::Quoted | Kind::TextBlock => {
                NodeKind::String(self.decode_current_string("invalid string literal")?)
            }
            Kind::Number => {
                if context == NodeContext::ArrayElement && self.supports_2_1_syntax() {
                    self.restore_split_exponent(choices);
                }
                NodeKind::Number(self.text().to_owned())
            }
            Kind::Identifier => {
                let id = self.parse_node_identifier(context, choices)?;
                identifier_kind(&self.source[id])
            }
            Kind::Hash if self.supports_2_1_syntax() => {
                self.parse_tagged_literal(depth, context, choices)?
            }
            Kind::Hash
                if tagged_literal_name(&self.source[self.current.span.start..]).is_some() =>
            {
                return Err(self.error("tagged string literals require Smithy 2.1"));
            }
            _ => return Err(self.error("expected node value")),
        };
        Ok(kind)
    }

    pub(super) fn parse_trait_value(
        &mut self,
        choices: &mut BlockChoices,
    ) -> Result<Node, ParseError> {
        if matches!(self.current.kind, Kind::Identifier | Kind::Quoted)
            && self.is_followed_by_colon(self.current.span.end)
        {
            self.parse_object(1, NodeContext::TraitShorthand, choices)
        } else {
            self.parse_value(0, NodeContext::Ordinary, choices)
        }
    }

    fn parse_object(
        &mut self,
        depth: usize,
        context: NodeContext,
        choices: &mut BlockChoices,
    ) -> Result<Node, ParseError> {
        let closing = if context == NodeContext::TraitShorthand {
            Kind::RightParen
        } else {
            Kind::RightBrace
        };
        let start = self.current.span.start;
        let mut end = start;
        let mut entries = Vec::new();
        let mut keys = HashMap::new();
        while self.current.kind != closing {
            let key = self.decode_current_key()?;
            match keys.entry(key.value.clone()) {
                Entry::Vacant(entry) => {
                    let origin = choices.alternative.filter(|&offset| offset >= start);
                    let _ = entry.insert(origin);
                }
                Entry::Occupied(first) => {
                    choices.preferred = choices.preferred.or(*first.get());
                    self.defer_control_error(self.error("duplicate object key"))?;
                }
            }
            let _ = self.advance();
            self.skip_whitespace();
            let _ = self.expect(Kind::Colon, "expected : after object key")?;
            self.skip_whitespace();
            let value = self.parse_value(depth, context, choices)?;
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

    pub(super) fn is_followed_by_colon(&self, end: usize) -> bool {
        after_trivia(&self.source[end..]).starts_with(':')
    }

    pub(super) fn parse_node_identifier(
        &mut self,
        context: NodeContext,
        choices: &mut BlockChoices,
    ) -> Result<std::ops::Range<usize>, ParseError> {
        if context == NodeContext::ArrayElement
            && self.supports_2_1_syntax()
            && self.starts_array_tag(
                &self.source[self.current.span.end..],
                matches!(self.text(), "true" | "false" | "null"),
                choices,
            )
        {
            return Ok(self.current.span.clone());
        }
        let mut id = self.parse_root_or_member_id("expected node value")?;
        if context == NodeContext::TraitShorthand
            && self.is_followed_by_colon(id.end)
            && let Some(boundary) = shorthand_id_boundary(&self.source[id.clone()])
        {
            id.end = id.start + boundary;
            self.current.span.end = id.end;
        }
        Ok(id)
    }

    // Retrying e2#re as a tag also restores the exponent of 1e2.
    fn restore_split_exponent(&mut self, choices: &mut BlockChoices) {
        if !choices.splits.is_empty()
            && self.source[self.current.span.end..].starts_with(['e', 'E'])
        {
            let start = self.current.span.start;
            let (len, _) = rusty_smithy_ast::lexical::number_prefix_with_tags(
                &self.source[start..],
                |after| self.starts_array_tag(after, false, choices),
            );
            self.current.span.end = start + len;
        }
    }

    fn starts_array_tag(&self, rest: &str, keyword: bool, choices: &mut BlockChoices) -> bool {
        adjacent_tag(rest, keyword, |quoted| {
            // Use the same choice for the ID boundary and the empty tag.
            let start = self.source.len() - quoted.len();
            self.can_split_array_string(start + 2) && choices.should_split(start)
        })
    }

    fn can_split_array_string(&self, end: usize) -> bool {
        let next = next_token(self.source, end, self.supports_2_1_syntax());
        matches!(next.kind, Kind::Quoted | Kind::TextBlock)
            && !self.is_followed_by_colon(next.span.end)
    }

    fn split_shorthand_token(&mut self, choices: &mut BlockChoices) {
        if matches!(self.current.kind, Kind::Number | Kind::Invalid) {
            self.split_shorthand_exponent();
        } else if matches!(
            self.current.kind,
            Kind::TextBlock | Kind::UnterminatedTextBlock
        ) {
            let _ = self.split_empty_string(NodeContext::TraitShorthand, choices);
        }
    }

    // Called at an ambiguous run of at least three opening quotes.
    pub(super) fn split_empty_string(
        &mut self,
        context: NodeContext,
        choices: &mut BlockChoices,
    ) -> bool {
        // A raw control is illegal under either tokenization. Splitting a
        // closed invalid block could expose apparent statements inside it.
        if self.current.kind == Kind::Invalid
            || !matches!(
                context,
                NodeContext::TraitShorthand | NodeContext::ArrayElement
            )
        {
            return false;
        }
        let end = self.current.span.start + 2;
        if context == NodeContext::ArrayElement {
            if !self.can_split_array_string(end) {
                return false;
            }
        } else {
            let next = next_token(self.source, end, self.supports_2_1_syntax());
            if next.kind != Kind::Quoted || !self.is_followed_by_colon(next.span.end) {
                return false;
            }
        }
        if self.current.kind == Kind::TextBlock && !choices.should_split(self.current.span.start) {
            return false;
        }
        self.current.span.end = end;
        self.current.kind = Kind::Quoted;
        true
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
