//! Parse Smithy 2.0 headers, metadata, data shapes, services, resources and operations.

mod lexer;
mod literal;
mod parser;

pub use parser::{ParseError, parse_document};
pub use rusty_smithy_ast::{is_valid_absolute_root_id, is_valid_identifier};

// UTC insertion dates from IERS Bulletin C 72:
// https://hpiers.obspm.fr/iers/bul/bulc/Leap_Second.dat
const POSITIVE_LEAP_SECONDS: [(i32, u32, u32); 27] = [
    (1972, 6, 30),
    (1972, 12, 31),
    (1973, 12, 31),
    (1974, 12, 31),
    (1975, 12, 31),
    (1976, 12, 31),
    (1977, 12, 31),
    (1978, 12, 31),
    (1979, 12, 31),
    (1981, 6, 30),
    (1982, 6, 30),
    (1983, 6, 30),
    (1985, 6, 30),
    (1987, 12, 31),
    (1989, 12, 31),
    (1990, 12, 31),
    (1992, 6, 30),
    (1993, 6, 30),
    (1994, 6, 30),
    (1995, 12, 31),
    (1997, 6, 30),
    (1998, 12, 31),
    (2005, 12, 31),
    (2008, 12, 31),
    (2012, 6, 30),
    (2015, 6, 30),
    (2016, 12, 31),
];

/// Parse an RFC 3339 timestamp, accepting leap seconds only at recorded UTC insertions.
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
            || !POSITIVE_LEAP_SECONDS.contains(&(utc.year(), utc.month(), utc.day()))
        {
            return None;
        }
    }
    Some(instant)
}

/// Returns whether the complete input is one Smithy number without whitespace.
#[must_use]
pub fn is_valid_number(value: &str) -> bool {
    let token = lexer::next_token(value, 0, false);
    token.kind == lexer::Kind::Number && token.span.end == value.len()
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
