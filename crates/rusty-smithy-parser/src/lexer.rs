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
    Colon,
    LeftBrace,
    RightBrace,
    Quoted,
    Invalid,
    Eof,
}

/// Reads one token at a UTF-8 character boundary, including the end of the source.
pub(super) fn next_token(source: &str, offset: usize) -> Token {
    let rest = &source[offset..];
    let (kind, len) = match rest.chars().next() {
        Some(' ' | '\t') => (
            Kind::Space,
            rest.find(|ch| !matches!(ch, ' ' | '\t'))
                .unwrap_or(rest.len()),
        ),
        Some('\n') => (Kind::Newline, 1),
        Some('\r') if rest.starts_with("\r\n") => (Kind::Newline, 2),
        Some('/') if rest.starts_with("//") => {
            let kind = if rest.starts_with("///") {
                Kind::Documentation
            } else {
                Kind::Comment
            };
            (kind, rest.find(is_disallowed_control).unwrap_or(rest.len()))
        }
        Some(ch) if is_identifier_char(ch) => {
            let len = rest
                .find(|ch| !is_identifier_char(ch))
                .unwrap_or(rest.len());
            let kind = if crate::is_valid_identifier(&rest[..len]) {
                Kind::Identifier
            } else {
                Kind::Invalid
            };
            (kind, len)
        }
        Some(',') => (Kind::Comma, 1),
        Some('.') => (Kind::Dot, 1),
        Some('#') => (Kind::Hash, 1),
        Some('$') => (Kind::Dollar, 1),
        Some(':') => (Kind::Colon, 1),
        Some('{') => (Kind::LeftBrace, 1),
        Some('}') => (Kind::RightBrace, 1),
        Some('"') => scan_quoted(rest),
        Some(ch) => (Kind::Invalid, ch.len_utf8()),
        None => (Kind::Eof, 0),
    };
    Token {
        kind,
        span: offset..offset + len,
    }
}

fn is_identifier_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

fn is_disallowed_control(ch: char) -> bool {
    ch < ' ' && ch != '\t'
}

fn scan_quoted(rest: &str) -> (Kind, usize) {
    let mut kind = Kind::Quoted;
    let mut escaped = false;
    for (index, ch) in rest.char_indices().skip(1) {
        match ch {
            '"' if !escaped => return (kind, index + 1),
            '\n' => {}
            '\r' if rest[index..].starts_with("\r\n") => {}
            ch if is_disallowed_control(ch) => kind = Kind::Invalid,
            _ => {}
        }
        escaped = ch == '\\' && !escaped;
    }
    (Kind::Invalid, rest.len())
}

#[cfg(test)]
mod tests {
    use super::{Kind, Token, next_token};

    fn assert_tokens(cases: &[(&str, Kind, &str)]) {
        let offset = "é".len();
        for &(suffix, kind, lexeme) in cases {
            let source = format!("é{suffix}");
            assert_eq!(
                next_token(&source, offset),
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
            ("9_a.", Kind::Invalid, "9_a"),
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

    #[test]
    fn quoted_boundaries() {
        assert_tokens(&[
            ("\"\":", Kind::Quoted, "\"\""),
            (r#""a\"é":"#, Kind::Quoted, r#""a\"é""#),
            (r#""a\\":"#, Kind::Quoted, r#""a\\""#),
            (r#""\q":"#, Kind::Quoted, r#""\q""#),
            ("\"a\r\nb\nc\":", Kind::Quoted, "\"a\r\nb\nc\""),
            ("\"a\rb\":", Kind::Invalid, "\"a\rb\""),
            ("\"a", Kind::Invalid, "\"a"),
            ("\"a\\", Kind::Invalid, "\"a\\"),
            (r#""a\""#, Kind::Invalid, r#""a\""#),
        ]);
    }
}
