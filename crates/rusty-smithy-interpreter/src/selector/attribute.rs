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
    NonemptyText,
    UnknownLength,
    PositiveLength,
    Traits(&'a Traits),
    RequiredTrait(&'a str, &'a str),
    UnknownTraits,
    UnknownNode,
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

impl<'a> Part<'a> {
    fn projects(self, segment: Segment<'_>) -> bool {
        matches!(
            (self, segment),
            (
                Self::Traits(_)
                    | Self::RequiredTrait(..)
                    | Self::UnknownTraits
                    | Self::UnknownNode
                    | Self::Node(Value::Object(_)),
                Segment::Keys | Segment::Values
            ) | (Self::Node(Value::Array(_)), Segment::Values)
        )
    }

    fn id_component(id: &'a str, property: &str) -> Option<Self> {
        let (namespace, name) = id.split_once('#')?;
        let member = name.split_once('$');
        match property {
            "namespace" => Some(Self::Text(namespace)),
            "name" => Some(Self::Text(member.map_or(name, |(root, _)| root))),
            "member" => member.map(|(_, field)| Self::Text(field)),
            _ => None,
        }
    }

    fn descend(
        self,
        segment: Segment<'_>,
        out: &mut Vec<Self>,
        optional: &mut Option<Self>,
    ) -> Option<()> {
        match (self, segment) {
            (Self::Shape(vertex, _) | Self::Service(vertex), Key("id")) => {
                out.push(match &vertex.id {
                    VertexId::Known(id) => Self::Id(id),
                    VertexId::InheritedMember(owner) => Self::PartialId(Some(owner)),
                    VertexId::Anonymous => Self::PartialId(None),
                });
            }
            (Self::Shape(vertex, value), Key("trait")) => match vertex.required_trait {
                Some(id) => out.push(Self::RequiredTrait(id, value?)),
                None => match vertex.traits.as_deref() {
                    Some(map) => out.push(Self::Traits(map)),
                    None => out.push(Self::UnknownTraits),
                },
            },
            (Self::Shape(vertex, _), Key("service")) if vertex.kind == "service" => {
                out.push(Self::Service(vertex));
            }
            (Self::Service(vertex), Key("version")) => out.extend(vertex.version.map(Self::Text)),
            (Self::Id(id) | Self::Text(id), Segment::Length) => {
                out.push(Self::Length(id.encode_utf16().count()));
            }
            (Self::Length(n), Segment::Length) => out.push(Self::Length(n.to_string().len())),
            (
                Self::RequiredTrait(..)
                | Self::PartialId(_)
                | Self::NonemptyText
                | Self::UnknownLength
                | Self::PositiveLength,
                Segment::Length,
            ) => out.push(Self::PositiveLength),
            (Self::UnknownText | Self::UnknownTraits, Segment::Length) => {
                out.push(Self::UnknownLength);
            }
            (Self::RequiredTrait(id, _), Segment::Keys) => {
                out.push(Self::Id(id));
                *optional = Some(Self::PartialId(None));
            }
            (Self::RequiredTrait(_, value), Segment::Values) => {
                out.push(Self::Text(value));
                *optional = Some(Self::UnknownNode);
            }
            (Self::RequiredTrait(id, value), Key(name))
                if id == name || id.strip_prefix("smithy.api#") == Some(name) =>
            {
                out.push(Self::Text(value));
            }
            (Self::PartialId(Some(_)), Key("member"))
            | (Self::PartialId(None), Key("namespace" | "name")) => {
                out.push(Self::NonemptyText);
            }
            (Self::Node(Value::String(value)), Segment::Length) => {
                out.push(Self::Length(value.encode_utf16().count()));
            }
            (Self::PartialId(Some(id)), Key(property @ ("namespace" | "name")))
            | (Self::Id(id), Key(property)) => out.extend(Self::id_component(id, property)),
            (Self::Traits(map), Segment::Keys) => out.extend(map.keys().map(|id| Self::Id(id))),
            (Self::UnknownTraits, Segment::Keys) => *optional = Some(Self::PartialId(None)),
            (Self::UnknownNode, Segment::Keys) => *optional = Some(Self::UnknownText),
            (Self::UnknownNode, Segment::Length) => *optional = Some(Self::UnknownLength),
            (Self::RequiredTrait(..), Key(_))
            | (Self::UnknownTraits | Self::UnknownNode, Segment::Values | Key(_)) => {
                *optional = Some(Self::UnknownNode);
            }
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

    fn minimum_length(self) -> Option<usize> {
        match self {
            Self::UnknownLength => Some(0),
            Self::PositiveLength => Some(1),
            _ => None,
        }
    }

    fn has_unknown_text(&self) -> bool {
        match self {
            Self::Shape(vertex, _) | Self::Service(vertex) => {
                !matches!(vertex.id, VertexId::Known(_))
            }
            Self::PartialId(_)
            | Self::UnknownText
            | Self::NonemptyText
            | Self::UnknownLength
            | Self::PositiveLength
            | Self::UnknownNode => true,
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
            | Self::NonemptyText
            | Self::UnknownLength
            | Self::UnknownNode
            | Self::PositiveLength => return None,
            Self::Length(n) => return Some(Cow::Owned(n.to_string())),
            Self::Traits(_)
            | Self::RequiredTrait(..)
            | Self::UnknownTraits
            | Self::Node(Value::Array(_) | Value::Object(_)) => "",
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
    // The type of results that may occur in addition to the known parts.
    optional: Option<Part<'a>>,
}

impl<'a> Resolved<'a> {
    // None means a required error value has not been assigned.
    fn resolve(scope: Part<'a>, path: &[Segment<'_>]) -> Option<Self> {
        let mut parts = vec![scope];
        // A projection stays projected through property lookups, even when
        // only one value survives. Selecting its first value consumes it.
        let mut projected = false;
        let mut optional = None::<Part<'a>>;
        for &segment in path {
            if projected && matches!(segment, Segment::First) {
                parts.truncate(1);
                parts.retain(|part| !matches!(part, Part::Node(Value::Null)));
                // An earlier result may change the identity of the first
                // element. Only an unfiltered node can be a leading null.
                if let Some(other) = optional {
                    if matches!(other, Part::UnknownNode) {
                        parts.clear();
                    } else if let Some(first) = parts.first_mut() {
                        *first = other;
                        optional = None;
                    }
                }
                projected = false;
                continue;
            }
            projected |= parts
                .iter()
                .chain(&optional)
                .any(|part| part.projects(segment));
            let mut next = Vec::new();
            if let Some(source) = optional.take() {
                source.descend(segment, &mut next, &mut optional)?;
                optional = next.pop().or(optional);
            }
            for part in parts {
                part.descend(segment, &mut next, &mut optional)?;
            }
            parts = next;
        }
        Some(Self {
            parts,
            projected,
            optional,
        })
    }

    fn is_uncertain(&self) -> bool {
        self.optional.is_some() || self.parts.iter().any(Part::has_unknown_text)
    }

    fn has_parts(&self) -> Option<bool> {
        (!self.parts.is_empty() || self.optional.is_none()).then_some(!self.parts.is_empty())
    }

    // A projected length can have any value from the weakest bound upward.
    fn may_match_unknown(&self, other: &Self, operator: &str, reversed: bool) -> bool {
        let mut minimum = None;
        let required = self.parts.iter().map(|part| (part, false));
        let optional = self.optional.iter().map(|part| (part, true));
        for (part, optional) in required.chain(optional) {
            if let Some(bound) = part.minimum_length() {
                minimum = Some(minimum.map_or(bound, |n: usize| n.min(bound)));
            } else if optional || part.has_unknown_text() {
                return other.has_parts() != Some(false);
            }
        }
        minimum.is_some_and(|bound| {
            other.parts.iter().chain(&other.optional).any(|part| {
                part.has_unknown_text()
                    || match (operator, reversed) {
                        ("=", _) => part
                            .text(false)
                            .is_some_and(|text| is_possible_length(&text, bound)),
                        ("<" | "<=", false) => compare(&Part::Length(bound), part, operator, false),
                        (">" | ">=", true) => compare(part, &Part::Length(bound), operator, false),
                        _ => part.number().is_some(),
                    }
            })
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
                    && let Some(map) = vertex.traits.as_deref()
                    && comparison.is_none()
                {
                    return Some(trait_value(map, id).is_some());
                }
                let lhs = Resolved::resolve(root, path)?;
                comparison
                    .as_ref()
                    .map_or_else(|| lhs.has_parts(), |test| test.result(&lhs, root))
            }
            // Bind once per element, not once per assertion.
            Self::Scoped(path, assertions) => {
                let resolved = Resolved::resolve(root, path)?;
                let check_scope = |scope| {
                    super::local_result(
                        assertions
                            .iter()
                            .map(|(lhs, test)| test.result(&lhs.resolve(scope)?, scope)),
                        false,
                    )
                };
                super::local_result(
                    resolved.parts.into_iter().map(check_scope).chain(
                        resolved
                            .optional
                            .into_iter()
                            .map(|scope| check_scope(scope).filter(|matched| !matched)),
                    ),
                    true,
                )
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
        if self.operator == "?=" {
            let presence =
                |expected: &str| {
                    super::local_result(
                        self.values.iter().map(|value| {
                            let rhs = value.resolve(scope)?;
                            if rhs.parts.iter().any(|part| {
                                part.text(self.insensitive).as_deref() == Some(expected)
                            }) {
                                Some(true)
                            } else {
                                (!rhs.is_uncertain()).then_some(false)
                            }
                        }),
                        true,
                    )
                };
            return match lhs.has_parts() {
                Some(true) => presence("true"),
                Some(false) => presence("false"),
                None => {
                    let present = presence("true");
                    present.filter(|_| present == presence("false"))
                }
            };
        }
        if matches!(self.operator, "{<}" | "{<<}" | "{=}" | "{!=}") {
            let unequal = self.operator == "{!=}";
            let Some(a) = lhs.index(self.insensitive) else {
                return Some(unequal);
            };
            return super::local_result(
                self.values.iter().map(|value| {
                    let rhs = value.resolve(scope)?;
                    let Some(b) = rhs.index(self.insensitive) else {
                        return Some(unequal);
                    };
                    if lhs.is_uncertain() || rhs.is_uncertain() {
                        return None;
                    }
                    let subset = a.is_subset(&b);
                    Some(match self.operator {
                        "{<}" => subset,
                        "{<<}" => subset && !b.is_subset(&a),
                        _ => (subset && b.is_subset(&a)) != unequal,
                    })
                }),
                true,
            );
        }
        if lhs.has_parts() == Some(false) {
            return Some(false);
        }
        if self.matches(lhs, scope) {
            return Some(true);
        }
        let lhs_uncertain = lhs.is_uncertain();
        if matches!(self.operator, "=" | "<" | "<=" | ">" | ">=") {
            let possible = self.values.iter().any(|value| {
                let Some(rhs) = value.resolve(scope) else {
                    return true;
                };
                lhs_uncertain && lhs.may_match_unknown(&rhs, self.operator, false)
                    || rhs.may_match_unknown(lhs, self.operator, true)
            });
            return (!possible).then_some(false);
        }
        let uncertain = self.values.iter().any(|value| {
            value.resolve(scope).is_none_or(|rhs| {
                rhs.has_parts() != Some(false) && (lhs_uncertain || rhs.is_uncertain())
            })
        });
        (!uncertain).then_some(false)
    }

    fn matches(&self, lhs: &Resolved<'_>, scope: Part<'_>) -> bool {
        let mut values = self.values.iter().filter_map(|value| value.resolve(scope));
        if self.operator == "!="
            && let [
                unknown @ (Part::PartialId(_)
                | Part::UnknownText
                | Part::NonemptyText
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
            let only_text = (self.operator == "!=" && count == 1)
                .then(|| left.0.iter().flatten().next())
                .flatten();
            return values.any(|value| {
                value.parts.iter().any(|part| {
                    if let Some(text) = part.text(self.insensitive) {
                        if self.operator == "=" {
                            return left.0.contains(&Some(text));
                        }
                        return count > 1 || !left.0.contains(&Some(text));
                    }
                    self.operator == "!="
                        && part.minimum_length().is_some_and(|minimum| {
                            count > 1
                                || only_text.is_some_and(|text| !is_possible_length(text, minimum))
                        })
                })
            });
        }
        values.any(|rhs| {
            lhs.parts.iter().any(|a| {
                rhs.parts
                    .iter()
                    .any(|b| compare(a, b, self.operator, self.insensitive))
            })
        })
    }
}

fn is_possible_length(text: &str, minimum: usize) -> bool {
    (minimum == 0 && text == "0")
        || matches!(text.as_bytes(), [b'1'..=b'9', rest @ ..] if rest.iter().all(u8::is_ascii_digit))
}

fn compare(a: &Part<'_>, b: &Part<'_>, operator: &str, insensitive: bool) -> bool {
    // Only the lower bound is known. Never substitute it for an exact count.
    if let Some(minimum) = a.minimum_length()
        && matches!(operator, ">" | ">=")
    {
        return compare(&Part::Length(minimum), b, operator, insensitive);
    }
    if let Some(minimum) = b.minimum_length()
        && matches!(operator, "<" | "<=")
    {
        return compare(a, &Part::Length(minimum), operator, insensitive);
    }
    if operator == "!="
        && let Some((minimum, other)) = a
            .minimum_length()
            .map(|m| (m, b))
            .or_else(|| b.minimum_length().map(|m| (m, a)))
    {
        return other
            .text(insensitive)
            .is_some_and(|text| !is_possible_length(&text, minimum));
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
