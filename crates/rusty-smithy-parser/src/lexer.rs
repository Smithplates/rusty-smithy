use std::ops::Range;

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Token {
    pub(super) kind: Kind,
    pub(super) span: Range<usize>,
}

#[derive(Debug, PartialEq, Eq, Copy, Clone)]
pub(super) enum Kind {
    Space,
    Newline,
    Comma,
    Comment,
    Documentation,
    Identifier,
    Dot,
    Hash,
    Dollar,
    At,
    LeftParen,
    RightParen,
    Colon,
    LeftBrace,
    RightBrace,
    LeftBracket,
    RightBracket,
    Equals,
    Quoted,
    TextBlock,
    UnterminatedTextBlock,
    Number,
    Invalid,
    Eof,
}

impl Kind {
    pub(super) fn is_whitespace(self) -> bool {
        matches!(
            self,
            Self::Space | Self::Comma | Self::Newline | Self::Comment | Self::Documentation
        )
    }
}

pub(super) enum StringTag {
    Regex,
    Binary,
    Hex,
    Timestamp,
}

impl StringTag {
    pub(super) fn from_name(name: &str) -> Option<Self> {
        match name {
            "re" => Some(Self::Regex),
            "b" => Some(Self::Binary),
            "hex" => Some(Self::Hex),
            "timestamp" => Some(Self::Timestamp),
            _ => None,
        }
    }
}

pub(super) fn tagged_literal_name(rest: &str) -> Option<&str> {
    let body = rest.strip_prefix('#')?;
    let end = identifier_len(body);
    let name = &body[..end];
    (crate::is_valid_identifier(name)
        && body[end..].trim_start_matches([' ', '\t']).starts_with('"'))
    .then_some(name)
}

pub(super) fn has_known_tagged_literal_prefix(rest: &str) -> bool {
    tagged_literal_name(rest)
        .and_then(StringTag::from_name)
        .is_some()
}

/// Reads one token at a UTF-8 character boundary, including the end of the source.
pub(super) fn next_token(source: &str, offset: usize, allow_tags: bool) -> Token {
    let rest = &source[offset..];
    let (kind, len) = scan_trivia(rest).unwrap_or_else(|| scan_non_trivia(rest, allow_tags));
    Token {
        kind,
        span: offset..offset + len,
    }
}

pub(super) fn after_trivia(mut rest: &str) -> &str {
    while let Some((_, len)) = scan_trivia(rest) {
        rest = &rest[len..];
    }
    rest
}

fn scan_trivia(rest: &str) -> Option<(Kind, usize)> {
    Some(match rest.as_bytes().first() {
        Some(b' ' | b'\t') => (
            Kind::Space,
            rest.find(|ch| !matches!(ch, ' ' | '\t'))
                .unwrap_or(rest.len()),
        ),
        Some(b'\n') => (Kind::Newline, 1),
        Some(b'\r') if rest.starts_with("\r\n") => (Kind::Newline, 2),
        Some(b',') => (Kind::Comma, 1),
        Some(b'/') if rest.starts_with("//") => {
            let kind = if rest.starts_with("///") {
                Kind::Documentation
            } else {
                Kind::Comment
            };
            (kind, rest.find(is_disallowed_control).unwrap_or(rest.len()))
        }
        _ => return None,
    })
}

fn scan_non_trivia(rest: &str, allow_tags: bool) -> (Kind, usize) {
    match rest.chars().next() {
        Some('-' | '0'..='9') => scan_number(rest, allow_tags),
        Some(ch) if is_identifier_char(ch) => {
            let len = identifier_len(rest);
            let kind = if crate::is_valid_identifier(&rest[..len]) {
                Kind::Identifier
            } else {
                Kind::Invalid
            };
            (kind, len)
        }
        Some('.') => (Kind::Dot, 1),
        Some('#') => (Kind::Hash, 1),
        Some('$') => (Kind::Dollar, 1),
        Some('@') => (Kind::At, 1),
        Some('(') => (Kind::LeftParen, 1),
        Some(')') => (Kind::RightParen, 1),
        Some(':') => (Kind::Colon, 1),
        Some('{') => (Kind::LeftBrace, 1),
        Some('}') => (Kind::RightBrace, 1),
        Some('[') => (Kind::LeftBracket, 1),
        Some(']') => (Kind::RightBracket, 1),
        Some('=') => (Kind::Equals, 1),
        Some('"') if has_text_block_opening(rest) => scan_string(rest, "\"\"\"", Kind::TextBlock),
        Some('"') => scan_string(rest, "\"", Kind::Quoted),
        Some(ch) => (Kind::Invalid, ch.len_utf8()),
        None => (Kind::Eof, 0),
    }
}

fn is_identifier_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn identifier_len(rest: &str) -> usize {
    rest.find(|ch| !is_identifier_char(ch))
        .unwrap_or(rest.len())
}

fn is_disallowed_control(ch: char) -> bool {
    ch < ' ' && ch != '\t'
}

fn scan_number(rest: &str, allow_tags: bool) -> (Kind, usize) {
    let is_digit = |ch: char| ch.is_ascii_digit();
    let magnitude = rest.strip_prefix('-').unwrap_or(rest);
    let mut tail = magnitude.trim_start_matches(is_digit);
    let int_len = magnitude.len() - tail.len();
    let mut valid = int_len != 0 && !(int_len > 1 && magnitude.starts_with('0'));

    // A dot without a following digit stays separate for member indexes.
    if let Some(fraction) = tail.strip_prefix('.') {
        let after_fraction = fraction.trim_start_matches(is_digit);
        if after_fraction.len() != fraction.len() {
            tail = after_fraction;
        }
    }
    if let Some(exponent) = tail.strip_prefix(['e', 'E']) {
        let signed_digits = exponent.strip_prefix(['+', '-']);
        let digits = signed_digits.unwrap_or(exponent);
        let after = digits.trim_start_matches(is_digit);
        let has_digits = digits.len() != after.len();
        if signed_digits.is_some() || !starts_adjacent_id(after, has_digits, allow_tags) {
            tail = after;
            valid &= has_digits;
        }
    }

    // Array values need not be separated by whitespace, e.g. [1true].
    let kind = if valid { Kind::Number } else { Kind::Invalid };
    (kind, rest.len() - tail.len())
}

// Prefer an exponent unless it strands ID punctuation or an underscore-only
// identifier. Without digits, keep e/E with an identifier but reject a lone e/E.
fn starts_adjacent_id(after: &str, has_digits: bool, allow_tags: bool) -> bool {
    if allow_tags && has_known_tagged_literal_prefix(after) {
        return false;
    }
    if after.starts_with('_') {
        return !has_digits
            || !after
                .trim_start_matches('_')
                .starts_with(is_identifier_char);
    }
    after.starts_with(['.', '#', '$']) || (!has_digits && after.starts_with(is_identifier_char))
}

fn has_text_block_opening(rest: &str) -> bool {
    rest.strip_prefix("\"\"\"").is_some_and(|body| {
        let opening = body.trim_start_matches([' ', '\t']);
        opening.starts_with('\n') || opening.starts_with("\r\n")
    })
}

fn scan_string(rest: &str, delimiter: &str, kind: Kind) -> (Kind, usize) {
    let body = &rest[delimiter.len()..];
    let mut token_kind = kind;
    let mut escaped = false;
    for (index, ch) in body.char_indices() {
        match ch {
            '"' if !escaped && body[index..].starts_with(delimiter) => {
                return (token_kind, index + 2 * delimiter.len());
            }
            '\n' | '\r' => {}
            ch if is_disallowed_control(ch) => token_kind = Kind::Invalid,
            _ => {}
        }
        escaped = ch == '\\' && !escaped;
    }
    let unterminated = if kind == Kind::TextBlock {
        Kind::UnterminatedTextBlock
    } else {
        Kind::Invalid
    };
    (unterminated, rest.len())
}

#[cfg(test)]
mod tests {
    use super::{Kind, Token, next_token};
    use test_case::test_case;

    fn assert_token_progress(source: &str) {
        let mut offset = 0;
        loop {
            let Token { kind, span } = next_token(source, offset, false);
            assert_eq!(span.start, offset);
            if kind == Kind::Eof {
                assert_eq!(span, source.len()..source.len());
                break;
            }
            assert!(span.end > offset && source.is_char_boundary(span.end));
            offset = span.end;
        }
    }

    #[test_case(r#""é\"\\\u0041🦀""#; "escaped string")]
    #[test_case("__9_name"; "identifier")]
    #[test_case("-123.004E+005"; "signed exponent")]
    #[test_case("// α\r\n/// β\r\ntrue"; "comments")]
    #[test_case("\"\"\" \t\r\né \\\"\"\"\r\n\"\"\""; "text block")]
    fn every_utf8_truncation_preserves_byte_spans(value: &str) {
        let source = format!("metadata x=[{value}]");
        for end in source.char_indices().map(|(i, _)| i).chain([source.len()]) {
            let prefix = &source[..end];
            assert_token_progress(prefix);
            let result = crate::parse_document(prefix);
            if prefix.is_empty() || end == source.len() {
                assert!(result.is_ok(), "{prefix:?}: {result:?}");
            } else {
                let span = result.unwrap_err().span;
                assert!(prefix.get(span.clone()).is_some(), "{prefix:?}: {span:?}");
                assert!(
                    !span.is_empty() || span.start == end,
                    "{prefix:?}: {span:?}"
                );
            }
        }
    }

    #[test]
    fn rejects_deep_input_at_first_excess_container_after_long_tokens() {
        let prefix = format!("// {}\r\nmetadata x{}=", "é".repeat(4096), "_".repeat(4096));
        let source = format!("{prefix}{}null{}", "[".repeat(4096), "]".repeat(4096));
        assert_token_progress(&source);
        let error = crate::parse_document(&source).unwrap_err();
        let start = prefix.len() + rusty_smithy_ast::MAX_NODE_DEPTH;
        assert_eq!(error.span, start..start + 1);
    }

    fn assert_tokens(cases: &[(&str, Kind, &str)]) {
        let offset = "é".len();
        for &(suffix, kind, lexeme) in cases {
            let source = format!("é{suffix}");
            assert_eq!(
                next_token(&source, offset, false),
                Token {
                    kind,
                    span: offset..offset + lexeme.len(),
                },
                "{suffix:?}",
            );
        }
    }

    #[test]
    fn header_token_spans() {
        assert_tokens(&[
            (" \t x", Kind::Space, " \t "),
            ("\n\r\n", Kind::Newline, "\n"),
            ("\r\n\n", Kind::Newline, "\r\n"),
            ("\r ", Kind::Invalid, "\r"),
            (",,", Kind::Comma, ","),
            (".a", Kind::Dot, "."),
            ("#a", Kind::Hash, "#"),
            ("$a", Kind::Dollar, "$"),
            (":a", Kind::Colon, ":"),
            ("{}", Kind::LeftBrace, "{"),
            ("}a", Kind::RightBrace, "}"),
            ("_9_a.x", Kind::Identifier, "_9_a"),
            ("aé", Kind::Identifier, "a"),
            ("__.", Kind::Invalid, "__"),
            ("9_a.", Kind::Number, "9"),
            ("éa", Kind::Invalid, "é"),
            ("/a", Kind::Invalid, "/"),
            ("", Kind::Eof, ""),
        ]);
    }

    #[test]
    fn raw_comments() {
        assert_tokens(&[
            ("// α\t,\r\n", Kind::Comment, "// α\t,"),
            ("/// α\n", Kind::Documentation, "/// α"),
            ("////", Kind::Documentation, "////"),
            ("//", Kind::Comment, "//"),
            ("// before\0after", Kind::Comment, "// before"),
            ("/// before\rafter", Kind::Documentation, "/// before"),
        ]);
    }

    #[test_case("//\u{10fff}"; "U+10FFF at ABNF limit")]
    #[test_case("//\u{11000}"; "U+11000 above ABNF limit")]
    fn accepts_line_comment_first_scalar(comment: &str) {
        let source = format!("{comment}\n");
        assert_tokens(&[(&source, Kind::Comment, comment)]);
    }

    #[test]
    fn quoted_boundaries() {
        assert_tokens(&[
            ("\"\":", Kind::Quoted, "\"\""),
            (r#""a\"é":"#, Kind::Quoted, r#""a\"é""#),
            (r#""a\\":"#, Kind::Quoted, r#""a\\""#),
            (r#""\q":"#, Kind::Quoted, r#""\q""#),
            ("\"a\r\nb\nc\":", Kind::Quoted, "\"a\r\nb\nc\""),
            ("\"a\rb\":", Kind::Quoted, "\"a\rb\""),
            ("\"a", Kind::Invalid, "\"a"),
            ("\"a\\", Kind::Invalid, "\"a\\"),
            (r#""a\""#, Kind::Invalid, r#""a\""#),
        ]);
    }

    #[test]
    fn metadata_token_spans() {
        assert_tokens(&[
            ("[x", Kind::LeftBracket, "["),
            ("]]", Kind::RightBracket, "]"),
            ("=x", Kind::Equals, "="),
            ("0]", Kind::Number, "0"),
            ("-0//", Kind::Number, "-0"),
            ("-123.004E+005]", Kind::Number, "-123.004E+005"),
            (
                "9e-999999999999999999999999]",
                Kind::Number,
                "9e-999999999999999999999999",
            ),
            ("2147483647. member", Kind::Number, "2147483647"),
            ("1.foo", Kind::Number, "1"),
            ("1é", Kind::Number, "1"),
            ("-]", Kind::Invalid, "-"),
            ("01]", Kind::Invalid, "01"),
            ("-01.2e3]", Kind::Invalid, "-01.2e3"),
            ("9true]", Kind::Number, "9"),
            ("1e2]", Kind::Number, "1e2"),
            ("9.2E-3null]", Kind::Number, "9.2E-3"),
            ("2e]", Kind::Invalid, "2e"),
            ("3E+]", Kind::Invalid, "3E+"),
            ("4e-x]", Kind::Invalid, "4e-"),
        ]);
    }

    #[test]
    fn text_block_boundaries() {
        assert_tokens(&[
            ("\"\"\"\n\"\"\":", Kind::TextBlock, "\"\"\"\n\"\"\""),
            (
                "\"\"\" \t\r\né \\\"\"\" \"\n\"\"\":",
                Kind::TextBlock,
                "\"\"\" \t\r\né \\\"\"\" \"\n\"\"\"",
            ),
            ("\"\"\"é\"\"\":", Kind::Quoted, "\"\""),
            ("\"\"\"\r\"\"\":", Kind::Quoted, "\"\""),
            ("\"\"\" \t\r\"\"\":", Kind::Quoted, "\"\""),
            ("\"\"\" \t\n\"\"\":", Kind::TextBlock, "\"\"\" \t\n\"\"\""),
            ("\"\"\"\n\0\"\"\":", Kind::Invalid, "\"\"\"\n\0\"\"\""),
            ("\"\"\"\n\"\"", Kind::UnterminatedTextBlock, "\"\"\"\n\"\""),
        ]);
    }
}
