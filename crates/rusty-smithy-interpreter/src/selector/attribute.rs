use std::borrow::Cow;
use std::collections::BTreeSet;

use rusty_smithy_ast::lexical::{identifier_prefix, is_valid_identifier, is_valid_number};

use super::graph::{Graph, SYNTHETIC_ENUM, Vertex, VertexId};
use crate::{MetadataValue as Value, Traits, metadata};

pub(super) struct Attribute<'a> {
    pub path: Vec<Segment<'a>>,
    pub operator: &'static str,
    pub values: Vec<&'a str>,
    pub insensitive: bool,
}

#[derive(PartialEq, Eq)]
pub(super) enum Segment<'a> {
    Name(&'a str),
    Length,
    Keys,
    Values,
}

enum Part<'a> {
    Id(&'a str),
    PartialId(Option<&'a str>),
    Text(&'a str),
    UnknownText(usize),
    UnknownMemberName,
    UnknownInteger,
    UnknownLength(usize),
    Traits(&'a Graph<'a>, &'a Vertex<'a>, &'a Traits),
    // The key is present even if a later mixin replaces its value.
    Provisional(&'a str),
    PartialTraits {
        marker: Option<Required<'a>>,
        synthetic_enum: bool,
    },
    PartialObject,
    EnumList(Option<(&'a Graph<'a>, &'a Vertex<'a>, &'a [Value])>),
    EnumEntry(Option<(&'a Traits, &'a Vertex<'a>)>),
    EnumTags {
        known: &'a [Value],
        // A separately projected `internal` tag: required, possible, or absent.
        internal: Option<bool>,
        open: bool,
    },
    Node(&'a Value),
    Length(usize),
}

#[derive(Default)]
struct Projection<'a> {
    required: Vec<Part<'a>>,
    possible: Vec<Part<'a>>,
}

enum Required<'a> {
    Error(&'a str),
    Enum,
    StringEnumValue,
    IntegerEnumValue,
    Mixin,
}

impl<'a> Required<'a> {
    fn enum_value(graph: &Graph<'_>, vertex: &Vertex<'_>) -> Self {
        if graph.member_owner_kind(vertex) == Some("intEnum") {
            Self::IntegerEnumValue
        } else {
            Self::StringEnumValue
        }
    }

    fn project_entries(
        marker: Option<Self>,
        synthetic_enum: bool,
        key: &Segment<'_>,
        out: &mut Vec<Part<'a>>,
    ) {
        let entries = [marker, synthetic_enum.then_some(Self::Enum)]
            .into_iter()
            .flatten();
        if *key == Segment::Length {
            out.push(Part::UnknownLength(entries.count()));
        } else {
            out.extend(entries.filter_map(|entry| entry.project(key)));
        }
    }

    fn project(self, key: &Segment<'_>) -> Option<Part<'a>> {
        match key {
            Segment::Keys => return Some(Part::Id(self.id())),
            Segment::Values => {}
            Segment::Name(name) if self.matches(name) => {}
            _ => return None,
        }
        Some(self.value())
    }

    fn value(self) -> Part<'a> {
        match self {
            Self::Error(value) => Part::Text(value),
            Self::Enum => Part::EnumList(None),
            Self::StringEnumValue => Part::UnknownText(1),
            Self::IntegerEnumValue => Part::UnknownInteger,
            // @mixin is present, but its localTraits field is optional.
            Self::Mixin => Part::PartialObject,
        }
    }

    fn id(&self) -> &'static str {
        match self {
            Self::Error(_) => crate::operation::ERROR,
            Self::Enum => SYNTHETIC_ENUM,
            Self::StringEnumValue | Self::IntegerEnumValue => crate::ENUM_VALUE,
            Self::Mixin => crate::mixins::MIXIN,
        }
    }

    fn matches(&self, name: &str) -> bool {
        self.id() == name
            || match self {
                Self::Error(_) => name == "error",
                Self::Enum => matches!(name, "enum" | "smithy.api#enum"),
                Self::StringEnumValue | Self::IntegerEnumValue => name == "enumValue",
                Self::Mixin => name == "mixin",
            }
    }
}

fn trait_id<'a>(map: Option<&Traits>, name: &'a str) -> Cow<'a, str> {
    if Required::Enum.matches(name) && map.is_some_and(|map| map.contains_key(SYNTHETIC_ENUM)) {
        return Cow::Borrowed(SYNTHETIC_ENUM);
    }
    if name.contains('#') {
        Cow::Borrowed(name)
    } else {
        Cow::Owned(format!("smithy.api#{name}"))
    }
}

fn inherited_member_name<'a>(owner: &str, id: &'a str) -> Option<&'a str> {
    let (root, member) = id.split_once('$')?;
    (root == owner && is_valid_identifier(member)).then_some(member)
}

fn can_match_identifier_fragment(value: &str, at_start: bool) -> bool {
    identifier_prefix(value) == value
        && (!at_start || !value.starts_with(|ch: char| ch.is_ascii_digit()))
}

fn can_match_member_fragment(prefix: &str, expected: &str, operator: &str) -> bool {
    if operator == "^=" {
        return expected
            .strip_prefix(prefix)
            .is_some_and(|name| can_match_identifier_fragment(name, true));
    }
    if let Some((root, name)) = expected.split_once('$') {
        return prefix
            .strip_suffix('$')
            .is_some_and(|owner| owner.ends_with(root))
            && if operator == "$=" {
                is_valid_identifier(name)
            } else {
                can_match_identifier_fragment(name, true)
            };
    }
    can_match_identifier_fragment(expected, false)
}

// Bound the number of correlated placements, independently of name length.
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
            let name_start = start.saturating_sub(fixed);
            let name = &value[exact..];
            if candidate[..exact] != value[..exact]
                || !candidate[exact..].eq_ignore_ascii_case(name)
            {
                continue;
            }
            let range = name_start..name_start + name.len();
            for spelling in &*spellings {
                if compatible_spelling(&spelling[range.clone()], name) {
                    let mut refined = spelling.clone();
                    for (case, &byte) in refined[range.clone()].iter_mut().zip(name) {
                        *case = Some(byte);
                    }
                    // Keep the original possibilities if this filter is too wide.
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
    // Every distinct matching exclusion removes one complete spelling.
    free >= usize::BITS as usize
        || (1usize << free) > excluded.len()
        || (1usize << free)
            > excluded
                .iter()
                .filter(|name| compatible_spelling(spelling, name.as_bytes()))
                .count()
}

impl<'a> Part<'a> {
    fn project(self, path: &[Segment<'_>]) -> Projection<'a> {
        let mut parts = Projection {
            required: vec![self],
            possible: Vec::new(),
        };
        for key in path {
            let mut next = Projection::default();
            for value in parts.required.drain(..) {
                value.descend(key, &mut next.required, &mut next.possible);
            }
            for value in parts.possible {
                value.descend(key, &mut next.possible, &mut parts.required);
            }
            next.possible.extend(parts.required);
            parts = next;
        }
        parts
    }

    fn descend(self, key: &Segment<'_>, out: &mut Vec<Self>, possible: &mut Vec<Self>) {
        use Segment::{Keys, Length, Name, Values};

        match (self, key) {
            (Self::Id(id) | Self::Text(id), Length) => {
                out.push(Self::Length(id.encode_utf16().count()));
            }
            (Self::Length(n), Length) => out.push(Self::Length(n.to_string().len())),
            (Self::UnknownLength(minimum), Length) => {
                out.push(Self::UnknownLength(minimum.to_string().len()));
            }
            (part @ (Self::EnumList(_) | Self::EnumEntry(_) | Self::EnumTags { .. }), key) => {
                part.descend_partial_enum(key, out, possible);
            }
            (Self::PartialObject, Length) => {
                out.push(Self::UnknownLength(0));
            }
            (Self::UnknownText(minimum), Length) => out.push(Self::UnknownLength(minimum)),
            // A member ID contains the known owner, '$', and a nonempty name.
            (Self::PartialId(Some(owner)), Length) => {
                out.push(Self::UnknownLength(owner.encode_utf16().count() + 2));
            }
            (Self::PartialId(None), Length) => out.push(Self::UnknownLength(0)),
            (Self::PartialId(Some(_)), Name("member")) => out.push(Self::UnknownMemberName),
            (Self::UnknownMemberName, Length) => out.push(Self::UnknownLength(1)),
            (Self::PartialId(None), Name("namespace" | "name")) => {
                out.push(Self::UnknownText(1));
            }
            (Self::PartialId(Some(owner)), Name("namespace" | "name")) => {
                Self::Id(owner).descend(key, out, possible);
            }
            (Self::Node(Value::String(value)), Length) => {
                out.push(Self::Length(value.encode_utf16().count()));
            }
            (Self::Id(id), Name(property)) => {
                if let Some((namespace, name)) = id.split_once('#') {
                    let member = name.split_once('$');
                    match *property {
                        "namespace" => out.push(Self::Text(namespace)),
                        "name" => out.push(Self::Text(member.map_or(name, |(root, _)| root))),
                        "member" => out.extend(member.map(|(_, field)| Self::Text(field))),
                        _ => {}
                    }
                }
            }
            (Self::Traits(_, _, map), Keys) => out.extend(map.keys().map(|id| Self::Id(id))),
            (
                Self::PartialTraits {
                    marker,
                    synthetic_enum,
                },
                key,
            ) => {
                Required::project_entries(marker, synthetic_enum, key, out);
            }
            (Self::Node(Value::Object(map)), Keys) => {
                out.extend(map.keys().map(|key| Self::Text(key)));
            }
            (Self::Traits(graph, vertex, map), Values) => {
                out.extend(
                    map.iter()
                        .map(|(id, value)| Self::trait_part(graph, vertex, id, value)),
                );
            }
            (Self::Node(Value::Object(map)), Values) => {
                out.extend(map.values().map(Self::Node));
            }
            (Self::Traits(_, _, map) | Self::Node(Value::Object(map)), Length) => {
                out.push(Self::Length(map.len()));
            }
            (Self::Node(Value::Array(items)), Values) => {
                out.extend(items.iter().map(Self::Node));
            }
            (Self::Node(Value::Array(items)), Length) => out.push(Self::Length(items.len())),
            (Self::Traits(graph, vertex, map), Name(name)) => {
                let id = trait_id(Some(map), name);
                if let Some((id, value)) = map.get_key_value(id.as_ref()).filter(|(id, value)| {
                    !matches!(value, Value::Null) || vertex.requires_trait(id)
                }) {
                    out.push(Self::trait_part(graph, vertex, id, value));
                }
            }
            (Self::Node(Value::Object(map)), Name(name)) => {
                // A null field is absent; a projection can still contain null elements.
                out.extend(
                    map.get(*name)
                        .filter(|node| !matches!(node, Value::Null))
                        .map(Self::Node),
                );
            }
            _ => {}
        }
    }

    fn descend_partial_enum(
        self,
        key: &Segment<'_>,
        out: &mut Vec<Self>,
        possible: &mut Vec<Self>,
    ) {
        use Segment::{Length, Values};

        match (self, key) {
            (Self::EnumList(known), Length) => {
                out.push(Self::UnknownLength(
                    known.map_or(1, |(_, _, items)| items.len().max(1)),
                ));
            }
            (Self::EnumList(known), Values) => {
                if let Some((graph, owner, items)) = known.filter(|(_, _, items)| !items.is_empty())
                {
                    let members = owner
                        .neighbors(false, &["member"])
                        .map(|i| &graph.nodes[i])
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
                    Self::UnknownLength(count.max(1))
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
                    possible.push(Self::UnknownText(0));
                }
            }
            _ => {}
        }
    }

    fn project_enum_fields(
        known: Option<(&'a Traits, &'a Vertex<'a>)>,
        key: &Segment<'_>,
        out: &mut Vec<Self>,
        possible: &mut Vec<Self>,
    ) {
        use Segment::{Keys, Length, Name, Values};

        let entries = Self::enum_fields(known);
        if *key == Length {
            let required = entries
                .iter()
                .filter(|(_, field)| matches!(field, Some((_, true))))
                .count();
            out.push(
                if entries
                    .iter()
                    .any(|(_, field)| matches!(field, Some((_, false))))
                {
                    Self::UnknownLength(required)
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
                    Name(requested) if *requested == name => value,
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
            (Some(_), true) => Some((Self::UnknownText(0), true)),
            (Some(doc), false) => Some((Self::Node(doc), true)),
            (None, true) => Some((Self::UnknownText(0), false)),
            (None, false) => None,
        };
        let deprecated = field("deprecated").is_some();
        let wire = field("value").filter(|value| !matches!(value, Value::Null));
        [
            (
                "name",
                Some((field("name").map_or(Self::UnknownText(1), Self::Node), true)),
            ),
            (
                "value",
                Some((wire.map_or(Self::UnknownText(1), Self::Node), true)),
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
        id: &'a str,
        value: &'a Value,
    ) -> Self {
        if id == SYNTHETIC_ENUM
            && vertex.incomplete_enum_members
            && let Value::Array(items) = value
        {
            Self::EnumList(Some((graph, vertex, items)))
        } else if id == crate::ENUM_VALUE
            && vertex.requires_trait(id)
            && (matches!(value, Value::Null) || vertex.may_inherit(id))
        {
            Required::enum_value(graph, vertex).value()
        } else if vertex.may_inherit(id) {
            Self::Provisional(id)
        } else {
            Self::Node(value)
        }
    }
}

impl Attribute<'_> {
    fn length_bound_match(&self, minimum: usize) -> Option<bool> {
        let possible = |value: &&str| {
            (minimum == 0 && *value == "0")
                || matches!(value.as_bytes(), [b'1'..=b'9', rest @ ..] if rest.iter().all(u8::is_ascii_digit))
                    && value
                        .parse::<usize>()
                        .map_or(true, |length| length >= minimum)
        };
        // The lower bound can prove an inequality, not an exact count.
        match self.operator {
            ">" | ">=" => self.compare(&minimum.to_string()).then_some(true),
            "<" | "<=" => (!self.compare(&minimum.to_string())).then_some(false),
            "=" => (!self.values.iter().any(possible)).then_some(false),
            "!=" => self
                .values
                .first()
                .and_then(|first| (!possible(first) || self.compare(first)).then_some(true)),
            "" => Some(true),
            _ => None,
        }
    }

    pub(super) fn reads_error_value(&self) -> bool {
        use Segment::{Name, Values};
        // Both values are present and have the same length. Only a
        // comparison against the text itself can distinguish them.
        !matches!(self.operator, "" | "?=")
            && matches!(
                self.path.as_slice(),
                [
                    Name("trait"),
                    Name("error" | crate::operation::ERROR) | Values
                ]
            )
    }

    fn reads_traits(&self) -> bool {
        matches!(self.path.first(), Some(Segment::Name("trait")))
    }

    pub(super) fn reads_open_vertex(&self) -> bool {
        self.reads_traits() || self.reads_identity()
    }

    pub(super) fn reads_identity(&self) -> bool {
        matches!(self.path.first(), Some(Segment::Name("id")))
    }

    pub(super) fn is_identity_equality(&self) -> bool {
        use Segment::Name;
        self.operator == "="
            && matches!(
                self.path.as_slice(),
                [Name("id")] | [Name("id"), Name("member")]
            )
    }

    pub(super) fn shares_member_identity(&self, owner: &str, filters: &[&Self]) -> bool {
        let compared_owner = self.comparison_text(owner);
        self.values.iter().any(|&expected| {
            let expected = self.comparison_text(expected);
            let member = if self.path.len() == 1 {
                inherited_member_name(&compared_owner, &expected)
            } else {
                is_valid_identifier(&expected).then_some(expected.as_ref())
            };
            member.is_some_and(|member| {
                let id = format!("{owner}${member}");
                if !self.insensitive {
                    return filters.iter().all(|attr| attr.matches_known_id(&id));
                }
                Self::matches_folded_member(&id, member, filters)
            })
        })
    }

    fn matches_folded_member(id: &str, member: &str, filters: &[&Self]) -> bool {
        use Segment::Name;

        let mut spellings = BTreeSet::from([vec![None; member.len()]]);
        let mut excluded = BTreeSet::new();
        for attr in filters {
            let surface = match attr.path.as_slice() {
                [Name("id")] if !attr.insensitive => Some((id, id.len() - member.len())),
                [Name("id"), Name("member")] if !attr.insensitive => Some((member, 0)),
                _ => None,
            };
            match (surface, attr.operator) {
                (Some((text, fixed)), "^=" | "$=" | "*=") => {
                    retain_folded_fragments(
                        text,
                        fixed,
                        &attr.values,
                        attr.operator,
                        &mut spellings,
                    );
                    if spellings.is_empty() {
                        return false;
                    }
                }
                (Some((text, fixed)), "!=") => match attr.values.as_slice() {
                    [first, rest @ ..] if rest.iter().all(|value| value == first) => {
                        if let Some(name) = first.strip_prefix(&text[..fixed])
                            && name.eq_ignore_ascii_case(member)
                        {
                            let _ = excluded.insert(name);
                        }
                    }
                    [] => return false,
                    _ => {} // Distinct values are alternatives, so one always differs.
                },
                _ if !attr.matches_known_id(id) => return false,
                _ => {}
            }
        }
        spellings
            .iter()
            .any(|spelling| has_unexcluded_spelling(member, spelling, &excluded))
    }

    fn matches_known_id(&self, id: &str) -> bool {
        let [Segment::Name("id"), path @ ..] = self.path.as_slice() else {
            return false;
        };
        let parts = Part::Id(id).project(path);
        if self.operator == "?=" {
            self.values.contains(&if parts.required.is_empty() {
                "false"
            } else {
                "true"
            })
        } else {
            self.matches_parts(&parts.required) == Some(true)
        }
    }

    fn has_unknown_parts(&self, graph: &Graph<'_>, index: usize, path: &[Segment<'_>]) -> bool {
        use Segment::{Keys, Length, Name};

        let vertex = &graph.nodes[index];
        if !self.reads_traits() {
            return false;
        }
        // Trait keys are root IDs. Only their name, namespace and scalar
        // lengths can be projected, even on an open map.
        if let [Keys, Name("name" | "namespace"), rest @ ..] | [Keys, rest @ ..] = path
            && rest.iter().any(|key| *key != Length)
        {
            return false;
        }
        if path
            .windows(2)
            .any(|pair| pair[0] == Length && pair[1] != Length)
        {
            return false;
        }
        let map = vertex.traits.as_deref();
        if let [Name(name), ..] = path {
            let id = trait_id(map, name);
            let required_scalar =
                matches!(id.as_ref(), crate::operation::ERROR | crate::ENUM_VALUE)
                    && vertex.requires_trait(&id);
            let synthetic_enum = Required::Enum.matches(name)
                && (map.is_some_and(|map| map.contains_key(SYNTHETIC_ENUM))
                    || (map.is_none() && vertex.kind == "enum"));
            // A required scalar or synthetic entry already models its value.
            // Optional applications cannot add another result to the same path.
            return !required_scalar
                && !synthetic_enum
                && vertex
                    .eligible_traits
                    .as_ref()
                    .map_or(map.is_none(), |_| vertex.may_inherit(&id));
        }
        if vertex.eligible_traits.is_none() {
            return map.is_none();
        }
        match path {
            // A projected key must be available through the same optional
            // trait edge. A provisional value cannot change an existing key.
            [Keys, rest @ ..] => graph.possible_traits(index, false).any(|i| {
                let VertexId::Known(id) = &graph.nodes[i].id else {
                    return false;
                };
                if map.is_some_and(|map| map.contains_key(id)) {
                    return false;
                }
                let parts = Part::Id(id).project(rest);
                if matches!(self.operator, "" | "?=") {
                    !parts.required.is_empty()
                } else {
                    self.matches_parts(&parts.required) == Some(true)
                }
            }),
            _ => true,
        }
    }

    pub(super) fn matches(
        &self,
        graph: &Graph<'_>,
        index: usize,
        error: Option<&str>,
    ) -> Option<bool> {
        use Segment::Name;

        let vertex = &graph.nodes[index];
        let id = match &vertex.id {
            VertexId::Known(id) => Part::Id(id),
            VertexId::InheritedMember(owner) => Part::PartialId(Some(owner)),
            VertexId::Anonymous => Part::PartialId(None),
        };
        if let [Name("trait"), Name(id)] = self.path.as_slice()
            && let Some(traits) = vertex.traits.as_deref()
            && self.operator.is_empty()
        {
            let id = trait_id(Some(traits), id);
            return match traits.get(id.as_ref()) {
                Some(_) => Some(true),
                None if vertex.may_inherit(&id) => None,
                None => Some(false),
            };
        }
        let (first, path) = match self.path.as_slice() {
            [Name("id"), rest @ ..] => (Some(id), rest),
            [Name("trait"), rest @ ..] => {
                let traits = match vertex.traits.as_deref() {
                    Some(map) => Part::Traits(graph, vertex, map),
                    None => Part::PartialTraits {
                        marker: match vertex.required_trait {
                            Some(crate::mixins::MIXIN) => Some(Required::Mixin),
                            Some(crate::ENUM_VALUE) => Some(Required::enum_value(graph, vertex)),
                            _ => error.map(Required::Error),
                        },
                        synthetic_enum: vertex.kind == "enum",
                    },
                };
                (Some(traits), rest)
            }
            [Name("service"), Name("version"), rest @ ..] => (vertex.version.map(Part::Text), rest),
            [Name("service"), Name("id"), rest @ ..] | [Name("service"), rest @ ..] => {
                ((vertex.kind == "service").then_some(id), rest)
            }
            _ => return Some(false),
        };
        let parts = first.map_or_else(Projection::default, |value| value.project(path));
        let incomplete = self.has_unknown_parts(graph, index, path);
        // Incomplete trait maps cannot establish absence of an optional trait.
        if self.operator == "?=" {
            let present = self.values.contains(&"true");
            // A document application keeps its key even if a later parent
            // supplies null, which removes the named value from the path.
            let nullable = matches!((path, parts.required.as_slice()),
                ([Name(_)], [Part::Provisional(id)])
                if graph.ids.get(*id).is_some_and(|&i| graph.nodes[i].kind == "document"));
            if !parts.required.is_empty() && !nullable {
                return Some(present);
            }
            let absent = self.values.contains(&"false");
            return ((!incomplete && parts.possible.is_empty()) || present == absent)
                .then_some(absent);
        }
        // A direct length already models uncertainty in its source. Other
        // traits cannot add a second result to this scalar path.
        match (path, parts.required.as_slice()) {
            (
                [Segment::Length, ..] | [Name(_), Segment::Length, ..],
                [Part::UnknownLength(minimum)],
            )
            | ([Segment::Length, ..], [Part::Length(minimum)])
                if incomplete =>
            {
                return self.length_bound_match(*minimum);
            }
            _ => {}
        }
        match self.matches_parts(&parts.required) {
            // Any guaranteed witness proves the match. A miss needs to
            // rule out both uncertain projected values and optional parts.
            Some(false) if incomplete || self.matches_parts(&parts.possible) != Some(false) => None,
            result => result,
        }
    }

    fn matches_parts(&self, parts: &[Part<'_>]) -> Option<bool> {
        if self.operator.is_empty() {
            return Some(!parts.is_empty());
        }
        let mut result = Some(false);
        for part in parts {
            let matched = match part {
                Part::UnknownLength(minimum) => self.length_bound_match(*minimum),
                Part::UnknownText(minimum) => {
                    self.unknown_scalar_match(|text| text.encode_utf16().count() >= *minimum)
                }
                Part::UnknownMemberName => self.member_name_match(),
                Part::PartialId(Some(owner)) => self.inherited_id_match(owner),
                Part::UnknownInteger => self.unknown_scalar_match(|text| {
                    text.parse::<i32>()
                        .is_ok_and(|value| value.to_string() == text)
                }),
                _ => Some(self.matches_value(part)),
            };
            match matched {
                Some(true) => return Some(true),
                None => result = None,
                Some(false) => {}
            }
        }
        result
    }

    fn unknown_scalar_match(&self, can_equal: impl Fn(&str) -> bool) -> Option<bool> {
        match self.operator {
            "=" => (!self.values.iter().any(|value| can_equal(value))).then_some(false),
            "!=" => (self.values.iter().any(|text| !can_equal(text))
                || self.values.first().is_some_and(|first| self.compare(first)))
            .then_some(true),
            "^=" | "$=" | "*=" => self.compare("").then_some(true),
            _ => None,
        }
    }

    fn member_name_match(&self) -> Option<bool> {
        if matches!(self.operator, "^=" | "$=" | "*=") {
            if self.compare("") {
                return Some(true);
            }
            let possible = self.values.iter().any(|text| {
                can_match_identifier_fragment(&self.comparison_text(text), self.operator == "^=")
            });
            return (!possible).then_some(false);
        }
        self.unknown_scalar_match(|text| is_valid_identifier(&self.comparison_text(text)))
    }

    fn inherited_id_match(&self, owner: &str) -> Option<bool> {
        match self.operator {
            "^=" | "$=" | "*=" => {
                let prefix = format!("{owner}$");
                if self.compare("") || (self.operator != "$=" && self.compare(&prefix)) {
                    return Some(true);
                }
                let prefix = self.comparison_text(&prefix);
                let possible = self.values.iter().any(|&value| {
                    can_match_member_fragment(&prefix, &self.comparison_text(value), self.operator)
                });
                (!possible).then_some(false)
            }
            "<" | "<=" | ">" | ">=" => Some(false),
            _ => {
                let owner = self.comparison_text(owner);
                self.unknown_scalar_match(|text| {
                    inherited_member_name(&owner, &self.comparison_text(text)).is_some()
                })
            }
        }
    }

    fn matches_value(&self, part: &Part<'_>) -> bool {
        match part {
            Part::Node(Value::Number(s))
                if matches!(self.operator, "=" | "!=" | "^=" | "$=" | "*=")
                    && is_valid_number(s) =>
            {
                self.compare(&metadata::number_text(s))
            }
            Part::Id(s) | Part::Text(s) => self.compare(s),
            Part::Node(Value::String(s) | Value::Number(s)) => self.compare(s),
            Part::Node(Value::Boolean(b)) => self.compare(if *b { "true" } else { "false" }),
            Part::Node(Value::Null) | Part::Provisional(_) => false,
            Part::PartialId(_) => {
                self.operator == "!="
                    && self.values.first().is_some_and(|first| self.compare(first))
            }
            Part::Length(n) => self.compare(&n.to_string()),
            _ => self.compare(""),
        }
    }

    fn comparison_text<'b>(&self, text: &'b str) -> Cow<'b, str> {
        if self.insensitive {
            Cow::Owned(text.to_lowercase())
        } else {
            Cow::Borrowed(text)
        }
    }

    fn compare(&self, text: &str) -> bool {
        let text = self.comparison_text(text);
        self.values.iter().any(|&expected| {
            let expected = self.comparison_text(expected);
            let (left, right) = (text.as_ref(), expected.as_ref());
            match self.operator {
                "=" => left == right,
                "!=" => left != right,
                "^=" => left.starts_with(right),
                "$=" => left.ends_with(right),
                "*=" => left.contains(right),
                op => {
                    if ![left, right].into_iter().all(is_valid_number) {
                        return false;
                    }
                    let order = metadata::compare_numbers(left, right);
                    match op {
                        "<" => order.is_lt(),
                        "<=" => order.is_le(),
                        ">" => order.is_gt(),
                        _ => order.is_ge(),
                    }
                }
            }
        })
    }
}
