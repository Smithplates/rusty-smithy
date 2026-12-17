use rusty_smithy_ast::lexical::is_valid_number;

use super::graph::Vertex;
use crate::{MetadataValue as Value, Traits};

pub(super) struct Attribute<'a> {
    pub path: Vec<&'a str>,
    pub operator: &'static str,
    pub values: Vec<&'a str>,
    pub insensitive: bool,
}

enum Part<'a> {
    Id(&'a str),
    Text(&'a str),
    Traits(&'a Traits),
    Node(&'a Value),
    Length(usize),
}

impl Part<'_> {
    fn descend(self, key: &str, out: &mut Vec<Self>) {
        match (self, key) {
            (Self::Id(id) | Self::Text(id), "(length)") => {
                out.push(Self::Length(id.chars().count()));
            }
            (Self::Node(Value::String(value)), "(length)") => {
                out.push(Self::Length(value.chars().count()));
            }
            (Self::Id(id), property) => {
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
            (Self::Traits(map), "(keys)") => out.extend(map.keys().map(|id| Self::Id(id))),
            (Self::Node(Value::Object(map)), "(keys)") => {
                out.extend(map.keys().map(|key| Self::Text(key)));
            }
            (Self::Traits(map) | Self::Node(Value::Object(map)), "(values)") => {
                out.extend(map.values().map(Self::Node));
            }
            (Self::Traits(map) | Self::Node(Value::Object(map)), "(length)") => {
                out.push(Self::Length(map.len()));
            }
            (Self::Node(Value::Array(items)), "(values)") => {
                out.extend(items.iter().map(Self::Node));
            }
            (Self::Node(Value::Array(items)), "(length)") => out.push(Self::Length(items.len())),
            (ref part @ (Self::Traits(map) | Self::Node(Value::Object(map))), name) => {
                let node = if matches!(part, Self::Traits(_)) && !name.contains('#') {
                    map.get(&format!("smithy.api#{name}"))
                } else {
                    map.get(name)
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
    pub(super) fn matches(&self, vertex: &Vertex<'_>) -> bool {
        let (first, path) = match self.path.as_slice() {
            ["id", rest @ ..] => (Some(Part::Id(vertex.id.as_str())), rest),
            ["trait", rest @ ..] => (Some(Part::Traits(vertex.traits)), rest),
            ["service", "version", rest @ ..] => (vertex.version.map(Part::Text), rest),
            ["service", "id", rest @ ..] | ["service", rest @ ..] => (
                (vertex.kind == "service").then_some(Part::Id(vertex.id.as_str())),
                rest,
            ),
            _ => return false,
        };
        let mut parts: Vec<_> = first.into_iter().collect();
        // A projection stays projected through property lookups, even when
        // only one value survives. Selecting its first value consumes it.
        let mut projected = false;
        for &key in path {
            if projected && key == "(first)" {
                parts.truncate(1);
                parts.retain(|part| !matches!(part, Part::Node(Value::Null)));
                projected = false;
                continue;
            }
            projected |= matches!(key, "(keys)" | "(values)");
            let mut next = Vec::new();
            for value in parts {
                value.descend(key, &mut next);
            }
            parts = next;
        }
        match self.operator {
            "" => !parts.is_empty(),
            "?=" => self
                .values
                .contains(&if parts.is_empty() { "false" } else { "true" }),
            _ => parts.iter().any(|part| match part {
                Part::Id(s) | Part::Text(s) => self.compare(s),
                Part::Node(Value::String(s) | Value::Number(s)) => self.compare(s),
                Part::Node(Value::Boolean(b)) => self.compare(if *b { "true" } else { "false" }),
                Part::Node(Value::Null) => false,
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
                    let order = crate::metadata::compare_numbers(left, right);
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
