use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::HashSet;

use rusty_smithy_ast::lexical::is_valid_number;

use super::graph::{SYNTHETIC_ENUM, Vertex, VertexId};
use super::variables::Context;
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
pub(super) struct Scope<'a> {
    context: Option<&'a Context<'a>>,
    endpoint: &'a OnceCell<*const ()>,
    error: &'static str,
}

#[derive(Default)]
pub(super) struct Coverage {
    endpoint: OnceCell<*const ()>,
    client: bool,
    server: bool,
}

#[derive(PartialEq)]
pub(super) enum Arm {
    Miss,
    Individual,
    Combined,
}

impl Coverage {
    // Stream arms in order. Emit once when complementary local arms cover
    // the endpoint; individually guaranteed arms still emit independently.
    pub(super) fn include(
        &mut self,
        context: &Context<'_>,
        node: &Vertex<'_>,
        arm: &super::Selector<'_>,
    ) -> Arm {
        let [client, server] = choices(Some(context), &self.endpoint, |scope| {
            arm.local_match(node, scope)
        })
        .map(|result| result == Some(true));
        if client && server {
            self.client = true;
            self.server = true;
            return Arm::Individual;
        }
        let complete = self.client && self.server;
        self.client |= client;
        self.server |= server;
        if !complete && self.client && self.server {
            Arm::Combined
        } else {
            Arm::Miss
        }
    }
}

pub(super) fn alternatives(
    context: Option<&Context<'_>>,
    check: impl Fn(Scope<'_>) -> Option<bool>,
) -> Option<bool> {
    let [client, server] = choices(context, &OnceCell::new(), check);
    client.filter(|result| Some(*result) == server)
}

pub(super) fn choices(
    context: Option<&Context<'_>>,
    endpoint: &OnceCell<*const ()>,
    check: impl Fn(Scope<'_>) -> Option<bool>,
) -> [Option<bool>; 2] {
    let scope = Scope {
        context,
        endpoint,
        error: "client",
    };
    let client = check(scope);
    let server = if endpoint.get().is_some() {
        check(Scope {
            error: "server",
            ..scope
        })
    } else {
        client
    };
    [client, server]
}

impl<'a> Scope<'a> {
    pub(super) fn choice(self, identity: *const ()) -> Option<&'static str> {
        self.context
            .and_then(|ctx| ctx.choice(identity))
            .or_else(|| (*self.endpoint.get_or_init(|| identity) == identity).then_some(self.error))
    }

    fn required_value(self, vertex: &'a Vertex<'a>, segment: Segment<'_>) -> Part<'a> {
        if let Key(name) = segment
            && let Some(id) = vertex.required_trait
            && id != name
            && id.strip_prefix("smithy.api#") != Some(name)
        {
            return Part::Unavailable;
        }
        if !vertex.requires_error() {
            // @mixin is guaranteed, but its localTraits field is optional.
            return Part::PartialObject;
        }
        // Only aliases of the same endpoint share a choice. Retain
        // guaranteed lengths for other errors without branching again.
        let identity = std::ptr::from_ref(vertex).cast();
        if let Some(error) = self.choice(identity) {
            Part::Text(error)
        } else {
            Part::UnknownText(Some(self.error.len()))
        }
    }
}

#[derive(Clone, Copy)]
enum Part<'a> {
    Shape(&'a Vertex<'a>, Scope<'a>),
    Variables(Scope<'a>),
    Service(&'a Vertex<'a>),
    Id(&'a str),
    PartialId(Option<&'a str>),
    Text(&'a str),
    UnknownText(Option<usize>),
    UnknownLength,
    Unavailable,
    PositiveLength,
    Traits(&'a Traits),
    RequiredTrait(&'a str, &'a Vertex<'a>, Scope<'a>),
    PartialObject,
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
    fn id_property<'a>(id: &'a str, property: &str) -> Option<&'a str> {
        let (namespace, name) = id.split_once('#')?;
        let member = name.split_once('$');
        match property {
            "namespace" => Some(namespace),
            "name" => Some(member.map_or(name, |(root, _)| root)),
            "member" => member.map(|(_, field)| field),
            _ => None,
        }
    }

    fn descend(self, segment: Segment<'_>, out: &mut Vec<Self>) {
        match (self, segment) {
            // Bindings belong to the traversal, even on an anonymous recovery vertex.
            (Self::Shape(_, bindings), Key("var")) if out.is_empty() => {
                out.push(Self::Variables(bindings));
            }
            (Self::Variables(scope), Key(name)) => {
                if let Some(context) = scope.context {
                    out.extend(context.shapes(name, scope).map(|node| {
                        node.map_or(Self::Unavailable, |node| Self::Shape(node, scope))
                    }));
                }
            }
            (Self::Shape(vertex, _) | Self::Service(vertex), Key("id")) => {
                out.push(match &vertex.id {
                    VertexId::Known(id) => Self::Id(id),
                    VertexId::InheritedMember(owner) => Self::PartialId(Some(owner)),
                    VertexId::Anonymous => Self::PartialId(None),
                });
            }
            (Self::Shape(vertex, scope), Key("trait")) => out.push(match vertex.required_trait {
                Some(id) => Self::RequiredTrait(id, vertex, scope),
                None => vertex
                    .traits
                    .as_deref()
                    .map_or(Self::Unavailable, Self::Traits),
            }),
            (Self::Unavailable, _) => out.push(Self::Unavailable),
            (Self::Shape(vertex, _), Key("service")) if vertex.kind == "service" => {
                out.push(Self::Service(vertex));
            }
            (Self::Service(vertex), Key("version")) => out.extend(vertex.version.map(Self::Text)),
            (Self::Id(id) | Self::Text(id), Segment::Length) => {
                out.push(Self::Length(id.encode_utf16().count()));
            }
            (Self::UnknownText(Some(length)), Segment::Length) => out.push(Self::Length(length)),
            (Self::Length(n), Segment::Length) => out.push(Self::Length(n.to_string().len())),
            (
                Self::RequiredTrait(..) | Self::UnknownLength | Self::PositiveLength,
                Segment::Length,
            ) => out.push(Self::PositiveLength),
            (
                Self::PartialId(_) | Self::UnknownText(None) | Self::PartialObject,
                Segment::Length,
            ) => {
                out.push(Self::UnknownLength);
            }
            (Self::PartialObject, Key(_) | Segment::Keys | Segment::Values) => {
                out.push(Self::Unavailable);
            }
            (Self::RequiredTrait(id, ..), Segment::Keys) => {
                // A first key exists, but additional keys can sort before this ID.
                // Unknown keys are still IDs, not arbitrary object values.
                out.extend([Self::PartialId(None), Self::Id(id)]);
            }
            (Self::RequiredTrait(_, vertex, scope), Key(_) | Segment::Values) => {
                if matches!(segment, Segment::Values) {
                    out.push(Self::Unavailable);
                }
                out.push(scope.required_value(vertex, segment));
            }
            (Self::PartialId(Some(_)), Key("member"))
            | (Self::PartialId(None), Key("namespace" | "name")) => {
                out.push(Self::UnknownText(None));
            }
            (Self::PartialId(Some(owner)), Key("namespace" | "name")) => {
                Self::Id(owner).descend(segment, out);
            }
            (Self::Node(Value::String(value)), Segment::Length) => {
                out.push(Self::Length(value.encode_utf16().count()));
            }
            (Self::Id(id), Key(property)) => {
                out.extend(Self::id_property(id, property).map(Self::Text));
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
    }

    fn is_unknown(&self) -> bool {
        match self {
            Self::Shape(vertex, _) | Self::Service(vertex) => {
                !matches!(vertex.id, VertexId::Known(_))
            }
            Self::PartialId(_)
            | Self::UnknownText(_)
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
            | Self::Unavailable
            | Self::PartialId(_)
            | Self::UnknownText(_)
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
                    | (Some(Part::Variables(_)), Key(_))
            );
            let mut next = Vec::new();
            for value in parts {
                value.descend(segment, &mut next);
            }
            parts = next;
        }
        // Keep gaps in order until after (first). Known siblings can witness
        // a match, but gaps cannot establish absence or a complete set.
        let count = parts.len();
        parts.retain(|part| !matches!(part, Part::Unavailable));
        let incomplete = parts.len() != count;
        if incomplete && parts.is_empty() {
            return None;
        }
        Some(Self {
            parts,
            projected,
            incomplete,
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
    pub(super) fn uses_variables(&self) -> bool {
        let reads = |operand: &Operand<'_>| matches!(operand, Operand::Path(path) if matches!(path.first(), Some(Key("var"))));
        match self {
            Self::Plain(path, _) => matches!(path.first(), Some(Key("var"))),
            Self::Scoped(path, assertions) => {
                matches!(path.first(), Some(Key("var")))
                    || (path.is_empty()
                        && assertions.iter().any(|(lhs, comparison)| {
                            reads(lhs) || comparison.values.iter().any(reads)
                        }))
            }
        }
    }

    pub(super) fn matches(&self, vertex: &Vertex<'_>, context: Option<&Context<'_>>) -> bool {
        alternatives(context, |scope| self.matches_shape(vertex, scope)) == Some(true)
    }

    pub(super) fn matches_error(&self, vertex: &Vertex<'_>, error: &'static str) -> Option<bool> {
        self.matches_shape(
            vertex,
            Scope {
                context: None,
                endpoint: &OnceCell::new(),
                error,
            },
        )
    }

    pub(super) fn matches_shape<'a>(
        &'a self,
        vertex: &'a Vertex<'a>,
        scope: Scope<'a>,
    ) -> Option<bool> {
        let root = Part::Shape(vertex, scope);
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
        // A known witness wins even if another operand is unavailable.
        let mut uncertain = lhs.incomplete;
        let values = self.values.iter().filter_map(|value| {
            let rhs = value.resolve(scope);
            uncertain |= rhs
                .as_ref()
                .is_none_or(|rhs| rhs.incomplete || rhs.parts.iter().any(Part::is_unknown));
            rhs
        });
        if self.matches(lhs, values) {
            return Some(true);
        }
        if uncertain {
            return None;
        }
        if let [Part::PositiveLength] = lhs.parts.as_slice() {
            let impossible = self.values.iter().all(|value| {
                let Operand::Literal(text) = value else {
                    return false;
                };
                match self.operator {
                    "=" => !is_positive_length_text(text),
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

    fn matches<'a>(
        &self,
        lhs: &Resolved<'_>,
        mut values: impl Iterator<Item = Resolved<'a>>,
    ) -> bool {
        if self.operator == "!=" {
            let has_required_value = lhs.parts.iter().any(|part| {
                matches!(
                    part,
                    Part::PartialId(_)
                        | Part::UnknownText(_)
                        | Part::UnknownLength
                        | Part::PositiveLength
                )
            });
            if lhs.projected || has_required_value {
                return self.matches_inequality(lhs, values, has_required_value);
            }
        }
        if self.operator == "="
            && let Some(left) = lhs.index(self.insensitive)
        {
            return values.any(|rhs| {
                rhs.parts
                    .iter()
                    .filter_map(|part| part.text(self.insensitive))
                    .any(|text| left.0.contains(&Some(text)))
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

    fn matches_inequality<'a>(
        &self,
        lhs: &Resolved<'_>,
        mut values: impl Iterator<Item = Resolved<'a>>,
        has_required_value: bool,
    ) -> bool {
        let left = lhs.index(self.insensitive);
        let count = left
            .as_ref()
            .map_or(0, ProjectionIndex::distinct_text_count);
        if count == 0 && !has_required_value {
            return false;
        }
        let has_positive_length = has_required_value
            && lhs
                .parts
                .iter()
                .any(|part| matches!(part, Part::PositiveLength));
        let mut first = None;
        let mut differs_from_positive_length = None;
        values.any(|rhs| {
            rhs.parts.iter().any(|part| {
                if matches!(part, Part::PositiveLength) {
                    return *differs_from_positive_length.get_or_insert_with(|| {
                        count > 1
                            || left.as_ref().is_some_and(|index| {
                                index
                                    .0
                                    .iter()
                                    .flatten()
                                    .any(|text| !is_positive_length_text(text))
                            })
                    });
                }
                let Some(text) = part.text(self.insensitive) else {
                    return false;
                };
                // Even an unknown required value cannot equal two distinct texts.
                count > 1
                    || (has_positive_length && !is_positive_length_text(&text))
                    || (has_required_value
                        && first.get_or_insert_with(|| text.to_string()) != text.as_ref())
                    || (count == 1
                        && left
                            .as_ref()
                            .is_some_and(|index| !index.0.contains(&Some(text))))
            })
        })
    }
}

fn is_positive_length_text(text: &str) -> bool {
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
            .is_some_and(|text| !is_positive_length_text(&text));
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
