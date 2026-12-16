//! Parse Smithy 2.0 headers, metadata, simple shapes and structures into an owned document.

mod lexer;
mod literal;
mod parser;

pub use parser::{ParseError, parse_document};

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

#[cfg(test)]
mod tests {
    use super::{is_valid_identifier, is_valid_number};

    #[test]
    fn numbers_must_consume_the_entire_input() {
        for valid in ["0", "-0.0", "1E+3", "-12.3e-4", "1e99999999999999999999999"] {
            assert!(is_valid_number(valid), "{valid:?}");
        }
        for invalid in [
            "", "-", "+1", "01", "-00", ".1", "1.", "2e", "2e+", "2E-", "1e2#City", "1true", " 1",
            "1\n",
        ] {
            assert!(!is_valid_number(invalid), "{invalid:?}");
        }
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
