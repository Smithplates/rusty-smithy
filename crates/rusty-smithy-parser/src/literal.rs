use std::borrow::Cow;
use std::str::Chars;

/// Decodes a quoted or text-block token already validated by the lexer.
pub(super) fn decode_string(text: &str) -> Option<String> {
    let content = raw_content(text)?;
    if content.contains('\\') {
        decode_escapes(&content)
    } else {
        Some(content.into_owned())
    }
}

pub(super) fn raw_content(text: &str) -> Option<Cow<'_, str>> {
    let is_text_block = text.starts_with("\"\"\"");
    let delimiter = if is_text_block { "\"\"\"" } else { "\"" };
    let body = text.strip_prefix(delimiter)?.strip_suffix(delimiter)?;
    let normalized = if body.contains('\r') {
        Cow::Owned(body.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        Cow::Borrowed(body)
    };
    if is_text_block {
        let (_, content) = normalized.split_once('\n')?;
        Some(Cow::Owned(strip_incidental_spaces(content)))
    } else {
        Some(normalized)
    }
}

fn strip_incidental_spaces(content: &str) -> String {
    let (preceding, last) = content.rsplit_once('\n').unwrap_or(("", content));
    let leading_spaces = |line: &str| line.len() - line.trim_start_matches(' ').len();
    let indent = preceding
        .split('\n')
        .filter(|line| !line.trim_start_matches([' ', '\t']).is_empty())
        .map(leading_spaces)
        .fold(leading_spaces(last), usize::min);

    let mut stripped = String::with_capacity(content.len());
    for (index, line) in content.split('\n').enumerate() {
        if index != 0 {
            stripped.push('\n');
        }
        // Only leading ASCII spaces are removed, so the slice stays on a UTF-8 boundary.
        let start = indent.min(leading_spaces(line));
        stripped.push_str(line[start..].trim_end_matches(' '));
    }
    stripped
}

fn decode_escapes(content: &str) -> Option<String> {
    let mut value = String::with_capacity(content.len());
    let mut chars = content.chars();
    while let Some(ch) = chars.next() {
        if ch != '\\' {
            value.push(ch);
            continue;
        }
        value.push(match chars.next()? {
            ch @ ('"' | '\\' | '/') => ch,
            'b' => '\u{0008}',
            'f' => '\u{000C}',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'u' => decode_unicode(&mut chars)?,
            '\n' => continue,
            _ => return None,
        });
    }
    Some(value)
}

fn decode_unicode(chars: &mut Chars<'_>) -> Option<char> {
    let first = read_hex_quad(chars)?;
    if !(0xd800..=0xdbff).contains(&first) {
        return char::from_u32(first);
    }
    while let Some(rest) = chars.as_str().strip_prefix("\\\n") {
        *chars = rest.chars();
    }
    if chars.next()? != '\\' || chars.next()? != 'u' {
        return None;
    }
    let second = read_hex_quad(chars)?;
    if !(0xdc00..=0xdfff).contains(&second) {
        return None;
    }
    let code_point = 0x10000 + ((first - 0xd800) << 10) + (second - 0xdc00);
    char::from_u32(code_point)
}

fn read_hex_quad(chars: &mut Chars<'_>) -> Option<u32> {
    (0..4).try_fold(0, |code, _| Some(code * 16 + chars.next()?.to_digit(16)?))
}

#[cfg(test)]
mod tests {
    use super::decode_string;

    #[test]
    fn decodes_quoted_strings() {
        for (text, expected) in [
            ("\"\"", ""),
            ("\"é\t💧\"", "é\t💧"),
            ("\"a\r\nb\nc\rd\"", "a\nb\nc\nd"),
            ("\"a\\\r\nb\\\nc\\\rd\"", "abcd"),
            (r#""\"\\\/\b\f\n\r\t""#, "\"\\/\x08\x0c\n\r\t"),
            (r#""\u0032\u00E9\uD83D\uDCA7""#, "2é💧"),
            (r#""\uD800\uDC00\uDBFF\uDFFF""#, "\u{10000}\u{10ffff}"),
            ("\"\\uD83D\\\r\n\\uDCA7\"", "💧"),
        ] {
            assert_eq!(decode_string(text).as_deref(), Some(expected), "{text:?}");
        }
    }

    #[test]
    fn strips_text_block_spaces_before_decoding() {
        for (text, expected) in [
            ("\"\"\"\n\"\"\"", ""),
            (
                "\"\"\" \t\r\n    é  \r\n \r\n      好\r\n    \"\"\"",
                "é\n\n  好\n",
            ),
            ("\"\"\"\n    a\n  \"\"\"", "  a\n"),
            ("\"\"\"\n    a\n  \n\"\"\"", "    a\n\n"),
            ("\"\"\"\n    foo\n\t\n    bar\n    \"\"\"", "foo\n\t\nbar\n"),
            (
                "\"\"\"\n    foo\n \t \n    bar\n    \"\"\"",
                "foo\n\t\nbar\n",
            ),
            ("\"\"\"\n    foo\n  \t\"\"\"", "  foo\n\t"),
            ("\"\"\"\n    a\n      b\"\"\"", "a\n  b"),
            ("\"\"\"\n  \ta\t \n  \"\"\"", "\ta\t\n"),
            ("\"\"\"\r\n  a \\\r\n  b\\u0020 \r\n  \"\"\"", "a b \n"),
            ("\"\"\"\n  a\\n  b\\\"\"\"!\"\"\"", "a\n  b\"\"\"!"),
        ] {
            assert_eq!(decode_string(text).as_deref(), Some(expected), "{text:?}");
        }
    }

    #[test]
    fn rejects_malformed_literals() {
        for text in [
            r#""\q""#,
            r#""\u12""#,
            r#""\u12xz""#,
            r#""\uD800""#,
            r#""\uDC00""#,
            r#""\uD800\u0000""#,
            "\"\"\"no newline\"\"\"",
            "\"\"\"\nno close",
            "\"\"\"\n\\q\"\"\"",
        ] {
            assert_eq!(decode_string(text), None, "{text:?}");
        }
    }
}
