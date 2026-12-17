use std::collections::{BTreeMap, btree_map::Entry};

use rusty_smithy_ast::{Document, Node, NodeKind, StatementKind};

use crate::{Declarations, Diagnostic, DiagnosticKind, Emit, Scope, SourceRange, shape_id};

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
                    if !previous.merge(resolved, true) {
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
    /// Merge applications of the same trait using its Smithy type keyword.
    ///
    /// Concatenate list and set arrays. For other values, retain the original
    /// if both are equal. Return `false` on conflict without changing it.
    #[must_use]
    pub fn merge_trait(&mut self, other: Self, kind: Option<&str>) -> bool {
        self.merge(other, matches!(kind, Some("list" | "set")))
    }

    /// Concatenate arrays when allowed, otherwise retain equal values. Leave conflicts unchanged.
    pub(super) fn merge(&mut self, other: Self, concatenate_arrays: bool) -> bool {
        match (self, other) {
            (Self::Array(previous), Self::Array(values)) if concatenate_arrays => {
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
        let (id, exists, import) = shape_id::resolve(value, scope, shapes);
        if !exists {
            valid = false;
            let kind = match scope {
                Scope::Metadata => DiagnosticKind::UnknownMetadataTarget(id.clone()),
                Scope::File { .. } => DiagnosticKind::UnknownTraitValueTarget(id.clone()),
            };
            emit(Diagnostic {
                kind,
                primary: SourceRange::new(source, span),
                related: import.map(|target| SourceRange::new(source, &target.span)),
            })?;
        }
        Ok::<_, E>(id)
    })?;
    Ok(valid.then_some(value))
}

pub(super) fn has_resolved_ids(node: &Node, scope: Scope<'_>, shapes: &Declarations<'_>) -> bool {
    match &node.kind {
        NodeKind::ShapeId(value) => shape_id::resolve(value, scope, shapes).1,
        NodeKind::Array(values) => values
            .iter()
            .all(|value| has_resolved_ids(value, scope, shapes)),
        NodeKind::Object(entries) => entries
            .iter()
            .all(|(_, value)| has_resolved_ids(value, scope, shapes)),
        _ => true,
    }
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
    match (left, right) {
        (MetadataValue::Number(left), MetadataValue::Number(right)) => {
            are_numbers_equal(left, right)
        }
        (MetadataValue::Array(left), MetadataValue::Array(right)) => {
            left.len() == right.len()
                && left
                    .iter()
                    .zip(right)
                    .all(|(left, right)| are_equal(left, right))
        }
        (MetadataValue::Object(left), MetadataValue::Object(right)) => objects_equal(left, right),
        _ => left == right,
    }
}

pub(super) fn objects_equal(
    left: &BTreeMap<String, MetadataValue>,
    right: &BTreeMap<String, MetadataValue>,
) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|((left_key, left), (right_key, right))| {
                left_key == right_key && are_equal(left, right)
            })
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

    fn magnitude(&self) -> (i128, &str) {
        let digits = self.coefficient.trim_matches('0');
        if digits.is_empty() {
            return (i128::MIN, digits);
        }
        let exponent = if self.exponent.is_empty() {
            0
        } else {
            self.exponent.parse::<i128>().unwrap_or_else(|_| {
                // An exponent this large cannot be offset by the coefficient.
                if self.exponent.starts_with('-') {
                    i128::MIN
                } else {
                    i128::MAX
                }
            })
        };
        // Compare the decimal point position first, then the significant digits.
        (
            exponent.saturating_add(self.power_offset + digits.len() as i128),
            digits,
        )
    }
}

// The lower bound is negative and the upper bound is positive.
pub(super) fn is_number_within_bounds(number: &str, lower: &str, upper: &str) -> bool {
    let number = NumberParts::split(number);
    let bound = NumberParts::split(if number.is_negative { lower } else { upper });
    number.magnitude() <= bound.magnitude()
}

pub(super) fn parse_exact_decimal_i32(number: &str) -> Option<i32> {
    let parts = NumberParts::split(number);
    let digits = parts.coefficient.trim_matches('0');
    if digits.is_empty() {
        return Some(0);
    }
    let exponent = if parts.exponent.is_empty() {
        0
    } else {
        parts.exponent.parse::<i128>().ok()?
    };
    let power = u32::try_from(exponent.checked_add(parts.power_offset)?).ok()?;
    let magnitude = digits
        .parse::<u32>()
        .ok()?
        .checked_mul(10_u32.checked_pow(power)?)?;
    let magnitude = i64::from(magnitude);
    i32::try_from(if parts.is_negative {
        -magnitude
    } else {
        magnitude
    })
    .ok()
}

fn are_numbers_equal(left: &str, right: &str) -> bool {
    if left == right {
        return true;
    }
    let left = NumberParts::split(left);
    let right = NumberParts::split(right);
    let digits = left.coefficient.trim_matches('0');
    if left.is_decimal != right.is_decimal || digits != right.coefficient.trim_matches('0') {
        return false;
    }
    digits.is_empty()
        || (left.is_negative == right.is_negative
            && is_exponent_difference_zero(
                left.exponent,
                right.exponent,
                left.power_offset - right.power_offset,
            ))
}

fn is_exponent_difference_zero(left: &str, right: &str, offset: i128) -> bool {
    // Compare powers digit by digit, without parsing or expanding the exponents.
    let width = left.len().max(right.len());
    let mut carry = offset;
    for (left, right) in exponent_digits(left)
        .zip(exponent_digits(right))
        .take(width)
    {
        carry += left - right;
        if carry % 10 != 0 {
            return false;
        }
        carry /= 10;
    }
    carry == 0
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
    use super::are_numbers_equal;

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
            assert_eq!(are_numbers_equal(left, right), equal, "{left} vs {right}");
            assert_eq!(are_numbers_equal(right, left), equal, "{right} vs {left}");
        }
    }
}
