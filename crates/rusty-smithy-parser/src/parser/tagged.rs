use base64::prelude::{BASE64_STANDARD, Engine};
use chrono::{DateTime, Datelike};
use rusty_smithy_ast::NodeKind;

use super::{Kind, ParseError, Parser};
use crate::literal::raw_content;

impl Parser<'_> {
    pub(super) fn parse_tagged_literal(&mut self) -> Result<NodeKind, ParseError> {
        let _ = self.advance();
        let name = self.expect(Kind::Identifier, "expected tag name after #")?;
        let tag = &self.source[name.clone()];
        self.skip_space();
        if !matches!(self.current.kind, Kind::Quoted | Kind::TextBlock) {
            return Err(self.error("expected string after tag"));
        }
        let text = self.text();
        let content = raw_content(text)
            .filter(|_| is_valid_raw_text(text))
            .ok_or_else(|| self.error("invalid raw string literal"))?;
        let value = match tag {
            "re" => NodeKind::String(content.replace('\n', "")),
            "b" => NodeKind::String(BASE64_STANDARD.encode(
                binary_bytes(&content).ok_or_else(|| self.error("invalid binary escape"))?,
            )),
            "hex" => NodeKind::String(BASE64_STANDARD.encode(
                hex_bytes(&content).ok_or_else(|| self.error("expected hexadecimal byte pairs"))?,
            )),
            "timestamp" => NodeKind::Number(
                epoch_seconds(&content).ok_or_else(|| self.error("invalid RFC 3339 timestamp"))?,
            ),
            _ => {
                return Err(ParseError {
                    span: name,
                    message: "unknown string tag",
                });
            }
        };
        let _ = self.advance();
        Ok(value)
    }
}

// The shared lexer allows ordinary line continuations and bare CR. RawQuotedChar does not.
fn is_valid_raw_text(text: &str) -> bool {
    let mut chars = text.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if matches!(chars.next(), Some('\r' | '\n' | '\x7f')) => return false,
            '\r' if chars.next() != Some('\n') => return false,
            _ => {}
        }
    }
    true
}

fn hex_pair(high: u8, low: u8) -> Option<u8> {
    let digit = |b: u8| char::from(b).to_digit(16);
    u8::try_from(digit(high)? * 16 + digit(low)?).ok()
}

fn hex_bytes(content: &str) -> Option<Vec<u8>> {
    let mut result = Vec::new();
    for line in content.split('\n') {
        let mut bytes = line.bytes();
        while let Some(high) = bytes.next() {
            match high {
                b'#' => break,
                b' ' | b'\t' => {}
                _ => result.push(hex_pair(high, bytes.next()?)?),
            }
        }
    }
    Some(result)
}

fn binary_bytes(content: &str) -> Option<Vec<u8>> {
    let mut result = Vec::with_capacity(content.len());
    let mut bytes = content.bytes().peekable();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            result.push(byte);
            continue;
        }
        result.push(match bytes.next()? {
            b'x' => hex_pair(bytes.next()?, bytes.next()?)?,
            first @ b'0'..=b'7' => {
                let mut octal = first - b'0';
                for _ in 0..2 {
                    let Some(next) = bytes.next_if(|b| matches!(b, b'0'..=b'7')) else {
                        break;
                    };
                    octal = octal.checked_mul(8)? + (next - b'0');
                }
                octal
            }
            ch @ (b'\\' | b'"') => ch,
            b'a' => 7,
            b'b' => 8,
            b'f' => 12,
            b'n' => b'\n',
            b'r' => b'\r',
            b't' => b'\t',
            b'v' => 11,
            _ => return None,
        });
    }
    Some(result)
}

fn epoch_seconds(content: &str) -> Option<String> {
    if !content.is_ascii() || !matches!(content.as_bytes().get(10), Some(b'T' | b't')) {
        return None;
    }
    let instant = DateTime::parse_from_rfc3339(content).ok()?.to_utc();
    let seconds = instant.timestamp();
    let fraction = instant.timestamp_subsec_millis();
    // Chrono represents :60 as :59 plus an extra second. Fold it onto :59 like Java.
    if fraction >= 1000
        && (seconds.rem_euclid(86400) != 86399
            || !matches!((instant.month(), instant.day()), (6, 30) | (12, 31)))
    {
        return None;
    }
    let millis = seconds * 1000 + i64::from(fraction % 1000);
    if millis % 1000 == 0 {
        return Some(seconds.to_string());
    }
    let sign = if millis < 0 { "-" } else { "" };
    let magnitude = millis.unsigned_abs();
    Some(format!(
        "{sign}{}.{:03}",
        magnitude / 1000,
        magnitude % 1000
    ))
}

#[cfg(test)]
mod tests {
    use super::{Kind, ParseError};
    use crate::parser::preview;
    use rusty_smithy_ast::{Node, NodeKind, StatementKind};
    use test_case::test_case;

    #[test_case(r#"#hex "ff""#, &NodeKind::String("/w==".into()); "hex blob")]
    #[test_case(r#"#b "\x00""#, &NodeKind::String("AA==".into()); "binary blob")]
    #[test_case(r#"#re "\d""#, &NodeKind::String(r"\d".into()); "raw string")]
    #[test_case(r#"#timestamp "1970-01-01T00:00:01Z""#, &NodeKind::Number("1".into()); "epoch")]
    fn lowers_tagged_assignment(input: &str, expected: &NodeKind) {
        let source = format!("{{ 1. value: T = {input}\n}}");
        let (shape, _) = preview(&source).parse_member_shape("structure").unwrap();
        let value = shape.members()[0].default.as_ref().unwrap();
        assert_eq!(&value.kind, expected);
        assert_eq!(&source[value.span.clone()], input);
    }

    #[test]
    fn lowers_tagged_trait_argument() {
        let mut parser = preview(r#"apply S @pattern(#re "^\d+$")"#);
        let StatementKind::Apply { traits, .. } = parser.parse_apply().unwrap().kind else {
            panic!("expected apply");
        };
        assert_eq!(
            traits[0].value.as_ref().unwrap().kind,
            NodeKind::String(r"^\d+$".into())
        );
    }

    fn preview_metadata(source: &str) -> Result<Node, ParseError> {
        let mut parser = preview(source);
        let StatementKind::Metadata { value, .. } = parser.parse_metadata()?.kind else {
            panic!("expected metadata");
        };
        assert_eq!(parser.current.kind, Kind::Eof);
        Ok(value)
    }

    #[test_case(r#"#re"^\d+\"$""#, r#""^\\d+\\\"$""#; "raw regex retains escaped quote")]
    #[test_case("#re \t\"\"\" \r\n  ^\\d  \r\n  +$\r\n  \"\"\"", r#""^\\d+$""#; "regex block strips indentation and joins lines")]
    #[test_case("#re \"x\ny\\n\"", r#""xy\\n""#; "quoted regex only strips actual newlines")]
    #[test_case(r#"#b "\x89PNG\015\n\032\n""#, r#""iVBORw0KGgo=""#; "binary png")]
    #[test_case(r#"#b "\a\b\f\n\r\t\v\0\\\"""#, r#""BwgMCg0JCwBcIg==""#; "named byte escapes")]
    #[test_case(r#"#b "\7\77\3770""#, r#""Bz//MA==""#; "octal lengths")]
    #[test_case("#b \"\"\"\r\n  é😀\r\n  \"\"\"", r#""w6nwn5iACg==""#; "binary block preserves utf8 and newline")]
    #[test_case(r#"#hex "89 50 4e 47 0d 0A 1a 0a # png""#, r#""iVBORw0KGgo=""#; "hex png")]
    #[test_case("#hex \"\"\"\n  81 # array\n  c1\tfb\n  \"\"\"", r#""gcH7""#; "hex block resumes after comment")]
    #[test_case("#hex \"# nothing\"", "\"\""; "empty hex")]
    #[test_case(r#"#timestamp "2024-01-01T05:30:00.123999+05:30""#, "1704067200.123"; "offset truncated to millis")]
    #[test_case("#timestamp \"\"\"\n  1969-12-31T23:59:59.9999Z\"\"\"", "-0.001"; "timestamp block before epoch")]
    #[test_case(r#"#timestamp "1969-12-31T23:59:58.2009Z""#, "-1.800"; "negative epoch preserves scale")]
    #[test_case(r#"#timestamp "1969-12-31t19:00:00.0009-05:00""#, "0"; "negative offset truncates to epoch")]
    #[test_case(r#"#timestamp "2016-12-31T23:59:60Z""#, "1483228799"; "leap second")]
    #[test_case(r#"#timestamp "2024-01-01T00:00:00.1234567891Z""#, "1704067200.123"; "unbounded fractional precision")]
    fn lowers_to_ordinary_value(tagged: &str, ordinary: &str) {
        let source = format!("metadata x=[{tagged} {ordinary}]");
        let NodeKind::Array(values) = preview_metadata(&source).unwrap().kind else {
            panic!("expected array");
        };
        let [actual, expected] = values.as_slice() else {
            panic!("expected two values");
        };
        assert_eq!(actual.kind, expected.kind);
        assert_eq!(&source[actual.span.clone()], tagged);
    }

    #[test_case("#other \"x\"", "other", "unknown string tag"; "unknown tag")]
    #[test_case("# re \"x\"", " ", "expected tag name after #"; "space before name")]
    #[test_case("#re\n\"x\"", "\n", "expected string after tag"; "newline before quote")]
    #[test_case("#re \"x\ry\"", "\"x\ry\"", "invalid raw string literal"; "bare carriage return")]
    #[test_case("#b \"a\\\nb\"", "\"a\\\nb\"", "invalid raw string literal"; "line continuation")]
    #[test_case(r#"#b "\x0""#, r#""\x0""#, "invalid binary escape"; "short hex escape")]
    #[test_case(r#"#b "\xg0""#, r#""\xg0""#, "invalid binary escape"; "nonhex escape")]
    #[test_case(r#"#b "\400""#, r#""\400""#, "invalid binary escape"; "octal overflow")]
    #[test_case(r#"#b "\q""#, r#""\q""#, "invalid binary escape"; "unknown escape")]
    #[test_case("#hex \"abc\"", "\"abc\"", "expected hexadecimal byte pairs"; "odd hex digits")]
    #[test_case("#hex \"a b\"", "\"a b\"", "expected hexadecimal byte pairs"; "split pair")]
    #[test_case("#hex \"é\"", "\"é\"", "expected hexadecimal byte pairs"; "nonhex utf8")]
    #[test_case("{#re \"key\":0}", "#", "expected identifier or quoted key"; "object key")]
    fn rejects_invalid_tagged_nodes(input: &str, token: &str, message: &str) {
        let source = format!("metadata x={input}");
        let error = preview_metadata(&source).unwrap_err();
        assert_eq!(error.message, message);
        assert_eq!(&source[error.span], token);
    }

    #[test_case("2023-02-29T00:00:00Z"; "invalid day")]
    #[test_case("2024-01-01T24:00:00Z"; "hour overflow")]
    #[test_case("2024-01-01T00:00:00"; "missing zone")]
    #[test_case("2024-01-01T00:00:00+24:00"; "offset overflow")]
    #[test_case("2024-01-01 00:00:00Z"; "space separator")]
    #[test_case("2024-01-01T00:00:60Z"; "misplaced leap second")]
    #[test_case("2024-01-01T00:00:00Z\n"; "trailing newline")]
    fn rejects_malformed_timestamp(text: &str) {
        let source = format!("metadata x=#timestamp \"{text}\"");
        let error = preview_metadata(&source).unwrap_err();
        assert_eq!(error.message, "invalid RFC 3339 timestamp");
        assert_eq!(&source[error.span], format!("\"{text}\""));
    }
}
