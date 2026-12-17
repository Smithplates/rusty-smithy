use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, btree_map::Entry};

use rusty_smithy_ast::{Document, Node, NodeKind, StatementKind};

use crate::{Declarations, Diagnostic, DiagnosticKind, Emit, Scope, ShapeId, SourceRange};

/// A resolved node in metadata or a trait application.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MetadataValue {
    /// Decoded text or a resolved absolute shape ID.
    String(String),
    /// Original number lexeme. Metadata merging compares numbers separately.
    Number(String),
    /// `true` or `false`.
    Boolean(bool),
    /// `null`.
    Null,
    /// Elements in input order.
    Array(Vec<Self>),
    /// Values keyed by literal name.
    Object(BTreeMap<String, Self>),
}

pub(super) fn assemble_metadata<E>(
    files: &[(&str, &Document)],
    shapes: &Declarations<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<BTreeMap<String, MetadataValue>, E> {
    let mut metadata = BTreeMap::new();
    for &(source, document) in files {
        for statement in &document.statements {
            let StatementKind::Metadata { key, value } = &statement.kind else {
                continue;
            };
            let Some(resolved) = resolve_node(source, value, Scope::Metadata, shapes, emit)? else {
                // An invalid value cannot establish a definition or cause a conflict.
                continue;
            };
            match metadata.entry(key.value.as_str()) {
                Entry::Vacant(entry) => {
                    let _ = entry.insert((resolved, source, &value.span));
                }
                Entry::Occupied(mut entry) => {
                    let (previous, first_source, first_span) = entry.get_mut();
                    if !previous.merge(resolved) {
                        emit(Diagnostic {
                            kind: DiagnosticKind::MetadataConflict(key.value.clone()),
                            primary: SourceRange::new(source, &value.span),
                            related: Some(SourceRange::new(first_source, first_span)),
                        })?;
                    }
                }
            }
        }
    }
    Ok(metadata
        .into_iter()
        .map(|(key, (value, _, _))| (key.to_owned(), value))
        .collect())
}

impl MetadataValue {
    /// Concatenate arrays or retain equal values. Return `false` on conflict
    /// and leave the original value unchanged.
    pub fn merge(&mut self, other: Self) -> bool {
        match (self, other) {
            (Self::Array(previous), Self::Array(values)) => {
                previous.extend(values);
                true
            }
            (previous, value) => are_equal(previous, &value),
        }
    }
}

pub(super) fn resolve_node<E>(
    source: &str,
    node: &Node,
    scope: Scope<'_>,
    shapes: &Declarations<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<Option<MetadataValue>, E> {
    let mut valid = true;
    let value = lower_node(node, &mut |value, span| {
        let (id, _) = ShapeId::split(value).resolve(scope, shapes);
        if !ShapeId::split(&id).exists(shapes) {
            valid = false;
            let kind = match scope {
                Scope::Metadata => DiagnosticKind::UnknownMetadataTarget(id.clone()),
                Scope::File { .. } => DiagnosticKind::UnknownTraitValueTarget(id.clone()),
            };
            emit(Diagnostic {
                kind,
                primary: SourceRange::new(source, span),
                related: None,
            })?;
        }
        Ok::<_, E>(id)
    })?;
    Ok(valid.then_some(value))
}

fn lower_node<E>(
    node: &Node,
    resolve: &mut impl FnMut(&str, &std::ops::Range<usize>) -> Result<String, E>,
) -> Result<MetadataValue, E> {
    Ok(match &node.kind {
        NodeKind::String(value) => MetadataValue::String(value.clone()),
        NodeKind::Number(value) => MetadataValue::Number(value.clone()),
        NodeKind::Boolean(value) => MetadataValue::Boolean(*value),
        NodeKind::Null => MetadataValue::Null,
        NodeKind::ShapeId(value) => MetadataValue::String(resolve(value, &node.span)?),
        NodeKind::Array(values) => MetadataValue::Array(
            values
                .iter()
                .map(|value| lower_node(value, resolve))
                .collect::<Result<_, _>>()?,
        ),
        NodeKind::Object(entries) => MetadataValue::Object(
            entries
                .iter()
                .map(|(key, value)| Ok((key.value.clone(), lower_node(value, resolve)?)))
                .collect::<Result<_, E>>()?,
        ),
    })
}

pub(super) fn are_equal(left: &MetadataValue, right: &MetadataValue) -> bool {
    compare_values(left, right).is_eq()
}

pub(super) fn compare_values(left: &MetadataValue, right: &MetadataValue) -> Ordering {
    use MetadataValue::{Array, Boolean, Null, Number, Object, String};

    match (left, right) {
        (Number(left), Number(right)) => compare_number_nodes(left, right),
        (Array(left), Array(right)) => left
            .iter()
            .zip(right)
            .map(|(left, right)| compare_values(left, right))
            .find(|order| !order.is_eq())
            .unwrap_or_else(|| left.len().cmp(&right.len())),
        (Object(left), Object(right)) => left
            .iter()
            .zip(right)
            .map(|((left_key, left), (right_key, right))| {
                left_key
                    .cmp(right_key)
                    .then_with(|| compare_values(left, right))
            })
            .find(|order| !order.is_eq())
            .unwrap_or_else(|| left.len().cmp(&right.len())),
        (String(left), String(right)) => left.cmp(right),
        (Boolean(left), Boolean(right)) => left.cmp(right),
        _ => {
            let kind = |value: &MetadataValue| match value {
                Null => 0,
                Boolean(_) => 1,
                Number(_) => 2,
                String(_) => 3,
                Array(_) => 4,
                Object(_) => 5,
            };
            kind(left).cmp(&kind(right))
        }
    }
}

#[derive(Debug)]
struct NumberParts<'a> {
    is_decimal: bool,
    is_negative: bool,
    coefficient: String,
    exponent: &'a str,
    power_offset: i128,
}

impl<'a> NumberParts<'a> {
    fn split(number: &'a str) -> Self {
        let (mantissa, exponent) = number.split_once(['e', 'E']).unwrap_or((number, ""));
        let is_decimal = !exponent.is_empty() || mantissa.contains('.');
        let unsigned = mantissa.strip_prefix('-').unwrap_or(mantissa);
        let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
        let coefficient = [whole, fraction].concat();
        let without_trailing_zeros = coefficient.trim_end_matches('0');
        let trailing_zeros = coefficient.len() - without_trailing_zeros.len();
        Self {
            is_decimal,
            is_negative: mantissa.starts_with('-'),
            coefficient,
            exponent,
            power_offset: trailing_zeros as i128 - fraction.len() as i128,
        }
    }
}

fn compare_number_nodes(left: &str, right: &str) -> Ordering {
    if left == right {
        return Ordering::Equal;
    }
    let left = NumberParts::split(left);
    let right = NumberParts::split(right);
    left.is_decimal
        .cmp(&right.is_decimal)
        .then_with(|| left.compare(&right))
}

pub(super) fn compare_numbers(left: &str, right: &str) -> Ordering {
    NumberParts::split(left).compare(&NumberParts::split(right))
}

/// Render a valid Smithy number for string comparisons without changing its value.
pub(super) fn number_text(number: &str) -> Cow<'_, str> {
    if !number.contains(['.', 'e', 'E']) {
        return Cow::Borrowed(if number == "-0" { "0" } else { number });
    }

    let parts = NumberParts::split(number);
    let digits = parts.coefficient.trim_matches('0');
    if digits.is_empty() {
        return Cow::Borrowed("0.0");
    }

    let sign = if parts.is_negative { "-" } else { "" };
    let exponent = offset_exponent(
        parts.exponent,
        parts.power_offset + digits.len() as i128 - 1,
    );
    let text = if let Ok(adjusted @ -3..=6) = exponent.parse::<isize>() {
        let point = adjusted + 1;
        if point <= 0 {
            format!("{sign}0.{}{digits}", "0".repeat(point.unsigned_abs()))
        } else {
            let point = point.unsigned_abs();
            if point >= digits.len() {
                format!("{sign}{digits}{}.0", "0".repeat(point - digits.len()))
            } else {
                let (whole, fraction) = digits.split_at(point);
                format!("{sign}{whole}.{fraction}")
            }
        }
    } else {
        let (first, rest) = digits.split_at(1);
        let decimal_point = if rest.is_empty() { "" } else { "." };
        let exponent_sign = if exponent.starts_with('-') { "" } else { "+" };
        format!("{sign}{first}{decimal_point}{rest}E{exponent_sign}{exponent}")
    };
    Cow::Owned(text)
}

impl NumberParts<'_> {
    fn compare(&self, other: &Self) -> Ordering {
        let left = self.coefficient.trim_matches('0');
        let right = other.coefficient.trim_matches('0');
        let sign = |negative, zero| {
            if zero {
                0
            } else if negative {
                -1
            } else {
                1
            }
        };
        let a = sign(self.is_negative, left.is_empty());
        let b = sign(other.is_negative, right.is_empty());
        if a != b || a == 0 {
            return a.cmp(&b);
        }
        // Compare decimal point positions, then significant digits.
        let offset =
            self.power_offset + left.len() as i128 - other.power_offset - right.len() as i128;
        let magnitude =
            compare_powers(self.exponent, other.exponent, offset).then_with(|| left.cmp(right));
        if self.is_negative {
            magnitude.reverse()
        } else {
            magnitude
        }
    }
}

fn offset_exponent(exponent: &str, offset: i128) -> String {
    // The input exponent can exceed every fixed-width integer type.
    let negative = compare_powers(exponent, "", offset).is_lt();
    let sign = if negative { -1 } else { 1 };
    let mut carry = sign * offset;
    let mut reversed = String::new();
    for (index, digit) in exponent_digits(exponent).enumerate() {
        if index >= exponent.len() && carry == 0 {
            break;
        }
        carry += sign * digit;
        let remainder = u8::try_from(carry.rem_euclid(10)).expect("remainder is a decimal digit");
        reversed.push(char::from(b'0' + remainder));
        carry = carry.div_euclid(10);
    }
    let digits = reversed.trim_end_matches('0');
    if digits.is_empty() {
        "0".into()
    } else {
        let prefix = negative.then_some('-');
        prefix.into_iter().chain(digits.chars().rev()).collect()
    }
}

fn compare_powers(left: &str, right: &str, offset: i128) -> Ordering {
    // Compare powers digit by digit, without parsing or expanding the exponents.
    let width = left.len().max(right.len());
    let mut carry = offset;
    let mut nonzero = false;
    for (left, right) in exponent_digits(left)
        .zip(exponent_digits(right))
        .take(width)
    {
        carry += left - right;
        nonzero |= carry % 10 != 0;
        carry = carry.div_euclid(10);
    }
    carry.cmp(&0).then(nonzero.cmp(&false))
}

fn exponent_digits(exponent: &str) -> impl Iterator<Item = i128> {
    let sign = if exponent.starts_with('-') { -1 } else { 1 };
    exponent
        .trim_start_matches(['+', '-'])
        .bytes()
        .rev()
        .map(move |digit| sign * (i128::from(digit) - i128::from(b'0')))
        .chain(std::iter::repeat(0))
}

#[cfg(test)]
mod tests {
    use super::compare_number_nodes;

    #[test]
    fn compares_numbers_exactly() {
        for (left, right, equal) in [
            ("1", "1.0", false),
            ("1.0", "1.00", true),
            ("1.00", "1e0", true),
            ("10.0", "1E+01", true),
            ("0.01", "10e-3", true),
            ("-1.0", "1e0", false),
            ("-0", "0", true),
            ("0", "-0.00", false),
            ("-0.0", "0e-10", true),
            ("9007199254740992", "9007199254740993", false),
            ("9007199254740992.0", "9007199254740993.0", false),
            ("1.000000000000000001", "1.000000000000000002", false),
            (
                "10e999999999999999999999999999999999999999",
                "1e1000000000000000000000000000000000000000",
                true,
            ),
            (
                "0.1e-999999999999999999999999999999999999999",
                "1e-1000000000000000000000000000000000000000",
                true,
            ),
            (
                "1e999999999999999999999999999999999999999",
                "1e1000000000000000000000000000000000000000",
                false,
            ),
        ] {
            assert_eq!(
                compare_number_nodes(left, right).is_eq(),
                equal,
                "{left} vs {right}"
            );
            assert_eq!(
                compare_number_nodes(right, left).is_eq(),
                equal,
                "{right} vs {left}"
            );
        }
    }
}
