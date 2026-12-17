use std::borrow::Cow;

use rusty_smithy_ast::{
    is_valid_absolute_root_id, is_valid_identifier,
    lexical::{identifier_prefix, is_valid_number},
};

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
    NonemptyText,
    UnknownIdentifier,
    UnknownNamespace,
    UnknownLength(usize),
    Traits(&'a Traits),
    PartialTraits {
        error: Option<&'a str>,
        synthetic_enum: bool,
    },
    EnumList,
    EnumEntry,
    OptionalTraits {
        error_absent: bool,
    },
    NonErrorKey,
    EnumTags,
    Boolean(bool),
    UnknownNode,
    Node(&'a Value),
    Length(usize),
}

#[derive(Clone, Copy)]
enum Required<'a> {
    Error(&'a str),
    Enum,
}

impl<'a> Required<'a> {
    fn project_entries(
        error: Option<&'a str>,
        synthetic_enum: bool,
        key: &Segment<'_>,
        out: &mut Vec<Part<'a>>,
    ) {
        let entries = [error.map(Self::Error), synthetic_enum.then_some(Self::Enum)]
            .into_iter()
            .flatten();
        if matches!(key, Segment::Length) {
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
        Some(match self {
            Self::Error(value) => Part::Text(value),
            Self::Enum => Part::EnumList,
        })
    }

    fn id(&self) -> &'static str {
        match self {
            Self::Error(_) => crate::operation::ERROR,
            Self::Enum => SYNTHETIC_ENUM,
        }
    }

    fn matches(&self, name: &str) -> bool {
        self.id() == name
            || match self {
                Self::Error(_) => name == "error",
                Self::Enum => matches!(name, "enum" | "smithy.api#enum"),
            }
    }
}

fn trait_value<'a>(map: &'a Traits, name: &str) -> Option<&'a Value> {
    if Required::Enum.matches(name)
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
        matches!(self, Self::UnknownText) || self.has_nonempty_unknown_text()
    }

    fn has_nonempty_unknown_text(self) -> bool {
        matches!(
            self,
            Self::PartialId(_)
                | Self::NonErrorKey
                | Self::NonemptyText
                | Self::UnknownIdentifier
                | Self::UnknownNamespace
                | Self::UnknownLength(_)
        )
    }

    fn can_equal(self, expected: &str, insensitive: bool) -> bool {
        match self {
            Self::PartialId(None) => is_valid_absolute_root_id(expected),
            Self::NonErrorKey => {
                !expected.eq_ignore_ascii_case(crate::operation::ERROR)
                    && is_valid_absolute_root_id(expected)
            }
            Self::PartialId(Some(owner)) => {
                expected.split_once('$').is_some_and(|(root, member)| {
                    (owner == root || insensitive && owner.eq_ignore_ascii_case(root))
                        && is_valid_identifier(member)
                })
            }
            Self::UnknownIdentifier => is_valid_identifier(expected),
            Self::NonemptyText => !expected.is_empty(),
            Self::UnknownNamespace => is_valid_namespace(expected),
            Self::UnknownLength(minimum) => is_possible_length(expected, minimum),
            _ => true,
        }
    }

    fn guarantees_fragment(self, expected: &str, operator: &str, insensitive: bool) -> bool {
        if expected.is_empty() {
            return self.has_nonempty_unknown_text();
        }
        match (self, operator) {
            (Self::PartialId(_) | Self::NonErrorKey, "*=") if expected == "#" => true,
            (Self::PartialId(Some(owner)), "^=" | "*=") => {
                let prefix = inherited_id_prefix(owner, insensitive);
                matches_fragment(&prefix, expected, operator)
            }
            _ => false,
        }
    }

    fn can_match_fragment(self, expected: &str, operator: &str, insensitive: bool) -> bool {
        match self {
            Self::UnknownLength(minimum) if operator == "^=" => {
                // Any nonzero decimal prefix can be extended past the bound.
                expected.is_empty() || is_possible_length(expected, minimum.min(1))
            }
            Self::UnknownLength(_) => expected.as_bytes().iter().all(u8::is_ascii_digit),
            Self::UnknownIdentifier | Self::UnknownNamespace => {
                is_possible_id_fragment(expected, operator, matches!(self, Self::UnknownNamespace))
            }
            Self::PartialId(None) | Self::NonErrorKey => {
                is_possible_root_id_fragment(expected, operator)
            }
            Self::PartialId(Some(owner)) => {
                is_possible_member_id_fragment(expected, operator, owner, insensitive)
            }
            _ => true,
        }
    }

    fn descend(self, key: &Segment<'_>, out: &mut Vec<Self>, optional: &mut Vec<Self>) {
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
                Self::EnumList
                | Self::EnumTags
                | Self::NonemptyText
                | Self::UnknownIdentifier
                | Self::UnknownNamespace,
                Length,
            ) => {
                out.push(Self::UnknownLength(1));
            }
            (Self::UnknownText | Self::UnknownNode, Length) => {
                out.push(Self::UnknownLength(0));
            }
            (Self::EnumList, Values) => out.push(Self::EnumEntry),
            (Self::EnumTags, Values) | (Self::UnknownNode, Keys) => out.push(Self::UnknownText),
            (Self::EnumEntry, key) => Self::project_enum_entry(key, out, optional),
            (Self::PartialId(Some(_)), Name("member")) | (Self::PartialId(None), Name("name")) => {
                out.push(Self::UnknownIdentifier);
            }
            (Self::PartialId(None), Name("namespace")) => out.push(Self::UnknownNamespace),
            (Self::PartialId(Some(owner)), Name("namespace" | "name")) => {
                Self::Id(owner).descend(key, out, optional);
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
            (Self::OptionalTraits { error_absent }, Keys) => {
                out.push(if error_absent {
                    Self::NonErrorKey
                } else {
                    Self::PartialId(None)
                });
            }
            (Self::NonErrorKey, _) => Self::PartialId(None).descend(key, out, optional),
            (Self::OptionalTraits { .. }, Name(id)) if id.contains('$') => {}
            (Self::OptionalTraits { .. } | Self::UnknownNode, Values | Name(_)) => {
                out.push(Self::UnknownNode);
            }
            (
                Self::PartialTraits {
                    error,
                    synthetic_enum,
                },
                key,
            ) => Required::project_entries(error, synthetic_enum, key, out),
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

    fn project_enum_entry(key: &Segment<'_>, out: &mut Vec<Self>, optional: &mut Vec<Self>) {
        use Segment::{First, Keys, Length, Name, Values};

        // Each entry has an identifier and a nonempty wire value.
        match key {
            Length => {
                out.push(Self::UnknownLength(2));
                return;
            }
            First => return,
            Keys => out.extend([Self::Text("name"), Self::Text("value")]),
            Values | Name("value") => out.push(Self::NonemptyText),
            Name("name") => out.push(Self::UnknownIdentifier),
            Name(_) => {}
        }
        for (field, part) in [
            ("documentation", Self::UnknownText),
            ("deprecated", Self::Boolean(true)),
            ("tags", Self::EnumTags),
        ] {
            match key {
                Keys => optional.push(Self::Text(field)),
                Values => optional.push(part),
                Name(name) if *name == field => optional.push(part),
                _ => {}
            }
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

fn matches_fragment(left: &str, right: &str, operator: &str) -> bool {
    match operator {
        "^=" => left.starts_with(right),
        "$=" => left.ends_with(right),
        "*=" => left.contains(right),
        _ => false,
    }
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
            ("^=" | "$=" | "*=", _) => self.fragment_match(part),
            ("", _) => Some(true),
            (
                "<" | "<=" | ">" | ">=",
                Part::PartialId(_)
                | Part::NonErrorKey
                | Part::UnknownIdentifier
                | Part::UnknownNamespace,
            ) => Some(false),
            (">" | ">=", Part::UnknownLength(minimum)) => {
                self.compare(&minimum.to_string()).then_some(true)
            }
            ("<" | "<=", Part::UnknownLength(minimum)) => {
                (!self.compare(&minimum.to_string())).then_some(false)
            }
            _ => None,
        }
    }

    fn fragment_match(&self, part: Part<'_>) -> Option<bool> {
        let mut possible = false;
        for value in &self.values {
            let expected = self.fold(value);
            if part.guarantees_fragment(&expected, self.operator, self.insensitive) {
                return Some(true);
            }
            possible |= part.can_match_fragment(&expected, self.operator, self.insensitive);
        }
        (!possible).then_some(false)
    }

    pub(super) fn observes_error(&self) -> bool {
        use Segment::Name;
        matches!(self.path.as_slice(), [Name("trait"), ..])
            && (!matches!(self.path.get(1), Some(Name(_))) || self.selects_error())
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
                let traits = match vertex.traits.as_deref() {
                    Some(map) => Part::Traits(map),
                    None => Part::PartialTraits {
                        error,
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
        let optional = match first {
            Some(Part::PartialTraits {
                synthetic_enum: true,
                ..
            }) if matches!(path, [Name(id), ..] if Required::Enum.matches(id)) => None,
            Some(Part::PartialTraits { error, .. }) if !self.selects_error() => {
                Some(Part::OptionalTraits {
                    error_absent: error.is_none(),
                })
            }
            _ => None,
        };
        self.matches_path(
            first.into_iter().collect(),
            path,
            optional.into_iter().collect(),
        )
    }

    fn matches_path<'a>(
        &self,
        mut parts: Vec<Part<'a>>,
        path: &[Segment<'_>],
        mut optional: Vec<Part<'a>>,
    ) -> Option<bool> {
        // Property lookups preserve a projection until (first) consumes it.
        let mut projected = false;
        for (index, key) in path.iter().enumerate() {
            if projected && matches!(key, Segment::First) {
                parts.truncate(1);
                parts.retain(|part| !matches!(part, Part::Node(Value::Null)));
                if !parts.is_empty() && !optional.is_empty() {
                    // An optional entry can displace the first required one.
                    // Compare each candidate with the same remaining path.
                    let tail = &path[index + 1..];
                    let required = self.matches_path(parts, tail, Vec::new())?;
                    return optional
                        .into_iter()
                        .all(|part| {
                            let outcome = if matches!(part, Part::UnknownNode) {
                                self.matches_path(Vec::new(), tail, vec![part])
                            } else {
                                self.matches_path(vec![part], tail, Vec::new())
                            };
                            outcome == Some(required)
                        })
                        .then_some(required);
                }
                projected = false;
                continue;
            }
            projected |= matches!(key, Segment::Keys | Segment::Values);
            let mut next = Vec::new();
            let mut next_optional = Vec::new();
            // Children of an optional field are optional too.
            for value in optional {
                value.descend(key, &mut next_optional, &mut next);
            }
            next_optional.append(&mut next);
            for value in parts {
                value.descend(key, &mut next, &mut next_optional);
            }
            parts = next;
            optional = next_optional;
        }
        self.matches_parts(&parts, &optional)
    }

    fn matches_parts(&self, parts: &[Part<'_>], optional: &[Part<'_>]) -> Option<bool> {
        if self.operator == "?=" {
            let present = self.values.contains(&"true");
            if !parts.is_empty() {
                return Some(present);
            }
            let absent = self.values.contains(&"false");
            return (optional.is_empty() || present == absent).then_some(absent);
        }
        let mut uncertain = false;
        for part in parts {
            match self.compare_part(part) {
                Some(true) => return Some(true),
                Some(false) => {}
                None => uncertain = true,
            }
        }
        // Other traits can supply additional keys, values and fields.
        (!uncertain
            && optional
                .iter()
                .all(|part| self.compare_part(part) == Some(false)))
        .then_some(false)
    }

    fn compare_part(&self, part: &Part<'_>) -> Option<bool> {
        if self.operator.is_empty() {
            return Some(true);
        }
        Some(match part {
            Part::Node(Value::Number(s))
                if matches!(self.operator, "=" | "!=" | "^=" | "$=" | "*=")
                    && is_valid_number(s) =>
            {
                self.compare(&metadata::number_text(s))
            }
            Part::Id(s) | Part::Text(s) => self.compare(s),
            Part::Node(Value::String(s) | Value::Number(s)) => self.compare(s),
            Part::Boolean(b) | Part::Node(Value::Boolean(b)) => {
                self.compare(if *b { "true" } else { "false" })
            }
            Part::Node(Value::Null) => false,
            Part::UnknownNode | Part::OptionalTraits { .. } => return None,
            part if part.has_unknown_text() => return self.bound_match(*part),
            Part::Length(n) => self.compare(&n.to_string()),
            _ => self.compare(""),
        })
    }

    fn compare(&self, text: &str) -> bool {
        let left = self.fold(text);
        self.values.iter().any(|&expected| {
            let right = self.fold(expected);
            let (left, right) = (left.as_ref(), right.as_ref());
            match self.operator {
                "=" => left == right,
                "!=" => left != right,
                "^=" | "$=" | "*=" => matches_fragment(left, right, self.operator),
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

#[cfg(test)]
mod tests {
    use super::{Attribute, Part};

    fn inherited_id_fragment(operator: &'static str, expected: &str) -> Option<bool> {
        Attribute {
            path: Vec::new(),
            operator,
            values: vec![expected],
            insensitive: true,
        }
        .bound_match(Part::PartialId(Some("example#S")))
    }

    #[test]
    fn inherited_id_fragment_cannot_cross_the_wrong_owner() {
        assert_eq!(inherited_id_fragment("$=", "Other$x"), Some(false));
    }

    #[test]
    fn inherited_id_fragment_cannot_start_the_member_with_a_digit() {
        assert_eq!(inherited_id_fragment("*=", "S$1"), Some(false));
    }

    #[test]
    fn inherited_id_fragment_can_cross_the_folded_separator() {
        assert_eq!(inherited_id_fragment("$=", "S$x"), None);
    }
}
