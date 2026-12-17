use std::borrow::Cow;
use std::cell::OnceCell;
use std::cmp::Ordering;
use std::collections::{BTreeSet, HashSet};
use std::mem::discriminant;

use aho_corasick::{AhoCorasick, AhoCorasickKind, MatchKind};

use rusty_smithy_ast::{
    is_valid_absolute_root_id, is_valid_identifier,
    lexical::{identifier_prefix, is_valid_number},
};

use super::ErrorValue;
use super::graph::{Graph, SYNTHETIC_ENUM, Vertex, VertexId};
use super::variables::{Context, Mask};
use crate::{
    ENUM_VALUE, MetadataValue as Value, Traits, metadata,
    operation::{ERROR, ERROR_CLASSES},
};
use IdDomain::{Member, Root};
use Segment::Key;

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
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

#[derive(PartialEq, Eq, Hash)]
pub(super) enum Operand<'a> {
    Literal(&'a str),
    Path(Vec<Segment<'a>>),
}

pub(super) struct Comparison<'a> {
    pub operator: &'static str,
    pub values: Vec<Operand<'a>>,
    pub insensitive: bool,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Projection {
    Absent,
    Possible,
    Present,
}

#[derive(Clone, Copy)]
pub(super) struct Scope<'a> {
    graph: &'a Graph<'a>,
    context: Option<&'a Context<'a>>,
    endpoint: &'a OnceCell<*const ()>,
    error: &'static str,
    optional_error: Option<(&'a OnceCell<*const ()>, u8)>,
}

pub(super) fn alternatives(
    graph: &Graph<'_>,
    context: Option<&Context<'_>>,
    check: impl Fn(Scope<'_>) -> Option<bool>,
) -> Option<bool> {
    let [client, server] = choices(graph, context, &OnceCell::new(), check);
    client.filter(|result| Some(*result) == server)
}

pub(super) fn with_assumption(
    graph: &Graph<'_>,
    vertex: &Vertex<'_>,
    value: ErrorValue,
    check: impl Fn(Scope<'_>) -> Option<bool>,
) -> Option<bool> {
    if value == ErrorValue::Unassigned {
        return alternatives(graph, None, check);
    }
    let endpoint = OnceCell::new();
    let optional = OnceCell::from(std::ptr::from_ref(vertex).cast());
    let error = value.class().unwrap_or("client");
    check(Scope {
        graph,
        context: None,
        endpoint: &endpoint,
        error,
        optional_error: (!vertex.requires_error())
            .then_some((&optional, value.class().map_or(Mask::ABSENT, Mask::class))),
    })
}

pub(super) fn choices(
    graph: &Graph<'_>,
    context: Option<&Context<'_>>,
    endpoint: &OnceCell<*const ()>,
    check: impl Fn(Scope<'_>) -> Option<bool>,
) -> [Option<bool>; 2] {
    let scope = Scope {
        graph,
        context,
        endpoint,
        error: "client",
        optional_error: None,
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
    pub(super) fn optional_error_result(
        self,
        check: impl Fn(Scope<'_>) -> Option<bool>,
    ) -> Option<bool> {
        if self.optional_error.is_some() {
            return check(self);
        }
        let endpoint = OnceCell::new();
        let check = |value| check(self.with_class(&endpoint, value));
        let absent = check(Mask::ABSENT)?;
        (endpoint.get().is_none()
            || [Mask::CLIENT, Mask::SERVER]
                .into_iter()
                .all(|value| check(value) == Some(absent)))
        .then_some(absent)
    }

    pub(super) fn with_class<'b>(self, endpoint: &'b OnceCell<*const ()>, value: u8) -> Scope<'b>
    where
        'a: 'b,
    {
        Scope {
            optional_error: Some((endpoint, value)),
            ..self
        }
    }

    pub(super) fn available(self, identity: *const (), domain: u8) -> u8 {
        let bits = self
            .context
            .map_or(domain, |ctx| ctx.available(identity, domain));
        if bits.count_ones() <= 1 {
            return bits;
        }
        let probe = if domain == Mask::REQUIRED {
            Some((self.endpoint, Mask::class(self.error)))
        } else {
            self.optional_error
        };
        if let Some((endpoint, value)) = probe
            && *endpoint.get_or_init(|| identity) == identity
        {
            return bits & value;
        }
        bits
    }

    fn required_value(self, vertex: &'a Vertex<'a>) -> Part<'a> {
        if vertex.required_trait.is_none()
            && let Some(value) =
                Mask::value(self.available(std::ptr::from_ref(vertex).cast(), Mask::OPTIONAL))
        {
            return Part::Text(value);
        }
        if !vertex.requires_error() {
            // @mixin is guaranteed, but its localTraits field is optional.
            return Part::PartialObject;
        }
        // Only aliases of the same endpoint share a choice. Retain
        // guaranteed lengths for other errors without branching again.
        let identity = std::ptr::from_ref(vertex).cast();
        if let Some(error) = Mask::value(self.available(identity, Mask::REQUIRED)) {
            Part::Text(error)
        } else {
            Part::UnknownText(Some(self.error.len()))
        }
    }

    fn trait_value(self, id: &str, vertex: &'a Vertex<'a>) -> Part<'a> {
        match id {
            SYNTHETIC_ENUM => Part::EnumList(None),
            ENUM_VALUE => Part::enum_wire(self.graph, vertex),
            _ => self.required_value(vertex),
        }
    }
}

#[derive(Clone, Copy)]
enum IdDomain<'a> {
    Root { exclude_error: bool },
    Member(&'a str),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum EnumKeyMeasure {
    Name,
    Length,
    LengthDigits,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum FiniteDomain {
    EnumKey {
        includes_required: bool,
        measure: EnumKeyMeasure,
    },
    EnumEntryLength,
}

#[derive(Clone, Copy)]
enum Part<'a> {
    Shape(&'a Vertex<'a>, Scope<'a>),
    Variables(Scope<'a>),
    Service(&'a Vertex<'a>),
    Id(&'a str),
    PartialId(IdDomain<'a>),
    Text(&'a str),
    ErrorClass,
    UnknownText(Option<usize>),
    NonemptyText,
    UnknownInteger,
    UnknownIdentifier,
    UnknownNamespace,
    AtLeast(usize),
    Traits(&'a Graph<'a>, &'a Vertex<'a>, &'a Traits),
    RequiredTrait(&'a str, &'a Vertex<'a>, Scope<'a>),
    EnumList(Option<(&'a Graph<'a>, &'a Vertex<'a>, &'a [Value])>),
    EnumEntry(Option<(&'a Traits, &'a Vertex<'a>)>),
    EnumTags {
        known: &'a [Value],
        internal: Option<bool>,
        open: bool,
    },
    Finite(FiniteDomain),
    EnumFieldValue,
    PartialObject,
    UnknownTraits {
        vertex: Option<&'a Vertex<'a>>,
        error_absent: bool,
    },
    UnknownNode {
        nullable: bool,
    },
    Node(&'a Value),
    Length(usize),
}

fn trait_id<'a>(map: Option<&Traits>, name: &'a str) -> Cow<'a, str> {
    if matches!(name, "enum" | "smithy.api#enum")
        && map.is_some_and(|map| map.contains_key(SYNTHETIC_ENUM))
    {
        return Cow::Borrowed(SYNTHETIC_ENUM);
    }
    if name.contains('#') {
        Cow::Borrowed(name)
    } else {
        Cow::Owned(format!("smithy.api#{name}"))
    }
}

fn trait_alias(name: &str) -> &str {
    match name {
        "enum" | "smithy.api#enum" => SYNTHETIC_ENUM,
        "error" => ERROR,
        _ => name,
    }
}

impl Part<'_> {
    // The first reachable entry can vary. Keep properties common to all
    // possible leading entries without treating one alternative as certain.
    fn first_type(self, other: Self) -> Self {
        match (self, other) {
            (Self::Id(a), Self::Id(b)) if a == b => self,
            (Self::Id(id), Self::PartialId(Root { exclude_error }))
            | (Self::PartialId(Root { exclude_error }), Self::Id(id))
                if !id.contains('$') =>
            {
                Self::PartialId(Root {
                    exclude_error: exclude_error && !id.eq_ignore_ascii_case(ERROR),
                })
            }
            (
                Self::PartialId(Root { exclude_error: a }),
                Self::PartialId(Root { exclude_error: b }),
            ) => Self::PartialId(Root {
                exclude_error: a && b,
            }),
            (Self::UnknownIdentifier, Self::UnknownIdentifier)
            | (Self::ErrorClass, Self::ErrorClass) => self,
            (Self::Finite(a), Self::Finite(b)) if a == b => self,
            (
                Self::Finite(FiniteDomain::EnumKey {
                    includes_required: a,
                    measure,
                }),
                Self::Finite(FiniteDomain::EnumKey {
                    includes_required: b,
                    measure: other,
                }),
            ) if measure == other => Self::Finite(FiniteDomain::EnumKey {
                includes_required: a || b,
                measure,
            }),
            (Self::Finite(domain), known) | (known, Self::Finite(domain)) => {
                domain.including_first(known)
            }
            (Self::Text(a), Self::Text(b)) if a == b => self,
            (
                Self::EnumFieldValue,
                Self::EnumFieldValue
                | Self::UnknownIdentifier
                | Self::NonemptyText
                | Self::UnknownText(_)
                | Self::EnumTags { .. },
            )
            | (
                Self::UnknownIdentifier
                | Self::NonemptyText
                | Self::UnknownText(_)
                | Self::EnumTags { .. },
                Self::EnumFieldValue,
            )
            | (Self::EnumTags { .. }, _)
            | (_, Self::EnumTags { .. }) => Self::EnumFieldValue,
            (Self::UnknownNamespace, Self::UnknownNamespace | Self::UnknownIdentifier)
            | (Self::UnknownIdentifier, Self::UnknownNamespace) => Self::UnknownNamespace,
            (kind @ (Self::UnknownIdentifier | Self::UnknownNamespace), Self::Text(text))
            | (Self::Text(text), kind @ (Self::UnknownIdentifier | Self::UnknownNamespace))
                if kind.text_equals(text, false) != Some(false) =>
            {
                kind
            }
            (
                Self::Text(_)
                | Self::UnknownText(_)
                | Self::NonemptyText
                | Self::UnknownIdentifier
                | Self::UnknownNamespace,
                Self::Text(_)
                | Self::UnknownText(_)
                | Self::NonemptyText
                | Self::UnknownIdentifier
                | Self::UnknownNamespace,
            ) => {
                let length = |part| match part {
                    Self::Text(text) => Some(text.encode_utf16().count()),
                    Self::UnknownText(length) => length,
                    _ => None,
                };
                let nonempty = |part: Self| {
                    part.has_nonempty_unknown_text()
                        || matches!(part, Self::Text(s) if !s.is_empty())
                };
                if let Some(len) = length(self).filter(|len| Some(*len) == length(other)) {
                    Self::UnknownText(Some(len))
                } else if nonempty(self) && nonempty(other) {
                    Self::NonemptyText
                } else {
                    Self::UnknownText(None)
                }
            }
            (Self::Length(a), Self::Length(b)) if a == b => self,
            (Self::Length(a) | Self::AtLeast(a), Self::Length(b) | Self::AtLeast(b)) => {
                Self::AtLeast(a.min(b))
            }
            _ => Self::UnknownNode {
                nullable: self.is_nullable() || other.is_nullable(),
            },
        }
    }
}

const REQUIRED_ENUM_KEYS: [&str; 2] = ["name", "value"];
const OPTIONAL_ENUM_KEYS: [&str; 3] = ["documentation", "deprecated", "tags"];

impl FiniteDomain {
    fn including_first(self, known: Part<'_>) -> Part<'_> {
        let domain = Part::Finite(match self {
            Self::EnumKey { measure, .. } => Self::EnumKey {
                includes_required: true,
                measure,
            },
            Self::EnumEntryLength => self,
        });
        if known
            .text(false)
            .is_some_and(|text| domain.text_equals(&text, false) != Some(false))
        {
            domain
        } else {
            Part::UnknownNode { nullable: false }
        }
    }

    fn values<'a>(self) -> impl Iterator<Item = Part<'a>> {
        let (keys, lengths) = match self {
            Self::EnumKey {
                includes_required,
                measure,
            } => (Some((includes_required, measure)), None),
            Self::EnumEntryLength => (
                None,
                Some(
                    REQUIRED_ENUM_KEYS.len()..=REQUIRED_ENUM_KEYS.len() + OPTIONAL_ENUM_KEYS.len(),
                ),
            ),
        };
        keys.into_iter()
            .flat_map(|(includes_required, measure)| {
                OPTIONAL_ENUM_KEYS
                    .into_iter()
                    .chain(
                        includes_required
                            .then_some(REQUIRED_ENUM_KEYS)
                            .into_iter()
                            .flatten(),
                    )
                    .map(move |key| match measure {
                        EnumKeyMeasure::Name => Part::Text(key),
                        EnumKeyMeasure::Length => Part::Length(key.len()),
                        EnumKeyMeasure::LengthDigits => Part::Length(key.len().to_string().len()),
                    })
            })
            .chain(lengths.into_iter().flatten().map(Part::Length))
    }

    fn length<'a>(self) -> Part<'a> {
        match self {
            Self::EnumKey {
                includes_required,
                measure: EnumKeyMeasure::Name,
            } => Part::Finite(Self::EnumKey {
                includes_required,
                measure: EnumKeyMeasure::Length,
            }),
            Self::EnumKey {
                includes_required,
                measure: EnumKeyMeasure::Length,
            } => Part::Finite(Self::EnumKey {
                includes_required,
                measure: EnumKeyMeasure::LengthDigits,
            }),
            Self::EnumKey {
                measure: EnumKeyMeasure::LengthDigits,
                ..
            }
            | Self::EnumEntryLength => Part::Length(1),
        }
    }
}

impl<'a> Part<'a> {
    fn finite_values(self) -> Option<impl Iterator<Item = Self>> {
        let Self::Finite(domain) = self else {
            return None;
        };
        Some(domain.values())
    }

    fn has_synthetic_enum(&self) -> bool {
        match self {
            Self::Traits(_, _, map) => map.contains_key(SYNTHETIC_ENUM),
            Self::RequiredTrait(_, vertex, _) => vertex.kind == "enum",
            _ => false,
        }
    }

    fn may_project_finite_domain(self) -> bool {
        match self {
            Self::Shape(vertex, _)
            | Self::RequiredTrait(_, vertex, _)
            | Self::Traits(_, vertex, _) => {
                vertex.kind == "enum" && (vertex.traits.is_none() || vertex.incomplete_enum_members)
            }
            Self::EnumList(_) | Self::EnumEntry(_) | Self::Finite(_) => true,
            _ => false,
        }
    }

    fn is_nullable(&self) -> bool {
        matches!(
            self,
            Self::Node(Value::Null) | Self::UnknownNode { nullable: true }
        )
    }

    fn projection(self, segment: Segment<'_>) -> Projection {
        match (self, segment) {
            (
                Self::Traits(..)
                | Self::RequiredTrait(..)
                | Self::EnumEntry(_)
                | Self::PartialObject
                | Self::UnknownTraits { .. }
                | Self::Node(Value::Object(_)),
                Segment::Keys | Segment::Values,
            )
            | (Self::Variables(_), Key(_))
            | (
                Self::Node(Value::Array(_)) | Self::EnumList(_) | Self::EnumTags { .. },
                Segment::Values,
            ) => Projection::Present,
            (Self::UnknownNode { .. }, Segment::Keys | Segment::Values)
            | (Self::EnumFieldValue, Segment::Values) => Projection::Possible,
            _ => Projection::Absent,
        }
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

    fn unknown_trait_value(name: &str) -> Self {
        if matches!(name, "error" | ERROR) {
            Self::ErrorClass
        } else {
            Self::UnknownNode { nullable: false }
        }
    }

    fn shape_id(id: &'a VertexId) -> Self {
        match id {
            VertexId::Known(id) => Self::Id(id),
            VertexId::InheritedMember(owner) => Self::PartialId(Member(owner)),
            VertexId::Anonymous => Self::PartialId(Root {
                exclude_error: false,
            }),
        }
    }

    fn shape_traits(vertex: &'a Vertex<'a>, scope: Scope<'a>) -> Self {
        if let Some(map) = vertex.traits.as_deref() {
            return Self::Traits(scope.graph, vertex, map);
        }
        if let Some(id) = vertex.required_trait {
            return Self::RequiredTrait(id, vertex, scope);
        }
        let known_slot = matches!(vertex.id, VertexId::Known(_)).then_some(vertex);
        let error = if known_slot
            .is_none_or(|vertex| vertex.eligible_traits.is_none() || vertex.may_inherit(ERROR))
        {
            scope.available(std::ptr::from_ref(vertex).cast(), Mask::OPTIONAL)
        } else {
            Mask::ABSENT
        };
        if Mask::value(error).is_some() {
            return Self::RequiredTrait(ERROR, vertex, scope);
        }
        if vertex.kind == "enum" {
            Self::RequiredTrait(SYNTHETIC_ENUM, vertex, scope)
        } else {
            Self::UnknownTraits {
                vertex: known_slot,
                error_absent: error == Mask::ABSENT,
            }
        }
    }

    fn descend_map(
        self,
        map: &'a Traits,
        segment: Segment<'_>,
        out: &mut Vec<Self>,
        optional: &mut Vec<Self>,
    ) {
        let shape = match self {
            Self::Traits(graph, vertex, _) => Some((graph, vertex)),
            _ => None,
        };
        let vertex = shape.map(|(_, vertex)| vertex);
        let is_open = vertex.is_some_and(|vertex| vertex.eligible_traits.is_some());
        match segment {
            Segment::Keys if vertex.is_some() => {
                out.extend(map.keys().map(|id| Self::Id(id)));
            }
            Segment::Keys => out.extend(map.keys().map(|key| Self::Text(key))),
            Segment::Values => {
                out.extend(map.iter().map(|(id, value)| {
                    shape.map_or(Self::Node(value), |(graph, vertex)| {
                        Self::trait_part(graph, vertex, id, value)
                    })
                }));
                optional.extend(is_open.then_some(Self::UnknownNode { nullable: true }));
            }
            Segment::Length if is_open => out.push(Self::AtLeast(map.len())),
            Segment::Length => out.push(Self::Length(map.len())),
            Key(name) => {
                let id = vertex.map_or(Cow::Borrowed(name), |_| trait_id(Some(map), name));
                let value = map.get(id.as_ref());
                if let Some((graph, vertex)) = shape.filter(|(_, vertex)| vertex.may_inherit(&id)) {
                    let candidate = if id == ENUM_VALUE {
                        Self::enum_wire(graph, vertex)
                    } else {
                        Self::unknown_trait_value(&id)
                    };
                    if value.is_none() || vertex.may_inherit_null(&id) {
                        optional.push(candidate);
                    } else {
                        out.push(candidate);
                    }
                    return;
                }
                out.extend(
                    value
                        .filter(|value| {
                            !matches!(value, Value::Null)
                                || vertex.is_some_and(|vertex| vertex.requires_trait(&id))
                        })
                        .map(|value| {
                            shape.map_or(Self::Node(value), |(graph, vertex)| {
                                Self::trait_part(graph, vertex, &id, value)
                            })
                        }),
                );
            }
            Segment::First => {}
        }
    }

    fn descend_required_trait(
        id: &'a str,
        vertex: &'a Vertex<'a>,
        scope: Scope<'a>,
        segment: Segment<'_>,
        out: &mut Vec<Self>,
        optional: &mut Vec<Self>,
    ) {
        let extra_enum = vertex.kind == "enum" && id != SYNTHETIC_ENUM;
        let error_absent = id == SYNTHETIC_ENUM
            && scope.available(std::ptr::from_ref(vertex).cast(), Mask::OPTIONAL) == Mask::ABSENT;
        match segment {
            Segment::Length => out.push(Self::AtLeast(1 + usize::from(extra_enum))),
            Segment::Keys => {
                out.push(Self::Id(id));
                out.extend(extra_enum.then_some(Self::Id(SYNTHETIC_ENUM)));
                optional.push(Self::PartialId(Root {
                    exclude_error: error_absent,
                }));
            }
            Segment::Values => {
                out.push(scope.trait_value(id, vertex));
                out.extend(extra_enum.then_some(Self::EnumList(None)));
                optional.push(Self::UnknownNode { nullable: true });
            }
            Key(name)
                if vertex.kind == "enum"
                    && matches!(name, SYNTHETIC_ENUM | "enum" | "smithy.api#enum") =>
            {
                out.push(Self::EnumList(None));
            }
            Key(name) if id == name || id.strip_prefix("smithy.api#") == Some(name) => {
                out.push(scope.trait_value(id, vertex));
            }
            Key("error" | ERROR) if error_absent => {}
            Key(name)
                if !name.contains('$')
                    && (vertex.eligible_traits.is_none()
                        || vertex.may_inherit(&trait_id(None, name))) =>
            {
                optional.push(Self::unknown_trait_value(name));
            }
            _ => {}
        }
    }

    fn descend_unknown_traits(
        vertex: Option<&'a Vertex<'a>>,
        error_absent: bool,
        segment: Segment<'_>,
        out: &mut Vec<Self>,
        optional: &mut Vec<Self>,
    ) {
        let eligible = vertex.filter(|vertex| vertex.eligible_traits.is_some());
        match segment {
            Segment::Length => out.push(Self::AtLeast(0)),
            Segment::Keys => {
                if let Some(vertex) = eligible {
                    optional.extend(
                        vertex
                            .possible_trait_ids()
                            .filter(|id| !error_absent || *id != ERROR)
                            .map(Self::Id),
                    );
                } else {
                    optional.push(Self::PartialId(Root {
                        exclude_error: error_absent,
                    }));
                }
            }
            Segment::Values => optional.push(Self::UnknownNode { nullable: true }),
            Key(name)
                if !(name.contains('$') || error_absent && matches!(name, "error" | ERROR))
                    && eligible.is_none_or(|vertex| vertex.may_inherit(&trait_id(None, name))) =>
            {
                optional.push(Self::unknown_trait_value(name));
            }
            _ => {}
        }
    }

    fn descend(self, segment: Segment<'_>, out: &mut Vec<Self>, optional: &mut Vec<Self>) {
        match (self, segment) {
            (Self::RequiredTrait(id, vertex, scope), _) => {
                Self::descend_required_trait(id, vertex, scope, segment, out, optional);
            }
            (
                Self::UnknownTraits {
                    vertex,
                    error_absent,
                },
                _,
            ) => {
                Self::descend_unknown_traits(vertex, error_absent, segment, out, optional);
            }
            (Self::EnumList(_) | Self::EnumEntry(_) | Self::EnumTags { .. }, _) => {
                self.descend_partial_enum(segment, out, optional);
            }
            (Self::Shape(vertex, _) | Self::Service(vertex), Key("id")) => {
                out.push(Self::shape_id(&vertex.id));
            }
            (Self::Shape(vertex, scope), Key("trait")) => {
                out.push(Self::shape_traits(vertex, scope));
            }
            (Self::Shape(vertex, _), Key("service")) if vertex.kind == "service" => {
                out.push(Self::Service(vertex));
            }
            (Self::Service(vertex), Key("version")) => out.extend(vertex.version.map(Self::Text)),
            (Self::Id(id) | Self::Text(id), Segment::Length) => {
                out.push(Self::Length(id.encode_utf16().count()));
            }
            (Self::UnknownText(Some(length)), Segment::Length) => out.push(Self::Length(length)),
            (Self::ErrorClass, Segment::Length) => out.push(Self::Length(ERROR_CLASSES[0].len())),
            (Self::Length(n), Segment::Length) => out.push(Self::Length(n.to_string().len())),
            (Self::PartialId(Member(owner)), Segment::Length) => {
                out.push(Self::AtLeast(owner.encode_utf16().count() + 2));
            }
            (Self::PartialId(Root { .. }), Segment::Length) => out.push(Self::AtLeast(3)),
            (Self::Finite(domain), Segment::Length) => out.push(domain.length()),
            (Self::AtLeast(minimum), Segment::Length) => {
                out.push(Self::AtLeast(minimum.to_string().len()));
            }
            (
                Self::NonemptyText | Self::UnknownIdentifier | Self::UnknownNamespace,
                Segment::Length,
            ) => out.push(Self::AtLeast(1)),
            (Self::UnknownText(None) | Self::PartialObject, Segment::Length) => {
                out.push(Self::AtLeast(0));
            }
            (Self::PartialId(Member(_)), Key("member"))
            | (Self::PartialId(Root { .. }), Key("name")) => {
                out.push(Self::UnknownIdentifier);
            }
            (Self::PartialId(Root { .. }), Key("namespace")) => out.push(Self::UnknownNamespace),
            (Self::Node(Value::String(value)), Segment::Length) => {
                out.push(Self::Length(value.encode_utf16().count()));
            }
            (Self::PartialId(Member(id)), Key(property @ ("namespace" | "name")))
            | (Self::Id(id), Key(property)) => out.extend(Self::id_component(id, property)),
            (Self::PartialObject | Self::UnknownNode { .. }, Segment::Keys) => {
                optional.push(Self::UnknownText(None));
            }
            (Self::UnknownNode { .. } | Self::EnumFieldValue, Segment::Length) => {
                optional.push(Self::AtLeast(0));
            }
            (Self::EnumFieldValue, Segment::Values) => optional.push(Self::UnknownText(None)),
            (Self::PartialObject | Self::UnknownNode { .. }, Segment::Values | Key(_)) => {
                optional.push(Self::UnknownNode { nullable: true });
            }
            (Self::Traits(_, _, map) | Self::Node(Value::Object(map)), _) => {
                self.descend_map(map, segment, out, optional);
            }
            (Self::Node(Value::Array(items)), Segment::Values) => {
                out.extend(items.iter().map(Self::Node));
            }
            (Self::Node(Value::Array(items)), Segment::Length) => {
                out.push(Self::Length(items.len()));
            }
            _ => {}
        }
    }

    fn descend_partial_enum(self, key: Segment<'_>, out: &mut Vec<Self>, possible: &mut Vec<Self>) {
        use Segment::{Length, Values};

        match (self, key) {
            (Self::EnumList(known), Length) => {
                out.push(Self::AtLeast(
                    known.map_or(1, |(_, _, items)| items.len().max(1)),
                ));
            }
            (Self::EnumList(known), Values) => {
                if let Some((graph, owner, items)) = known.filter(|(_, _, items)| !items.is_empty())
                {
                    let members = owner
                        .edges(false)
                        .iter()
                        .filter(|&&(label, _)| label == "member")
                        .map(|&(_, i)| graph.vertex(i))
                        .filter(|member| matches!(member.id, VertexId::Known(_)));
                    out.extend(items.iter().zip(members).filter_map(|(entry, member)| {
                        let Value::Object(fields) = entry else {
                            return None;
                        };
                        Some(Self::EnumEntry(Some((fields, member))))
                    }));
                    possible.push(Self::EnumEntry(None));
                } else {
                    out.push(Self::EnumEntry(None));
                }
            }
            (Self::EnumEntry(known), key) => Self::project_enum_fields(known, key, out, possible),
            (
                Self::EnumTags {
                    known,
                    internal,
                    open,
                },
                Length,
            ) => {
                let count = known.len() + usize::from(internal == Some(true));
                out.push(if open || internal == Some(false) {
                    Self::AtLeast(count.max(1))
                } else {
                    Self::Length(count)
                });
            }
            (
                Self::EnumTags {
                    known,
                    internal,
                    open,
                },
                Values,
            ) => {
                out.extend(known.iter().map(Self::Node));
                match internal {
                    Some(true) => out.push(Self::Text("internal")),
                    Some(false) => possible.push(Self::Text("internal")),
                    None => {}
                }
                if open {
                    possible.push(Self::UnknownText(None));
                }
            }
            _ => {}
        }
    }

    fn project_enum_fields(
        known: Option<(&'a Traits, &'a Vertex<'a>)>,
        key: Segment<'_>,
        out: &mut Vec<Self>,
        possible: &mut Vec<Self>,
    ) {
        use Segment::{Keys, Length, Values};

        let entries = Self::enum_fields(known);
        if known.is_none() {
            match key {
                Length => {
                    out.push(Self::Finite(FiniteDomain::EnumEntryLength));
                    return;
                }
                Keys => {
                    possible.push(Self::Finite(FiniteDomain::EnumKey {
                        includes_required: false,
                        measure: EnumKeyMeasure::Name,
                    }));
                    out.extend(REQUIRED_ENUM_KEYS.map(Self::Text));
                    return;
                }
                _ => {}
            }
        }
        if key == Length {
            let required = entries
                .iter()
                .filter(|(_, field)| matches!(field, Some((_, true))))
                .count();
            out.push(
                if entries
                    .iter()
                    .any(|(_, field)| matches!(field, Some((_, false))))
                {
                    Self::AtLeast(required)
                } else {
                    Self::Length(required)
                },
            );
            return;
        }
        for (name, field) in entries {
            if let Some((value, required)) = field {
                let projected = match key {
                    Keys => Self::Text(name),
                    Values => value,
                    Key(requested) if requested == name => value,
                    _ => continue,
                };
                if required {
                    out.push(projected);
                } else {
                    possible.push(projected);
                }
            }
        }
    }

    fn enum_fields(
        known: Option<(&'a Traits, &'a Vertex<'a>)>,
    ) -> [(&'static str, Option<(Self, bool)>); 5] {
        static DEPRECATED: Value = Value::Boolean(true);

        let field = |key| known.and_then(|(fields, _)| fields.get(key));
        let open = |id| known.is_none_or(|(_, member)| member.may_inherit(id));
        let documentation = match (field("documentation"), open("smithy.api#documentation")) {
            (Some(_), true) => Some((Self::UnknownText(None), true)),
            (Some(doc), false) => Some((Self::Node(doc), true)),
            (None, true) => Some((Self::UnknownText(None), false)),
            (None, false) => None,
        };
        let deprecated = field("deprecated").is_some();
        let wire = field("value").filter(|value| !matches!(value, Value::Null));
        [
            (
                "name",
                Some((
                    field("name").map_or(Self::UnknownIdentifier, Self::Node),
                    true,
                )),
            ),
            (
                "value",
                Some((wire.map_or(Self::NonemptyText, Self::Node), true)),
            ),
            ("documentation", documentation),
            (
                "deprecated",
                (deprecated || open("smithy.api#deprecated"))
                    .then_some((Self::Node(&DEPRECATED), deprecated)),
            ),
            (
                "tags",
                Self::enum_tags(field("tags"), known.map(|(_, member)| member)),
            ),
        ]
    }

    fn enum_tags(tags: Option<&'a Value>, member: Option<&Vertex<'_>>) -> Option<(Self, bool)> {
        let open = member.is_none_or(|member| member.may_inherit("smithy.api#tags"));
        let known = match tags {
            Some(Value::Array(items)) if !open => items.as_slice(),
            _ => &[],
        };
        let internal = if known
            .iter()
            .any(|tag| matches!(tag, Value::String(s) if s == "internal"))
        {
            None
        } else if member
            .and_then(|member| member.traits.as_deref())
            .is_some_and(|traits| traits.contains_key("smithy.api#internal"))
        {
            Some(true)
        } else {
            member
                .is_none_or(|member| member.may_inherit("smithy.api#internal"))
                .then_some(false)
        };
        let required = !known.is_empty() || internal == Some(true);
        (required || open || internal.is_some()).then_some((
            Self::EnumTags {
                known,
                internal,
                open,
            },
            required,
        ))
    }

    fn trait_part(
        graph: &'a Graph<'a>,
        vertex: &'a Vertex<'a>,
        id: &str,
        value: &'a Value,
    ) -> Self {
        if id == SYNTHETIC_ENUM
            && vertex.incomplete_enum_members
            && let Value::Array(items) = value
        {
            Self::EnumList(Some((graph, vertex, items)))
        } else if id == ENUM_VALUE
            && (vertex.may_inherit(id) || vertex.requires_trait(id) && matches!(value, Value::Null))
        {
            Self::enum_wire(graph, vertex)
        } else if vertex.may_inherit(id) {
            Self::unknown_trait_value(id)
        } else {
            Self::Node(value)
        }
    }

    fn enum_wire(graph: &Graph<'_>, vertex: &Vertex<'_>) -> Self {
        if graph.member_owner_kind(vertex) == Some("intEnum") {
            Self::UnknownInteger
        } else {
            Self::NonemptyText
        }
    }

    fn minimum_length(self) -> Option<usize> {
        match self {
            Self::AtLeast(minimum) => Some(minimum),
            _ => None,
        }
    }

    fn has_unknown_text(&self) -> bool {
        match self {
            Self::Shape(vertex, _) | Self::Service(vertex) => {
                !matches!(vertex.id, VertexId::Known(_))
            }
            Self::PartialId(_)
            | Self::ErrorClass
            | Self::Finite(_)
            | Self::EnumFieldValue
            | Self::UnknownText(_)
            | Self::NonemptyText
            | Self::UnknownInteger
            | Self::UnknownIdentifier
            | Self::UnknownNamespace
            | Self::AtLeast(_)
            | Self::UnknownNode { .. } => true,
            _ => false,
        }
    }

    fn has_nonempty_unknown_text(self) -> bool {
        matches!(
            self,
            Self::PartialId(_)
                | Self::ErrorClass
                | Self::Finite(_)
                | Self::UnknownIdentifier
                | Self::UnknownNamespace
                | Self::NonemptyText
                | Self::UnknownInteger
                | Self::UnknownText(Some(1..))
        ) || self.minimum_length().is_some()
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

    fn number_or_bound(&self, lower_bound: bool) -> Option<Cow<'_, str>> {
        self.number().or_else(|| {
            let bound = if let Some(values) = self.finite_values() {
                let lengths = values.filter_map(|value| match value {
                    Self::Length(length) => Some(length),
                    _ => None,
                });
                if lower_bound {
                    lengths.min()
                } else {
                    lengths.max()
                }
            } else if lower_bound {
                self.minimum_length()
            } else {
                None
            };
            bound.map(|length| Cow::Owned(length.to_string()))
        })
    }

    fn may_have_unknown_number(&self) -> bool {
        matches!(
            self,
            Self::UnknownText(_)
                | Self::NonemptyText
                | Self::UnknownInteger
                | Self::UnknownNode { .. }
                | Self::EnumFieldValue
                | Self::AtLeast(_)
        )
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
            | Self::ErrorClass
            | Self::Finite(_)
            | Self::EnumFieldValue
            | Self::UnknownText(_)
            | Self::NonemptyText
            | Self::UnknownInteger
            | Self::UnknownIdentifier
            | Self::UnknownNamespace
            | Self::AtLeast(_)
            | Self::UnknownNode { .. } => return None,
            Self::Length(n) => return Some(Cow::Owned(n.to_string())),
            Self::Traits(..)
            | Self::EnumList(_)
            | Self::EnumEntry(_)
            | Self::EnumTags { .. }
            | Self::RequiredTrait(..)
            | Self::UnknownTraits { .. }
            | Self::PartialObject
            | Self::Variables(_)
            | Self::Node(Value::Array(_) | Value::Object(_)) => "",
        };
        Some(if insensitive {
            Cow::Owned(text.to_lowercase())
        } else {
            Cow::Borrowed(text)
        })
    }

    fn text_equals(self, expected: &str, insensitive: bool) -> Option<bool> {
        if let Some(text) = self.text(insensitive) {
            return Some(text == expected);
        }
        if let Some(values) = self.finite_values() {
            let mut comparisons = values.map(|value| value.text_equals(expected, insensitive));
            let first = comparisons.next()??;
            return comparisons
                .all(|result| result == Some(first))
                .then_some(first);
        }
        let possible = match self {
            // The comparison has already folded the expected text if needed.
            Self::PartialId(Root { exclude_error }) => {
                (!exclude_error || !expected.eq_ignore_ascii_case(ERROR))
                    && is_valid_absolute_root_id(expected)
            }
            Self::PartialId(Member(owner)) => {
                expected.split_once('$').is_some_and(|(root, member)| {
                    id_owners_match(owner, root, insensitive) && is_valid_identifier(member)
                })
            }
            Self::UnknownIdentifier => is_valid_identifier(expected),
            Self::UnknownNamespace => is_valid_namespace(expected),
            Self::NonemptyText => !expected.is_empty(),
            Self::UnknownInteger => expected
                .parse::<i32>()
                .is_ok_and(|value| value.to_string() == expected),
            Self::ErrorClass => ERROR_CLASSES.contains(&expected),
            _ => self.minimum_length().map_or_else(
                || self.has_unknown_text(),
                |bound| is_possible_length(expected, bound),
            ),
        };
        (!possible).then_some(false)
    }

    fn text_equality(self, other: Self, insensitive: bool) -> Option<bool> {
        if matches!(self, Self::ErrorClass) {
            let [client, server] = ERROR_CLASSES.map(|value| other.text_equals(value, insensitive));
            return client.filter(|_| client == server);
        }
        if matches!(other, Self::ErrorClass) {
            return other.text_equality(self, insensitive);
        }
        if let Some(text) = self.text(insensitive) {
            return other.text_equals(&text, insensitive);
        }
        if let Some(text) = other.text(insensitive) {
            return self.text_equals(&text, insensitive);
        }
        if let Some((mut values, candidate)) = self
            .finite_values()
            .map(|values| (values, other))
            .or_else(|| other.finite_values().map(|values| (values, self)))
        {
            return (!values
                .any(|value| candidate.text_equality(value, insensitive) != Some(false)))
            .then_some(false);
        }
        let compatible = match (self, other) {
            (Self::PartialId(Member(a)), Self::PartialId(Member(b))) => {
                id_owners_match(a, b, insensitive)
            }
            (Self::PartialId(a), Self::PartialId(b)) => {
                matches!((a, b), (Root { .. }, Root { .. }))
            }
            (Self::PartialId(_), Self::UnknownIdentifier | Self::UnknownNamespace)
            | (Self::UnknownIdentifier | Self::UnknownNamespace, Self::PartialId(_)) => false,
            (a, b) if a.minimum_length().is_some() => b.may_have_unknown_number(),
            (a, b) if b.minimum_length().is_some() => a.may_have_unknown_number(),
            (a, b) => a.has_unknown_text() && b.has_unknown_text(),
        };
        (!compatible).then_some(false)
    }

    fn guarantees_fragment(self, expected: &str, operator: &str, insensitive: bool) -> bool {
        if let Some(mut values) = self.finite_values() {
            return values.all(|value| {
                value
                    .text(insensitive)
                    .is_some_and(|text| matches_fragment(&text, expected, operator))
            });
        }
        if expected.is_empty() {
            return !self.is_nullable();
        }
        match (self, operator) {
            (Self::ErrorClass, _) => ERROR_CLASSES
                .into_iter()
                .all(|value| matches_fragment(value, expected, operator)),
            (Self::PartialId(_), "*=") if expected == "#" => true,
            (Self::PartialId(Member(owner)), "^=" | "*=") => {
                let prefix = inherited_id_prefix(owner, insensitive);
                matches_fragment(&prefix, expected, operator)
            }
            _ => false,
        }
    }
}

fn id_owners_match(a: &str, b: &str, insensitive: bool) -> bool {
    a == b || insensitive && a.eq_ignore_ascii_case(b)
}

struct Resolved<'a> {
    parts: Vec<Part<'a>>,
    // A projection can exist even when it contains no elements.
    projection: Projection,
    optional: Vec<Part<'a>>,
}

impl<'a> Resolved<'a> {
    fn resolve(scope: Part<'a>, path: &[Segment<'_>]) -> Self {
        let mut parts = vec![(scope, true)];
        // A projection stays projected through property lookups, even when
        // only one value survives. Selecting its first value consumes it.
        let mut projection = Projection::Absent;
        let mut values = Vec::new();
        let mut optional = Vec::new();
        for &segment in path {
            if projection != Projection::Absent && matches!(segment, Segment::First) {
                let first = Self::first(&parts);
                parts.clear();
                parts.extend(first);
                projection = Projection::Absent;
                continue;
            }
            let mut next = Vec::new();
            let mut bindings = None::<(Part<'_>, bool)>;
            for (part, required) in parts {
                let kind = part.projection(segment);
                projection = projection.max(if required {
                    kind
                } else {
                    kind.min(Projection::Possible)
                });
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
                    (
                        Part::Traits(_, vertex, _) | Part::RequiredTrait(_, vertex, _),
                        Segment::Keys,
                    ) if vertex.eligible_traits.is_some() => {
                        let map = vertex.traits.as_deref();
                        let mut keys: Vec<_> = map
                            .into_iter()
                            .flat_map(|map| map.keys().map(String::as_str))
                            .chain(match part {
                                Part::RequiredTrait(id, _, _) => Some(id),
                                _ => vertex
                                    .required_trait
                                    .filter(|id| !map.is_some_and(|map| map.contains_key(*id))),
                            })
                            .chain(
                                (map.is_none()
                                    && vertex.kind == "enum"
                                    && !matches!(part, Part::RequiredTrait(SYNTHETIC_ENUM, ..)))
                                .then_some(SYNTHETIC_ENUM),
                            )
                            .map(|id| (id, required))
                            .chain(
                                vertex
                                    .possible_trait_ids()
                                    .filter(|id| {
                                        !vertex.requires_trait(id)
                                            && !map.is_some_and(|map| map.contains_key(*id))
                                    })
                                    .map(|id| (id, false)),
                            )
                            .collect();
                        keys.sort_unstable_by_key(|&(id, _)| id);
                        next.extend(
                            keys.into_iter()
                                .map(|(id, required)| (Part::Id(id), required)),
                        );
                    }
                    _ => {
                        part.descend(segment, &mut values, &mut optional);
                        // Extra keys or values may sort before the required entry.
                        next.extend(optional.drain(..).map(|value| (value, false)));
                        next.extend(values.drain(..).map(|value| (value, required)));
                    }
                }
            }
            next.extend(bindings);
            parts = next;
        }
        let mut resolved = Self {
            parts: Vec::new(),
            projection,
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
            can_be_null |= part.is_nullable();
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
        !self.optional.is_empty() || self.parts.iter().any(Part::has_unknown_text)
    }

    fn has_parts(&self) -> Option<bool> {
        (!self.parts.is_empty() || self.optional.is_empty()).then_some(!self.parts.is_empty())
    }

    fn is_nonnullable_projection(&self) -> bool {
        self.projection == Projection::Present
            && self
                .parts
                .iter()
                .chain(&self.optional)
                .all(|part| !part.is_nullable())
    }

    fn has_guaranteed_first_text(&self) -> bool {
        !self.parts.is_empty() && self.is_nonnullable_projection()
    }

    fn any_part(&self, check: impl Fn(Part<'a>) -> Option<bool>) -> Option<bool> {
        super::local_result(
            self.parts.iter().copied().map(&check).chain(
                self.optional
                    .iter()
                    .copied()
                    .map(|part| check(part).filter(|matched| !matched)),
            ),
            true,
        )
    }

    fn may_match_unknown(
        &self,
        other: &Self,
        operator: &str,
        reversed: bool,
        insensitive: bool,
    ) -> bool {
        self.parts
            .iter()
            .filter(|part| part.has_unknown_text())
            .chain(&self.optional)
            .any(|part| {
                other.parts.iter().chain(&other.optional).any(|candidate| {
                    let (a, b) = if reversed {
                        (candidate, part)
                    } else {
                        (part, candidate)
                    };
                    may_compare(a, b, operator, insensitive)
                })
            })
    }

    fn index(&self, insensitive: bool) -> ProjectionIndex<'_> {
        let mut index = ProjectionIndex {
            texts: HashSet::new(),
            has_null: false,
            unknown: Vec::new(),
            optional: &self.optional,
        };
        for part in &self.parts {
            if let Some(text) = part.text(insensitive) {
                let _ = index.texts.insert(text);
            } else if part.has_unknown_text() {
                index.unknown.push(*part);
            } else {
                index.has_null = true;
            }
        }
        index
    }
}

#[derive(Default)]
struct CommonText<'a> {
    candidates: Vec<String>,
    unbounded: Vec<Part<'a>>,
}

impl<'a> CommonText<'a> {
    // Summarize unbounded alternatives until a literal or finite domain supplies candidates.
    fn excludes_common_text(
        &mut self,
        part: Part<'a>,
        text: Option<&str>,
        insensitive: bool,
    ) -> bool {
        if self.candidates.is_empty() {
            if let Some(text) = text {
                self.candidates.push(text.to_owned());
            } else if let Some(values) = part.finite_values() {
                self.candidates.extend(
                    values.filter_map(|value| value.text(insensitive).map(Cow::into_owned)),
                );
            } else {
                return self.excludes_unbounded(part, insensitive);
            }
            return self.unbounded.drain(..).any(|previous| {
                self.candidates
                    .retain(|text| previous.text_equals(text, insensitive) != Some(false));
                self.candidates.is_empty()
            });
        }
        self.candidates.retain(|candidate| {
            text.map_or_else(
                || part.text_equals(candidate, insensitive) != Some(false),
                |text| candidate == text,
            )
        });
        self.candidates.is_empty()
    }

    fn excludes_unbounded(&mut self, part: Part<'a>, insensitive: bool) -> bool {
        let kind = discriminant(&part);
        let mut same_kind = None;
        for previous in &mut self.unbounded {
            if previous.text_equality(part, insensitive) == Some(false) {
                return true;
            }
            if discriminant(previous) == kind {
                same_kind = Some(previous);
            }
        }
        let Some(previous) = same_kind else {
            self.unbounded.push(part);
            return false;
        };
        // Compatible members already have the same owner under the comparison's case rules.
        match (previous, part) {
            (Part::AtLeast(bound), Part::AtLeast(other)) => {
                *bound = (*bound).max(other);
            }
            (
                Part::PartialId(Root { exclude_error }),
                Part::PartialId(Root {
                    exclude_error: other,
                }),
            ) => *exclude_error |= other,
            _ => {}
        }
        false
    }
}

struct ProjectionIndex<'a> {
    texts: HashSet<Cow<'a, str>>,
    has_null: bool,
    unknown: Vec<Part<'a>>,
    optional: &'a [Part<'a>],
}

impl ProjectionIndex<'_> {
    fn subset_of(&self, other: &Self, insensitive: bool) -> Option<bool> {
        // Null never matches, including against another null.
        if self.has_null {
            return Some(false);
        }
        // Keep concrete comparisons hash-indexed; recovery domains only
        // participate when a required value has no known match.
        let possible = other.unknown.iter().chain(other.optional).copied();
        let known_match = |part: Part<'_>| {
            part.text(insensitive)
                .is_some_and(|text| other.texts.contains(&text))
        };
        let covered = |part: Part<'_>| {
            part.finite_values()
                .map_or_else(|| known_match(part), |mut values| values.all(known_match))
        };
        let mut missing = self.texts.difference(&other.texts).peekable();
        let known_subset = missing.peek().is_none();
        if missing.any(|text| {
            possible
                .clone()
                .all(|part| part.text_equals(text, insensitive) == Some(false))
        }) || self.unknown.iter().any(|part| {
            possible
                .clone()
                .all(|candidate| part.text_equality(candidate, insensitive) == Some(false))
                && part.finite_values().map_or_else(
                    || {
                        other
                            .texts
                            .iter()
                            .all(|text| part.text_equals(text, insensitive) == Some(false))
                    },
                    |mut values| !values.any(known_match),
                )
        }) {
            return Some(false);
        }
        (known_subset
            && self.unknown.iter().copied().all(covered)
            && self.optional.iter().copied().all(covered))
        .then_some(true)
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

    pub(super) fn matches(
        &self,
        graph: &Graph<'_>,
        vertex: &Vertex<'_>,
        context: Option<&Context<'_>>,
    ) -> bool {
        alternatives(graph, context, |scope| self.matches_shape(vertex, scope)) == Some(true)
    }

    pub(super) fn matches_shape<'a>(
        &'a self,
        vertex: &'a Vertex<'a>,
        scope: Scope<'a>,
    ) -> Option<bool> {
        if (self.uses_variables() || vertex.traits.is_none() && vertex.required_trait.is_none())
            && self.reads_trait_path(|path| matches!(path, [Key("error" | ERROR), ..]))
        {
            scope.optional_error_result(|scope| self.matches_root(vertex, scope))
        } else {
            self.matches_root(vertex, scope)
        }
    }

    pub(super) fn reads_traits(&self) -> bool {
        self.reads_trait_path(|_| true)
    }

    pub(super) fn reads_open_vertex(&self) -> bool {
        self.reads_traits() || self.reads_path("id", |_| true)
    }

    pub(super) fn observes_error(&self) -> bool {
        self.reads_trait_path(|path| match path.first() {
            Some(Key(name)) => matches!(*name, "error" | ERROR),
            _ => true,
        })
    }

    pub(super) fn reads_error_value(&self) -> bool {
        self.observes_error()
    }

    pub(super) fn reads_error_class(&self) -> bool {
        match self {
            Self::Plain(path, comparison) => {
                comparison.as_ref().is_some_and(|c| c.operator != "?=")
                    && matches!(
                        path.as_slice(),
                        [Key("trait"), Key("error" | ERROR) | Segment::Values]
                            | [
                                Key("var"),
                                Key(_),
                                Key("trait"),
                                Key("error" | ERROR) | Segment::Values
                            ]
                    )
            }
            Self::Scoped(..) => self.observes_error(),
        }
    }

    pub(super) fn may_read_optional_error(&self) -> bool {
        let is_error = |segment: &Segment<'_>| {
            matches!(segment, Segment::Keys | Segment::Values | Segment::Length)
                || matches!(segment, Key(name) if trait_alias(name) == ERROR)
        };
        let reads = |path: &[Segment<'_>]| {
            path.windows(2)
                .any(|pair| pair[0] == Key("trait") && is_error(&pair[1]))
        };
        match self {
            Self::Plain(path, _) => reads(path),
            Self::Scoped(path, assertions) => {
                let reads_operand = |operand: &Operand<'_>| {
                    matches!(operand, Operand::Path(segments) if reads(segments)
                        || path.last() == Some(&Key("trait")) && segments.first().is_some_and(is_error))
                };
                reads(path)
                    || assertions.iter().any(|(lhs, test)| {
                        reads_operand(lhs) || test.values.iter().any(reads_operand)
                    })
            }
        }
    }

    fn reads_trait_path(&self, reads_path: impl Fn(&[Segment<'_>]) -> bool) -> bool {
        self.reads_path("trait", reads_path)
    }

    fn reads_path(&self, key: &str, reads_path: impl Fn(&[Segment<'_>]) -> bool) -> bool {
        let (path, assertions) = match self {
            Self::Plain(path, _) => (path, &[][..]),
            Self::Scoped(path, assertions) => (path, assertions.as_slice()),
        };
        let reads_root_path = |path: &[Segment<'_>]| matches!(path, [Key(name), rest @ ..] | [Key("var"), Key(_), Key(name), rest @ ..] if *name == key && reads_path(rest));
        if reads_root_path(path) {
            return true;
        }
        let relative = matches!(path.as_slice(), [Key(name)] | [Key("var"), Key(_), Key(name)] if *name == key);
        match path.as_slice() {
            [] | [Key(_)] | [Key("var"), Key(_)] | [Key("var"), Key(_), Key(_)] => {
                let reads_operand = |operand: &Operand<'_>| {
                    let Operand::Path(segments) = operand else {
                        return false;
                    };
                    if relative {
                        reads_path(segments)
                    } else if matches!(path.as_slice(), [] | [Key("var"), Key(_)]) {
                        reads_root_path(segments)
                    } else {
                        false
                    }
                };
                assertions.iter().any(|(lhs, comparison)| {
                    reads_operand(lhs) || comparison.values.iter().any(reads_operand)
                })
            }
            _ => false,
        }
    }

    fn matches_root<'a>(&'a self, vertex: &'a Vertex<'a>, scope: Scope<'a>) -> Option<bool> {
        let root = Part::Shape(vertex, scope);
        match self {
            Self::Plain(path, comparison) => {
                if let [Key("trait"), Key(id)] = path.as_slice()
                    && let Some(map) = vertex.traits.as_deref()
                    && comparison.is_none()
                {
                    let id = trait_id(Some(map), id);
                    return if map.contains_key(id.as_ref()) {
                        Some(true)
                    } else {
                        (!vertex.may_inherit(&id)).then_some(false)
                    };
                }
                let lhs = Resolved::resolve(root, path);
                comparison
                    .as_ref()
                    .map_or_else(|| lhs.has_parts(), |test| test.result(&lhs, root, None))
            }
            // Bind once per element, not once per assertion.
            Self::Scoped(path, assertions) => {
                let resolved = Resolved::resolve(root, path);
                let check_scope = |scope| {
                    super::local_result(
                        assertions
                            .iter()
                            .map(|(lhs, test)| test.result(&lhs.resolve(scope), scope, Some(lhs))),
                        false,
                    )
                };
                resolved.any_part(check_scope)
            }
        }
    }
}

impl Operand<'_> {
    fn refers_to(&self, other: &Self, scope: Part<'_>) -> bool {
        match (self, other) {
            (Self::Path(left), Self::Path(right)) => Self::same_path(left, right, scope),
            _ => self == other,
        }
    }

    fn is_first_of(&self, other: &Self, scope: Part<'_>) -> bool {
        let (Self::Path(first), Self::Path(projection)) = (self, other) else {
            return false;
        };
        // Identical property lookups map the first element and the projection
        // alike. A subsequent function can change what is being compared.
        let Some(index) = first.iter().rposition(|segment| !matches!(segment, Key(_))) else {
            return false;
        };
        let (prefix, tail) = first.split_at(index);
        let [Segment::First, properties @ ..] = tail else {
            return false;
        };
        projection
            .strip_suffix(properties)
            .is_some_and(|path| Self::same_path(prefix, path, scope))
    }

    fn same_path(left: &[Segment<'_>], right: &[Segment<'_>], scope: Part<'_>) -> bool {
        if left == right {
            return true;
        }
        let shared = left.iter().zip(right).take_while(|(a, b)| a == b).count();
        let (prefix, left) = left.split_at(shared);
        let right = &right[shared..];
        let ([Key(a), left @ ..], [Key(b), right @ ..]) = (left, right) else {
            return false;
        };
        if left != right || trait_alias(a) != SYNTHETIC_ENUM || trait_alias(b) != SYNTHETIC_ENUM {
            return false;
        }
        // Only trait maps alias these keys. In particular, keys with the same
        // names can be distinct in a metadata object reached through a capture.
        let maps = Resolved::resolve(scope, prefix);
        !maps.parts.is_empty()
            && maps
                .parts
                .iter()
                .chain(&maps.optional)
                .all(Part::has_synthetic_enum)
    }

    fn resolve<'a>(&'a self, scope: Part<'a>) -> Resolved<'a> {
        match self {
            Self::Literal(value) => Resolved::resolve(Part::Text(value), &[]),
            Self::Path(path) => Resolved::resolve(scope, path),
        }
    }
}

pub(super) struct IdentityFilter<'a, 'query> {
    path: &'a [Segment<'query>],
    comparison: &'a Comparison<'query>,
    literals: Vec<&'query str>,
}

impl<'a, 'query> Attribute<'query> {
    pub(super) fn identity_filter(&'a self) -> Option<IdentityFilter<'a, 'query>> {
        let Self::Plain(path, Some(comparison)) = self else {
            return None;
        };
        let [Key("id"), path @ ..] = path.as_slice() else {
            return None;
        };
        let literals = comparison
            .values
            .iter()
            .map(|value| match value {
                Operand::Literal(text) => Some(*text),
                Operand::Path(_) => None,
            })
            .collect::<Option<Vec<_>>>()?;
        Some(IdentityFilter {
            path,
            comparison,
            literals,
        })
    }
}

impl IdentityFilter<'_, '_> {
    pub(super) fn equality_fold(&self) -> Option<bool> {
        (self.comparison.operator == "=" && matches!(self.path, [] | [Key("member")]))
            .then_some(self.comparison.insensitive)
    }

    pub(super) fn shares_member_identity(&self, owner: &str, filters: &[Self]) -> bool {
        self.literals.iter().any(|&expected| {
            let folded;
            let expected = if self.comparison.insensitive {
                folded = expected.to_lowercase();
                folded.as_str()
            } else {
                expected
            };
            let member = if self.path.is_empty() {
                expected.split_once('$').and_then(|(root, member)| {
                    id_owners_match(owner, root, self.comparison.insensitive).then_some(member)
                })
            } else {
                Some(expected)
            };
            member
                .filter(|name| is_valid_identifier(name))
                .is_some_and(|member| {
                    let id = format!("{owner}${member}");
                    if self.comparison.insensitive {
                        Self::matches_folded_member(&id, member, filters)
                    } else {
                        filters.iter().all(|filter| filter.matches_known_id(&id))
                    }
                })
        })
    }

    fn matches_known_id(&self, id: &str) -> bool {
        let part = Part::Id(id);
        self.comparison
            .result(&Resolved::resolve(part, self.path), part, None)
            != Some(false)
    }

    fn matches_folded_member(id: &str, member: &str, filters: &[Self]) -> bool {
        let mut spellings = BTreeSet::from([vec![None; member.len()]]);
        let mut excluded = BTreeSet::new();
        for filter in filters {
            let surface = match filter.path {
                [] if !filter.comparison.insensitive => Some((id, id.len() - member.len())),
                [Key("member")] if !filter.comparison.insensitive => Some((member, 0)),
                _ => None,
            };
            match (surface, filter.comparison.operator) {
                (Some((text, fixed)), operator @ ("^=" | "$=" | "*=")) => {
                    retain_folded_fragments(
                        text,
                        fixed,
                        &filter.literals,
                        operator,
                        &mut spellings,
                    );
                    if spellings.is_empty() {
                        return false;
                    }
                }
                (Some((text, fixed)), "!=") => match filter.literals.as_slice() {
                    [first, rest @ ..] if rest.iter().all(|value| value == first) => {
                        if let Some(name) = first.strip_prefix(&text[..fixed])
                            && name.eq_ignore_ascii_case(member)
                        {
                            let _ = excluded.insert(name);
                        }
                    }
                    [] => return false,
                    _ => {}
                },
                _ if !filter.matches_known_id(id) => return false,
                _ => {}
            }
        }
        spellings
            .iter()
            .any(|spelling| has_unexcluded_spelling(member, spelling, &excluded))
    }
}

// Bound the number of correlated placements independently of name length.
const SPELLING_LIMIT: usize = 32;

fn retain_folded_fragments(
    text: &str,
    fixed: usize,
    expected: &[&str],
    operator: &str,
    spellings: &mut BTreeSet<Vec<Option<u8>>>,
) {
    let text = text.as_bytes();
    let mut retained = BTreeSet::new();
    for value in expected {
        let value = value.as_bytes();
        let Some(last) = text.len().checked_sub(value.len()) else {
            continue;
        };
        let starts = match operator {
            "^=" => 0..=0,
            "$=" => last..=last,
            _ => 0..=last,
        };
        for start in starts {
            let exact = fixed.saturating_sub(start).min(value.len());
            let candidate = &text[start..start + value.len()];
            let name = &value[exact..];
            if candidate[..exact] != value[..exact]
                || !candidate[exact..].eq_ignore_ascii_case(name)
            {
                continue;
            }
            let name_start = start.saturating_sub(fixed);
            let range = name_start..name_start + name.len();
            for spelling in &*spellings {
                if compatible_spelling(&spelling[range.clone()], name) {
                    let mut refined = spelling.clone();
                    for (case, &byte) in refined[range.clone()].iter_mut().zip(name) {
                        *case = Some(byte);
                    }
                    // Reuse the original possibilities if the filter is too wide.
                    if retained.insert(refined) && retained.len() > SPELLING_LIMIT {
                        return;
                    }
                }
            }
        }
    }
    *spellings = retained;
}

fn compatible_spelling(spelling: &[Option<u8>], text: &[u8]) -> bool {
    spelling
        .iter()
        .zip(text)
        .all(|(&case, &byte)| case.is_none_or(|case| case == byte))
}

fn has_unexcluded_spelling(
    member: &str,
    spelling: &[Option<u8>],
    excluded: &BTreeSet<&str>,
) -> bool {
    let free = member
        .bytes()
        .zip(spelling)
        .filter(|(byte, case)| byte.is_ascii_alphabetic() && case.is_none())
        .count();
    // Each exclusion removes one complete spelling.
    free >= usize::BITS as usize
        || (1usize << free) > excluded.len()
        || (1usize << free)
            > excluded
                .iter()
                .filter(|name| compatible_spelling(spelling, name.as_bytes()))
                .count()
}

impl Comparison<'_> {
    fn compare_sets(
        &self,
        lhs: &Resolved<'_>,
        scope: Part<'_>,
        source: Option<&Operand<'_>>,
    ) -> Option<bool> {
        let unequal = self.operator == "{!=}";
        let available = |operand: &Resolved<'_>| {
            if operand.projection == Projection::Absent {
                operand.has_parts()
            } else {
                Some(true)
            }
        };
        let a = lhs.index(self.insensitive);
        super::local_result(
            self.values.iter().map(|value| {
                let same = source.is_some_and(|source| source.refers_to(value, scope));
                // Nulls can break subset matching, but both directions still agree.
                if self.operator == "{<<}" && same {
                    return Some(false);
                }
                if same
                    && lhs.projection == Projection::Present
                    && lhs
                        .parts
                        .iter()
                        .chain(&lhs.optional)
                        .all(|part| !part.is_nullable())
                {
                    return Some(matches!(self.operator, "{=}" | "{<}"));
                }
                let rhs = value.resolve(scope);
                if lhs.projection == Projection::Absent || rhs.projection == Projection::Absent {
                    return super::local_result(
                        [Some(unequal), available(lhs), available(&rhs)].into_iter(),
                        false,
                    );
                }
                let b = rhs.index(self.insensitive);
                let mut result = a.subset_of(&b, self.insensitive);
                if result != Some(false) && self.operator != "{<}" {
                    let reverse = b
                        .subset_of(&a, self.insensitive)
                        .map(|matched| matched != (self.operator == "{<<}"));
                    result = super::local_result([result, reverse].into_iter(), false);
                }
                if lhs.projection == Projection::Possible || rhs.projection == Projection::Possible
                {
                    // A positive set comparison also needs both projections to exist.
                    result = result.filter(|matched| !matched);
                }
                result.map(|matched| matched != unequal)
            }),
            true,
        )
    }

    fn result(
        &self,
        lhs: &Resolved<'_>,
        scope: Part<'_>,
        source: Option<&Operand<'_>>,
    ) -> Option<bool> {
        if self.operator == "?=" {
            let presence = |expected: &str| {
                super::local_result(
                    self.values.iter().map(|value| {
                        value
                            .resolve(scope)
                            .any_part(|part| part.text_equals(expected, self.insensitive))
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
            return self.compare_sets(lhs, scope, source);
        }
        if lhs.has_parts() == Some(false) {
            return Some(false);
        }
        let refers_to_source = |value| source.is_some_and(|source| source.refers_to(value, scope));
        if self.values.iter().any(refers_to_source) && self.matches_self(lhs)
            || matches!(self.operator, "=" | "^=" | "$=" | "*=" | "<=" | ">=")
                && source.is_some_and(|source| self.first_matches_projection(lhs, scope, source))
        {
            return Some(true);
        }
        if matches!(self.operator, "=" | "!=")
            && lhs.optional.is_empty()
            && let [part] = lhs.parts.as_slice()
            && let Some(text) = part.text(self.insensitive)
        {
            return self.compare_single_text(&text, scope);
        }
        let values = self.values.iter().map(|value| value.resolve(scope));
        if self.matches(lhs, values.clone())
            || matches!(self.operator, "=" | "!=" | "^=" | "$=" | "*=")
                && (scope.may_project_finite_domain()
                    || lhs.parts.iter().any(|part| matches!(part, Part::Finite(_)))
                    || matches!(scope, Part::Variables(_))
                    || self.values.iter().any(
                        |value| matches!(value, Operand::Path(path) if path.contains(&Key("var"))),
                    ))
                && self.covers_finite_domains(lhs, values.clone())
        {
            return Some(true);
        }
        let lhs_uncertain = lhs.is_uncertain();
        let possible = self.values.iter().zip(values).any(|(value, rhs)| {
            if matches!(self.operator, "<" | ">" | "!=")
                && lhs.projection == Projection::Absent
                && refers_to_source(value)
            {
                return false;
            }
            lhs_uncertain && lhs.may_match_unknown(&rhs, self.operator, false, self.insensitive)
                || rhs.may_match_unknown(lhs, self.operator, true, self.insensitive)
        });
        (!possible).then_some(false)
    }

    fn first_matches_projection(
        &self,
        lhs: &Resolved<'_>,
        scope: Part<'_>,
        source: &Operand<'_>,
    ) -> bool {
        let first_can_match = |first: &Resolved<'_>| {
            first.projection == Projection::Absent && self.matches_self(first)
        };
        self.values.iter().any(|value| {
            if value.is_first_of(source, scope) {
                return lhs.has_guaranteed_first_text() && first_can_match(&value.resolve(scope));
            }
            source.is_first_of(value, scope)
                && first_can_match(lhs)
                && value.resolve(scope).has_guaranteed_first_text()
        })
    }

    fn matches_self(&self, lhs: &Resolved<'_>) -> bool {
        match self.operator {
            "=" | "^=" | "$=" | "*=" => lhs.parts.iter().any(|part| !part.is_nullable()),
            "<=" | ">=" => lhs
                .parts
                .iter()
                .any(|part| part.number_or_bound(true).is_some()),
            _ => false,
        }
    }

    fn compare_single_text(&self, text: &str, scope: Part<'_>) -> Option<bool> {
        super::local_result(
            self.values.iter().map(|value| {
                value.resolve(scope).any_part(|part| {
                    if matches!(part, Part::Node(Value::Null)) {
                        return Some(false);
                    }
                    part.text_equals(text, self.insensitive)
                        .map(|equal| equal == (self.operator == "="))
                })
            }),
            true,
        )
    }

    fn covers_finite_domains<'a>(
        &self,
        lhs: &Resolved<'_>,
        values: impl Iterator<Item = Resolved<'a>>,
    ) -> bool {
        let domains = lhs
            .parts
            .iter()
            .filter_map(|part| match part {
                Part::Finite(domain) => Some(*domain),
                _ => None,
            })
            .collect::<HashSet<_>>();
        let mut remaining = domains
            .into_iter()
            .map(|domain| domain.values().collect::<Vec<_>>())
            .collect::<Vec<_>>();
        let proves = |left, right| proves_comparison(left, right, self.operator, self.insensitive);
        let mut checked = HashSet::new();
        // Cover one required domain with required values on the other side.
        // Scan the left projection once per alternative of each distinct right domain.
        values.flat_map(|resolved| resolved.parts).any(|right| {
            if let Part::Finite(domain) = right
                && checked.insert(domain)
                && domain
                    .values()
                    .all(|value| lhs.parts.iter().any(|&left| proves(left, value)))
            {
                return true;
            }
            remaining.iter_mut().any(|choices| {
                choices.retain(|&left| !proves(left, right));
                choices.is_empty()
            })
        })
    }

    fn matches<'a>(
        &self,
        lhs: &Resolved<'_>,
        mut values: impl Iterator<Item = Resolved<'a>>,
    ) -> bool {
        if matches!(self.operator, "<" | "<=" | ">" | ">=") {
            return self.matches_numeric_order(lhs, values);
        }
        if matches!(self.operator, "^=" | "$=" | "*=") {
            return self.matches_fragments(lhs, values);
        }
        if self.operator == "!=" {
            let has_required_value = lhs
                .parts
                .iter()
                .any(|part| part.has_unknown_text() && !part.is_nullable());
            if lhs.projection != Projection::Absent || has_required_value {
                return self.matches_inequality(lhs, values);
            }
        }
        if self.operator == "=" && lhs.projection != Projection::Absent {
            let left = lhs.index(self.insensitive);
            return values.any(|rhs| {
                rhs.parts
                    .iter()
                    .filter_map(|part| part.text(self.insensitive))
                    .any(|text| left.texts.contains(&text))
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
        values: impl Iterator<Item = Resolved<'a>>,
    ) -> bool {
        let left = lhs.index(self.insensitive);
        let unknown = left.unknown.iter().filter(|part| !part.is_nullable());
        let has_unknown = unknown.clone().next().is_some();
        let count = left.texts.len();
        if count == 0 && !has_unknown {
            return false;
        }
        let only_text = left.texts.iter().next();
        let mut right = CommonText::default();
        values.flat_map(|rhs| rhs.parts).any(|part| {
            if let Some(text) = part.text(self.insensitive) {
                if count > 1 || only_text.is_some_and(|left| left != &text) {
                    return true;
                }
                return has_unknown
                    && (right.excludes_common_text(part, Some(&text), self.insensitive)
                        || unknown
                            .clone()
                            .any(|left| left.text_equals(&text, self.insensitive) == Some(false)));
            }
            part.has_unknown_text()
                && !part.is_nullable()
                && (count > 1
                    || only_text.is_some_and(|text| {
                        part.text_equals(text, self.insensitive) == Some(false)
                    })
                    || unknown
                        .clone()
                        .any(|left| compare(left, &part, "!=", self.insensitive))
                    || has_unknown && right.excludes_common_text(part, None, self.insensitive))
        })
    }

    fn matches_numeric_order<'a>(
        &self,
        lhs: &Resolved<'_>,
        mut values: impl Iterator<Item = Resolved<'a>>,
    ) -> bool {
        let ascending = matches!(self.operator, "<" | "<=");
        let numbers = lhs
            .parts
            .iter()
            .filter_map(|part| part.number_or_bound(!ascending))
            .collect::<Vec<_>>();
        // A lower bound witnesses a match only on the greater side.
        let Some(left) = numbers
            .iter()
            .map(|number| metadata::NumberParts::split(number))
            .max_by(|a, b| {
                let order = a.compare(b);
                if ascending { order.reverse() } else { order }
            })
        else {
            return false;
        };
        values.any(|rhs| {
            rhs.parts
                .iter()
                .filter_map(|part| part.number_or_bound(ascending))
                .any(|right| {
                    matches_order(
                        left.compare(&metadata::NumberParts::split(&right)),
                        self.operator,
                    )
                })
        })
    }

    fn matches_fragments<'a>(
        &self,
        lhs: &Resolved<'_>,
        mut values: impl Iterator<Item = Resolved<'a>>,
    ) -> bool {
        if self.operator != "*="
            && let [part] = lhs.parts.as_slice()
        {
            let text = part.text(self.insensitive);
            return values.any(|rhs| {
                rhs.parts
                    .iter()
                    .filter_map(|part| part.text(self.insensitive))
                    .any(|expected| {
                        text.as_deref().map_or_else(
                            || part.guarantees_fragment(&expected, self.operator, self.insensitive),
                            |text| matches_fragment(text, &expected, self.operator),
                        )
                    })
            });
        }

        let mut left = Vec::new();
        let mut unknown = Vec::new();
        for part in &lhs.parts {
            if let Some(text) = part.text(self.insensitive) {
                left.push(text);
            } else if part.has_unknown_text() {
                unknown.push(part);
            }
        }
        match self.operator {
            "^=" => left.sort_unstable(),
            "$=" => left.sort_unstable_by(|a, b| reverse_text_order(a, b)),
            _ => {}
        }
        let matches_right =
            |parts: &[Part<'_>]| {
                let normalized = parts.iter().filter_map(|part| part.text(self.insensitive));
                let right = if self.operator == "*=" && parts.len() > 2 {
                    normalized
                        .collect::<HashSet<_>>()
                        .into_iter()
                        .collect::<Vec<_>>()
                } else {
                    let mut right = normalized.collect::<Vec<_>>();
                    if self.operator == "*=" {
                        right.dedup();
                    }
                    right
                };
                if unknown.iter().any(|part| {
                    right
                        .iter()
                        .any(|text| part.guarantees_fragment(text, self.operator, self.insensitive))
                }) {
                    return true;
                }
                if left.is_empty() {
                    return false;
                }
                match self.operator {
                    "^=" => right.iter().any(|text| {
                        left.get(left.partition_point(|candidate| candidate < text))
                            .is_some_and(|candidate| candidate.starts_with(text.as_ref()))
                    }),
                    "$=" => right.iter().any(|text| {
                        left.get(left.partition_point(|candidate| {
                            reverse_text_order(candidate, text).is_lt()
                        }))
                        .is_some_and(|candidate| candidate.ends_with(text.as_ref()))
                    }),
                    _ => contains_any(&left, &right),
                }
            };
        if self.operator == "*=" {
            let parts = values.flat_map(|rhs| rhs.parts).collect::<Vec<_>>();
            matches_right(&parts)
        } else {
            values.any(|rhs| matches_right(&rhs.parts))
        }
    }
}

fn reverse_text_order(left: &str, right: &str) -> Ordering {
    left.bytes().rev().cmp(right.bytes().rev())
}

fn contains_any(left: &[Cow<'_, str>], right: &[Cow<'_, str>]) -> bool {
    match right {
        [] => false,
        [needle] => left.iter().any(|text| text.contains(needle.as_ref())),
        _ if right.iter().any(|needle| needle.is_empty()) => !left.is_empty(),
        _ => {
            let Ok(matcher) = AhoCorasick::builder()
                .kind(Some(AhoCorasickKind::NoncontiguousNFA))
                // We only need existence. Leftmost matching stops suffix
                // output propagation at terminal states.
                .match_kind(MatchKind::LeftmostLongest)
                .prefilter(false)
                .build(right.iter().map(|needle| needle.as_bytes()))
            else {
                // A pattern set beyond the automaton's size limit can still
                // be searched in smaller batches without dropping matches.
                let (first, second) = right.split_at(right.len() / 2);
                return contains_any(left, first) || contains_any(left, second);
            };
            left.iter().any(|text| matcher.is_match(text.as_bytes()))
        }
    }
}

fn is_possible_length(text: &str, minimum: usize) -> bool {
    (minimum == 0 && text == "0")
        || matches!(text.as_bytes(), [b'1'..=b'9', rest @ ..] if rest.iter().all(u8::is_ascii_digit))
            && text
                .parse::<usize>()
                .map_or(true, |length| length >= minimum)
}

fn is_valid_namespace(text: &str) -> bool {
    text.split('.').all(is_valid_identifier)
}

fn is_possible_id_fragment(text: &str, operator: &str, namespace: bool) -> bool {
    let identifier_start = |text: &str| {
        !text.starts_with(|ch: char| ch.is_ascii_digit()) && identifier_prefix(text) == text
    };
    if !namespace || !text.contains('.') {
        return if operator == "^=" {
            identifier_start(text)
        } else {
            identifier_prefix(text) == text
        };
    }
    let mut components = text.split('.');
    let first = components.next().unwrap_or_default();
    let last = components.next_back().unwrap_or_default();
    let first_possible = if operator == "^=" {
        is_valid_identifier(first)
    } else {
        identifier_prefix(first) == first
    };
    let last_possible = if operator == "$=" {
        is_valid_identifier(last)
    } else {
        identifier_start(last)
    };
    first_possible && last_possible && components.all(is_valid_identifier)
}

fn is_possible_root_id_fragment(text: &str, operator: &str) -> bool {
    let Some((namespace, name)) = text.split_once('#') else {
        // Without a separator, a suffix must be in the name. A prefix or
        // substring can lie entirely in the namespace.
        return is_possible_id_fragment(text, operator, operator != "$=");
    };
    let namespace_possible = if operator == "^=" {
        is_valid_namespace(namespace)
    } else {
        is_possible_id_fragment(namespace, "$=", true)
    };
    let name_possible = if operator == "$=" {
        is_valid_identifier(name)
    } else {
        is_possible_id_fragment(name, "^=", false)
    };
    namespace_possible && name_possible
}

fn inherited_id_prefix(owner: &str, insensitive: bool) -> String {
    let mut prefix = owner.to_owned();
    if insensitive {
        prefix.make_ascii_lowercase();
    }
    prefix.push('$');
    prefix
}

fn is_possible_member_id_fragment(
    expected: &str,
    operator: &str,
    owner: &str,
    insensitive: bool,
) -> bool {
    let prefix = inherited_id_prefix(owner, insensitive);
    if operator == "^=" {
        return prefix.starts_with(expected)
            || expected
                .strip_prefix(&prefix)
                .is_some_and(|name| is_possible_id_fragment(name, "^=", false));
    }
    if operator == "*=" && prefix.contains(expected) {
        return true;
    }
    if let Some((before, name)) = expected.split_once('$') {
        let owner = &prefix[..prefix.len() - 1];
        return owner.ends_with(before)
            && if operator == "$=" {
                is_valid_identifier(name)
            } else {
                is_possible_id_fragment(name, "^=", false)
            };
    }
    is_possible_id_fragment(expected, operator, false)
}

// Inspect maximal runs, anchored to an edge for prefix and suffix comparisons.
fn has_matching_run(
    text: &str,
    operator: &str,
    separator: impl Fn(char) -> bool,
    matches_run: impl Fn(&str) -> bool,
) -> bool {
    let mut runs = text.split(separator);
    match operator {
        "^=" => runs.next().is_some_and(matches_run),
        "$=" => runs.next_back().is_some_and(matches_run),
        _ => runs.any(matches_run),
    }
}

fn has_length_fragment(text: &str, operator: &str, minimum: usize) -> bool {
    has_matching_run(
        text,
        operator,
        |ch| !ch.is_ascii_digit(),
        |run| {
            if operator == "^=" && run.starts_with('0') {
                return minimum == 0;
            }
            let digits = run.trim_start_matches('0');
            !run.is_empty()
                && (is_possible_length(digits, minimum) || digits.is_empty() && minimum == 0)
        },
    )
}

fn has_identifier_fragment(text: &str, operator: &str) -> bool {
    has_matching_run(
        text,
        operator,
        |ch| !ch.is_ascii_alphanumeric() && ch != '_',
        |run| {
            let candidate = if operator == "^=" {
                run
            } else {
                run.trim_start_matches(|ch: char| ch.is_ascii_digit())
            };
            is_valid_identifier(candidate)
        },
    )
}

fn has_root_id_fragment(text: &str, operator: &str) -> bool {
    match operator {
        "^=" => text.split_once('#').is_some_and(|(namespace, name)| {
            is_valid_namespace(namespace) && has_identifier_fragment(name, "^=")
        }),
        "$=" => text.rsplit_once('#').is_some_and(|(namespace, name)| {
            has_identifier_fragment(namespace, "$=") && is_valid_identifier(name)
        }),
        _ => {
            let mut chunks = text.split('#');
            let mut left = chunks.next().unwrap_or_default();
            chunks.any(|right| {
                let fits =
                    has_identifier_fragment(left, "$=") && has_identifier_fragment(right, "^=");
                left = right;
                fits
            })
        }
    }
}

fn has_member_id_fragment(text: &str, operator: &str, owner: &str, insensitive: bool) -> bool {
    let prefix = inherited_id_prefix(owner, insensitive);
    match operator {
        "^=" => text
            .strip_prefix(&prefix)
            .is_some_and(|name| has_identifier_fragment(name, "^=")),
        "$=" => text
            .rfind(prefix.as_str())
            .is_some_and(|start| is_valid_identifier(&text[start + prefix.len()..])),
        _ => text
            .match_indices(prefix.as_str())
            .any(|(start, matched)| has_identifier_fragment(&text[start + matched.len()..], "^=")),
    }
}

fn may_match_unknown_fragment(
    a: &Part<'_>,
    b: &Part<'_>,
    operator: &str,
    insensitive: bool,
) -> bool {
    if !b.has_unknown_text() {
        return false;
    }
    if let Some(text) = a.text(insensitive) {
        if text.is_empty() && b.has_nonempty_unknown_text() {
            return false;
        }
        return match b {
            Part::AtLeast(minimum) => has_length_fragment(&text, operator, *minimum),
            // A one-component namespace is also an identifier.
            Part::UnknownIdentifier | Part::UnknownNamespace => {
                has_identifier_fragment(&text, operator)
            }
            Part::PartialId(Member(owner)) => {
                has_member_id_fragment(&text, operator, owner, insensitive)
            }
            Part::PartialId(Root { .. }) => has_root_id_fragment(&text, operator),
            _ => true,
        };
    }
    if !a.has_unknown_text() {
        return false;
    }
    match (a, b) {
        (
            Part::AtLeast(_),
            Part::UnknownIdentifier | Part::UnknownNamespace | Part::PartialId(_),
        )
        | (Part::UnknownIdentifier | Part::UnknownNamespace, Part::PartialId(_))
        | (Part::PartialId(Root { .. }), Part::PartialId(Member(_))) => false,
        (
            Part::UnknownIdentifier | Part::UnknownNamespace | Part::PartialId(_),
            Part::AtLeast(_),
        ) => operator != "^=",
        (Part::PartialId(Member(_)), Part::PartialId(Root { .. })) => operator != "$=",
        (Part::PartialId(Member(owner)), Part::PartialId(Member(other))) => {
            if operator == "^=" {
                id_owners_match(owner, other, insensitive)
            } else {
                inherited_id_prefix(owner, insensitive)
                    .ends_with(&inherited_id_prefix(other, insensitive))
            }
        }
        _ => true,
    }
}

fn may_compare(a: &Part<'_>, b: &Part<'_>, operator: &str, insensitive: bool) -> bool {
    if matches!(a, Part::ErrorClass) {
        return ERROR_CLASSES
            .into_iter()
            .any(|value| may_compare(&Part::Text(value), b, operator, insensitive));
    }
    if matches!(b, Part::ErrorClass) {
        return ERROR_CLASSES
            .into_iter()
            .any(|value| may_compare(a, &Part::Text(value), operator, insensitive));
    }
    if matches!(operator, "=" | "!=") {
        // An optional value can be absent yet still have known text.
        return !matches!(a, Part::Node(Value::Null))
            && !matches!(b, Part::Node(Value::Null))
            && a.text_equality(*b, insensitive) != Some(operator == "!=");
    }
    if let Some(mut values) = a.finite_values() {
        return values.any(|value| may_compare(&value, b, operator, insensitive));
    }
    if let Some(mut values) = b.finite_values() {
        return values.any(|value| may_compare(a, &value, operator, insensitive));
    }
    if matches!(operator, "^=" | "$=" | "*=") {
        let Some(expected) = b.text(insensitive) else {
            return may_match_unknown_fragment(a, b, operator, insensitive);
        };
        return match a {
            Part::AtLeast(minimum) if operator == "^=" => {
                // Any nonzero decimal prefix can be extended past the bound.
                expected.is_empty() || is_possible_length(&expected, (*minimum).min(1))
            }
            Part::AtLeast(_) => expected.as_bytes().iter().all(u8::is_ascii_digit),
            Part::UnknownIdentifier | Part::UnknownNamespace => {
                is_possible_id_fragment(&expected, operator, matches!(a, Part::UnknownNamespace))
            }
            Part::PartialId(Root { .. }) => is_possible_root_id_fragment(&expected, operator),
            Part::PartialId(Member(owner)) => {
                is_possible_member_id_fragment(&expected, operator, owner, insensitive)
            }
            _ => a.has_unknown_text() || compare(a, b, operator, insensitive),
        };
    }

    // When a lower bound is the most favorable possible value, test that bound.
    let ascending = matches!(operator, "<" | "<=");
    let a_number = a.number_or_bound(ascending);
    let b_number = b.number_or_bound(!ascending);
    match (a_number, b_number) {
        (Some(left), Some(right)) => {
            matches_order(metadata::compare_numbers(&left, &right), operator)
        }
        (left, right) => {
            (left.is_some() || a.may_have_unknown_number())
                && (right.is_some() || b.may_have_unknown_number())
        }
    }
}

fn matches_order(order: Ordering, operator: &str) -> bool {
    match operator {
        "<" => order.is_lt(),
        "<=" => order.is_le(),
        ">" => order.is_gt(),
        _ => order.is_ge(),
    }
}

fn compare(a: &Part<'_>, b: &Part<'_>, operator: &str, insensitive: bool) -> bool {
    if matches!(operator, "=" | "!=") {
        return !matches!(a, Part::Node(Value::Null))
            && !matches!(b, Part::Node(Value::Null))
            && a.text_equality(*b, insensitive) == Some(operator == "=");
    }
    let (Some(text), Some(expected)) = (a.text(insensitive), b.text(insensitive)) else {
        return false;
    };
    matches_fragment(&text, &expected, operator)
}

fn proves_comparison(a: Part<'_>, b: Part<'_>, operator: &str, insensitive: bool) -> bool {
    if let Some(mut values) = a.finite_values() {
        return values.all(|value| proves_comparison(value, b, operator, insensitive));
    }
    if let Some(mut values) = b.finite_values() {
        return values.all(|value| proves_comparison(a, value, operator, insensitive));
    }
    if matches!(operator, "^=" | "$=" | "*=") && a.has_unknown_text() {
        return b
            .text(insensitive)
            .is_some_and(|expected| a.guarantees_fragment(&expected, operator, insensitive));
    }
    compare(&a, &b, operator, insensitive)
}

fn matches_fragment(left: &str, right: &str, operator: &str) -> bool {
    match operator {
        "^=" => left.starts_with(right),
        "$=" => left.ends_with(right),
        "*=" => left.contains(right),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::{CommonText, Member, Part, Resolved, Root, Segment, may_compare};

    #[test]
    fn common_text_keeps_the_strongest_length_bound_in_one_class() {
        let mut common = CommonText::default();
        for bound in 0..=4096 {
            assert!(!common.excludes_common_text(Part::AtLeast(bound), None, false));
        }
        assert!(!common.excludes_common_text(Part::AtLeast(1), None, false));
        assert_eq!(common.unbounded.len(), 1);
        assert!(common.excludes_common_text(Part::Text("4095"), Some("4095"), false));
    }

    #[test]
    fn common_text_keeps_the_case_folded_root_key_exclusion() {
        let mut common = CommonText::default();
        for exclude_error in [false, true, false] {
            assert!(!common.excludes_common_text(
                Part::PartialId(Root { exclude_error }),
                None,
                true,
            ));
        }
        assert_eq!(common.unbounded.len(), 1);
        let error = crate::operation::ERROR;
        assert!(common.excludes_common_text(Part::Text(error), Some(error), true));
    }

    #[test]
    fn inherited_member_suffix_requires_an_identifier_after_the_separator() {
        assert!(!may_compare(
            &Part::PartialId(Member("example#S")),
            &Part::Text("$"),
            "$=",
            false,
        ));
    }

    #[test]
    fn inherited_member_substring_cannot_add_a_shape_separator() {
        assert!(!may_compare(
            &Part::PartialId(Member("example#S")),
            &Part::Text("##"),
            "*=",
            false,
        ));
    }

    #[test]
    fn inherited_member_substring_can_cross_the_folded_separator() {
        assert!(may_compare(
            &Part::PartialId(Member("example#S")),
            &Part::Text("#s$_"),
            "*=",
            true,
        ));
    }

    #[test]
    fn long_root_id_fragment_cannot_contain_a_second_shape_separator() {
        let fragment = format!("{}b##c", "a.".repeat(16_384));
        assert!(!may_compare(
            &Part::PartialId(Root {
                exclude_error: false
            }),
            &Part::Text(&fragment),
            "*=",
            false,
        ));
    }

    #[test]
    fn long_text_without_digits_cannot_contain_an_unknown_length() {
        let text = "a".repeat(32_768);
        assert!(!may_compare(
            &Part::Text(&text),
            &Part::AtLeast(1),
            "*=",
            false,
        ));
    }

    #[test]
    fn folded_text_can_contain_an_unknown_inherited_member_id() {
        assert!(may_compare(
            &Part::Text("[EXAMPLE#s$\u{212a}]"),
            &Part::PartialId(Member("example#S")),
            "*=",
            true,
        ));
    }

    fn inherited_prefix_is_possible(prefix: &str, insensitive: bool) -> bool {
        may_compare(
            &Part::PartialId(Member("example#S")),
            &Part::Text(prefix),
            "^=",
            insensitive,
        )
    }

    #[test]
    fn inherited_prefix_excludes_a_different_owner() {
        assert!(!inherited_prefix_is_possible("other#", false));
    }

    #[test]
    fn inherited_prefix_excludes_an_invalid_folded_member_start() {
        assert!(!inherited_prefix_is_possible("EXAMPLE#s$6", true));
    }

    #[test]
    fn inherited_prefix_excludes_an_invalid_member_continuation() {
        assert!(!inherited_prefix_is_possible("example#S$x.", false));
    }

    #[test]
    fn inherited_prefix_allows_a_compatible_underscored_member_start() {
        assert!(inherited_prefix_is_possible("example#S$_", false));
    }

    fn subset_of_unknown_trait_keys(text: &str, insensitive: bool) -> Option<bool> {
        let lhs = Resolved::resolve(Part::Text(text), &[]);
        let rhs = Resolved::resolve(
            Part::UnknownTraits {
                vertex: None,
                error_absent: true,
            },
            &[Segment::Keys],
        );
        lhs.index(insensitive)
            .subset_of(&rhs.index(insensitive), insensitive)
    }

    #[test]
    fn optional_trait_key_may_match_a_valid_absolute_id() {
        assert_eq!(
            subset_of_unknown_trait_keys("example.test#Extra", false),
            None
        );
    }

    #[test]
    fn optional_trait_key_cannot_match_a_member_id() {
        assert_eq!(
            subset_of_unknown_trait_keys("example#Extra$member", false),
            Some(false)
        );
    }

    #[test]
    fn optional_trait_key_cannot_match_a_non_ascii_id() {
        assert_eq!(
            subset_of_unknown_trait_keys("example#\u{212a}", false),
            Some(false)
        );
    }

    #[test]
    fn optional_trait_key_may_match_after_case_folding_to_ascii() {
        assert_eq!(subset_of_unknown_trait_keys("EXAMPLE#\u{212a}", true), None);
    }

    #[test]
    fn absent_error_key_cannot_complete_a_case_sensitive_subset() {
        assert_eq!(
            subset_of_unknown_trait_keys(crate::operation::ERROR, false),
            Some(false)
        );
    }

    #[test]
    fn absent_error_key_cannot_complete_a_folded_subset() {
        assert_eq!(
            subset_of_unknown_trait_keys(crate::operation::ERROR, true),
            Some(false)
        );
    }
}
