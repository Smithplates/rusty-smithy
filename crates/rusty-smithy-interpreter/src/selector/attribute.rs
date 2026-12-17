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

    fn required_value(self, vertex: &'a Vertex<'a>) -> Part<'a> {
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
    PositiveLength,
    Traits(&'a Traits),
    RequiredTrait(&'a str, &'a Vertex<'a>, Scope<'a>),
    PartialObject,
    OptionalTraits,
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
    // The first reachable entry can vary. Keep properties common to all
    // possible leading entries without treating one alternative as certain.
    fn first_type(self, other: Self) -> Self {
        match (self, other) {
            (Self::Id(a), Self::Id(b)) if a == b => self,
            (Self::Id(id), Self::PartialId(None)) | (Self::PartialId(None), Self::Id(id))
                if !id.contains('$') =>
            {
                Self::PartialId(None)
            }
            (Self::PartialId(None), Self::PartialId(None)) => self,
            (Self::Text(a), Self::Text(b)) if a == b => self,
            (Self::Text(_) | Self::UnknownText(_), Self::Text(_) | Self::UnknownText(_)) => {
                let length = |part| match part {
                    Self::Text(text) => Some(text.encode_utf16().count()),
                    Self::UnknownText(length) => length,
                    _ => None,
                };
                Self::UnknownText(length(self).filter(|len| Some(*len) == length(other)))
            }
            (Self::Length(a), Self::Length(b)) if a == b => self,
            (
                Self::Length(1..) | Self::PositiveLength,
                Self::Length(1..) | Self::PositiveLength,
            ) => Self::PositiveLength,
            (
                Self::Length(_) | Self::UnknownLength | Self::PositiveLength,
                Self::Length(_) | Self::UnknownLength | Self::PositiveLength,
            ) => Self::UnknownLength,
            _ => Self::UnknownNode,
        }
    }

    fn id_property(id: &'a str, property: &str) -> Option<&'a str> {
        let (namespace, name) = id.split_once('#')?;
        let member = name.split_once('$');
        match property {
            "namespace" => Some(namespace),
            "name" => Some(member.map_or(name, |(root, _)| root)),
            "member" => member.map(|(_, field)| field),
            _ => None,
        }
    }

    fn projects(self, segment: Segment<'_>) -> bool {
        matches!(
            (self, segment),
            (
                Self::Traits(_)
                    | Self::RequiredTrait(..)
                    | Self::PartialObject
                    | Self::OptionalTraits
                    | Self::UnknownNode
                    | Self::Node(Value::Object(_)),
                Segment::Keys | Segment::Values
            ) | (Self::Node(Value::Array(_)), Segment::Values)
                | (Self::Variables(_), Key(_))
        )
    }

    fn descend(self, segment: Segment<'_>, out: &mut Vec<Self>, optional: &mut Option<Self>) {
        match (self, segment) {
            (Self::Shape(vertex, _) | Self::Service(vertex), Key("id")) => {
                out.push(match &vertex.id {
                    VertexId::Known(id) => Self::Id(id),
                    VertexId::InheritedMember(owner) => Self::PartialId(Some(owner)),
                    VertexId::Anonymous => Self::PartialId(None),
                });
            }
            (Self::Shape(vertex, scope), Key("trait")) => match vertex.required_trait {
                Some(id) => out.push(Self::RequiredTrait(id, vertex, scope)),
                None => match vertex.traits.as_deref() {
                    Some(map) => out.push(Self::Traits(map)),
                    None => *optional = Some(Self::OptionalTraits),
                },
            },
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
                Self::PartialId(_)
                | Self::UnknownText(None)
                | Self::PartialObject
                | Self::OptionalTraits,
                Segment::Length,
            ) => out.push(Self::UnknownLength),
            (Self::RequiredTrait(id, ..), Segment::Keys) => {
                // A first key exists, but additional keys can sort before this ID.
                // Unknown keys are still IDs, not arbitrary object values.
                out.push(Self::Id(id));
                *optional = Some(Self::PartialId(None));
            }
            (Self::RequiredTrait(_, vertex, scope), Segment::Values) => {
                out.push(scope.required_value(vertex));
                *optional = Some(Self::UnknownNode);
            }
            (Self::RequiredTrait(id, vertex, scope), Key(name))
                if id == name || id.strip_prefix("smithy.api#") == Some(name) =>
            {
                out.push(scope.required_value(vertex));
            }
            (Self::PartialId(Some(_)), Key("member"))
            | (Self::PartialId(None), Key("namespace" | "name")) => {
                out.push(Self::UnknownText(None));
            }
            (Self::PartialId(Some(owner)), Key(property @ ("namespace" | "name"))) => {
                out.extend(Self::id_property(owner, property).map(Self::Text));
            }
            (Self::Node(Value::String(value)), Segment::Length) => {
                out.push(Self::Length(value.encode_utf16().count()));
            }
            (Self::Id(id), Key(property)) => {
                out.extend(Self::id_property(id, property).map(Self::Text));
            }
            (Self::Traits(map), Segment::Keys) => out.extend(map.keys().map(|id| Self::Id(id))),
            (Self::OptionalTraits, Segment::Keys) => *optional = Some(Self::PartialId(None)),
            (Self::PartialObject | Self::UnknownNode, Segment::Keys) => {
                *optional = Some(Self::UnknownText(None));
            }
            (Self::UnknownNode, Segment::Length) => *optional = Some(Self::UnknownLength),
            (Self::RequiredTrait(..), Key(_))
            | (
                Self::PartialObject | Self::OptionalTraits | Self::UnknownNode,
                Segment::Values | Key(_),
            ) => {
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
                let node = if matches!(part, Self::Traits(_)) {
                    trait_value(map, name)
                } else {
                    map.get(name)
                };
                // A null field is absent; a projection can still contain null elements.
                out.extend(node.filter(|v| !matches!(v, Value::Null)).map(Self::Node));
            }
            _ => {}
        }
    }

    fn minimum_length(self) -> Option<usize> {
        match self {
            Self::UnknownLength => Some(0),
            Self::PositiveLength => Some(1),
            _ => None,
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
            | Self::UnknownNode
            | Self::OptionalTraits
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
            | Self::UnknownText(_)
            | Self::UnknownLength
            | Self::UnknownNode
            | Self::OptionalTraits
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
    optional: Vec<Part<'a>>,
}

impl<'a> Resolved<'a> {
    fn resolve(scope: Part<'a>, path: &[Segment<'_>]) -> Self {
        let mut parts = vec![(scope, true)];
        // A projection stays projected through property lookups, even when
        // only one value survives. Selecting its first value consumes it.
        let mut projected = false;
        let mut values = Vec::new();
        for &segment in path {
            if projected && matches!(segment, Segment::First) {
                let first = Self::first(&parts);
                parts.clear();
                parts.extend(first);
                projected = false;
                continue;
            }
            let mut next = Vec::new();
            let mut bindings = None::<(Part<'_>, bool)>;
            for (part, required) in parts {
                projected |= part.projects(segment);
                match (part, segment) {
                    // Bindings belong to the traversal, even on an anonymous vertex.
                    (Part::Shape(_, scope), Key("var")) => {
                        bindings.get_or_insert((Part::Variables(scope), false)).1 |= required;
                    }
                    (Part::Variables(scope), Key(name)) if let Some(context) = scope.context => {
                        next.extend(context.shapes(name, scope).map(|(node, present)| {
                            (Part::Shape(node, scope), required && present)
                        }));
                    }
                    _ => {
                        let mut optional = None;
                        part.descend(segment, &mut values, &mut optional);
                        // Extra keys or values may sort before the required entry.
                        next.extend(optional.map(|value| (value, false)));
                        next.extend(values.drain(..).map(|value| (value, required)));
                    }
                }
            }
            next.extend(bindings);
            parts = next;
        }
        let mut resolved = Self {
            parts: Vec::new(),
            projected,
            optional: Vec::new(),
        };
        for (part, required) in parts {
            if required {
                resolved.parts.push(part);
            } else {
                resolved.optional.push(part);
            }
        }
        resolved
    }

    fn first(parts: &[(Part<'a>, bool)]) -> Option<(Part<'a>, bool)> {
        let mut first = None;
        let mut can_be_null = false;
        for &(part, required) in parts {
            can_be_null |= matches!(part, Part::UnknownNode | Part::Node(Value::Null));
            if !matches!(part, Part::Node(Value::Null)) {
                first = Some(first.map_or(part, |earlier| Part::first_type(earlier, part)));
            }
            if required {
                return first.map(|part| (part, !can_be_null));
            }
        }
        first.map(|part| (part, false))
    }

    fn is_uncertain(&self) -> bool {
        !self.optional.is_empty() || self.parts.iter().any(Part::is_unknown)
    }

    fn has_parts(&self) -> Option<bool> {
        (!self.parts.is_empty() || self.optional.is_empty()).then_some(!self.parts.is_empty())
    }

    // Exact pairs have already missed. Group unknown lengths by the weakest
    // bound so projected equality still takes linear time.
    fn may_match_unknown(&self, other: &Self, operator: &str, reversed: bool) -> bool {
        let mut minimum = None;
        for part in self.parts.iter().chain(&self.optional) {
            if let Some(bound) = part.minimum_length() {
                minimum = Some(minimum.map_or(bound, |n: usize| n.min(bound)));
            } else if part.is_unknown() || !self.optional.is_empty() {
                return other.has_parts() != Some(false);
            }
        }
        minimum.is_some_and(|bound| {
            other.parts.iter().chain(&other.optional).any(|part| {
                part.is_unknown()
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
                    && let Some(map) = vertex.traits.as_deref()
                    && comparison.is_none()
                {
                    return Some(trait_value(map, id).is_some());
                }
                let lhs = Resolved::resolve(root, path);
                comparison
                    .as_ref()
                    .map_or_else(|| lhs.has_parts(), |test| test.result(&lhs, root))
            }
            // Bind once per element, not once per assertion.
            Self::Scoped(path, assertions) => {
                let resolved = Resolved::resolve(root, path);
                let check_scope = |scope| {
                    super::local_result(
                        assertions
                            .iter()
                            .map(|(lhs, test)| test.result(&lhs.resolve(scope), scope)),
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
    fn resolve<'a>(&'a self, scope: Part<'a>) -> Resolved<'a> {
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
                            let rhs = value.resolve(scope);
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
        let mut rhs_uncertain = false;
        let values = self.values.iter().map(|value| {
            let rhs = value.resolve(scope);
            rhs_uncertain |= rhs.is_uncertain();
            rhs
        });
        if self.matches(lhs, values) {
            return Some(true);
        }
        if matches!(self.operator, "=" | "<" | "<=" | ">" | ">=") {
            let possible = (lhs.is_uncertain() || rhs_uncertain)
                && self.values.iter().any(|value| {
                    let rhs = value.resolve(scope);
                    lhs.may_match_unknown(&rhs, self.operator, false)
                        || rhs.may_match_unknown(lhs, self.operator, true)
                });
            return (!possible).then_some(false);
        }
        let rhs_matters = !lhs.parts.is_empty() || self.operator.starts_with('{');
        // Some comparisons can miss without consuming the right operands.
        let uncertain = lhs.is_uncertain()
            || rhs_matters
                && (rhs_uncertain
                    || self
                        .values
                        .iter()
                        .any(|value| value.resolve(scope).is_uncertain()));
        (!uncertain).then_some(false)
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
                if lhs.is_uncertain() || rhs.is_uncertain() {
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
        values.any(|rhs| {
            lhs.parts.iter().any(|a| {
                rhs.parts
                    .iter()
                    .any(|b| compare(a, b, self.operator, self.insensitive))
            })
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
        let minimum = lhs
            .parts
            .iter()
            .filter_map(|part| part.minimum_length())
            .max();
        let mut first = None;
        let single = left
            .as_ref()
            .and_then(|index| index.0.iter().flatten().next());
        values.any(|rhs| {
            rhs.parts.iter().any(|part| {
                if let Some(lower) = part.minimum_length() {
                    return count > 1
                        || single.is_some_and(|text| !is_possible_length(text, lower));
                }
                let Some(text) = part.text(self.insensitive) else {
                    return false;
                };
                // Even an unknown required value cannot equal two distinct texts.
                count > 1
                    || (has_required_value
                        && minimum.is_some_and(|m| !is_possible_length(&text, m)))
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
