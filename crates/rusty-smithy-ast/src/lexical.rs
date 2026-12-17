//! Smithy identifier and number syntax shared by text parsers.

/// Returns the leading run of ASCII letters, digits and underscores.
#[must_use]
pub fn identifier_prefix(value: &str) -> &str {
    let end = value
        .find(|ch| !is_identifier_char(ch))
        .unwrap_or(value.len());
    &value[..end]
}

fn is_identifier_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_'
}

/// Returns whether `value` is one complete Smithy identifier.
///
/// Identifiers start with an ASCII letter or one or more underscores followed
/// by an ASCII letter or digit. Remaining characters may also be underscores.
#[must_use]
pub fn is_valid_identifier(value: &str) -> bool {
    !value.starts_with(|ch: char| ch.is_ascii_digit())
        && !value.trim_start_matches('_').is_empty()
        && identifier_prefix(value) == value
}

/// Returns whether `value` is one complete Smithy number without whitespace.
#[must_use]
pub fn is_valid_number(value: &str) -> bool {
    let (len, valid) = number_prefix(value);
    valid && len == value.len()
}

/// Returns the byte length and validity of a leading Smithy IDL number token.
///
/// A dot without a following digit stays separate for member indexes.
/// Array values can be adjacent, so the exponent scan preserves trailing IDs.
#[must_use]
pub fn number_prefix(rest: &str) -> (usize, bool) {
    number_prefix_with_tags(rest, |_| false)
}

/// Scan a number before a possible adjacent tagged literal in the active IDL version.
#[must_use]
pub fn number_prefix_with_tags(rest: &str, starts_tag: impl FnOnce(&str) -> bool) -> (usize, bool) {
    let is_digit = |ch: char| ch.is_ascii_digit();
    let magnitude = rest.strip_prefix('-').unwrap_or(rest);
    let mut tail = magnitude.trim_start_matches(is_digit);
    let int_len = magnitude.len() - tail.len();
    let mut valid = int_len != 0 && !(int_len > 1 && magnitude.starts_with('0'));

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
        if signed_digits.is_some()
            || (has_digits && starts_tag(after))
            || !starts_adjacent_id(after, has_digits)
        {
            tail = after;
            valid &= has_digits;
        }
    }

    (rest.len() - tail.len(), valid)
}

// Prefer an exponent unless it strands ID punctuation or an underscore-only
// identifier. Without digits, keep e/E with an identifier but reject a lone e/E.
fn starts_adjacent_id(after: &str, has_digits: bool) -> bool {
    if after.starts_with('_') {
        return !has_digits
            || !after
                .trim_start_matches('_')
                .starts_with(is_identifier_char);
    }
    after.starts_with(['.', '#', '$']) || (!has_digits && after.starts_with(is_identifier_char))
}
