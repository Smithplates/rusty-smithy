use rusty_smithy_ast::lexical::is_valid_number;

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
    Traits(&'a Traits),
    PartialTraits(Option<Required<'a>>),
    EnumList,
    EnumEntry,
    EnumTags,
    Boolean(bool),
    Node(&'a Value),
    Length(usize),
}

enum Required<'a> {
    Error(&'a str),
    Enum,
}

impl Required<'_> {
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
            (Self::PartialTraits(required), Length) => {
                out.push(Self::UnknownLength(usize::from(required.is_some())));
            }
            (Self::EnumList | Self::EnumTags, Length) => out.push(Self::UnknownLength(1)),
            (Self::EnumList, Values) => out.push(Self::EnumEntry),
            (Self::EnumTags, Values) => out.push(Self::UnknownText(0)),
            // Every synthetic entry has both fields. Their text is unknown
            // but neither an enum member name nor its wire value can be empty.
            (Self::EnumEntry, Length) => out.push(Self::UnknownLength(2)),
            (Self::EnumEntry, Keys) => {
                out.extend([Self::Text("name"), Self::Text("value")]);
                optional.extend(["documentation", "deprecated", "tags"].map(Self::Text));
            }
            (Self::EnumEntry, Values | Name(_)) => {
                if matches!(key, Values | Name("name" | "value")) {
                    out.push(Self::UnknownText(1));
                }
                for (field, part) in [
                    ("documentation", Self::UnknownText(0)),
                    ("deprecated", Self::Boolean(true)),
                    ("tags", Self::EnumTags),
                ] {
                    if matches!(key, Values) || matches!(key, Name(name) if *name == field) {
                        optional.push(part);
                    }
                }
            }
            (Self::UnknownText(minimum), Length) => out.push(Self::UnknownLength(minimum)),
            (Self::PartialId(_), Length) => out.push(Self::UnknownLength(0)),
            (Self::PartialId(Some(_)), Name("member"))
            | (Self::PartialId(None), Name("namespace" | "name")) => {
                out.push(Self::UnknownText(0));
            }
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
            (Self::PartialTraits(Some(required)), Keys) => out.push(Self::Id(required.id())),
            (Self::PartialTraits(Some(required)), key)
                if matches!(key, Values) || matches!(key, Name(name) if required.matches(name)) =>
            {
                out.push(match required {
                    Required::Error(value) => Self::Text(value),
                    Required::Enum => Self::EnumList,
                });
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

    pub(super) fn matches(&self, vertex: &Vertex<'_>, error: Option<&str>) -> Option<bool> {
        use Segment::Name;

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
                    // Probing an enum guarantees its synthetic entry, not
                    // the names or wire values of its members.
                    None if vertex.kind == "enum" => Part::PartialTraits(Some(Required::Enum)),
                    None => {
                        Part::PartialTraits(vertex.required_trait.and(error).map(Required::Error))
                    }
                };
                (Some(traits), rest)
            }
            [Name("service"), Name("version"), rest @ ..] => (vertex.version.map(Part::Text), rest),
            [Name("service"), Name("id"), rest @ ..] | [Name("service"), rest @ ..] => {
                ((vertex.kind == "service").then_some(id), rest)
            }
            _ => return Some(false),
        };
        let mut parts: Vec<_> = first.into_iter().collect();
        let mut optional: Vec<Part<'_>> = Vec::new();
        for key in path {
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
        // Trait keys are root IDs even when no trait is required. Only
        // their name, namespace and scalar lengths can be projected.
        let missing_key_field = match path {
            [Segment::Keys, Name("name" | "namespace"), rest @ ..] | [Segment::Keys, rest @ ..] => {
                rest.iter().any(|key| *key != Segment::Length)
            }
            _ => false,
        };
        let incomplete = vertex.traits.is_none()
            && matches!(self.path.as_slice(), [Name("trait"), ..])
            && !(vertex.required_trait.is_some() && self.selects_error())
            && !(vertex.kind == "enum"
                && matches!(path, [Name(name), ..] if Required::Enum.matches(name)))
            && !missing_key_field
            && !path
                .windows(2)
                .any(|pair| pair[0] == Segment::Length && pair[1] != Segment::Length);
        if self.operator == "?=" {
            let present = self.values.contains(&"true");
            if !parts.is_empty() {
                return Some(present);
            }
            // An optional projection is uncertain only if the alternatives
            // give different answers for presence and absence.
            let absent = self.values.contains(&"false");
            return ((!incomplete && optional.is_empty()) || present == absent).then_some(absent);
        }
        if let [Part::UnknownLength(minimum)] = parts.as_slice()
            && optional.is_empty()
        {
            return self.length_bound_match(*minimum);
        }
        let mut uncertain = incomplete;
        for part in parts {
            match self.compare_part(&part) {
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
            Part::UnknownText(minimum) => {
                let too_short = |text: &str| text.encode_utf16().count() < *minimum;
                return match self.operator {
                    "=" if self.values.iter().all(|text| too_short(text)) => Some(false),
                    "!=" if self.values.iter().any(|text| too_short(text))
                        || self.values.first().is_some_and(|text| self.compare(text)) =>
                    {
                        Some(true)
                    }
                    "^=" | "$=" | "*=" if self.compare("") => Some(true),
                    _ => None,
                };
            }
            Part::PartialId(_) => {
                self.operator == "!="
                    && self.values.first().is_some_and(|first| self.compare(first))
            }
            Part::UnknownLength(minimum) => return self.length_bound_match(*minimum),
            Part::Length(n) => self.compare(&n.to_string()),
            _ => self.compare(""),
        })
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
