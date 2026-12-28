use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, btree_map::Entry};
use std::sync::Arc;

use rusty_smithy_ast::{Document, MAX_NODE_DEPTH, Node, NodeKind, SpannedText, StatementKind};
use rusty_smithy_parser::is_valid_number;

use crate::{Declarations, Diagnostic, DiagnosticKind, Emit, Model, Scope, SourceRange, shape_id};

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

#[derive(Clone, Copy)]
pub(super) enum NodeIssue<'a> {
    Depth,
    Number(&'a str),
}

pub(super) enum NodeStep<'a> {
    Field(&'a str),
    Index(usize),
}

#[derive(Clone)]
pub(super) enum GapStep {
    Field(Arc<str>),
    Index(usize),
}

pub(super) struct LoweredNode {
    pub value: MetadataValue,
    // Gaps never contribute to a merged value, even when we retain the root spelling.
    pub gaps: Vec<Vec<GapStep>>,
    pub malformed: bool,
}

impl LoweredNode {
    pub(super) fn known_root(&self) -> Option<&MetadataValue> {
        (!self.malformed && !self.gaps.iter().any(Vec::is_empty)).then_some(&self.value)
    }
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
            let Some(resolved) = resolve_node(
                source,
                value,
                Scope::Metadata,
                shapes,
                if is_event_rule_key(&key.value) {
                    IdContext::KeepSpelling
                } else {
                    IdContext::Required
                },
                emit,
            )?
            else {
                // An invalid value cannot establish a definition or cause a conflict.
                continue;
            };
            check_event_rules(&key.value, &resolved, |index, kind| {
                let span = match &value.kind {
                    NodeKind::Array(items) => items.get(index).map(|item| &item.span),
                    _ => None,
                };
                emit(Diagnostic {
                    kind,
                    primary: SourceRange::new(source, span.unwrap_or(&value.span)),
                    related: None,
                })
            })?;
            match metadata.entry(key.value.as_str()) {
                Entry::Vacant(entry) => {
                    let _ = entry.insert((resolved, source, &value.span));
                }
                Entry::Occupied(mut entry) => {
                    let (previous, first_source, first_span) = entry.get_mut();
                    if previous.merge(resolved, true).is_err() {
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

impl Model {
    /// Check suppression and severity override metadata after projection transforms.
    ///
    /// # Errors
    /// Returns the first malformed rule, including rules for other validators.
    pub fn validate_event_rules(&self) -> Result<(), DiagnosticKind> {
        for (key, value) in &self.metadata {
            check_event_rules(key, value, |_, kind| Err(kind))?;
        }
        Ok(())
    }
}

fn is_event_rule_key(key: &str) -> bool {
    matches!(key, "suppressions" | "severityOverrides")
}

fn check_event_rules<E>(
    key: &str,
    value: &MetadataValue,
    mut emit: impl FnMut(usize, DiagnosticKind) -> Result<(), E>,
) -> Result<(), E> {
    use MetadataValue::{Array, Object, String};

    if !is_event_rule_key(key) {
        return Ok(());
    }
    let invalid = |reason| DiagnosticKind::InvalidEventRule(key.into(), reason);
    let Array(rules) = value else {
        return emit(0, invalid("expected an array".into()));
    };
    if let Some(index) = rules.iter().position(|rule| !matches!(rule, Object(_))) {
        return emit(
            index,
            invalid(format!("expected an object at index {index}")),
        );
    }
    for (index, rule) in rules.iter().enumerate() {
        let Object(fields) = rule else { continue };
        let reason = if !matches!(fields.get("id"), Some(String(_))) {
            "expected a string `id`"
        } else if !matches!(fields.get("namespace"), Some(String(_))) {
            "expected a string `namespace`"
        } else if key == "suppressions" && !matches!(fields.get("reason"), None | Some(String(_))) {
            "expected a string `reason`"
        } else if key == "severityOverrides"
            && !matches!(fields.get("severity"), Some(String(s)) if matches!(s.as_str(), "WARNING" | "DANGER"))
        {
            "expected `severity` to be WARNING or DANGER"
        } else {
            continue;
        };
        emit(index, invalid(format!("rule {index}: {reason}")))?;
    }
    Ok(())
}

impl MetadataValue {
    /// Validate number spellings and container nesting throughout a resolved node.
    ///
    /// # Errors
    /// Returns the first invalid number or container beyond the nesting limit.
    pub fn validate_node(&self) -> Result<(), String> {
        self.visit_node_issues(0, &mut Vec::new(), &mut |_, issue| {
            Err(match issue {
                NodeIssue::Depth => DiagnosticKind::NodeDepthExceeded.to_string(),
                NodeIssue::Number(text) => format!("invalid node number: {text}"),
            })
        })
    }

    pub(super) fn node_issue(&self, depth: usize) -> Option<NodeIssue<'_>> {
        match self {
            Self::Array(_) | Self::Object(_) if depth >= MAX_NODE_DEPTH => Some(NodeIssue::Depth),
            Self::Number(text) if !is_valid_number(text) => Some(NodeIssue::Number(text)),
            _ => None,
        }
    }

    pub(super) fn visit_node_issues<'a, E>(
        &'a self,
        depth: usize,
        path: &mut Vec<NodeStep<'a>>,
        report: &mut impl FnMut(&[NodeStep<'a>], NodeIssue<'a>) -> Result<(), E>,
    ) -> Result<(), E> {
        if let Some(issue) = self.node_issue(depth) {
            return report(path, issue);
        }
        let mut visit_child = |step, child: &'a Self| {
            path.push(step);
            let result = child.visit_node_issues(depth + 1, path, report);
            let _ = path.pop();
            result
        };
        match self {
            Self::Array(items) => {
                for (index, child) in items.iter().enumerate() {
                    visit_child(NodeStep::Index(index), child)?;
                }
            }
            Self::Object(fields) => {
                for (name, child) in fields {
                    visit_child(NodeStep::Field(name), child)?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    /// Merge applications of the same trait using its Smithy type keyword.
    ///
    /// Concatenate list and set arrays. For other values, retain the original
    /// if both are equal. Return `false` on conflict without changing it.
    #[must_use]
    pub fn merge_trait(&mut self, other: Self, kind: Option<&str>) -> bool {
        self.merge(other, matches!(kind, Some("list" | "set")))
            .is_ok()
    }

    /// Concatenate arrays when allowed, otherwise retain equal values. Leave conflicts unchanged.
    pub(super) fn merge(&mut self, other: Self, concatenate_arrays: bool) -> Result<(), Self> {
        match (self, other) {
            (Self::Array(previous), Self::Array(values)) if concatenate_arrays => {
                previous.extend(values);
                Ok(())
            }
            (previous, value) if are_equal(previous, &value) => Ok(()),
            (_, value) => Err(value),
        }
    }
}

// Lazy relationship lookup and full lowering must agree on whether a missing
// reference invalidates its application.
#[derive(Clone, Copy)]
pub(super) enum IdContext {
    Required,
    TraitDefinition,
    Conflicts,
    ConflictId,
    // Java checks rules and HTTP bindings with the ID spelling even after
    // reporting an unresolved reference. The diagnostic prevents publication.
    KeepSpelling,
}

impl IdContext {
    pub(super) fn for_trait(id: &str) -> Self {
        if id == crate::TRAIT_ID {
            Self::TraitDefinition
        } else if crate::http_response::is_response_trait(id) {
            Self::KeepSpelling
        } else {
            Self::Required
        }
    }

    fn retains_unresolved_id(self) -> bool {
        matches!(self, Self::ConflictId | Self::KeepSpelling)
    }

    fn descend(self, field: Option<&str>) -> Self {
        match (self, field) {
            (Self::KeepSpelling, _) => Self::KeepSpelling,
            (Self::TraitDefinition, Some("conflicts")) => Self::Conflicts,
            (Self::Conflicts, None) => Self::ConflictId,
            _ => Self::Required,
        }
    }
}

pub(super) fn resolve_node<E>(
    source: &str,
    node: &Node,
    scope: Scope<'_>,
    shapes: &Declarations<'_>,
    context: IdContext,
    emit: &mut Emit<'_, E>,
) -> Result<Option<MetadataValue>, E> {
    let node = lower_node(source, node, scope, shapes, context, emit)?;
    Ok((node.gaps.is_empty() && !node.malformed).then_some(node.value))
}

pub(super) fn lower_node<E>(
    source: &str,
    node: &Node,
    scope: Scope<'_>,
    shapes: &Declarations<'_>,
    context: IdContext,
    emit: &mut Emit<'_, E>,
) -> Result<LoweredNode, E> {
    let mut resolver = NodeResolver {
        source,
        scope,
        shapes,
        context,
        emit,
        malformed: false,
        gaps: Vec::new(),
    };
    let value = resolver.lower_node(node, &mut Vec::new())?;
    Ok(LoweredNode {
        value,
        gaps: resolver.gaps,
        malformed: resolver.malformed,
    })
}

struct NodeResolver<'a, 'e, E> {
    source: &'a str,
    scope: Scope<'a>,
    shapes: &'a Declarations<'a>,
    context: IdContext,
    emit: &'a mut Emit<'e, E>,
    malformed: bool,
    gaps: Vec<Vec<GapStep>>,
}

impl<E> NodeResolver<'_, '_, E> {
    fn lower_node(&mut self, node: &Node, path: &mut Vec<GapStep>) -> Result<MetadataValue, E> {
        Ok(match &node.kind {
            _ if exceeds_node_depth(node, path.len()) => {
                self.malformed = true;
                self.reject(DiagnosticKind::NodeDepthExceeded, &node.span, None)?;
                MetadataValue::Null
            }
            NodeKind::String(value) => MetadataValue::String(value.clone()),
            NodeKind::Number(value) => MetadataValue::Number(value.clone()),
            NodeKind::Boolean(value) => MetadataValue::Boolean(*value),
            NodeKind::Null => MetadataValue::Null,
            NodeKind::ShapeId(value) => self.resolve_id(value, node, path)?,
            NodeKind::Array(values) => MetadataValue::Array(
                values
                    .iter()
                    .enumerate()
                    .map(|(i, value)| self.lower_child(value, GapStep::Index(i), path))
                    .collect::<Result<_, _>>()?,
            ),
            NodeKind::Object(entries) => MetadataValue::Object(self.lower_object(entries, path)?),
        })
    }

    fn lower_child(
        &mut self,
        child: &Node,
        step: GapStep,
        path: &mut Vec<GapStep>,
    ) -> Result<MetadataValue, E> {
        path.push(step);
        let result = self.lower_node(child, path);
        drop(path.pop());
        result
    }

    fn resolve_id(
        &mut self,
        value: &str,
        node: &Node,
        path: &[GapStep],
    ) -> Result<MetadataValue, E> {
        let (id, exists, import) = shape_id::resolve(value, self.scope, self.shapes);
        if !exists {
            let context = path.iter().fold(self.context, |context, step| {
                context.descend(match step {
                    GapStep::Field(name) => Some(name),
                    GapStep::Index(_) => None,
                })
            });
            let kind = match self.scope {
                Scope::Metadata => DiagnosticKind::UnknownMetadataTarget(id.clone()),
                Scope::File(_) => DiagnosticKind::UnknownTraitValueTarget(id.clone()),
            };
            self.reject(kind, &node.span, import.map(|target| &target.span))?;
            if !context.retains_unresolved_id() {
                self.gaps.push(path.to_vec());
                // A bare ID can still be checked against a trait or default schema.
                if !path.is_empty() {
                    return Ok(MetadataValue::Null);
                }
            }
        }
        Ok(MetadataValue::String(id))
    }

    fn lower_object(
        &mut self,
        entries: &[(SpannedText, Node)],
        path: &mut Vec<GapStep>,
    ) -> Result<BTreeMap<String, MetadataValue>, E> {
        let mut first_keys = BTreeMap::new();
        let mut fields = BTreeMap::new();
        for (key, value) in entries {
            if matches!(self.scope, Scope::File(_))
                && entries.len() > 1
                && let Some(first) = duplicate_key(&mut first_keys, key)
            {
                self.malformed = true;
                self.reject(
                    DiagnosticKind::DuplicateTraitObjectKey(key.value.clone()),
                    &key.span,
                    Some(&first.span),
                )?;
                continue;
            }
            let step = GapStep::Field(Arc::from(key.value.as_str()));
            let value = self.lower_child(value, step, path)?;
            drop(fields.insert(key.value.clone(), value));
        }
        Ok(fields)
    }

    fn reject(
        &mut self,
        kind: DiagnosticKind,
        span: &std::ops::Range<usize>,
        first: Option<&std::ops::Range<usize>>,
    ) -> Result<(), E> {
        (self.emit)(Diagnostic {
            kind,
            primary: SourceRange::new(self.source, span),
            related: first.map(|span| SourceRange::new(self.source, span)),
        })
    }
}

fn exceeds_node_depth(node: &Node, depth: usize) -> bool {
    depth >= MAX_NODE_DEPTH && matches!(node.kind, NodeKind::Array(_) | NodeKind::Object(_))
}

fn duplicate_key<'a>(
    first_keys: &mut BTreeMap<&'a str, &'a SpannedText>,
    key: &'a SpannedText,
) -> Option<&'a SpannedText> {
    match first_keys.entry(&key.value) {
        Entry::Vacant(first) => {
            let _ = first.insert(key);
            None
        }
        Entry::Occupied(first) => Some(*first.get()),
    }
}

pub(super) fn can_lower_trait_node(
    node: &Node,
    scope: Scope<'_>,
    shapes: &Declarations<'_>,
    context: IdContext,
    depth: usize,
) -> bool {
    match &node.kind {
        _ if exceeds_node_depth(node, depth) => false,
        NodeKind::ShapeId(value) => {
            context.retains_unresolved_id() || shape_id::resolve(value, scope, shapes).1
        }
        NodeKind::Array(values) => values.iter().all(|value| {
            can_lower_trait_node(value, scope, shapes, context.descend(None), depth + 1)
        }),
        NodeKind::Object(entries) => {
            let mut first_keys = BTreeMap::new();
            entries.iter().all(|(key, value)| {
                (entries.len() == 1 || duplicate_key(&mut first_keys, key).is_none())
                    && can_lower_trait_node(
                        value,
                        scope,
                        shapes,
                        context.descend(Some(&key.value)),
                        depth + 1,
                    )
            })
        }
        _ => true,
    }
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
        (Object(left), Object(right)) => compare_objects(left, right),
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

pub(super) fn compare_objects(
    left: &BTreeMap<String, MetadataValue>,
    right: &BTreeMap<String, MetadataValue>,
) -> Ordering {
    left.iter()
        .zip(right)
        .map(|((left_key, left), (right_key, right))| {
            left_key
                .cmp(right_key)
                .then_with(|| compare_values(left, right))
        })
        .find(|order| !order.is_eq())
        .unwrap_or_else(|| left.len().cmp(&right.len()))
}

#[derive(Debug)]
pub(super) struct NumberParts<'a> {
    is_decimal: bool,
    is_negative: bool,
    digits: String,
    exponent: &'a str,
    exponent_sign: i8,
    power_offset: i128,
}

impl<'a> NumberParts<'a> {
    pub(super) fn split(number: &'a str) -> Self {
        let (mantissa, exponent) = number.split_once(['e', 'E']).unwrap_or((number, ""));
        let is_decimal = !exponent.is_empty() || mantissa.contains('.');
        let exponent_digits = exponent
            .strip_prefix(['+', '-'])
            .unwrap_or(exponent)
            .trim_start_matches('0');
        let unsigned = mantissa.strip_prefix('-').unwrap_or(mantissa);
        let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
        let mut digits = [whole, fraction].concat();
        let trimmed_len = digits.trim_end_matches('0').len();
        let trailing_zeros = digits.len() - trimmed_len;
        digits.truncate(trimmed_len);
        let leading_zeros = digits.len() - digits.trim_start_matches('0').len();
        drop(digits.drain(..leading_zeros));
        Self {
            is_decimal,
            is_negative: mantissa.starts_with('-'),
            digits,
            exponent: exponent_digits,
            exponent_sign: if exponent.starts_with('-') && !exponent_digits.is_empty() {
                -1
            } else {
                1
            },
            power_offset: trailing_zeros as i128 - fraction.len() as i128,
        }
    }
}

pub(super) fn parse_exact_decimal_i32(number: &str) -> Option<i32> {
    let parts = NumberParts::split(number);
    if parts.digits.is_empty() {
        return Some(0);
    }
    let exponent = if parts.exponent.is_empty() {
        0
    } else {
        parts.exponent.parse::<i128>().ok()? * i128::from(parts.exponent_sign)
    };
    let power = u32::try_from(exponent.checked_add(parts.power_offset)?).ok()?;
    let magnitude = parts
        .digits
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

fn compare_number_nodes(left: &str, right: &str) -> Ordering {
    if left == right {
        return Ordering::Equal;
    }
    // Only valid lexemes can coalesce by numeric value.
    match (is_valid_number(left), is_valid_number(right)) {
        (false, false) => return left.cmp(right),
        (false, true) => return Ordering::Less,
        (true, false) => return Ordering::Greater,
        (true, true) => {}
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
    let digits = parts.digits.as_str();
    if digits.is_empty() {
        return Cow::Borrowed("0.0");
    }

    let sign = if parts.is_negative { "-" } else { "" };
    let exponent = offset_exponent(&parts, parts.power_offset + digits.len() as i128 - 1);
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

fn offset_exponent(parts: &NumberParts<'_>, offset: i128) -> String {
    // The input exponent can exceed every fixed-width integer type.
    let negative = parts
        .compare_powers(&NumberParts::split("0"), offset)
        .is_lt();
    let sign = if negative { -1 } else { 1 };
    let mut carry = sign * offset;
    let mut reversed = String::new();
    for (index, digit) in parts.exponent_digits().enumerate() {
        if index >= parts.exponent.len() && carry == 0 {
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

impl NumberParts<'_> {
    pub(super) fn compare(&self, other: &Self) -> Ordering {
        let sign = |negative, zero| {
            if zero {
                0
            } else if negative {
                -1
            } else {
                1
            }
        };
        let a = sign(self.is_negative, self.digits.is_empty());
        let b = sign(other.is_negative, other.digits.is_empty());
        if a != b || a == 0 {
            return a.cmp(&b);
        }
        let magnitude = self.compare_magnitude(other);
        if self.is_negative {
            magnitude.reverse()
        } else {
            magnitude
        }
    }

    pub(super) fn compare_magnitude(&self, other: &Self) -> Ordering {
        if self.digits.is_empty() || other.digits.is_empty() {
            return other.digits.is_empty().cmp(&self.digits.is_empty());
        }
        // Compare decimal point positions, then significant digits.
        let offset = self.power_offset + self.digits.len() as i128
            - other.power_offset
            - other.digits.len() as i128;
        self.compare_powers(other, offset)
            .then_with(|| self.digits.cmp(&other.digits))
    }

    fn compare_powers(&self, other: &Self, offset: i128) -> Ordering {
        let left_width = self.exponent.len();
        let right_width = other.exponent.len();
        let width = left_width.max(right_width);
        if left_width.abs_diff(right_width) >= 2 {
            let offset_width = offset
                .unsigned_abs()
                .checked_ilog10()
                .map_or(0, |log| log as usize + 1);
            // The shorter exponent and offset each have magnitude below 10^(width - 2).
            // Their sum cannot cancel the wider exponent, at least 10^(width - 1).
            if width >= offset_width + 2 {
                return if left_width > right_width {
                    self.exponent_sign.cmp(&0)
                } else {
                    0.cmp(&other.exponent_sign)
                };
            }
        }

        // Compare powers digit by digit, without parsing or expanding the exponents.
        let mut carry = offset;
        let mut nonzero = false;
        for (left, right) in self
            .exponent_digits()
            .zip(other.exponent_digits())
            .take(width)
        {
            carry += left - right;
            nonzero |= carry % 10 != 0;
            carry = carry.div_euclid(10);
        }
        carry.cmp(&0).then(nonzero.cmp(&false))
    }

    fn exponent_digits(&self) -> impl Iterator<Item = i128> {
        let sign = i128::from(self.exponent_sign);
        self.exponent
            .bytes()
            .rev()
            .map(move |digit| sign * (i128::from(digit) - i128::from(b'0')))
            .chain(std::iter::repeat(0))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Arc, Declarations, GapStep, Scope, StatementKind, compare_number_nodes, lower_node,
    };

    #[test]
    fn sibling_gaps_share_ancestor_labels() {
        let doc = rusty_smithy_parser::parse_document(
            "$version: \"2.0\"\nmetadata test = { items: [example#A, example#B] }",
        )
        .unwrap();
        let StatementKind::Metadata { value, .. } = &doc.statements[1].kind else {
            panic!("expected metadata");
        };
        let node = lower_node(
            "test",
            value,
            Scope::Metadata,
            &Declarations::new(),
            super::IdContext::Required,
            &mut |_| Ok::<_, ()>(()),
        )
        .unwrap();
        let [first, second] = node.gaps.as_slice() else {
            panic!("expected two gaps");
        };
        assert!(matches!(
            (first.as_slice(), second.as_slice()),
            ([GapStep::Field(a), GapStep::Index(0)], [GapStep::Field(b), GapStep::Index(1)])
                if Arc::ptr_eq(a, b)
        ));
    }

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
