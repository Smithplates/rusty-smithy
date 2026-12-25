mod entity;
mod node;
mod operation;
mod tagged;
mod traits;

use std::borrow::Cow;
use std::collections::{BTreeMap, HashSet};
use std::fmt;
use std::ops::Range;

use rusty_smithy_ast::{
    Annotations, Document, EnumKind, MAX_NODE_DEPTH, Member, Node, NodeKind, ResourceBinding,
    Shape, ShapeKind, SimpleType, SpannedText, Statement, StatementKind, Target, Version,
};

use crate::lexer::{Kind, Token, next_token, tagged_literal_name};

use self::node::{BlockChoices, NodeContext};

/// The first syntax or version error encountered in a document.
#[derive(Debug, PartialEq, Eq)]
pub struct ParseError {
    /// Offending UTF-8 byte range, or an empty range at end of input.
    pub span: Range<usize>,
    /// Explanation of the failed grammar rule.
    pub message: &'static str,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{} at bytes {}..{}",
            self.message, self.span.start, self.span.end
        )
    }
}

impl std::error::Error for ParseError {}

/// Parse a single Smithy document containing optional controls and namespace
/// statements, metadata, imports, data shapes, services, resources and operations.
/// Imports, annotations, apply statements and member targets remain unresolved.
///
/// # Errors
///
/// Returns a located error for malformed or unsupported syntax, unsupported
/// versions, duplicate names or more than 64 nested node containers.
pub fn parse_document(source: &str) -> Result<Document, ParseError> {
    let mut parser = Parser::new(source);
    parser.skip_whitespace();
    let late_version = parser.current.kind == Kind::Dollar
        && !source[parser.current.span.start..].starts_with("$version:");
    let (first, first_version) = parse_with_retries(parser);
    if first.is_ok() || !late_version {
        return first;
    }
    // A block retry can hide or expose a version declaration. Start with
    // independent block choices and never mix grammars within a document.
    let latest = Parser {
        effective_version: Version::V2_1,
        control_pass: ControlPass::DiscoverVersion,
        ..Parser::new(source)
    };
    let (second, discovered_version) = parse_with_retries(latest);
    if second.is_err()
        && let Some(version) = discovered_version.or(first_version)
        && version.version == Some(Version::V2_1)
    {
        // The first pass can reach the declaration through qualified IDs
        // that fail as tags in 2.1. Replay without skipping another error.
        let strict = Parser {
            effective_version: Version::V2_1,
            control_pass: ControlPass::ReplayVersion(version),
            ..Parser::new(source)
        };
        let (replay, replay_version) = parse_with_retries(strict);
        // An error can precede the declaration, but a successful replay
        // must have parsed the same declaration that discovery found.
        if replay_version == Some(version) || (replay.is_err() && replay_version.is_none()) {
            return replay;
        }
    }
    if second.is_ok()
        || [first_version, discovered_version]
            .into_iter()
            .flatten()
            .any(|decision| decision.version != Some(Version::V2_0))
    {
        second
    } else {
        first
    }
}

fn parse_with_retries(
    mut parser: Parser<'_>,
) -> (Result<Document, ParseError>, Option<ControlVersion>) {
    let source = parser.source;
    let initial = parser.effective_version;
    let control_pass = parser.control_pass;
    let mut error = match parse_statements(&mut parser) {
        Ok(doc) => return (Ok(doc), parser.control_version),
        Err(error) => error,
    };
    let mut decision = parser.control_version;
    // A block can contain an entire apparent statement, including its line
    // break. Reconsider completed statements only if the document fails.
    for _ in 0..node::MAX_RETRIES {
        if !parser.retry_statement() {
            break;
        }
        parser = Parser {
            alternatives: parser.alternatives,
            effective_version: initial,
            control_pass,
            ..Parser::new(source)
        };
        let retry = match parse_statements(&mut parser) {
            Ok(doc) => return (Ok(doc), parser.control_version),
            Err(error) => error,
        };
        let next = parser.control_version;
        let prefer_retry = match control_pass {
            // In a replay only replace errors from a different interpretation
            // of where the declaration is. Keep the first applicable error.
            ControlPass::ReplayVersion(version) => {
                !version.matches_replay(decision) && version.matches_replay(next)
            }
            // Discovery prefers a declaration (or end of controls) beyond
            // an apparent version inside a block.
            _ => next.is_some_and(|next| decision.is_none_or(|old| next.offset > old.offset)),
        };
        if prefer_retry {
            error = retry;
            decision = next;
        }
    }
    (Err(error), decision)
}

fn parse_statements(parser: &mut Parser<'_>) -> Result<Document, ParseError> {
    parser.skip_whitespace();
    let mut statements = parser
        .documentation
        .drain(..)
        .map(documentation_statement)
        .collect();
    parser.parse_controls(&mut statements)?;
    while parser.text() == "metadata" {
        statements.push(parser.parse_metadata()?);
        parser.finish_statement(&mut statements)?;
    }
    let has_namespace = parser.text() == "namespace";
    if has_namespace {
        let start = parser.advance().start;
        let _ = parser.expect(Kind::Space, "expected space after namespace")?;
        let span = parser.parse_namespace()?;
        statements.push(Statement {
            span: start..span.end,
            kind: StatementKind::Namespace(parser.name(span)),
        });
        parser.finish_statement(&mut statements)?;
        while parser.text() == "use" {
            let start = parser.advance().start;
            let _ = parser.expect(Kind::Space, "expected space after use")?;
            let first = parser.expect(Kind::Identifier, "expected namespace identifier")?;
            let id = parser.parse_absolute_root_id(first, "expected imported shape name")?;
            let _ = parser.advance();
            if parser.current.kind == Kind::Dollar {
                return Err(parser.error("expected a root shape ID"));
            }
            statements.push(Statement {
                span: start..id.end,
                kind: StatementKind::Use(parser.name(id)),
            });
            parser.finish_statement(&mut statements)?;
        }
    }
    let mut document = Document {
        effective_version: parser.effective_version,
        statements,
        dangling_documentation: Vec::new(),
    };
    let input_suffix = operation_suffix(document.operation_input_suffix());
    let output_suffix = operation_suffix(document.operation_output_suffix());
    while parser.current.kind != Kind::Eof {
        let statement = if parser.text() == "apply" {
            if !has_namespace {
                return Err(parser.error("expected namespace before apply"));
            }
            parser.parse_apply()?
        } else {
            parser.with_block_choices(|parser, choices| {
                let annotations = parser.parse_annotations(choices)?;
                parser.parse_shape(
                    has_namespace,
                    annotations,
                    (&input_suffix, &output_suffix),
                    choices,
                )
            })?
        };
        document.statements.push(statement);
        parser.finish_statement(&mut document.statements)?;
    }
    document.dangling_documentation = std::mem::take(&mut parser.dangling_documentation);
    Ok(document)
}

// The statement vector grows while parsing shapes, so only custom suffixes need a copy.
fn operation_suffix(suffix: &str) -> Cow<'static, str> {
    match suffix {
        "Input" => Cow::Borrowed("Input"),
        "Output" => Cow::Borrowed("Output"),
        other => Cow::Owned(other.to_owned()),
    }
}

fn documentation_statement(comment: SpannedText) -> Statement {
    Statement {
        span: comment.span,
        kind: StatementKind::Documentation(comment.value),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ControlVersion {
    offset: usize,
    version: Option<Version>,
}

impl ControlVersion {
    fn matches_replay(self, found: Option<Self>) -> bool {
        // A syntax error can stop the replay before it reaches the declaration.
        found.is_none_or(|found| found == self)
    }
}

#[derive(Clone, Copy)]
enum ControlPass {
    Normal,
    DiscoverVersion,
    ReplayVersion(ControlVersion),
}

struct Parser<'a> {
    source: &'a str,
    current: Token,
    effective_version: Version,
    control_pass: ControlPass,
    control_version: Option<ControlVersion>,
    control_error: Option<ParseError>,
    documentation: Vec<SpannedText>,
    dangling_documentation: Vec<Range<usize>>,
    adjacent_documentation: Option<usize>,
    alternatives: BTreeMap<usize, BlockChoices>,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            source,
            current: next_token(source, 0, false),
            effective_version: Version::V2_0,
            control_pass: ControlPass::Normal,
            control_version: None,
            control_error: None,
            documentation: Vec::new(),
            dangling_documentation: Vec::new(),
            adjacent_documentation: None,
            alternatives: BTreeMap::new(),
        }
    }

    fn supports_2_1_syntax(&self) -> bool {
        self.effective_version == Version::V2_1
    }

    fn text(&self) -> &str {
        &self.source[self.current.span.clone()]
    }

    fn name(&self, span: Range<usize>) -> SpannedText {
        SpannedText {
            value: self.source[span.clone()].to_owned(),
            span,
        }
    }

    fn error(&self, message: &'static str) -> ParseError {
        ParseError {
            span: self.current.span.clone(),
            message,
        }
    }

    fn advance(&mut self) -> Range<usize> {
        let next = next_token(
            self.source,
            self.current.span.end,
            self.supports_2_1_syntax(),
        );
        std::mem::replace(&mut self.current, next).span
    }

    fn require(&self, kind: Kind, message: &'static str) -> Result<(), ParseError> {
        if self.current.kind != kind {
            return Err(self.error(message));
        }
        Ok(())
    }

    fn expect(&mut self, kind: Kind, message: &'static str) -> Result<Range<usize>, ParseError> {
        self.require(kind, message)?;
        Ok(self.advance())
    }

    fn skip_space(&mut self) {
        if self.current.kind == Kind::Space {
            let _ = self.advance();
        }
    }

    fn skip_whitespace(&mut self) {
        while self.current.kind.is_whitespace() {
            let is_documentation = self.current.kind == Kind::Documentation;
            let span = self.advance();
            if is_documentation {
                self.record_documentation(&span);
                self.documentation.push(self.name(span));
            }
        }
    }

    fn require_statement_end(&self) -> Result<(), ParseError> {
        self.require_statement_end_at(&self.current)
    }

    fn require_statement_end_at(&self, current: &Token) -> Result<(), ParseError> {
        let token = if current.kind == Kind::Space {
            &next_token(self.source, current.span.end, self.supports_2_1_syntax())
        } else {
            current
        };
        if !token.kind.is_statement_end() {
            return Err(ParseError {
                span: token.span.clone(),
                message: "expected a line break",
            });
        }
        Ok(())
    }

    fn finish_statement(&mut self, statements: &mut Vec<Statement>) -> Result<(), ParseError> {
        self.require_statement_end()?;
        self.skip_whitespace();
        statements.extend(self.documentation.drain(..).map(documentation_statement));
        Ok(())
    }

    fn parse_namespace(&mut self) -> Result<Range<usize>, ParseError> {
        let first = self.expect(Kind::Identifier, "expected namespace identifier")?;
        self.parse_namespace_tail(first)
    }

    fn parse_namespace_tail(&mut self, mut span: Range<usize>) -> Result<Range<usize>, ParseError> {
        while self.current.kind == Kind::Dot {
            let _ = self.advance();
            span.end = self
                .expect(Kind::Identifier, "expected identifier after dot")?
                .end;
        }
        Ok(span)
    }

    // Leaves the shape name current so a node can validate before advancing.
    fn parse_absolute_root_id(
        &mut self,
        first: Range<usize>,
        missing_name: &'static str,
    ) -> Result<Range<usize>, ParseError> {
        let namespace = self.parse_namespace_tail(first)?;
        let _ = self.expect(Kind::Hash, "expected # in absolute shape ID")?;
        self.require(Kind::Identifier, missing_name)?;
        Ok(namespace.start..self.current.span.end)
    }

    // Leaves the final identifier current for node validation and shorthand splitting.
    fn parse_root_or_member_id(
        &mut self,
        missing_id: &'static str,
    ) -> Result<Range<usize>, ParseError> {
        self.require(Kind::Identifier, missing_id)?;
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
        Ok(start..self.current.span.end)
    }

    fn parse_root_id(
        &mut self,
        missing_id: &'static str,
        missing_name: &'static str,
    ) -> Result<Range<usize>, ParseError> {
        let mut id = self.expect(Kind::Identifier, missing_id)?;
        if matches!(self.current.kind, Kind::Dot | Kind::Hash) {
            id = self.parse_absolute_root_id(id, missing_name)?;
            let _ = self.advance();
        }
        if self.current.kind == Kind::Dollar {
            return Err(self.error("expected a root shape ID"));
        }
        Ok(id)
    }

    fn parse_shape(
        &mut self,
        has_namespace: bool,
        annotations: Annotations,
        operation_suffixes: (&str, &str),
        choices: &mut BlockChoices,
    ) -> Result<Statement, ParseError> {
        let scalar = match self.text() {
            "apply" => return Err(self.error("cannot annotate an apply statement")),
            "$" => return Err(self.error("controls must precede metadata and namespace")),
            "namespace" => return Err(self.error("duplicate namespace")),
            "metadata" => return Err(self.error("expected metadata before namespace")),
            "use" if has_namespace => return Err(self.error("expected use before shapes")),
            "use" => return Err(self.error("expected namespace before use")),
            "structure" | "list" | "map" | "union" | "enum" | "intEnum" | "operation"
            | "service" | "resource" => None,
            keyword => Some(
                SimpleType::from_keyword(keyword)
                    .ok_or_else(|| self.error("expected supported shape type"))?,
            ),
        };
        if !has_namespace {
            return Err(self.error("expected namespace before shapes"));
        }
        let keyword = self.advance();
        let start = annotations
            .traits
            .first()
            .map_or(keyword.start, |t| t.span.start);
        let _ = self.expect(Kind::Space, "expected space after shape type")?;
        let name_span = self.expect(Kind::Identifier, "expected shape name")?;
        let resource = match &self.source[keyword.clone()] {
            "structure" | "list" | "map" | "union" => self.parse_resource_binding()?,
            _ => None,
        };
        let (mixins, header_end) = self.parse_mixins(name_span.end)?;
        let (kind, end) = if let Some(scalar) = scalar {
            (ShapeKind::Simple(scalar), header_end)
        } else if &self.source[keyword.clone()] == "operation" {
            self.parse_operation(&self.source[name_span.clone()], operation_suffixes, choices)?
        } else if matches!(&self.source[keyword.clone()], "service" | "resource") {
            self.parse_entity(&self.source[keyword] == "service", choices)?
        } else {
            let (kind, end) =
                self.parse_member_shape(&self.source[keyword], self.documentation.len(), choices)?;
            if mixins.is_empty()
                && matches!(&kind, ShapeKind::Enum { members, .. } if members.is_empty())
            {
                return Err(ParseError {
                    span: end - 1..end,
                    message: "expected enum member",
                });
            }
            (kind, end)
        };
        Ok(Statement {
            span: start..end,
            kind: StatementKind::Shape(Shape {
                mixins,
                resource,
                annotations,
                name: self.name(name_span),
                kind,
            }),
        })
    }

    fn parse_mixins(&mut self, end: usize) -> Result<(Vec<SpannedText>, usize), ParseError> {
        self.skip_space();
        if self.text() != "with" {
            return Ok((Vec::new(), end));
        }
        let _ = self.advance();
        self.skip_whitespace();
        let _ = self.expect(Kind::LeftBracket, "expected [ after with")?;
        self.skip_whitespace();
        if self.current.kind == Kind::RightBracket {
            return Err(self.error("expected mixin ID"));
        }
        self.parse_target_list("expected mixin ID")
    }

    fn parse_target_list(
        &mut self,
        expected_target: &'static str,
    ) -> Result<(Vec<SpannedText>, usize), ParseError> {
        let mut targets = Vec::new();
        loop {
            self.skip_whitespace();
            if self.current.kind == Kind::RightBracket {
                return Ok((targets, self.advance().end));
            }
            targets.push(self.parse_target_reference(expected_target)?);
        }
    }

    fn parse_resource_binding(&mut self) -> Result<Option<ResourceBinding>, ParseError> {
        self.skip_space();
        if self.text() != "for" {
            return Ok(None);
        }
        // Inline I/O may already have consumed the whitespace before `for`.
        if !self.source[..self.current.span.start].ends_with([' ', '\t']) {
            return Err(self.error("expected space before for"));
        }
        let start = self.advance().start;
        let _ = self.expect(Kind::Space, "expected space after for")?;
        let id = self.parse_root_id("expected resource shape ID", "expected shape name")?;
        Ok(Some(ResourceBinding {
            span: start..id.end,
            target: self.name(id),
        }))
    }

    fn parse_target_reference(
        &mut self,
        expected_target: &'static str,
    ) -> Result<SpannedText, ParseError> {
        let span = self.parse_root_id(expected_target, "expected shape name")?;
        Ok(self.name(span))
    }

    fn parse_member_shape(
        &mut self,
        keyword: &str,
        documentation_start: usize,
        choices: &mut BlockChoices,
    ) -> Result<(ShapeKind, usize), ParseError> {
        const MEMBER_SCAN_LIMIT: usize = 16;

        let enumeration = EnumKind::from_keyword(keyword);
        self.skip_whitespace();
        let _ = self.expect(Kind::LeftBrace, "expected opening brace")?;
        let mut members = Vec::<Member>::new();
        let mut member_names = HashSet::new();
        loop {
            self.skip_whitespace();
            if matches!(self.current.kind, Kind::RightBrace | Kind::Eof) {
                break;
            }
            let annotations = self.parse_annotations(choices)?;
            let index = if enumeration.is_some() {
                None
            } else {
                self.parse_member_index()?
            };
            let elision = (enumeration.is_none() && self.current.kind == Kind::Dollar)
                .then(|| self.advance().start);
            let name = self.expect(Kind::Identifier, "expected member name")?;
            let text = &self.source[name.clone()];
            let duplicate = if members.len() < MEMBER_SCAN_LIMIT {
                members.iter().any(|member| member.name.value == text)
            } else {
                if members.len() == MEMBER_SCAN_LIMIT {
                    member_names.extend(
                        members
                            .iter()
                            .map(|member| &self.source[member.name.span.clone()]),
                    );
                }
                !member_names.insert(text)
            };
            if duplicate {
                return Err(ParseError {
                    span: name,
                    message: "duplicate member name",
                });
            }
            if members.is_empty() {
                members.reserve_exact(2);
            }
            members.push(self.parse_member(name, annotations, index, keyword, elision, choices)?);
        }
        let end = self.expect(Kind::RightBrace, "expected closing brace")?.end;
        let documentation = self.documentation.split_off(documentation_start);
        if let Some(kind) = enumeration {
            return Ok((
                ShapeKind::Enum {
                    kind,
                    members,
                    documentation,
                },
                end,
            ));
        }
        let kind = match keyword {
            "list" => ShapeKind::List {
                members,
                documentation,
            },
            "map" => ShapeKind::Map {
                members,
                documentation,
            },
            "union" => ShapeKind::Union {
                members,
                documentation,
            },
            _ => ShapeKind::Structure {
                members,
                documentation,
            },
        };
        Ok((kind, end))
    }

    fn parse_member_index(&mut self) -> Result<Option<SpannedText>, ParseError> {
        if self.current.kind != Kind::Number {
            return Ok(None);
        }
        let positive =
            !self.text().starts_with('0') && self.text().bytes().all(|b| b.is_ascii_digit());
        if !self.supports_2_1_syntax() {
            if positive
                && self.source[self.current.span.end..]
                    .strip_prefix('.')
                    .is_some_and(|tail| tail.starts_with([' ', '\t']))
            {
                return Err(self.error("member indexes require Smithy 2.1"));
            }
            return Ok(None);
        }
        if !positive {
            return Err(self.error("expected a positive decimal member index"));
        }
        let digits = self.advance();
        let _ = self.expect(Kind::Dot, "expected dot after member index")?;
        let _ = self.expect(Kind::Space, "expected space after member index dot")?;
        Ok(Some(self.name(digits)))
    }

    fn parse_member(
        &mut self,
        name: Range<usize>,
        annotations: Annotations,
        index: Option<SpannedText>,
        keyword: &str,
        elision: Option<usize>,
        choices: &mut BlockChoices,
    ) -> Result<Member, ParseError> {
        self.skip_space();
        let (target, end) = if EnumKind::from_keyword(keyword).is_some() {
            let value = self.parse_assignment(choices)?;
            let end = value.as_ref().map_or(name.end, |node| node.span.end);
            (Target::EnumValue(value), end)
        } else if let Some(start) = elision {
            (Target::Elided(start..name.end), name.end)
        } else {
            self.parse_member_target()?
        };
        let default = if keyword == "structure" {
            self.skip_space();
            self.parse_assignment(choices)?
        } else {
            None
        };
        let end = default.as_ref().map_or(end, |node| node.span.end);
        let start = index
            .as_ref()
            .map_or(elision.unwrap_or(name.start), |digits| digits.span.start);
        Ok(Member {
            span: annotations.traits.first().map_or(start, |t| t.span.start)..end,
            index,
            annotations,
            name: self.name(name),
            target,
            default,
        })
    }

    fn parse_assignment(&mut self, choices: &mut BlockChoices) -> Result<Option<Node>, ParseError> {
        if self.current.kind != Kind::Equals {
            return Ok(None);
        }
        let _ = self.advance();
        self.skip_space();
        let value = self.parse_value(0, NodeContext::Ordinary, choices)?;
        self.skip_space();
        if self.current.kind == Kind::Comma {
            let _ = self.advance();
        }
        self.require_statement_end()?;
        Ok(Some(value))
    }

    fn parse_member_target(&mut self) -> Result<(Target, usize), ParseError> {
        let _ = self.expect(Kind::Colon, "expected colon after member name")?;
        self.skip_space();
        let target = self.parse_target(0)?;
        let end = target
            .span()
            .map_or(self.current.span.start, |span| span.end);
        Ok((target, end))
    }

    fn parse_target(&mut self, depth: usize) -> Result<Target, ParseError> {
        let opening = self.current.kind;
        if !matches!(opening, Kind::LeftBracket | Kind::LeftBrace) {
            let id = self.parse_root_id("expected member target", "expected target shape name")?;
            let text = self.name(id);
            return Ok(if text.value.contains('#') {
                Target::Absolute(text)
            } else {
                Target::Relative(text)
            });
        }
        if !self.supports_2_1_syntax() {
            return Err(self.error("inline collections require Smithy 2.1"));
        }
        if depth >= rusty_smithy_ast::MAX_INLINE_DEPTH {
            return Err(self.error("inline collection nesting exceeds 3 levels"));
        }
        let start = self.advance().start;
        self.skip_whitespace();
        let first = Box::new(self.parse_target(depth + 1)?);
        self.skip_whitespace();
        if opening == Kind::LeftBracket {
            let end = self
                .expect(Kind::RightBracket, "expected ] after list member")?
                .end;
            return Ok(Target::List {
                span: start..end,
                member: first,
            });
        }
        let _ = self.expect(Kind::Colon, "expected colon after map key")?;
        self.skip_whitespace();
        let value = Box::new(self.parse_target(depth + 1)?);
        self.skip_whitespace();
        let end = self
            .expect(Kind::RightBrace, "expected } after map value")?
            .end;
        Ok(Target::Map {
            span: start..end,
            key: first,
            value,
        })
    }

    // Only the speculative 2.1 pass can defer an error while locating the version.
    fn can_defer_control_error(&self) -> bool {
        matches!(self.control_pass, ControlPass::DiscoverVersion) && self.control_version.is_none()
    }

    fn defer_control_error(&mut self, error: ParseError) -> Result<(), ParseError> {
        if !self.can_defer_control_error() {
            return Err(error);
        }
        let _ = self.control_error.get_or_insert(error);
        Ok(())
    }

    fn parse_controls(&mut self, statements: &mut Vec<Statement>) -> Result<(), ParseError> {
        let mut keys = HashSet::new();
        while self.current.kind == Kind::Dollar {
            let start = self.advance().start;
            let key = if self.current.kind == Kind::Identifier {
                Cow::Borrowed(&self.source[self.current.span.clone()])
            } else {
                Cow::Owned(self.decode_current_key()?.value)
            };
            let is_version = key == "version";
            let duplicate = if is_version {
                self.control_version.is_some()
            } else {
                !keys.insert(key.clone())
            };
            if duplicate {
                self.defer_control_error(self.error("duplicate control key"))?;
            }
            let span = self.advance();
            let kind = if is_version {
                // The decoded key identifies the declaration even if its delimiter is missing.
                self.control_version = Some(ControlVersion {
                    offset: start,
                    version: None,
                });
                self.parse_control_delimiter()?;
                let initial = self.effective_version;
                let version = self.parse_version()?;
                self.control_version = Some(ControlVersion {
                    offset: start,
                    version: Some(self.effective_version),
                });
                if !keys.is_empty() && initial != self.effective_version {
                    return Err(ParseError {
                        span: version.span,
                        message: "earlier controls require a different Smithy version",
                    });
                }
                if let Some(error) = self.control_error.take() {
                    return Err(error);
                }
                Some(StatementKind::Version(version))
            } else {
                let key = SpannedText {
                    span,
                    value: key.into_owned(),
                };
                let context = if matches!(
                    key.value.as_str(),
                    "operationInputSuffix" | "operationOutputSuffix"
                ) {
                    NodeContext::OperationSuffix
                } else {
                    NodeContext::Ordinary
                };
                self.parse_control_value(context, duplicate)?
                    .map(|value| StatementKind::Control { key, value })
            };
            if let Some(kind) = kind {
                let span = start..self.current.span.start;
                statements.push(Statement { span, kind });
            }
            self.finish_statement(statements)?;
            // Recovery is local to one malformed control. Continue looking
            // for a version, but parse all intervening controls strictly.
            if self.control_error.is_some() {
                self.control_pass = ControlPass::Normal;
            }
        }
        let decision = self.control_version.get_or_insert(ControlVersion {
            offset: self.current.span.start,
            version: Some(Version::V2_0),
        });
        if decision.version != Some(self.effective_version) {
            return Err(self.error("expected a Smithy 2.1 version declaration"));
        }
        Ok(())
    }

    fn parse_control_value(
        &mut self,
        context: NodeContext,
        duplicate: bool,
    ) -> Result<Option<Node>, ParseError> {
        let start = self.current.span.start;
        // A prior deferred error doesn't let this control skip its own syntax errors.
        let previous_error = self.control_error.take();
        let mut recovery_start = start;
        let mut recoverable = duplicate;
        let value = self.parse_control_delimiter().and_then(|()| {
            let end = self.current.span.end;
            // Unterminated quotes consume the rest of the source. Other
            // invalid tokens must occupy the entire value to be recoverable.
            let bounded_invalid = matches!(
                self.current.kind,
                Kind::Invalid
                    | Kind::At
                    | Kind::Equals
                    | Kind::Dot
                    | Kind::Colon
                    | Kind::Dollar
                    | Kind::Comma
            ) && end < self.source.len()
                && (self.text().starts_with('"')
                    || self
                        .require_statement_end_at(&next_token(
                            self.source,
                            end,
                            self.supports_2_1_syntax(),
                        ))
                        .is_ok());
            if matches!(self.current.kind, Kind::Quoted | Kind::TextBlock) || bounded_invalid {
                recovery_start = end;
                recoverable = true;
            } else if self.current.kind.is_statement_end()
                || matches!(self.current.kind, Kind::LeftBracket | Kind::LeftBrace)
            {
                recoverable = true;
            }
            let starts_id = self.current.kind == Kind::Identifier;
            let value = self.parse_node(context).inspect_err(|_| {
                // An incomplete ID leaves the first non-ID token current.
                // Resume there only when it ends this control.
                if starts_id && self.require_statement_end().is_ok() {
                    recovery_start = self.current.span.start;
                    recoverable = true;
                }
            })?;
            if let Err(error) = self.require_statement_end() {
                // Keep the grammar's value boundary so adjacent strings
                // aren't rescanned as a block. Check a member ID followed
                // by a colon for an apparent same-line control.
                if !matches!(&value.kind, NodeKind::ShapeId(id) if id.contains('$'))
                    || !self.is_followed_by_colon(value.span.end)
                {
                    recovery_start = value.span.end;
                    recoverable = true;
                }
                return Err(error);
            }
            Ok(value)
        });
        let value_error = self.control_error.take();
        let can_recover = self.can_defer_control_error() && (recoverable || value_error.is_some());
        self.control_error = previous_error.or(value_error);
        match value {
            Err(error) if can_recover && self.recover_control_boundary(recovery_start) => {
                self.defer_control_error(error)?;
                Ok(None)
            }
            result => result.map(Some),
        }
    }

    fn parse_control_delimiter(&mut self) -> Result<(), ParseError> {
        self.skip_space();
        let _ = self.expect(Kind::Colon, "expected colon after control key")?;
        self.skip_space();
        Ok(())
    }

    // Rescan the remainder of this control. Only line breaks outside strings
    // and containers can start another control.
    fn recover_control_boundary(&mut self, start: usize) -> bool {
        let mut scanner = Self {
            effective_version: self.effective_version,
            ..Self::new(self.source)
        };
        let mut choices = BlockChoices::default();
        let mut complete_blocks = BTreeMap::new();
        for attempt in 0..=node::MAX_RETRIES {
            if scanner.scan_control_boundary(start, &mut choices, &mut complete_blocks) {
                self.current = scanner.current;
                return true;
            }
            if attempt == node::MAX_RETRIES || !choices.retry() {
                break;
            }
        }
        false
    }

    fn scan_control_boundary(
        &mut self,
        mut offset: usize,
        choices: &mut BlockChoices,
        complete_blocks: &mut BTreeMap<usize, usize>,
    ) -> bool {
        let mut delimiters = Vec::new();
        let mut identifier_end = None;
        let mut tag_body_start = None;
        loop {
            self.current = next_token(self.source, offset, self.supports_2_1_syntax());
            let kind = self.current.kind;
            let start = self.current.span.start;
            offset = self.current.span.end;
            if kind == Kind::TextBlock
                || (kind == Kind::Invalid && self.source[start..].starts_with("\"\"\""))
            {
                let _ = complete_blocks.entry(start).or_insert(offset);
            }
            match kind {
                kind if kind.is_statement_end() && delimiters.is_empty() => {
                    // A retry can also shift the opening of a later block.
                    return complete_blocks
                        .range(..start)
                        .rev()
                        .all(|(_, &end)| end <= start);
                }
                Kind::LeftBracket => delimiters.push(Kind::RightBracket),
                Kind::LeftBrace => delimiters.push(Kind::RightBrace),
                Kind::LeftParen => delimiters.push(Kind::RightParen),
                Kind::RightBracket | Kind::RightBrace | Kind::RightParen => {
                    if delimiters.pop() != Some(kind) {
                        return false;
                    }
                }
                Kind::Eof => return false,
                Kind::Dollar if delimiters.is_empty() => {
                    // A same-line control is not part of this statement. A
                    // member suffix must be adjacent and cannot introduce a key.
                    let member = next_token(self.source, offset, self.supports_2_1_syntax());
                    if identifier_end != Some(start)
                        || member.kind != Kind::Identifier
                        || self.is_followed_by_colon(member.span.end)
                    {
                        return false;
                    }
                    offset = member.span.end;
                }
                Kind::Identifier
                    if delimiters.last() == Some(&Kind::RightBracket)
                        && self.source[offset..].starts_with(['.', '#', '$']) =>
                {
                    // Use the array grammar to consume a qualified ID or
                    // leave its adjacent tag for the next scan step.
                    let id = self.parse_node_identifier(NodeContext::ArrayElement, choices);
                    // On failure, rescan the offending token, not the ID prefix.
                    // It may be a delimiter the identifier parser left untouched.
                    offset = id.map_or(self.current.span.start, |id| id.end);
                    identifier_end = None;
                    continue;
                }
                Kind::Hash if identifier_end != Some(start) => {
                    tag_body_start = tagged_literal_name(&self.source[start..]).map(|name| {
                        let body =
                            self.source[offset + name.len()..].trim_start_matches([' ', '\t']);
                        self.source.len() - body.len()
                    });
                }
                Kind::Quoted | Kind::TextBlock | Kind::UnterminatedTextBlock
                    if tag_body_start == Some(start)
                        && self.source[start..].starts_with("\"\"\"") =>
                {
                    if delimiters.last() == Some(&Kind::RightBracket)
                        && self.split_empty_string(NodeContext::ArrayElement, choices)
                    {
                        offset = self.current.span.end;
                    } else if kind == Kind::Quoted {
                        // Only a tag can reinterpret a quoted token as a malformed block.
                        let (block_kind, len) =
                            crate::lexer::scan_text_block(&self.source[start..]);
                        offset = start + len;
                        if block_kind != Kind::UnterminatedTextBlock {
                            let _ = complete_blocks.entry(start).or_insert(offset);
                        }
                    }
                }
                _ => {}
            }
            if delimiters.len() > MAX_NODE_DEPTH {
                return false;
            }
            identifier_end = (kind == Kind::Identifier).then_some(offset);
        }
    }

    fn parse_version(&mut self) -> Result<SpannedText, ParseError> {
        let value = self.decode_current_string("expected quoted version string")?;
        self.effective_version = select_version(&value).map_err(|message| self.error(message))?;
        Ok(SpannedText {
            value,
            span: self.advance(),
        })
    }
}

fn select_version(value: &str) -> Result<Version, &'static str> {
    match value {
        "2.0" => return Ok(Version::V2_0),
        "2" | "2.1" => return Ok(Version::V2_1),
        _ => {}
    }
    let mut parts = value.split('.');
    let is_number = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
    if parts.next().is_some_and(is_number)
        && parts.next().is_none_or(is_number)
        && parts.next().is_none()
    {
        Err("unsupported Smithy version")
    } else {
        Err("malformed Smithy version")
    }
}

#[cfg(test)]
fn parser_2_1(source: &str) -> Parser<'_> {
    Parser {
        current: next_token(source, 0, true),
        effective_version: Version::V2_1,
        control_version: Some(ControlVersion {
            offset: 0,
            version: Some(Version::V2_1),
        }),
        ..Parser::new(source)
    }
}

#[cfg(test)]
mod tests {
    use test_case::test_case;

    use super::{Parser, ShapeKind, StatementKind, Target, Version, parse_document, parser_2_1};

    #[test_case("structure"; "structure")]
    #[test_case("union"; "union")]
    #[test_case("list"; "list")]
    #[test_case("map"; "map")]
    fn inline_target_spans(keyword: &str) {
        let input = "{ 1. names: [{ // café\r\n String : [ other.ns#Name ] }] }";
        let (shape, end) = parser_2_1(input)
            .with_block_choices(|parser, choices| parser.parse_member_shape(keyword, 0, choices))
            .unwrap();
        assert_eq!(end, input.len());
        let field = &shape.members()[0];
        assert_eq!(&input[field.span.clone()], &input[2..end - 2]);
        let Target::List { member, span } = &field.target else {
            panic!()
        };
        assert_eq!(&input[span.clone()], &input[12..end - 2]);
        let Target::Map { key, value, .. } = member.as_ref() else {
            panic!()
        };
        assert!(matches!(key.as_ref(), Target::Relative(_)));
        assert_eq!(&input[key.span().unwrap().clone()], "String");
        let Target::List { member, .. } = value.as_ref() else {
            panic!()
        };
        assert!(matches!(member.as_ref(), Target::Absolute(_)));
        assert_eq!(&input[member.span().unwrap().clone()], "other.ns#Name");
    }

    #[test_case("[[[[T]]]]", 3; "four lists")]
    #[test_case("[{String: [[String]]}]", 11; "four mixed levels")]
    #[test_case("{{{[T]: T}: T}: T}", 3; "depth counts keys")]
    #[test_case("[]", 1; "missing element")]
    #[test_case("[T}", 2; "wrong closer")]
    #[test_case("{K V}", 3; "missing colon")]
    #[test_case("{K: }", 4; "missing value")]
    #[test_case("[T$m]", 2; "member leaf")]
    #[test_case("[@required T]", 1; "annotation on element")]
    fn rejects_inline_target(input: &str, offset: usize) {
        let error = parser_2_1(input).parse_target(0).unwrap_err();
        assert_eq!(error.span, offset..offset + 1);
    }

    fn parse_members_2_1(input: &str, keyword: &str) -> Result<ShapeKind, super::ParseError> {
        parser_2_1(input)
            .with_block_choices(|parser, choices| parser.parse_member_shape(keyword, 0, choices))
            .map(|(kind, _)| kind)
    }

    #[test_case("", "a"; "last linear scan")]
    #[test_case("$p", "a"; "indexed elision at promotion")]
    #[test_case("$p $q", "a"; "indexed elision after promotion")]
    #[test_case("$p $q", "q"; "member added during promotion")]
    fn rejects_duplicate_before_parsing_target(extra: &str, duplicate: &str) {
        let prefix = format!("{{ 1. $a $b $c $d $e $f $g $h $i $j $k $l $m $n $o {extra} ");
        let input = format!("{prefix}{duplicate} }}");
        let error = parse_members_2_1(&input, "structure").unwrap_err();
        assert_eq!(error.message, "duplicate member name");
        assert_eq!(error.span, prefix.len()..prefix.len() + duplicate.len());
    }

    #[test_case("enum"; "string")]
    #[test_case("intEnum"; "integer")]
    fn rejects_index_on_enum_in_2_1(keyword: &str) {
        let error = parse_members_2_1("{ 1. A }", keyword).unwrap_err();
        assert_eq!(error.message, "expected member name");
    }

    #[test_case("1", " "; "one")]
    #[test_case("2147483648", "\t"; "signed overflow deferred")]
    #[test_case("123456789012345678901234567890", "  "; "unbounded syntax")]
    fn preserves_member_index(digits: &str, gap: &str) {
        let input = format!("{{ @required {digits}.{gap}name: String }}");
        let ShapeKind::Structure { members, .. } = parse_members_2_1(&input, "structure").unwrap()
        else {
            panic!("expected structure");
        };
        let index = members[0].index.as_ref().unwrap();
        assert_eq!(index.value, digits);
        assert_eq!(&input[index.span.clone()], digits);
        assert_eq!(members[0].annotations.traits[0].id.value, "required");
    }

    #[test_case("structure"; "indexed field")]
    #[test_case("union"; "indexed alternative")]
    fn separates_index_and_elision_spans(keyword: &str) {
        let input = "{ 12. $id }";
        let kind = parse_members_2_1(input, keyword).unwrap();
        let member = &kind.members()[0];
        assert_eq!(&input[member.span.clone()], "12. $id");
        assert_eq!(&input[member.index.as_ref().unwrap().span.clone()], "12");
        assert!(matches!(&member.target, Target::Elided(span) if &input[span.clone()] == "$id"));
    }

    #[test_case("0. ", "0"; "zero")]
    #[test_case("01. ", "01"; "leading zero")]
    #[test_case("-1. ", "-1"; "negative")]
    #[test_case("2e1. ", "e1"; "exponent")]
    #[test_case("1 . ", " "; "gap before dot")]
    #[test_case("1., ", ","; "comma after dot")]
    #[test_case("1.5. ", "1.5"; "decimal")]
    #[test_case("1.", "name"; "missing space")]
    #[test_case("1.\n", "\n"; "newline")]
    #[test_case("1. @required ", "@"; "trait after index")]
    fn rejects_invalid_member_index(prefix: &str, token: &str) {
        let input = format!("{{ {prefix}name: String }}");
        let error = parse_members_2_1(&input, "structure").unwrap_err();
        assert_eq!(&input[error.span], token);
    }

    #[test_case("", None, Version::V2_0; "empty document")]
    #[test_case("\t, // café", None, Version::V2_0; "trivia only")]
    #[test_case("$version: \"2\"", Some("2"), Version::V2_1; "major only")]
    #[test_case("$version: \"2.1\"", Some("2.1"), Version::V2_1; "explicit latest minor")]
    #[test_case("$version\t:\t\"2.0\"", Some("2.0"), Version::V2_0; "major and minor with tabs")]
    #[test_case(r#"$"version": "\u0032.0""#, Some("2.0"), Version::V2_0; "quoted key and escaped value")]
    fn preserves_version_requirement_separately_from_selection(
        input: &str,
        expected: Option<&str>,
        selected: Version,
    ) {
        let document = parse_document(input).unwrap();
        assert_eq!(document.effective_version, selected);
        let declared = document.statements.first().map(|statement| {
            let StatementKind::Version(version) = &statement.kind else {
                panic!("expected version");
            };
            version.value.as_str()
        });
        assert_eq!(declared, expected, "{input}");
    }

    #[test_case("2", "expected quoted version string"; "unquoted value")]
    #[test_case("\"2", "expected quoted version string"; "unterminated string")]
    #[test_case("[", "expected quoted version string"; "unterminated array")]
    #[test_case(r#""2\q""#, "expected quoted version string"; "invalid escape")]
    #[test_case("\"2.\"", "malformed Smithy version"; "missing minor")]
    #[test_case("\"\"", "malformed Smithy version"; "empty string")]
    #[test_case("\"1.0\"", "unsupported Smithy version"; "unsupported major")]
    #[test_case("\"2.2\"", "unsupported Smithy version"; "unsupported minor")]
    #[test_case("\"\"\"\n2.2\"\"\"", "unsupported Smithy version"; "unsupported text block version")]
    #[test_case("\"\"\"\n2.0\n\"\"\"", "malformed Smithy version"; "trailing newline in text block")]
    fn rejects_invalid_versions_at_the_value(value: &str, message: &str) {
        let prefix = "$version: ";
        let input = format!("{prefix}{value}");
        let error = parse_document(&input).unwrap_err();
        assert_eq!(error.message, message, "{input}");
        assert_eq!(error.span, prefix.len()..input.len(), "{input}");
    }

    #[test_case("$version: ", "\"3\"", "unsupported Smithy version"; "unsupported version")]
    #[test_case("$version: \"2.0\"\n$", r#""\u0076ersion""#, "duplicate control key"; "escaped duplicate version")]
    #[test_case("$\"\\u0076ersion\": \"2.0\"\n$", "version", "duplicate control key"; "literal duplicate version")]
    #[test_case("$x: true\n$", "x", "duplicate control key"; "duplicate control key")]
    #[test_case("$x: true\n$", r#""\u0078""#, "duplicate control key"; "escaped duplicate control key")]
    #[test_case("$x: { x: true ", r#""\u0078""#, "duplicate object key"; "duplicate object key")]
    #[test_case("$operationOutputSuffix: ", "2", "expected string for operation suffix"; "numeric suffix")]
    #[test_case("$operationInputSuffix: ", "true", "expected string for operation suffix"; "true suffix")]
    #[test_case("$operationOutputSuffix: ", "false", "expected string for operation suffix"; "false suffix")]
    #[test_case("$operationInputSuffix: ", "null", "expected string for operation suffix"; "null suffix")]
    #[test_case("$operationInputSuffix: ", "[1]", "expected string for operation suffix"; "array suffix")]
    #[test_case("$operationOutputSuffix: ", "{x: [1]}", "expected string for operation suffix"; "object suffix")]
    #[test_case("$operationInputSuffix: [{x: ", "}", "expected node value"; "nested suffix syntax error")]
    #[test_case("$operationOutputSuffix: [{x: 1 ", r#""\u0078""#, "duplicate object key"; "nested suffix duplicate key")]
    fn rejects_current_token_without_lexing_the_next_token(
        prefix: &str,
        token: &str,
        message: &str,
    ) {
        let source = format!("{prefix}{token}\"unterminated");
        let mut parser = Parser::new(&source);
        let error = parser.parse_controls(&mut Vec::new()).unwrap_err();
        assert_eq!(error.message, message);
        assert_eq!(error.span, prefix.len()..prefix.len() + token.len());
        assert_eq!(parser.current.span.end, error.span.end);
    }

    #[test_case("$\"\"\"\nversion\"\"\": \"2.0\"", "\"\"\"\nversion\"\"\""; "text block key")]
    #[test_case("$version:\"2\"\n$version:\"2\"", "version"; "duplicate version")]
    #[test_case("namespace a\n$version:\"2\"", "$"; "version after namespace")]
    #[test_case("namespace a\nnamespace b", "namespace"; "duplicate namespace")]
    #[test_case("namespace a use b#C", "use"; "use on namespace line")]
    #[test_case("namespace a,\n", ","; "comma after namespace name")]
    #[test_case("namespace,a", ","; "comma after namespace keyword")]
    #[test_case("namespace a\rb", "\r"; "bare carriage return")]
    #[test_case("namespace a..b", "."; "consecutive namespace dots")]
    #[test_case("namespace a.", ""; "trailing namespace dot")]
    #[test_case("namespace 9bad", "9"; "namespace starts with digit")]
    #[test_case("namespace a.💧", "💧"; "emoji in namespace")]
    #[test_case("use b#C", "use"; "use before namespace")]
    #[test_case("namespace a\nuse C", ""; "unqualified import")]
    #[test_case("namespace a\nuse b#C$member", "$"; "member import")]
    #[test_case("namespace a\nuse b #C", " "; "space before import separator")]
    #[test_case("namespace a\nuse b#", ""; "missing imported shape name")]
    #[test_case("namespace a\nlist S", ""; "missing list body")]
    fn reports_first_unexpected_token(input: &str, token: &str) {
        let source = format!("// café\n{input}");
        let error = parse_document(&source).unwrap_err();
        assert_eq!(&source[error.span.clone()], token, "{input}");
        if token.is_empty() {
            assert_eq!(error.span.start, source.len());
        }
    }

    #[test]
    fn reports_malformed_shape_spans() {
        for marked in ["|string| S", "|structure| S {}"] {
            assert_error_span("", marked);
        }
        for marked in [
            "|String| S",
            "string|,|S",
            "string ||",
            "string S |boolean| T",
            "structure S {}|,|\nstring T",
            "string S\n|use| b#T",
            "string S\n|namespace| b",
            "string S\n|$|version:\"2\"",
            "structure S for |{|}",
            "structure S||",
            "structure S { a: T||",
        ] {
            assert_error_span("namespace a\n", marked);
        }
    }

    #[test]
    fn reports_malformed_member_spans() {
        for marked in [
            "$| |field }",
            "|1|. a: T }",
            "a |T| }",
            "a|,|: T }",
            "a:|,| T }",
            "a|\r\n|: T }",
            "a:|// comment|\nT }",
            "a: |}|",
            "a: |[|T] }",
            "a: |{|T: U} }",
            "a: |💧| }",
            "a: b.|.|c#T }",
            "a: b.c| |d: T }",
            "a: b#|}|",
            "a: b#T|.|U }",
            "a: T|$|other }",
            "a: b#T|$|other }",
            "a: T = \"default\" |}|",
            "a: T, /// café\n|a|: T }",
        ] {
            assert_error_span("namespace a\nstructure S { ", marked);
        }
    }

    fn assert_error_span(context: &str, marked: &str) {
        let (before, rest) = marked.split_once('|').unwrap();
        let (token, suffix) = rest.split_once('|').unwrap();
        let prefix = format!("// café\n{context}{before}");
        let source = format!("{prefix}{token}{suffix}");
        let error = parse_document(&source).unwrap_err();
        assert_eq!(
            error.span,
            prefix.len()..prefix.len() + token.len(),
            "{source}"
        );
    }

    #[test]
    fn preserves_documentation_between_statements() {
        let source = "namespace\ta // ordinary\n, /// café\r\nuse b#C";
        let document = parse_document(source).unwrap();
        let comment = &document.statements[1];
        assert_eq!(
            comment.kind,
            StatementKind::Documentation("/// café".into())
        );
        assert_eq!(&source[comment.span.clone()], "/// café");
    }
}
