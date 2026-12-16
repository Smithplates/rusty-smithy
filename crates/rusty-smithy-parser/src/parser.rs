use std::collections::HashSet;
use std::fmt;
use std::ops::Range;

use rusty_smithy_ast::{
    Document, Member, Shape, ShapeKind, SimpleType, SpannedText, Statement, StatementKind, Target,
    Version,
};

use crate::lexer::{Kind, Token, next_token};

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

/// Parse a single Smithy document containing optional version and namespace
/// statements, imports, scalar shapes, and structures with explicit targets.
/// Imports and member targets remain unresolved.
///
/// # Errors
///
/// Returns a located error for malformed or unsupported syntax, unsupported
/// versions, or duplicate member names.
pub fn parse_document(source: &str) -> Result<Document, ParseError> {
    let mut parser = Parser {
        source,
        current: next_token(source, 0),
    };
    let mut statements = Vec::new();
    parser.skip_whitespace(|comment| statements.push(documentation_statement(comment)));
    if parser.current.kind == Kind::Dollar {
        let start = parser.current.span.start;
        let version = parser.parse_version()?;
        statements.push(Statement {
            span: start..version.span.end,
            kind: StatementKind::Version(version),
        });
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
            statements.push(Statement {
                span: start..id.span.end,
                kind: StatementKind::Use(id),
            });
            parser.finish_statement(&mut statements)?;
        }
    }
    while parser.current.kind != Kind::Eof {
        statements.push(parser.parse_shape(has_namespace)?);
        parser.finish_statement(&mut statements)?;
    }
    Ok(Document {
        effective_version: Version::V2_0,
        statements,
    })
}

fn documentation_statement(comment: SpannedText) -> Statement {
    Statement {
        span: comment.span,
        kind: StatementKind::Documentation(comment.value),
    }
}

fn simple_type(keyword: &str) -> Option<SimpleType> {
    Some(match keyword {
        "blob" => SimpleType::Blob,
        "boolean" => SimpleType::Boolean,
        "document" => SimpleType::Document,
        "string" => SimpleType::String,
        "byte" => SimpleType::Byte,
        "short" => SimpleType::Short,
        "integer" => SimpleType::Integer,
        "long" => SimpleType::Long,
        "float" => SimpleType::Float,
        "double" => SimpleType::Double,
        "bigInteger" => SimpleType::BigInteger,
        "bigDecimal" => SimpleType::BigDecimal,
        "timestamp" => SimpleType::Timestamp,
        _ => return None,
    })
}

struct Parser<'a> {
    source: &'a str,
    current: Token,
}

impl Parser<'_> {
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
        let next = next_token(self.source, self.current.span.end);
        std::mem::replace(&mut self.current, next).span
    }

    fn expect(&mut self, kind: Kind, message: &'static str) -> Result<Range<usize>, ParseError> {
        if self.current.kind != kind {
            return Err(self.error(message));
        }
        Ok(self.advance())
    }

    fn skip_space(&mut self) {
        if self.current.kind == Kind::Space {
            let _ = self.advance();
        }
    }

    fn skip_whitespace(&mut self, mut save_documentation: impl FnMut(SpannedText)) {
        loop {
            match self.current.kind {
                Kind::Space | Kind::Comma | Kind::Newline | Kind::Comment => {
                    let _ = self.advance();
                }
                Kind::Documentation => {
                    let span = self.advance();
                    save_documentation(self.name(span));
                }
                _ => break,
            }
        }
    }

    fn finish_statement(&mut self, statements: &mut Vec<Statement>) -> Result<(), ParseError> {
        self.skip_space();
        if !matches!(
            self.current.kind,
            Kind::Newline | Kind::Comment | Kind::Documentation | Kind::Eof
        ) {
            return Err(self.error("expected a line break"));
        }
        self.skip_whitespace(|comment| statements.push(documentation_statement(comment)));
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

    fn parse_absolute_root_id(
        &mut self,
        first: Range<usize>,
        missing_name: &'static str,
    ) -> Result<SpannedText, ParseError> {
        let namespace = self.parse_namespace_tail(first)?;
        let _ = self.expect(Kind::Hash, "expected # in absolute shape ID")?;
        let shape = self.expect(Kind::Identifier, missing_name)?;
        Ok(self.name(namespace.start..shape.end))
    }

    fn parse_shape(&mut self, has_namespace: bool) -> Result<Statement, ParseError> {
        let scalar = match self.text() {
            "$" => return Err(self.error("expected a single $version before the namespace")),
            "namespace" => return Err(self.error("duplicate namespace")),
            "use" if has_namespace => return Err(self.error("expected use before shapes")),
            "use" => return Err(self.error("expected namespace before use")),
            "structure" => None,
            keyword => Some(
                simple_type(keyword).ok_or_else(|| self.error("expected supported shape type"))?,
            ),
        };
        if !has_namespace {
            return Err(self.error("expected namespace before shapes"));
        }
        let start = self.advance().start;
        let _ = self.expect(Kind::Space, "expected space after shape type")?;
        let name_span = self.expect(Kind::Identifier, "expected shape name")?;
        let (kind, end) = if let Some(scalar) = scalar {
            (ShapeKind::Simple(scalar), name_span.end)
        } else {
            self.parse_structure()?
        };
        Ok(Statement {
            span: start..end,
            kind: StatementKind::Shape(Shape {
                name: self.name(name_span),
                kind,
            }),
        })
    }

    fn parse_structure(&mut self) -> Result<(ShapeKind, usize), ParseError> {
        let mut documentation = Vec::new();
        let mut save_documentation = |comment| documentation.push(comment);
        self.skip_whitespace(&mut save_documentation);
        let _ = self.expect(Kind::LeftBrace, "expected opening brace for structure")?;
        let mut members = Vec::new();
        let mut member_names = HashSet::new();
        loop {
            self.skip_whitespace(&mut save_documentation);
            if matches!(self.current.kind, Kind::RightBrace | Kind::Eof) {
                break;
            }
            let name = self.expect(Kind::Identifier, "expected member name")?;
            if !member_names.insert(&self.source[name.clone()]) {
                return Err(ParseError {
                    span: name,
                    message: "duplicate member name",
                });
            }
            members.push(self.parse_member(name)?);
        }
        let end = self
            .expect(Kind::RightBrace, "expected closing brace for structure")?
            .end;
        Ok((
            ShapeKind::Structure {
                members,
                documentation,
            },
            end,
        ))
    }

    fn parse_member(&mut self, name: Range<usize>) -> Result<Member, ParseError> {
        self.skip_space();
        let _ = self.expect(Kind::Colon, "expected colon after member name")?;
        self.skip_space();
        let first = self.expect(Kind::Identifier, "expected member target")?;
        let (target, end) = if matches!(self.current.kind, Kind::Dot | Kind::Hash) {
            let id = self.parse_absolute_root_id(first, "expected target shape name")?;
            let end = id.span.end;
            (Target::Absolute(id), end)
        } else {
            let end = first.end;
            (Target::Relative(self.name(first)), end)
        };
        Ok(Member {
            span: name.start..end,
            name: self.name(name),
            target,
        })
    }

    fn parse_version(&mut self) -> Result<SpannedText, ParseError> {
        let _ = self.advance();
        if self.text() != "version" && self.decoded_header_string().as_deref() != Some("version") {
            return Err(self.error("expected version control key"));
        }
        let _ = self.advance();
        self.skip_space();
        let _ = self.expect(Kind::Colon, "expected colon after version")?;
        self.skip_space();
        let value = self
            .decoded_header_string()
            .ok_or_else(|| self.error("expected quoted version string"))?;
        if !matches!(value.as_str(), "2" | "2.0") {
            let mut parts = value.split('.');
            let is_number = |s: &str| !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit());
            let is_version = parts.next().is_some_and(is_number)
                && parts.next().is_none_or(is_number)
                && parts.next().is_none();
            return Err(self.error(if is_version {
                "unsupported Smithy version"
            } else {
                "malformed Smithy version"
            }));
        }
        Ok(SpannedText {
            value,
            span: self.advance(),
        })
    }

    // Only Unicode escapes can contribute to a valid version key or number.
    fn decoded_header_string(&self) -> Option<String> {
        if self.current.kind != Kind::Quoted {
            return None;
        }
        let mut chars = self.text().strip_prefix('"')?.strip_suffix('"')?.chars();
        let mut value = String::new();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                if chars.next()? != 'u' {
                    return None;
                }
                let mut code = 0;
                for _ in 0..4 {
                    code = code * 16 + chars.next()?.to_digit(16)?;
                }
                value.push(char::from_u32(code)?);
            } else {
                value.push(ch);
            }
        }
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::{StatementKind, Version, parse_document};

    #[test]
    fn preserves_version_requirement_separately_from_selection() {
        for (input, expected) in [
            ("", None),
            ("\t, // café", None),
            ("$version: \"2\"", Some("2")),
            ("$version\t:\t\"2.0\"", Some("2.0")),
            (r#"$"version": "\u0032.0""#, Some("2.0")),
        ] {
            let document = parse_document(input).unwrap();
            assert_eq!(document.effective_version, Version::V2_0);
            let declared = document.statements.first().map(|statement| {
                let StatementKind::Version(version) = &statement.kind else {
                    panic!("expected version");
                };
                version.value.as_str()
            });
            assert_eq!(declared, expected, "{input}");
        }
    }

    #[test]
    fn rejects_invalid_versions_at_the_value() {
        for (value, message) in [
            ("2", "expected quoted version string"),
            ("\"2", "expected quoted version string"),
            ("\"2.\"", "malformed Smithy version"),
            ("\"\"", "malformed Smithy version"),
            ("\"1.0\"", "unsupported Smithy version"),
            ("\"2.1\"", "unsupported Smithy version"),
        ] {
            let input = format!("$version: {value}");
            let error = parse_document(&input).unwrap_err();
            assert_eq!(error.message, message, "{input}");
            assert_eq!(&input[error.span], value);
        }
    }

    #[test]
    fn reports_first_unexpected_token() {
        for (input, token) in [
            ("$version:\"2\"\n$version:\"2\"", "$"),
            ("namespace a\n$version:\"2\"", "$"),
            ("namespace a\nnamespace b", "namespace"),
            ("namespace a use b#C", "use"),
            ("namespace a,\n", ","),
            ("namespace,a", ","),
            ("namespace a\rb", "\r"),
            ("namespace a..b", "."),
            ("namespace a.", ""),
            ("namespace 9bad", "9bad"),
            ("namespace a.💧", "💧"),
            ("use b#C", "use"),
            ("namespace a\nuse C", ""),
            ("namespace a\nuse b#C$member", "$"),
            ("namespace a\nuse b #C", " "),
            ("namespace a\nuse b#", ""),
            ("namespace a\nlist S", "list"),
        ] {
            let source = format!("// café\n{input}");
            let error = parse_document(&source).unwrap_err();
            assert_eq!(&source[error.span.clone()], token, "{input}");
            if token.is_empty() {
                assert_eq!(error.span.start, source.len());
            }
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
            "|@|required\nstring S",
            "string S |with| [M]",
            "structure S |with| [M] {}",
            "structure S |for| R {}",
            "structure S||",
            "structure S { a: T||",
        ] {
            assert_error_span("namespace a\n", marked);
        }
    }

    #[test]
    fn reports_malformed_member_spans() {
        for marked in [
            "|$|field }",
            "|@|required a: T }",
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
            "a: T |=| \"default\" }",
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
