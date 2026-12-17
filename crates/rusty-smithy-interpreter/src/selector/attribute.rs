use std::borrow::Cow;

use rusty_smithy_ast::{is_valid_absolute_root_id, is_valid_identifier, lexical::is_valid_number};

use super::graph::{SYNTHETIC_ENUM, Vertex, VertexId};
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
    First,
    Length,
    Keys,
    Values,
}

#[derive(Clone, Copy)]
enum Part<'a> {
    Id(&'a str),
    PartialId(Option<&'a str>),
    Text(&'a str),
    UnknownText,
    UnknownIdentifier,
    UnknownNamespace,
    UnknownLength(usize),
    Traits(&'a Traits),
    PartialTraits(Option<(&'a str, &'a str)>),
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

impl Part<'_> {
    fn has_unknown_text(self) -> bool {
        matches!(
            self,
            Self::PartialId(_)
                | Self::UnknownIdentifier
                | Self::UnknownNamespace
                | Self::UnknownLength(_)
                | Self::UnknownText
        )
    }

    fn can_equal(self, expected: &str, insensitive: bool) -> bool {
        match self {
            Self::PartialId(None) => is_valid_absolute_root_id(expected),
            Self::PartialId(Some(owner)) => {
                expected.split_once('$').is_some_and(|(root, member)| {
                    (owner == root || insensitive && owner.eq_ignore_ascii_case(root))
                        && is_valid_identifier(member)
                })
            }
            Self::UnknownIdentifier => is_valid_identifier(expected),
            Self::UnknownNamespace => expected.split('.').all(is_valid_identifier),
            Self::UnknownLength(minimum) => is_possible_length(expected, minimum),
            _ => true,
        }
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
            (Self::PartialId(Some(owner)), Length) => {
                // The consumer ID is followed by '$' and a nonempty member name.
                out.push(Self::UnknownLength(owner.encode_utf16().count() + 2));
            }
            // An absolute ID contains at least a namespace, '#', and a name.
            (Self::PartialId(None), Length) => out.push(Self::UnknownLength(3)),
            (
                Self::PartialTraits(Some(_)) | Self::UnknownIdentifier | Self::UnknownNamespace,
                Length,
            ) => {
                out.push(Self::UnknownLength(1));
            }
            (
                Self::PartialTraits(None)
                | Self::UnknownText
                | Self::OptionalTraits
                | Self::UnknownNode,
                Length,
            ) => out.push(Self::UnknownLength(0)),
            (Self::PartialId(Some(_)), Name("member")) | (Self::PartialId(None), Name("name")) => {
                out.push(Self::UnknownIdentifier);
            }
            (Self::PartialId(None), Name("namespace")) => out.push(Self::UnknownNamespace),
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
            (Self::Traits(map), Keys) => out.extend(map.keys().map(|id| Self::Id(id))),
            (Self::OptionalTraits, Keys) => out.push(Self::PartialId(None)),
            (Self::UnknownNode, Keys) => out.push(Self::UnknownText),
            (Self::OptionalTraits | Self::UnknownNode, Values | Name(_)) => {
                out.push(Self::UnknownNode);
            }
            (Self::PartialTraits(Some((id, _))), Keys) => out.push(Self::Id(id)),
            (Self::PartialTraits(Some((id, value))), key)
                if matches!(key, Values)
                    || matches!(key, Name(name) if id == *name || id.strip_prefix("smithy.api#") == Some(*name)) =>
            {
                out.push(Self::Text(value));
            }
            (Self::Node(Value::Object(map)), Keys) => {
                out.extend(map.keys().map(|key| Self::Text(key)));
            }
            (Self::Traits(map) | Self::Node(Value::Object(map)), Values) => {
                out.extend(map.values().map(Self::Node));
            }
            (Self::Traits(map) | Self::Node(Value::Object(map)), Length) => {
                out.push(Self::Length(map.len()));
            }
            (Self::Node(Value::Array(items)), Values) => {
                out.extend(items.iter().map(Self::Node));
            }
            (Self::Node(Value::Array(items)), Length) => out.push(Self::Length(items.len())),
            (ref part @ (Self::Traits(map) | Self::Node(Value::Object(map))), Name(name)) => {
                let node = match part {
                    Self::Traits(_) => trait_value(map, name),
                    _ => map.get(*name),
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
}

fn is_possible_length(text: &str, minimum: usize) -> bool {
    (minimum == 0 && text == "0")
        || matches!(text.as_bytes(), [b'1'..=b'9', rest @ ..] if rest.iter().all(u8::is_ascii_digit))
            && text
                .parse::<usize>()
                .map_or(true, |length| length >= minimum)
}

impl Attribute<'_> {
    fn fold<'a>(&self, text: &'a str) -> Cow<'a, str> {
        if self.insensitive {
            Cow::Owned(text.to_lowercase())
        } else {
            Cow::Borrowed(text)
        }
    }

    fn bound_match(&self, part: Part<'_>) -> Option<bool> {
        let possible = |value: &&str| part.can_equal(&self.fold(value), self.insensitive);
        match (self.operator, part) {
            ("=", _) => (!self.values.iter().any(possible)).then_some(false),
            ("!=", _) => self
                .values
                .first()
                .and_then(|first| (!possible(first) || self.compare(first)).then_some(true)),
            ("^=" | "$=" | "*=", _) if self.values.contains(&"") => Some(true),
            ("", _) => Some(true),
            ("?=", _) => Some(self.values.contains(&"true")),
            (
                "<" | "<=" | ">" | ">=",
                Part::PartialId(_) | Part::UnknownIdentifier | Part::UnknownNamespace,
            ) => Some(false),
            (_, Part::UnknownLength(minimum)) => self.length_bound_match(minimum),
            _ => None,
        }
    }

    fn length_bound_match(&self, minimum: usize) -> Option<bool> {
        match self.operator {
            ">" | ">=" => self.compare(&minimum.to_string()).then_some(true),
            "<" | "<=" => (!self.compare(&minimum.to_string())).then_some(false),
            // Any nonzero prefix can be extended past the bound.
            "^=" => (!self
                .values
                .iter()
                .any(|value| is_possible_length(value, minimum.min(1))))
            .then_some(false),
            "$=" | "*=" => (!self
                .values
                .iter()
                .any(|value| value.as_bytes().iter().all(u8::is_ascii_digit)))
            .then_some(false),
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

    pub(super) fn matches(&self, vertex: &Vertex<'_>, error: Option<&str>) -> Option<bool> {
        use Segment::Name;

        if matches!(self.operator, "<" | "<=" | ">" | ">=")
            && !self.values.iter().any(|value| is_valid_number(value))
        {
            return Some(false);
        }
        let id = match &vertex.id {
            VertexId::Known(id) => Part::Id(id),
            VertexId::InheritedMember(owner) => Part::PartialId(Some(owner)),
            VertexId::Anonymous => Part::PartialId(None),
        };
        if let [Name("trait"), Name(id)] = self.path.as_slice()
            && let Some(traits) = vertex.traits.as_deref()
            && self.operator.is_empty()
        {
            return Some(trait_value(traits, id).is_some());
        }
        let (first, path) = match self.path.as_slice() {
            [Name("id"), rest @ ..] => (Some(id), rest),
            [Name("trait"), rest @ ..] => {
                let traits = vertex.traits.as_deref().map_or(
                    Part::PartialTraits(vertex.required_trait.zip(error)),
                    Part::Traits,
                );
                (Some(traits), rest)
            }
            [Name("service"), Name("version"), rest @ ..] => (vertex.version.map(Part::Text), rest),
            [Name("service"), Name("id"), rest @ ..] | [Name("service"), rest @ ..] => {
                ((vertex.kind == "service").then_some(id), rest)
            }
            _ => return Some(false),
        };
        // Follow possible additional traits through the same typed lookups.
        // An empty optional path cannot supply a missing result.
        let mut optional = matches!(first, Some(Part::PartialTraits(_)))
            .then_some(Part::OptionalTraits)
            .filter(|_| !(vertex.required_trait.is_some() && self.selects_error()));
        let mut parts: Vec<_> = first.into_iter().collect();
        // Property lookups preserve a projection until (first) consumes it.
        let mut projected = false;
        for key in path {
            if projected && matches!(key, Segment::First) {
                parts.truncate(1);
                parts.retain(|part| !matches!(part, Part::Node(Value::Null)));
                // A required entry guarantees a result, not its identity.
                // Only an unfiltered node can be a leading null.
                if let Some(other) = optional {
                    if matches!(other, Part::UnknownNode) {
                        parts.clear();
                    } else {
                        parts.fill(other);
                    }
                }
                projected = false;
                continue;
            }
            projected |= matches!(key, Segment::Keys | Segment::Values);
            let mut next = Vec::new();
            if let Some(other) = optional {
                other.descend(key, &mut next);
                optional = next.pop();
            }
            for value in parts {
                value.descend(key, &mut next);
            }
            parts = next;
        }
        self.matches_parts(&parts, optional)
    }

    fn matches_parts(&self, parts: &[Part<'_>], optional: Option<Part<'_>>) -> Option<bool> {
        // Incomplete trait maps cannot establish absence of an optional trait.
        if optional.is_some() && parts.is_empty() && self.operator == "?=" {
            return (self.values.contains(&"true") && self.values.contains(&"false"))
                .then_some(true);
        }
        if let [part] = parts
            && part.has_unknown_text()
        {
            return self.bound_match(*part);
        }
        let matched = match self.operator {
            "" => !parts.is_empty(),
            "?=" => self
                .values
                .contains(&if parts.is_empty() { "false" } else { "true" }),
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
                Part::Node(Value::Null) => false,
                part if part.has_unknown_text() => self.bound_match(*part) == Some(true),
                Part::Length(n) => self.compare(&n.to_string()),
                _ => self.compare(""),
            }),
        };
        if !matched
            && let Some(other) = optional
            && !self.selects_error()
        {
            // Optional entries can rescue a miss only if their bounds allow it.
            if other.has_unknown_text() {
                return self.bound_match(other).filter(|matched| !matched);
            }
            return None;
        }
        Some(matched)
    }

    fn compare(&self, text: &str) -> bool {
        let left = self.fold(text);
        self.values.iter().any(|&expected| {
            let right = self.fold(expected);
            let (left, right) = (left.as_ref(), right.as_ref());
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
