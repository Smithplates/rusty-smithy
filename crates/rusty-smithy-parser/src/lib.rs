//! Parse Smithy 2.0 headers, metadata, data shapes, services, resources and operations.

mod lexer;
mod literal;
mod parser;

pub use parser::{ParseError, parse_document};

/// Parse an RFC 3339 timestamp with leap seconds restricted to the end of June or December UTC.
#[must_use]
pub fn parse_rfc3339_timestamp(value: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    use chrono::Datelike as _;

    if !value.is_ascii() || !matches!(value.as_bytes().get(10), Some(b'T' | b't')) {
        return None;
    }
    let instant = chrono::DateTime::parse_from_rfc3339(value).ok()?;
    if instant.timestamp_subsec_millis() >= 1000 {
        let utc = instant.to_utc();
        if utc.timestamp().rem_euclid(86400) != 86399
            || !matches!((utc.month(), utc.day()), (6, 30) | (12, 31))
        {
            return None;
        }
    }
    Some(instant)
}

/// Returns whether the complete input is one Smithy number without whitespace.
#[must_use]
pub fn is_valid_number(value: &str) -> bool {
    let token = lexer::next_token(value, 0);
    token.kind == lexer::Kind::Number && token.span.end == value.len()
}

/// Returns whether `value` matches the Smithy identifier grammar.
///
/// Identifiers start with an ASCII letter or one or more underscores followed
/// by an ASCII letter or digit. Remaining characters may also be underscores.
#[must_use]
pub fn is_valid_identifier(value: &str) -> bool {
    !value.starts_with(|ch: char| ch.is_ascii_digit())
        && !value.trim_start_matches('_').is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Returns whether `value` is an absolute root shape ID.
#[must_use]
pub fn is_valid_absolute_root_id(value: &str) -> bool {
    value.split_once('#').is_some_and(|(namespace, name)| {
        namespace.split('.').all(is_valid_identifier) && is_valid_identifier(name)
    })
}

#[cfg(test)]
mod tests {
    use super::{is_valid_identifier, is_valid_number};
    use test_case::test_case;

    #[test_case("0", true; "zero")]
    #[test_case("-0.0", true; "negative zero")]
    #[test_case("1E+3", true; "positive exponent")]
    #[test_case("-12.3e-4", true; "negative exponent")]
    #[test_case("1e99999999999999999999999", true; "unbounded magnitude")]
    #[test_case("", false; "empty")]
    #[test_case("-", false; "minus only")]
    #[test_case("+1", false; "leading plus")]
    #[test_case("01", false; "leading zero")]
    #[test_case("-00", false; "negative leading zero")]
    #[test_case(".1", false; "missing integer")]
    #[test_case("1.", false; "missing fraction")]
    #[test_case("2e", false; "missing exponent")]
    #[test_case("2e+", false; "incomplete positive exponent")]
    #[test_case("2E-", false; "incomplete negative exponent")]
    #[test_case("1e2#City", false; "adjacent shape id")]
    #[test_case("1true", false; "adjacent boolean")]
    #[test_case(" 1", false; "leading space")]
    #[test_case("1\n", false; "trailing newline")]
    fn numbers_must_consume_the_entire_input(value: &str, expected: bool) {
        assert_eq!(is_valid_number(value), expected);
    }

    #[test]
    fn identifier_grammar() {
        let cases = [
            ("", false),
            ("_", false),
            ("___", false),
            ("a", true),
            ("1", false),
            ("_1", true),
            ("__9_", true),
            ("_a", true),
            ("a_0_Z", true),
            ("a-b", false),
            ("a.b", false),
            ("a\n", false),
            ("é", false),
            ("aé", false),
        ];

        for (value, expected) in cases {
            assert_eq!(is_valid_identifier(value), expected, "{value:?}");
        }
    }
}
