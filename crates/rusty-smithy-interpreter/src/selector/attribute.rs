use std::borrow::Cow;

use rusty_smithy_ast::lexical::is_valid_number;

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
    UnknownLength(usize),
    Traits(&'a Vertex<'a>, &'a Traits),
    // The key is present even if a later mixin replaces its value.
    Provisional(&'a str),
    PartialTraits(Option<Required<'a>>),
    PartialObject,
    EnumList,
    EnumEntry,
    Node(&'a Value),
    Length(usize),
}

enum Required<'a> {
    Error(&'a str),
    Enum,
    Mixin,
}

impl Required<'_> {
    fn id(&self) -> &'static str {
        match self {
            Self::Error(_) => crate::operation::ERROR,
            Self::Enum => SYNTHETIC_ENUM,
            Self::Mixin => crate::mixins::MIXIN,
        }
    }

    fn matches(&self, name: &str) -> bool {
        self.id() == name
            || match self {
                Self::Error(_) => name == "error",
                Self::Enum => matches!(name, "enum" | "smithy.api#enum"),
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

impl<'a> Part<'a> {
    fn project(self, path: &[Segment<'_>]) -> Vec<Self> {
        let mut parts = vec![self];
        for key in path {
            let mut next = Vec::new();
            for value in parts {
                value.descend(key, &mut next);
            }
            parts = next;
        }
        parts
    }

    fn descend(self, key: &Segment<'_>, out: &mut Vec<Self>) {
        use Segment::{Keys, Length, Name, Values};

        match (self, key) {
            (Self::Id(id) | Self::Text(id), Length) => {
                out.push(Self::Length(id.encode_utf16().count()));
            }
            (Self::Length(n), Length) => out.push(Self::Length(n.to_string().len())),
            (Self::UnknownLength(minimum), Length) => {
                out.push(Self::UnknownLength(minimum.to_string().len()));
            }
            (Self::PartialTraits(required), Length) => {
                out.push(Self::UnknownLength(usize::from(required.is_some())));
            }
            (Self::EnumList, Length) => out.push(Self::UnknownLength(1)),
            (Self::PartialObject, Length) => {
                out.push(Self::UnknownLength(0));
            }
            (Self::EnumList, Values) => out.push(Self::EnumEntry),
            // Every synthetic entry has both fields. Their text is unknown
            // but neither an enum member name nor its wire value can be empty.
            (Self::EnumEntry, Length) => out.push(Self::UnknownLength(2)),
            (Self::EnumEntry, Keys) => out.extend([Self::Text("name"), Self::Text("value")]),
            (Self::EnumEntry, Values | Name("name" | "value")) => {
                out.push(Self::UnknownText(1));
            }
            (Self::UnknownText(minimum), Length) => out.push(Self::UnknownLength(minimum)),
            (Self::PartialId(_), Length) => out.push(Self::UnknownLength(0)),
            (Self::PartialId(Some(_)), Name("member"))
            | (Self::PartialId(None), Name("namespace" | "name")) => {
                out.push(Self::UnknownText(0));
            }
            (Self::PartialId(Some(owner)), Name("namespace" | "name")) => {
                Self::Id(owner).descend(key, out);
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
            (Self::Traits(_, map), Keys) => out.extend(map.keys().map(|id| Self::Id(id))),
            (Self::PartialTraits(Some(required)), Keys) => out.push(Self::Id(required.id())),
            (Self::PartialTraits(Some(required)), key)
                if matches!(key, Values) || matches!(key, Name(name) if required.matches(name)) =>
            {
                out.push(match required {
                    Required::Error(value) => Self::Text(value),
                    Required::Enum => Self::EnumList,
                    // @mixin is present, but its localTraits field is optional.
                    Required::Mixin => Self::PartialObject,
                });
            }
            (Self::Node(Value::Object(map)), Keys) => {
                out.extend(map.keys().map(|key| Self::Text(key)));
            }
            (Self::Traits(vertex, map), Values) => {
                out.extend(
                    map.iter()
                        .map(|(id, value)| Self::trait_part(vertex, id, value)),
                );
            }
            (Self::Node(Value::Object(map)), Values) => {
                out.extend(map.values().map(Self::Node));
            }
            (Self::Traits(_, map) | Self::Node(Value::Object(map)), Length) => {
                out.push(Self::Length(map.len()));
            }
            (Self::Node(Value::Array(items)), Values) => {
                out.extend(items.iter().map(Self::Node));
            }
            (Self::Node(Value::Array(items)), Length) => out.push(Self::Length(items.len())),
            (Self::Traits(vertex, map), Name(name)) => {
                let id = trait_id(Some(map), name);
                if let Some((id, value)) = map
                    .get_key_value(id.as_ref())
                    .filter(|(_, value)| !matches!(value, Value::Null))
                {
                    out.push(Self::trait_part(vertex, id, value));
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

    fn trait_part(vertex: &Vertex<'_>, id: &'a str, value: &'a Value) -> Self {
        if vertex.may_inherit(id) {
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

    fn selects_error(&self) -> bool {
        use Segment::Name;
        matches!(
            self.path.as_slice(),
            [Name("trait"), Name("error" | crate::operation::ERROR), ..]
        )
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

    pub(super) fn reads_traits(&self) -> bool {
        matches!(self.path.first(), Some(Segment::Name("trait")))
    }

    fn has_unknown_parts(&self, graph: &Graph<'_>, index: usize, path: &[Segment<'_>]) -> bool {
        use Segment::{Keys, Length, Name};

        let vertex = &graph.nodes[index];
        if !self.reads_traits()
            || (vertex.requires_trait(crate::operation::ERROR) && self.selects_error())
        {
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
        if vertex.eligible_traits.is_none() {
            return vertex.traits.is_none();
        }
        let map = vertex.traits.as_deref();
        match path {
            [Name(name), ..] => vertex.may_inherit(&trait_id(map, name)),
            // A projected key must be available through the same optional
            // trait edge. A provisional value cannot change an existing key.
            [Keys, rest @ ..] => graph.possible_traits(index, false).any(|i| {
                let VertexId::Known(id) = &graph.nodes[i].id else {
                    return false;
                };
                if vertex.requires_trait(id) || map.is_some_and(|map| map.contains_key(id)) {
                    return false;
                }
                let parts = Part::Id(id).project(rest);
                if matches!(self.operator, "" | "?=") {
                    !parts.is_empty()
                } else {
                    self.matches_parts(&parts)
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
                    Some(map) => Part::Traits(vertex, map),
                    None if vertex.requires_trait(crate::mixins::MIXIN) => {
                        Part::PartialTraits(Some(Required::Mixin))
                    }
                    // Probing an enum guarantees its synthetic entry, not
                    // the names or wire values of its members.
                    None if vertex.kind == "enum" => Part::PartialTraits(Some(Required::Enum)),
                    None if vertex.requires_trait(crate::operation::ERROR) => {
                        Part::PartialTraits(error.map(Required::Error))
                    }
                    None => Part::PartialTraits(None),
                };
                (Some(traits), rest)
            }
            [Name("service"), Name("version"), rest @ ..] => (vertex.version.map(Part::Text), rest),
            [Name("service"), Name("id"), rest @ ..] | [Name("service"), rest @ ..] => {
                ((vertex.kind == "service").then_some(id), rest)
            }
            _ => return Some(false),
        };
        let parts = first.map_or_else(Vec::new, |value| value.project(path));
        let incomplete = self.has_unknown_parts(graph, index, path);
        // Incomplete trait maps cannot establish absence of an optional trait.
        if self.operator == "?=" {
            let present = self.values.contains(&"true");
            // A document application keeps its key even if a later parent
            // supplies null, which removes the named value from the path.
            let nullable = matches!((path, parts.as_slice()),
                ([Name(_)], [Part::Provisional(id)])
                if graph.ids.get(*id).is_some_and(|&i| graph.nodes[i].kind == "document"));
            if !parts.is_empty() && !nullable {
                return Some(present);
            }
            let absent = self.values.contains(&"false");
            return (!incomplete || present == absent).then_some(absent);
        }
        if let [Part::UnknownLength(minimum)] = parts.as_slice() {
            return self.length_bound_match(*minimum);
        }
        if incomplete
            && matches!(path.first(), Some(Segment::Length))
            && let [Part::Length(minimum)] = parts.as_slice()
        {
            return self.length_bound_match(*minimum);
        }
        let matched = self.matches_parts(&parts);
        // Other traits can supply additional keys, values and fields.
        if !matched && incomplete {
            return None;
        }
        Some(matched)
    }

    fn matches_parts(&self, parts: &[Part<'_>]) -> bool {
        match self.operator {
            "" => !parts.is_empty(),
            _ => parts.iter().any(|part| match part {
                Part::Node(Value::Number(s))
                    if matches!(self.operator, "=" | "!=" | "^=" | "$=" | "*=")
                        && is_valid_number(s) =>
                {
                    self.compare(&metadata::number_text(s))
                }
                Part::Id(s) | Part::Text(s) => self.compare(s),
                Part::Node(Value::String(s) | Value::Number(s)) => self.compare(s),
                Part::Node(Value::Boolean(b)) => self.compare(if *b { "true" } else { "false" }),
                Part::Node(Value::Null)
                | Part::Provisional(_)
                | Part::EnumList
                | Part::EnumEntry => false,
                Part::PartialId(_) | Part::UnknownText(_) => {
                    self.operator == "!="
                        && self.values.first().is_some_and(|first| self.compare(first))
                }
                Part::Length(n) => self.compare(&n.to_string()),
                _ => self.compare(""),
            }),
        }
    }

    fn compare(&self, text: &str) -> bool {
        self.values.iter().any(|&expected| {
            let (lower, pattern);
            let (left, right) = if self.insensitive {
                lower = text.to_lowercase();
                pattern = expected.to_lowercase();
                (lower.as_str(), pattern.as_str())
            } else {
                (text, expected)
            };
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
