use std::borrow::Cow;
use std::collections::HashSet;

use rusty_smithy_ast::lexical::is_valid_number;

use super::graph::{SYNTHETIC_ENUM, Vertex, VertexId};
use crate::{MetadataValue as Value, Traits, metadata};
use Segment::Key;

#[derive(Clone, Copy)]
pub(super) enum Segment<'a> {
    Key(&'a str),
    First,
    Keys,
    Values,
    Length,
}

pub(super) enum Attribute<'a> {
    Plain(Vec<Segment<'a>>, Option<Comparison<'a>>),
    Scoped(Vec<Segment<'a>>, Vec<(Operand<'a>, Comparison<'a>)>),
}

pub(super) enum Operand<'a> {
    Literal(&'a str),
    Path(Vec<Segment<'a>>),
}

pub(super) struct Comparison<'a> {
    pub operator: &'static str,
    pub values: Vec<Operand<'a>>,
    pub insensitive: bool,
}

#[derive(Clone, Copy)]
enum Part<'a> {
    Shape(&'a Vertex<'a>, Option<&'a str>),
    Service(&'a Vertex<'a>),
    Id(&'a str),
    PartialId(Option<&'a str>),
    Text(&'a str),
    UnknownText,
    UnknownLength,
    PositiveLength,
    Traits(&'a Traits),
    RequiredTrait(&'a str, &'a str),
    Node(&'a Value),
    Length(usize),
}

fn trait_value<'a>(map: &'a Traits, name: &str) -> Option<&'a Value> {
    if matches!(name, "enum" | "smithy.api#enum")
        && let Some(value) = map.get(SYNTHETIC_ENUM)
    {
        return Some(value);
    }
    if name.contains('#') {
        map.get(name)
    } else {
        map.get(&format!("smithy.api#{name}"))
    }
}

impl Part<'_> {
    fn descend(self, segment: Segment<'_>, out: &mut Vec<Self>) -> Option<()> {
        match (self, segment) {
            (Self::Shape(vertex, _) | Self::Service(vertex), Key("id")) => {
                out.push(match &vertex.id {
                    VertexId::Known(id) => Self::Id(id),
                    VertexId::InheritedMember(owner) => Self::PartialId(Some(owner)),
                    VertexId::Anonymous => Self::PartialId(None),
                });
            }
            (Self::Shape(vertex, value), Key("trait")) => out.push(match vertex.required_trait {
                Some(id) => Self::RequiredTrait(id, value?),
                None => Self::Traits(vertex.traits.as_deref()?),
            }),
            (Self::Shape(vertex, _), Key("service")) if vertex.kind == "service" => {
                out.push(Self::Service(vertex));
            }
            (Self::Service(vertex), Key("version")) => out.extend(vertex.version.map(Self::Text)),
            (Self::Id(id) | Self::Text(id), Segment::Length) => {
                out.push(Self::Length(id.encode_utf16().count()));
            }
            (Self::Length(n), Segment::Length) => out.push(Self::Length(n.to_string().len())),
            (
                Self::RequiredTrait(..) | Self::UnknownLength | Self::PositiveLength,
                Segment::Length,
            ) => out.push(Self::PositiveLength),
            (Self::PartialId(_) | Self::UnknownText, Segment::Length) => {
                out.push(Self::UnknownLength);
            }
            (Self::RequiredTrait(id, _), Segment::Keys) => out.push(Self::Id(id)),
            (Self::RequiredTrait(id, value), Key(_) | Segment::Values) => {
                if let Key(name) = segment
                    && id != name
                    && id.strip_prefix("smithy.api#") != Some(name)
                {
                    return None;
                }
                out.push(Self::Text(value));
            }
            (Self::PartialId(Some(_)), Key("member"))
            | (Self::PartialId(None), Key("namespace" | "name")) => {
                out.push(Self::UnknownText);
            }
            (Self::PartialId(Some(owner)), Key("namespace" | "name")) => {
                Self::Id(owner).descend(segment, out)?;
            }
            (Self::Node(Value::String(value)), Segment::Length) => {
                out.push(Self::Length(value.encode_utf16().count()));
            }
            (Self::Id(id), Key(property)) => {
                if let Some((namespace, name)) = id.split_once('#') {
                    let member = name.split_once('$');
                    match property {
                        "namespace" => out.push(Self::Text(namespace)),
                        "name" => out.push(Self::Text(member.map_or(name, |(root, _)| root))),
                        "member" => out.extend(member.map(|(_, field)| Self::Text(field))),
                        _ => {}
                    }
                }
            }
            (Self::Traits(map), Segment::Keys) => out.extend(map.keys().map(|id| Self::Id(id))),
            (Self::Node(Value::Object(map)), Segment::Keys) => {
                out.extend(map.keys().map(|key| Self::Text(key)));
            }
            (Self::Traits(map) | Self::Node(Value::Object(map)), Segment::Values) => {
                out.extend(map.values().map(Self::Node));
            }
            (Self::Traits(map) | Self::Node(Value::Object(map)), Segment::Length) => {
                out.push(Self::Length(map.len()));
            }
            (Self::Node(Value::Array(items)), Segment::Values) => {
                out.extend(items.iter().map(Self::Node));
            }
            (Self::Node(Value::Array(items)), Segment::Length) => {
                out.push(Self::Length(items.len()));
            }
            (ref part @ (Self::Traits(map) | Self::Node(Value::Object(map))), Key(name)) => {
                let node = match part {
                    Self::Traits(_) => trait_value(map, name),
                    _ => map.get(name),
                };
                // A null field is absent; a projection can still contain null elements.
                out.extend(
                    node.filter(|node| !matches!(node, Value::Null))
                        .map(Self::Node),
                );
            }
            _ => {}
        }
        Some(())
    }

    fn is_unknown(&self) -> bool {
        match self {
            Self::Shape(vertex, _) | Self::Service(vertex) => {
                !matches!(vertex.id, VertexId::Known(_))
            }
            Self::PartialId(_)
            | Self::UnknownText
            | Self::UnknownLength
            | Self::PositiveLength
            | Self::RequiredTrait(..) => true,
            _ => false,
        }
    }

    fn number(&self) -> Option<Cow<'_, str>> {
        let text = match self {
            Self::Node(Value::Number(s) | Value::String(s)) => Cow::Borrowed(s.as_str()),
            Self::Text(s) => Cow::Borrowed(*s),
            Self::Length(n) => return Some(Cow::Owned(n.to_string())),
            _ => return None,
        };
        is_valid_number(&text).then_some(text)
    }

    fn text(&self, insensitive: bool) -> Option<Cow<'_, str>> {
        if let Self::Node(Value::Number(number)) = self
            && is_valid_number(number)
        {
            let text = metadata::number_text(number);
            return Some(if insensitive {
                Cow::Owned(text.to_lowercase())
            } else {
                text
            });
        }
        let text: &str = match self {
            Self::Shape(vertex, _) | Self::Service(vertex) => match &vertex.id {
                VertexId::Known(id) => id,
                _ => return None,
            },
            Self::Id(s) | Self::Text(s) => s,
            Self::Node(Value::String(s) | Value::Number(s)) => s,
            Self::Node(Value::Boolean(b)) => {
                if *b {
                    "true"
                } else {
                    "false"
                }
            }
            Self::Node(Value::Null)
            | Self::PartialId(_)
            | Self::UnknownText
            | Self::UnknownLength
            | Self::PositiveLength => return None,
            Self::Length(n) => return Some(Cow::Owned(n.to_string())),
            _ => "",
        };
        Some(if insensitive {
            Cow::Owned(text.to_lowercase())
        } else {
            Cow::Borrowed(text)
        })
    }
}

struct Resolved<'a> {
    parts: Vec<Part<'a>>,
    projected: bool,
    incomplete: bool,
}

impl<'a> Resolved<'a> {
    // None means unavailable facts. An empty result means known absence.
    fn resolve(scope: Part<'a>, path: &[Segment<'_>]) -> Option<Self> {
        let mut parts = vec![scope];
        // A projection stays projected through property lookups, even when
        // only one value survives. Selecting its first value consumes it.
        let mut projected = false;
        let mut incomplete = None;
        for &segment in path {
            if projected && matches!(segment, Segment::First) {
                parts.truncate(1);
                parts.retain(|part| !matches!(part, Part::Node(Value::Null)));
                projected = false;
                continue;
            }
            if parts.is_empty() {
                continue;
            }
            projected |= matches!(
                (parts.first(), segment),
                (
                    Some(Part::Traits(_) | Part::RequiredTrait(..) | Part::Node(Value::Object(_))),
                    Segment::Keys | Segment::Values
                ) | (Some(Part::Node(Value::Array(_))), Segment::Values)
            );
            if projected && matches!(parts.as_slice(), [Part::RequiredTrait(..)]) {
                incomplete = Some(segment);
                if path.iter().any(|s| matches!(s, Segment::First)) {
                    if matches!(segment, Segment::Values) {
                        return None;
                    }
                    parts[0] = Part::PartialId(None);
                    continue;
                }
            }
            let mut next = Vec::new();
            for value in parts {
                value.descend(segment, &mut next)?;
            }
            parts = next;
        }
        if parts.is_empty() {
            // Other values may supply a missing field. Every key is a root
            // shape ID, so the same properties are absent on all keys.
            if matches!(incomplete, Some(Segment::Values)) {
                return None;
            }
            incomplete = None;
        }
        Some(Self {
            parts,
            projected,
            incomplete: incomplete.is_some(),
        })
    }

    fn index(&self, insensitive: bool) -> Option<ProjectionIndex<'_>> {
        self.projected.then(|| {
            ProjectionIndex(
                self.parts
                    .iter()
                    .map(|part| part.text(insensitive))
                    .collect(),
            )
        })
    }
}

struct ProjectionIndex<'a>(HashSet<Option<Cow<'a, str>>>);

impl ProjectionIndex<'_> {
    fn distinct_text_count(&self) -> usize {
        self.0.len() - usize::from(self.0.contains(&None))
    }

    fn is_subset(&self, other: &Self) -> bool {
        // A projected null has no match, even against another null.
        !self.0.contains(&None) && self.0.is_subset(&other.0)
    }
}

impl Attribute<'_> {
    pub(super) fn matches(&self, vertex: &Vertex<'_>, error: Option<&str>) -> Option<bool> {
        let root = Part::Shape(vertex, error);
        match self {
            Self::Plain(path, comparison) => {
                if let [Key("trait"), Key(id)] = path.as_slice()
                    && vertex.required_trait.is_none()
                    && comparison.is_none()
                {
                    return Some(
                        vertex
                            .traits
                            .as_deref()
                            .is_some_and(|map| trait_value(map, id).is_some()),
                    );
                }
                let lhs = Resolved::resolve(root, path)?;
                comparison.as_ref().map_or_else(
                    || Some(!lhs.parts.is_empty()),
                    |test| test.result(&lhs, root),
                )
            }
            // Bind once per element, not once per assertion.
            Self::Scoped(path, assertions) => {
                let resolved = Resolved::resolve(root, path)?;
                let matched = super::local_result(
                    resolved.parts.into_iter().map(|scope| {
                        super::local_result(
                            assertions
                                .iter()
                                .map(|(lhs, test)| test.result(&lhs.resolve(scope)?, scope)),
                            false,
                        )
                    }),
                    true,
                );
                matched.filter(|matched| *matched || !resolved.incomplete)
            }
        }
    }
}

impl Operand<'_> {
    fn resolve<'a>(&'a self, scope: Part<'a>) -> Option<Resolved<'a>> {
        match self {
            Self::Literal(value) => Resolved::resolve(Part::Text(value), &[]),
            Self::Path(path) => Resolved::resolve(scope, path),
        }
    }
}

impl Comparison<'_> {
    fn result(&self, lhs: &Resolved<'_>, scope: Part<'_>) -> Option<bool> {
        if self.matches(lhs, scope) {
            return Some(true);
        }
        if lhs.incomplete {
            return None;
        }
        if let [Part::PositiveLength] = lhs.parts.as_slice() {
            let impossible = self.values.iter().all(|value| {
                let Operand::Literal(text) = value else {
                    return false;
                };
                match self.operator {
                    "=" => !is_positive_length(text),
                    "<" | "<=" => !compare(
                        &Part::Length(1),
                        &Part::Text(text),
                        self.operator,
                        self.insensitive,
                    ),
                    "?=" => true,
                    _ => false,
                }
            });
            return impossible.then_some(false);
        }
        (!lhs.parts.iter().any(Part::is_unknown)).then_some(false)
    }

    fn matches(&self, lhs: &Resolved<'_>, scope: Part<'_>) -> bool {
        let mut values = self.values.iter().filter_map(|value| value.resolve(scope));
        if self.operator == "!="
            && let [
                unknown @ (Part::PartialId(_)
                | Part::UnknownText
                | Part::UnknownLength
                | Part::PositiveLength),
            ] = lhs.parts.as_slice()
        {
            // A required value cannot equal two distinct alternatives.
            let mut first = None;
            return values.any(|rhs| {
                rhs.parts.iter().any(|part| {
                    let Some(text) = part.text(self.insensitive) else {
                        return false;
                    };
                    if let Some(previous) = &first {
                        return previous != &text;
                    }
                    first = Some(text.into_owned());
                    compare(unknown, part, "!=", self.insensitive)
                })
            });
        }
        if matches!(self.operator, "=" | "!=")
            && let Some(left) = lhs.index(self.insensitive)
        {
            // With two distinct texts, at least one differs from any right text.
            let count = left.distinct_text_count();
            if count == 0 {
                return false;
            }
            return values.any(|value| {
                value
                    .parts
                    .iter()
                    .filter_map(|part| part.text(self.insensitive))
                    .any(|text| {
                        if self.operator == "=" {
                            left.0.contains(&Some(text))
                        } else {
                            count > 1 || !left.0.contains(&Some(text))
                        }
                    })
            });
        }
        if matches!(self.operator, "{<}" | "{<<}" | "{=}" | "{!=}") {
            let left = lhs.index(self.insensitive);
            return values.any(|rhs| {
                if lhs.incomplete
                    || rhs.incomplete
                    || lhs.parts.iter().chain(&rhs.parts).any(Part::is_unknown)
                {
                    return false;
                }
                let (Some(a), Some(b)) = (&left, rhs.index(self.insensitive)) else {
                    return self.operator == "{!=}";
                };
                match self.operator {
                    "{<}" => a.is_subset(&b),
                    "{<<}" => a.is_subset(&b) && !b.is_subset(a),
                    _ => (a.is_subset(&b) && b.is_subset(a)) == (self.operator == "{=}"),
                }
            });
        }
        values.any(|rhs| match self.operator {
            "?=" => {
                let expected = if lhs.parts.is_empty() {
                    "false"
                } else {
                    "true"
                };
                rhs.parts
                    .iter()
                    .any(|part| part.text(self.insensitive).as_deref() == Some(expected))
            }
            op => lhs.parts.iter().any(|a| {
                rhs.parts
                    .iter()
                    .any(|b| compare(a, b, op, self.insensitive))
            }),
        })
    }
}

fn is_positive_length(text: &str) -> bool {
    matches!(text.as_bytes(), [b'1'..=b'9', rest @ ..] if rest.iter().all(u8::is_ascii_digit))
}

fn compare(a: &Part<'_>, b: &Part<'_>, operator: &str, insensitive: bool) -> bool {
    // Only the lower bound is known. Never substitute it for an exact count.
    if matches!(a, Part::PositiveLength) && matches!(operator, ">" | ">=") {
        return compare(&Part::Length(1), b, operator, insensitive);
    }
    if matches!(b, Part::PositiveLength) && matches!(operator, "<" | "<=") {
        return compare(a, &Part::Length(1), operator, insensitive);
    }
    if operator == "!="
        && let (Part::PositiveLength, other) | (other, Part::PositiveLength) = (a, b)
    {
        return other
            .text(insensitive)
            .is_some_and(|text| !is_positive_length(&text));
    }
    if matches!(operator, "<" | "<=" | ">" | ">=") {
        let (Some(left), Some(right)) = (a.number(), b.number()) else {
            return false;
        };
        let order = metadata::compare_numbers(&left, &right);
        return match operator {
            "<" => order.is_lt(),
            "<=" => order.is_le(),
            ">" => order.is_gt(),
            _ => order.is_ge(),
        };
    }
    let (Some(text), Some(expected)) = (a.text(insensitive), b.text(insensitive)) else {
        return false;
    };
    let (left, right) = (text.as_ref(), expected.as_ref());
    match operator {
        "=" => left == right,
        "!=" => left != right,
        "^=" => left.starts_with(right),
        "$=" => left.ends_with(right),
        "*=" => left.contains(right),
        _ => false,
    }
}
