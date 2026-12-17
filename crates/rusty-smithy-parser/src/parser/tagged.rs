use base64::prelude::{BASE64_STANDARD, Engine};
use rusty_smithy_ast::{NodeKind, timestamp};

use super::{
    Kind, ParseError, Parser,
    node::{BlockChoices, NodeContext},
};
use crate::lexer::StringTag;
use crate::literal::raw_content;

pub(super) fn invalid_block_opening(start: usize) -> ParseError {
    ParseError {
        span: start..start + 3,
        message: "raw text block must start with a newline",
    }
}

impl Parser<'_> {
    pub(super) fn parse_tagged_literal(
        &mut self,
        depth: usize,
        position: NodeContext,
        choices: &mut BlockChoices,
    ) -> Result<NodeKind, ParseError> {
        let hash = self.advance();
        if self.current.kind != Kind::Identifier {
            self.defer_control_error(self.error("expected tag name after #"))?;
            if self.current.kind != Kind::Invalid || !self.text().starts_with('"') {
                self.current = super::Token {
                    kind: Kind::Hash,
                    span: hash,
                };
            }
            return Ok(NodeKind::String(String::new()));
        }
        let name = self.advance();
        self.skip_space();
        let start = self.current.span.start;
        // A tagged block opener requires a newline.
        if self.source[start..].starts_with("\"\"\"")
            && !self.split_empty_string(position, choices)
            && self.current.kind == Kind::Quoted
        {
            self.defer_control_error(invalid_block_opening(start))?;
            // Skip the malformed block as one value to reach a later version.
            let (_, len) = crate::lexer::scan_text_block(&self.source[start..]);
            self.current.span.end = start + len;
            return Ok(NodeKind::String(String::new()));
        }
        if !matches!(self.current.kind, Kind::Quoted | Kind::TextBlock) {
            self.defer_control_error(self.error("expected string after tag"))?;
            // Parse one non-string body in the same grammar. Leave separators,
            // closing delimiters, and keys to the enclosing parser.
            match self.current.kind {
                kind @ (Kind::Number | Kind::Identifier | Kind::LeftBrace | Kind::LeftBracket)
                    if kind != Kind::Identifier
                        || !self.is_followed_by_colon(self.current.span.end) =>
                {
                    // Preserve member IDs so control recovery can distinguish
                    // a suffix from an adjacent `$key:` on the same line.
                    return self.parse_value_kind(depth, position, choices);
                }
                Kind::Invalid => {}
                _ => {
                    self.current = super::Token {
                        kind: Kind::Hash,
                        span: hash.start..name.end,
                    };
                }
            }
            return Ok(NodeKind::String(String::new()));
        }
        match self.decode_tag(name) {
            Ok(value) => Ok(value),
            Err(error) => {
                self.defer_control_error(error)?;
                Ok(NodeKind::String(String::new()))
            }
        }
    }

    fn decode_tag(&self, name: std::ops::Range<usize>) -> Result<NodeKind, ParseError> {
        let tag = StringTag::from_name(&self.source[name.clone()]);
        let text = self.text();
        let content = raw_content(text)
            .filter(|_| is_valid_raw_text(text))
            .ok_or_else(|| self.error("invalid raw string literal"))?;
        let value = match tag {
            Some(StringTag::Regex) => NodeKind::String(content.replace('\n', "")),
            Some(StringTag::Binary) => NodeKind::String(BASE64_STANDARD.encode(
                binary_bytes(&content).ok_or_else(|| self.error("invalid binary escape"))?,
            )),
            Some(StringTag::Hex) => NodeKind::String(BASE64_STANDARD.encode(
                hex_bytes(&content).ok_or_else(|| self.error("expected hexadecimal byte pairs"))?,
            )),
            Some(StringTag::Timestamp) => NodeKind::Number(
                epoch_seconds(&content).ok_or_else(|| self.error("invalid RFC 3339 timestamp"))?,
            ),
            None => {
                return Err(ParseError {
                    span: name,
                    message: "unknown string tag",
                });
            }
        };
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
    for line in content.split_inclusive('\n') {
        let mut bytes = line.bytes().enumerate();
        while let Some((index, high)) = bytes.next() {
            match high {
                b'#' => break,
                b'/' if is_hex_slash_comment(&line[index..]) => break,
                b' ' | b'\t' | b',' | b'\n' => {}
                _ => result.push(hex_pair(high, bytes.next()?.1)?),
            }
        }
    }
    Some(result)
}

fn is_hex_slash_comment(text: &str) -> bool {
    let Some(body) = text
        .strip_prefix("//")
        .and_then(|body| body.strip_suffix('\n'))
    else {
        return false;
    };
    // Only LineComment restricts the first scalar; DocumentationComment starts with ///.
    body.starts_with('/')
        || body
            .chars()
            .next()
            .is_none_or(|ch| matches!(ch, '\t' | ' '..='.' | '0'..='\u{10fff}'))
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
    let (seconds, fraction) = timestamp::parse_rfc3339(content)?;
    // Fold :60 onto :59 like Java.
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
    use crate::parse_document;
    use crate::parser::parser_2_1;
    use rusty_smithy_ast::{Node, NodeKind, StatementKind};
    use test_case::test_case;

    #[test_case(r#"#hex "ff""#, &NodeKind::String("/w==".into()); "hex blob")]
    #[test_case(r#"#b "\x00""#, &NodeKind::String("AA==".into()); "binary blob")]
    #[test_case(r#"#re "\d""#, &NodeKind::String(r"\d".into()); "raw string")]
    #[test_case(r#"#timestamp "1970-01-01T00:00:01Z""#, &NodeKind::Number("1".into()); "epoch")]
    fn lowers_tagged_assignment(input: &str, expected: &NodeKind) {
        let source = format!("{{ 1. value: T = {input}\n}}");
        let (shape, _) = parser_2_1(&source)
            .with_block_choices(|parser, choices| {
                parser.parse_member_shape("structure", 0, choices)
            })
            .unwrap();
        let value = shape.members()[0].default.as_ref().unwrap();
        assert_eq!(&value.kind, expected);
        assert_eq!(&source[value.span.clone()], input);
    }

    #[test]
    fn lowers_tagged_trait_argument() {
        let mut parser = parser_2_1(r#"apply S @pattern(#re "^\d+$")"#);
        let StatementKind::Apply { traits, .. } = parser.parse_apply().unwrap().kind else {
            panic!("expected apply");
        };
        assert_eq!(
            traits[0].value.as_ref().unwrap().kind,
            NodeKind::String(r"^\d+$".into())
        );
    }

    #[test_case(r#""next""#, "next", ""; "single line")]
    #[test_case(r#""""#, "", ""; "empty key")]
    #[test_case(r#""né\"xt""#, "né\"xt", " // note\n"; "escaped key with trivia before colon")]
    #[test_case("\"\nnext\"", "\nnext", ""; "LF")]
    #[test_case("\"\r\nnext\"", "\nnext", ""; "CRLF")]
    fn lowers_empty_tag_before_adjacent_shorthand_key(
        quoted_key: &str,
        decoded_key: &str,
        trivia: &str,
    ) {
        check_adjacent_pair(
            r#"#re"""#,
            quoted_key,
            decoded_key,
            trivia,
            "0",
            &NodeKind::Number("0".into()),
        );
    }

    fn check_adjacent_pair(
        empty: &str,
        quoted_key: &str,
        decoded_key: &str,
        trivia: &str,
        raw: &str,
        expected: &NodeKind,
    ) {
        let source = format!("apply S @example#data(value:{empty}{quoted_key}{trivia}:{raw})");
        let mut parser = parser_2_1(&source);
        let StatementKind::Apply { traits, .. } = parser.parse_apply().unwrap().kind else {
            panic!("expected apply");
        };
        let NodeKind::Object(entries) = &traits[0].value.as_ref().unwrap().kind else {
            panic!("expected structured trait");
        };
        let [(first, value), (next, second)] = entries.as_slice() else {
            panic!("expected two entries");
        };
        assert_eq!(first.value, "value");
        assert_eq!(value.kind, NodeKind::String(String::new()));
        assert_eq!(&source[value.span.clone()], empty);
        assert_eq!(next.value, decoded_key);
        assert_eq!(&source[next.span.clone()], quoted_key);
        assert_eq!(&source[second.span.clone()], raw);
        assert_eq!(&second.kind, expected);
    }

    #[test_case("#re", "\n", "foo\n"; "empty regex before block")]
    #[test_case("#hex", "\r\n", "foo\r\n"; "empty hex before CRLF block")]
    #[test_case("", "\n", "foo\n"; "ordinary empty string before block")]
    #[test_case("#re", "\n", "foo: bar\n"; "key-like block after empty regex")]
    #[test_case("", "\n", "foo: bar\n"; "key-like block after empty string")]
    #[test_case("#re", "\n", ")\n"; "closing parenthesis inside block")]
    #[test_case("", "\n", "foo: // text"; "comment text before closing quotes")]
    #[test_case("#re", "\n", "foo: [// text"; "unmatched bracket and comment in block")]
    #[test_case("#re", "\n", "foo: \"text"; "unmatched quote in block")]
    fn adjacent_multiline_key_with_block_value(tag: &str, newline: &str, body: &str) {
        let empty = format!("{tag}\"\"");
        let block = format!("\"\"\"{newline}{body}\"\"\"");
        check_adjacent_pair(
            &empty,
            &format!("\"{newline}next\""),
            "\nnext",
            "",
            &block,
            &NodeKind::String(body.replace("\r\n", "\n")),
        );
    }

    #[test_case("#re", "\"next\"", "next"; "regex followed by string")]
    #[test_case("#hex", "\"\nnext\"", "\nnext"; "hex followed by multiline string")]
    #[test_case("#b", "\"\"", ""; "binary followed by empty string")]
    fn empty_tag_before_array_string(tag: &str, quoted: &str, decoded: &str) {
        let empty = format!("{tag}\"\"");
        let source = format!("metadata x=[{empty}{quoted}]");
        let NodeKind::Array(values) = parse_metadata_2_1(&source).unwrap().kind else {
            panic!("expected array");
        };
        let [first, next] = values.as_slice() else {
            panic!("expected two values")
        };
        assert_eq!(first.kind, NodeKind::String(String::new()));
        assert_eq!(&source[first.span.clone()], empty);
        assert_eq!(next.kind, NodeKind::String(decoded.into()));
        assert_eq!(&source[next.span.clone()], quoted);
    }

    #[test_case(r#"#re"""a""""b""#, &["", "a", "", "b"]; "empty strings between values")]
    #[test_case(r##"#re"""a"#b"x""b""##, &["", "a", "eA==", "b"]; "embedded tag without closing delimiter")]
    #[test_case(r##"#re"""a"#b"""""##, &["", "a", "", ""]; "adjacent empty tag and empty string")]
    #[test_case("#re\"\"\"\"#b\"x\"\"b\"\"\"", &["", "", "eA==", "b", ""]; "four opening quotes are two empty values")]
    #[test_case(r##"#re"""a"#b"x", "b""""##, &["", "a", "eA==", "b", ""]; "separator after embedded tag")]
    #[test_case(r#"#re"""status=" "200" " done""""#, &["", "status=", "200", " done", ""]; "separated values before final empty string")]
    #[test_case("#re\"\"\"\na\"b\n\"\"\"\n\"\"\"x\"", &["a\"b", "", "x"]; "complete block before adjacent strings")]
    #[test_case("#re\"\"\"\na\"b\n\"\"\"\n#re\"\"\"\nnext\" \"\"\"\nx: \"y\n\"\"\"", &["a\"b", "", "\nnext", "x: \"y\n"]; "complete block then split tag")]
    #[test_case("#re\"\"\"\nnext\" \"\"\"\nx: \"y\n\"\"\" #re\"\"\"\na\"b\n\"\"\"\n\"\"\"x\"", &["", "\nnext", "x: \"y\n", "a\"b", "", "x"]; "split tag then complete block")]
    fn adjacent_empty_strings_between_array_values(input: &str, expected: &[&str]) {
        let source = format!("metadata x=[{input}]");
        let NodeKind::Array(values) = parse_metadata_2_1(&source).unwrap().kind else {
            panic!("expected array");
        };
        let strings: Vec<_> = values
            .iter()
            .map(|node| node.string_value().unwrap())
            .collect();
        assert_eq!(strings, expected);
    }

    #[test_case("!\n", ""; "punctuation")]
    #[test_case("]\n", ""; "closing bracket")]
    #[test_case("!\n", "0"; "intervening number")]
    #[test_case("// text", ""; "comment text before closing quotes")]
    #[test_case("a: \"b\n", ""; "unmatched quote inside later block")]
    fn multiline_array_string_before_block(body: &str, between: &str) {
        let source = format!("metadata x=[#re\"\"\"\nnext\" {between} \"\"\"\n{body}\"\"\"]");
        let NodeKind::Array(values) = parse_metadata_2_1(&source).unwrap().kind else {
            panic!("expected array");
        };
        let [empty, next, middle @ .., block] = values.as_slice() else {
            panic!("expected adjacent strings and a block")
        };
        assert_eq!(middle.len(), usize::from(!between.is_empty()));
        if let Some(number) = middle.first() {
            assert_eq!(number.kind, NodeKind::Number(between.into()));
        }
        assert_eq!(empty.kind, NodeKind::String(String::new()));
        assert_eq!(next.kind, NodeKind::String("\nnext".into()));
        assert_eq!(block.kind, NodeKind::String(body.into()));
    }

    #[test_case(r#"#re"""next""#, "\"\"\"", "raw text block must start with a newline"; "no colon after adjacent string")]
    #[test_case(r#"#re"""next" other:0"#, "\"\"\"", "raw text block must start with a newline"; "colon beyond next token")]
    #[test_case("#re\"\"\"\"\"\nnext\":0", "\"\"\"", "raw text block must start with a newline"; "text block cannot be a key")]
    #[test_case(r#"[#re"""next":0]"#, "\"\"\"", "raw text block must start with a newline"; "quoted key pattern inside array")]
    #[test_case(r#"#timestamp"""next":0"#, "\"\"", "invalid RFC 3339 timestamp"; "empty timestamp fails at raw string")]
    fn rejects_invalid_adjacent_shorthand_value(input: &str, token: &str, message: &str) {
        let prefix = "apply S @example#data(value:";
        let source = format!("{prefix}{input})");
        let error = parser_2_1(&source).parse_apply().unwrap_err();
        let start = prefix.len() + input.find(token).unwrap();
        assert_eq!(error.span, start..start + token.len());
        assert_eq!(error.message, message);
    }

    #[test]
    fn prefers_closed_tagged_block_in_shorthand() {
        let tagged = "#re\"\"\"\nnext\":0\n\"\"\"";
        let source = format!("apply S @example#data(value:{tagged})");
        let mut parser = parser_2_1(&source);
        let StatementKind::Apply { traits, .. } = parser.parse_apply().unwrap().kind else {
            panic!("expected apply");
        };
        let NodeKind::Object(entries) = &traits[0].value.as_ref().unwrap().kind else {
            panic!("expected structured trait");
        };
        let [(key, value)] = entries.as_slice() else {
            panic!("expected one entry");
        };
        assert_eq!(key.value, "value");
        assert_eq!(value.kind, NodeKind::String("next\":0".into()));
        assert_eq!(&source[value.span.clone()], tagged);
    }

    #[test]
    fn lowers_adjacent_regex_in_structured_trait_array() {
        let source = r#"apply S @example#data(values:[String#re"\d"])"#;
        let mut parser = parser_2_1(source);
        let StatementKind::Apply { traits, .. } = parser.parse_apply().unwrap().kind else {
            panic!("expected apply");
        };
        let NodeKind::Object(entries) = &traits[0].value.as_ref().unwrap().kind else {
            panic!("expected structured trait");
        };
        let NodeKind::Array(values) = &entries[0].1.kind else {
            panic!("expected array");
        };
        let [shape, regex] = values.as_slice() else {
            panic!("expected shape ID and regex");
        };
        assert_eq!(shape.kind, NodeKind::ShapeId("String".into()));
        assert_eq!(&source[shape.span.clone()], "String");
        assert_eq!(regex.kind, NodeKind::String(r"\d".into()));
        assert_eq!(&source[regex.span.clone()], r#"#re"\d""#);
    }

    #[test]
    fn preserves_qualified_id_before_quoted_trait_key() {
        let source = r#"apply S @example#data(value:true#re"next":0)"#;
        let mut parser = parser_2_1(source);
        let StatementKind::Apply { traits, .. } = parser.parse_apply().unwrap().kind else {
            panic!("expected apply");
        };
        let NodeKind::Object(entries) = &traits[0].value.as_ref().unwrap().kind else {
            panic!("expected structured trait");
        };
        let [(_, value), (next, _)] = entries.as_slice() else {
            panic!("expected two entries");
        };
        assert_eq!(value.kind, NodeKind::ShapeId("true#re".into()));
        assert_eq!(&source[value.span.clone()], "true#re");
        assert_eq!(next.value, "next");
        assert_eq!(&source[next.span.clone()], r#""next""#);
    }

    fn parse_metadata_2_1(source: &str) -> Result<Node, ParseError> {
        let mut parser = parser_2_1(source);
        let StatementKind::Metadata { value, .. } = parser.parse_metadata()?.kind else {
            panic!("expected metadata");
        };
        assert_eq!(parser.current.kind, Kind::Eof);
        Ok(value)
    }

    #[test_case("true", r#"#re"x""#, r#""x""#, &["true#re", r#""x""#]; "true before regex")]
    #[test_case("false", "#re \t\"x\"", r#""x""#, &["false#re", r#""x""#]; "false before spaced regex")]
    #[test_case("null", r#"#re"x""#, r#""x""#, &["null#re", r#""x""#]; "null before regex")]
    #[test_case("1e2", r#"#b"x""#, r#""eA==""#, &["1", "e2#b", r#""x""#]; "exponent before binary")]
    #[test_case("String", r#"#re"\n""#, r#""\\n""#, &["String#re", r#""\n""#]; "bare shape ID before regex")]
    #[test_case("String", r#"#b"x""#, r#""eA==""#, &["String#b", r#""x""#]; "bare shape ID before binary")]
    fn lowers_adjacent_tag(first: &str, tagged: &str, ordinary: &str, legacy_spans: &[&str]) {
        let source = format!("metadata x=[{first}{tagged}]");
        let NodeKind::Array(actual) = parse_metadata_2_1(&source).unwrap().kind else {
            panic!("expected array");
        };
        let NodeKind::Array(expected) =
            parse_metadata_2_1(&format!("metadata x=[{first} {ordinary}]"))
                .unwrap()
                .kind
        else {
            panic!("expected array");
        };
        assert_eq!(actual.len(), expected.len());
        assert_eq!(actual[0].kind, expected[0].kind);
        assert_eq!(actual[1].kind, expected[1].kind);
        assert_eq!(&source[actual[0].span.clone()], first);
        assert_eq!(&source[actual[1].span.clone()], tagged);

        let document = parse_document(&source).unwrap();
        let StatementKind::Metadata { value, .. } = &document.statements[0].kind else {
            panic!("expected metadata");
        };
        let NodeKind::Array(legacy) = &value.kind else {
            panic!("expected array");
        };
        let spans: Vec<_> = legacy
            .iter()
            .map(|node| &source[node.span.clone()])
            .collect();
        assert_eq!(spans, legacy_spans);
    }

    #[test_case("true#re$member"; "keyword namespace with qualified member")]
    #[test_case("1e2#b"; "exponent-like namespace without quote")]
    #[test_case(r#"1e2#other"x""#; "exponent-like namespace before unknown tag name")]
    #[test_case(r#"true#regex"x""#; "tag name prefix in qualified ID")]
    #[test_case(r#"true.ns#re"x""#; "dotted namespace before quoted value")]
    #[test_case("String#re"; "tag name without body in qualified ID")]
    #[test_case(r#"{value:String#re "next":0}"#; "qualified ID before quoted object key")]
    fn preserves_qualified_ids(input: &str) {
        let source = format!("metadata x=[{input}]");
        let document = parse_document(&source).unwrap();
        let StatementKind::Metadata { value, .. } = &document.statements[0].kind else {
            panic!("expected metadata");
        };
        assert_eq!(parse_metadata_2_1(&source).unwrap(), *value);
    }

    #[test]
    fn lowers_tag_after_separated_exponent_marker() {
        let source = r#"metadata x=[1 e#re"x"]"#;
        let NodeKind::Array(values) = parse_metadata_2_1(source).unwrap().kind else {
            panic!("expected array");
        };
        let [number, id, regex] = values.as_slice() else {
            panic!("expected number, shape ID, and regex");
        };
        assert_eq!(number.kind, NodeKind::Number("1".into()));
        assert_eq!(id.kind, NodeKind::ShapeId("e".into()));
        assert_eq!(regex.kind, NodeKind::String("x".into()));
    }

    #[test_case(r#"#re"^\d+\"$""#, r#""^\\d+\\\"$""#; "raw regex retains escaped quote")]
    #[test_case("#re \t\"\"\" \r\n  ^\\d  \r\n  +$\r\n  \"\"\"", r#""^\\d+$""#; "regex block strips indentation and joins lines")]
    #[test_case("#re\"\"\"\n  foo\n  \"\"\"", r#""foo""#; "regex block starts with LF")]
    #[test_case("#re \"x\ny\\n\"", r#""xy\\n""#; "quoted regex only strips actual newlines")]
    #[test_case(r#"#b "\x89PNG\015\n\032\n""#, r#""iVBORw0KGgo=""#; "binary png")]
    #[test_case(r#"#b "\a\b\f\n\r\t\v\0\\\"""#, r#""BwgMCg0JCwBcIg==""#; "named byte escapes")]
    #[test_case(r#"#b "\7\77\3770""#, r#""Bz//MA==""#; "octal lengths")]
    #[test_case("#b \"\"\"\r\n  é😀\r\n  \"\"\"", r#""w6nwn5iACg==""#; "binary block preserves utf8 and newline")]
    #[test_case(r#"#hex "89 50 4e 47 0d 0A 1a 0a # png""#, r#""iVBORw0KGgo=""#; "hex png")]
    #[test_case(r#"#hex "ff,00""#, r#""/wA=""#; "comma between hex pairs")]
    #[test_case("#hex \"ff // note\n00\"", r#""/wA=""#; "line comment between hex pairs")]
    #[test_case("#hex \"\"\"\r\n  ff /// note\r\n  00\r\n  \"\"\"", r#""/wA=""#; "documentation comment between hex pairs")]
    #[test_case("#hex \"ff //\u{10fff}\n00\"", r#""/wA=""#; "line comment at first scalar limit")]
    #[test_case("#hex \"ff // \u{11000}\n00\"", r#""/wA=""#; "line comment above limit after space")]
    #[test_case("#hex \"ff ///\u{11000}\n00\"", r#""/wA=""#; "documentation comment above line comment limit")]
    #[test_case("#hex \"ff //\n00\"", r#""/wA=""#; "empty line comment between hex pairs")]
    #[test_case("#hex \"\"\"\n  81 # array\n  c1\tfb\n  \"\"\"", r#""gcH7""#; "hex block resumes after comment")]
    #[test_case("#hex \"# nothing\"", "\"\""; "empty hex")]
    #[test_case(r#"#timestamp "2024-01-01T05:30:00.123999+05:30""#, "1704067200.123"; "offset truncated to millis")]
    #[test_case("#timestamp \"\"\"\n  1969-12-31T23:59:59.9999Z\"\"\"", "-0.001"; "timestamp block before epoch")]
    #[test_case(r#"#timestamp "1969-12-31T23:59:58.2009Z""#, "-1.800"; "negative epoch preserves scale")]
    #[test_case(r#"#timestamp "1969-12-31t19:00:00.0009-05:00""#, "0"; "negative offset truncates to epoch")]
    #[test_case(r#"#timestamp "2016-12-31T23:59:60Z""#, "1483228799"; "leap second")]
    #[test_case(r#"#timestamp "2017-01-01T00:59:60.123456+01:00""#, "1483228799.123"; "leap second with UTC date change")]
    #[test_case(r#"#timestamp "2024-01-01T00:00:00.1234567891Z""#, "1704067200.123"; "unbounded fractional precision")]
    fn lowers_to_ordinary_value(tagged: &str, ordinary: &str) {
        let source = format!("metadata x=[{tagged} {ordinary}]");
        let NodeKind::Array(values) = parse_metadata_2_1(&source).unwrap().kind else {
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
    #[test_case("#re\"\"\"é\"\"\"", "\"\"\"", "raw text block must start with a newline"; "raw text block missing opening newline")]
    #[test_case("#re\"\"\"\r\né\r\n\"\"", "\"\"\"\r\né\r\n\"\"", "expected string after tag"; "raw text block with two quote closer")]
    #[test_case("[#re\"\"\"foo\"\"\"]", "\"\"\"", "raw text block must start with a newline"; "malformed regex block in array")]
    #[test_case(r#"[#re"""status="200" done"""]"#, "\"\"\"", "raw text block must start with a newline"; "malformed regex block with quoted number")]
    #[test_case(r##"[#re"""status="#b"x"" done"""]"##, "\"\"\"", "raw text block must start with a newline"; "malformed regex block with embedded tag")]
    #[test_case(r##"[#re"""status="#b""" done"""]"##, "\"\"\"", "raw text block must start with a newline"; "malformed regex block with embedded empty tag")]
    #[test_case(r##"[#re"""status="#b"x"""]"##, "\"\"\"", "raw text block must start with a newline"; "malformed regex block ending at embedded tag")]
    #[test_case(r#"[#re"""status="[0-9]" done"""]"#, "\"\"\"", "raw text block must start with a newline"; "malformed regex block with character class")]
    #[test_case(r#"[#re"""status="ns#Shape" done"""]"#, "\"\"\"", "raw text block must start with a newline"; "malformed regex block with absolute id")]
    #[test_case(r#"[#re"""status="{a:[true, false]}" done"""]"#, "\"\"\"", "raw text block must start with a newline"; "malformed regex block with nested values")]
    #[test_case(r#"[#b"""status="ok" done"""]"#, "\"\"\"", "raw text block must start with a newline"; "malformed binary block with quoted identifier")]
    #[test_case("[String#re\"\"\"foo\"\"\"]", "\"\"\"", "raw text block must start with a newline"; "malformed block adjacent to shape ID")]
    #[test_case("[#re \t\"\"\" \rfoo\"\"\"]", "\"\"\"", "raw text block must start with a newline"; "bare carriage return after block opener")]
    #[test_case("#re \"x\ry\"", "\"x\ry\"", "invalid raw string literal"; "bare carriage return")]
    #[test_case("#b \"a\\\nb\"", "\"a\\\nb\"", "invalid raw string literal"; "line continuation")]
    #[test_case(r#"#b "\x0""#, r#""\x0""#, "invalid binary escape"; "short hex escape")]
    #[test_case(r#"#b "\xg0""#, r#""\xg0""#, "invalid binary escape"; "nonhex escape")]
    #[test_case(r#"#b "\400""#, r#""\400""#, "invalid binary escape"; "octal overflow")]
    #[test_case(r#"#b "\q""#, r#""\q""#, "invalid binary escape"; "unknown escape")]
    #[test_case("#hex \"abc\"", "\"abc\"", "expected hexadecimal byte pairs"; "odd hex digits")]
    #[test_case("#hex \"a b\"", "\"a b\"", "expected hexadecimal byte pairs"; "split pair")]
    #[test_case("#hex \"f,f\"", "\"f,f\"", "expected hexadecimal byte pairs"; "comma within hex pair")]
    #[test_case("#hex \"f// note\nf\"", "\"f// note\nf\"", "expected hexadecimal byte pairs"; "line comment within hex pair")]
    #[test_case("#hex \"ff // note\"", "\"ff // note\"", "expected hexadecimal byte pairs"; "unterminated hex line comment")]
    #[test_case("#hex \"ff //\u{11000}\n00\"", "\"ff //\u{11000}\n00\"", "expected hexadecimal byte pairs"; "line comment first scalar above limit")]
    #[test_case("#hex \"ff / note\n00\"", "\"ff / note\n00\"", "expected hexadecimal byte pairs"; "single slash between hex pairs")]
    #[test_case("#hex \"é\"", "\"é\"", "expected hexadecimal byte pairs"; "nonhex utf8")]
    #[test_case(r#"[1e+#re"x"]"#, "1e+", "expected node value"; "incomplete positive exponent before tag")]
    #[test_case(r#"[1E-#re"x"]"#, "1E-", "expected node value"; "incomplete negative exponent before tag")]
    #[test_case("{#re \"key\":0}", "#", "expected identifier or quoted key"; "object key")]
    #[test_case("#re\"a\x01b\"", "\"a\x01b\"", "expected string after tag"; "raw control in quoted regex")]
    #[test_case("#re\"\"\"\na\x01b\n\"\"\"", "\"\"\"\na\x01b\n\"\"\"", "expected string after tag"; "raw control in regex block")]
    fn rejects_invalid_tagged_nodes(input: &str, token: &str, message: &str) {
        let prefix = "metadata x=";
        let source = format!("{prefix}{input}");
        let error = parse_metadata_2_1(&source).unwrap_err();
        let start = prefix.len() + input.find(token).unwrap();
        assert_eq!(error.span, start..start + token.len());
        assert_eq!(error.message, message);
    }

    #[test]
    fn preserves_separated_empty_tag_and_ordinary_strings() {
        let source = "metadata x=[#re\"\" \"foo\" \"\"]";
        let NodeKind::Array(values) = parse_metadata_2_1(source).unwrap().kind else {
            panic!("expected array");
        };
        let [empty_tag, quoted, empty_quoted] = values.as_slice() else {
            panic!("expected three strings");
        };
        assert_eq!(empty_tag.kind, NodeKind::String(String::new()));
        assert_eq!(quoted.kind, NodeKind::String("foo".into()));
        assert_eq!(empty_quoted.kind, empty_tag.kind);
    }

    #[test_case("2023-02-29T00:00:00Z"; "invalid day")]
    #[test_case("2024-01-01T24:00:00Z"; "hour overflow")]
    #[test_case("2024-01-01T00:00:00"; "missing zone")]
    #[test_case("2024-01-01T00:00:00+24:00"; "offset overflow")]
    #[test_case("2024-01-01 00:00:00Z"; "space separator")]
    #[test_case("2024-01-01T00:00:60Z"; "misplaced leap second")]
    #[test_case("1970-06-30T23:59:60Z"; "nonexistent leap second")]
    #[test_case("2024-01-01T00:00:00Z\n"; "trailing newline")]
    fn rejects_malformed_timestamp(text: &str) {
        let source = format!("metadata x=#timestamp \"{text}\"");
        let error = parse_metadata_2_1(&source).unwrap_err();
        assert_eq!(error.message, "invalid RFC 3339 timestamp");
        assert_eq!(&source[error.span], format!("\"{text}\""));
    }
}
