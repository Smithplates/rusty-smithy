use std::borrow::Cow;

use rusty_smithy_ast::lexical::is_valid_number;

use super::graph::Vertex;
use super::variables::Context;
use crate::{MetadataValue as Value, Traits};

pub(super) enum Attribute<'a> {
    Plain(Vec<&'a str>, Option<Comparison<'a>>),
    Scoped(Vec<&'a str>, Vec<(Operand<'a>, Comparison<'a>)>),
}

pub(super) enum Operand<'a> {
    Literal(&'a str),
    Path(Vec<&'a str>),
}

pub(super) struct Comparison<'a> {
    pub operator: &'static str,
    pub values: Vec<Operand<'a>>,
    pub insensitive: bool,
}

#[derive(Clone, Copy)]
enum Part<'a> {
    Shape(&'a Vertex<'a>, Option<&'a Context<'a>>),
    Variables(Option<&'a Context<'a>>),
    Service(&'a Vertex<'a>),
    Id(&'a str),
    Text(&'a str),
    Traits(&'a Traits),
    Node(&'a Value),
    Length(usize),
}

impl Part<'_> {
    fn descend(self, key: &str, out: &mut Vec<Self>) {
        match (self, key) {
            (Self::Shape(vertex, _) | Self::Service(vertex), "id") => {
                out.push(Self::Id(&vertex.id));
            }
            (Self::Shape(vertex, _), "trait") => out.push(Self::Traits(vertex.traits)),
            // All captured shapes share the same bindings. Repeated var
            // lookups need only one map, not a product of identical sets.
            (Self::Shape(_, bindings), "var") if out.is_empty() => {
                out.push(Self::Variables(bindings));
            }
            (Self::Variables(Some(context)), name) => {
                out.extend(
                    context
                        .shapes(name)
                        .map(|node| Self::Shape(node, Some(context))),
                );
            }
            (Self::Shape(vertex, _), "service") if vertex.kind == "service" => {
                out.push(Self::Service(vertex));
            }
            (Self::Service(vertex), "version") => out.extend(vertex.version.map(Self::Text)),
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

    fn text(&self) -> Option<Cow<'_, str>> {
        Some(Cow::Borrowed(match self {
            Self::Shape(vertex, _) | Self::Service(vertex) => &vertex.id,
            Self::Id(s) | Self::Text(s) => s,
            Self::Node(Value::String(s) | Value::Number(s)) => s,
            Self::Node(Value::Boolean(b)) => {
                if *b {
                    "true"
                } else {
                    "false"
                }
            }
            Self::Node(Value::Null) => return None,
            Self::Length(n) => return Some(Cow::Owned(n.to_string())),
            _ => "",
        }))
    }
}

struct Resolved<'a> {
    parts: Vec<Part<'a>>,
    projected: bool,
}

impl<'a> Resolved<'a> {
    fn resolve(scope: Part<'a>, path: &[&str]) -> Self {
        let mut parts = vec![scope];
        // A projection stays projected through property lookups, even when
        // only one value survives. Selecting its first value consumes it.
        let mut projected = false;
        for &key in path {
            if parts.is_empty() {
                break;
            }
            if projected && key == "(first)" {
                parts.truncate(1);
                parts.retain(|part| !matches!(part, Part::Node(Value::Null)));
                projected = false;
                continue;
            }
            projected |= matches!(
                (parts.first(), key),
                (
                    Some(Part::Traits(_) | Part::Node(Value::Object(_))),
                    "(keys)" | "(values)"
                ) | (Some(Part::Node(Value::Array(_))), "(values)")
                    | (Some(Part::Variables(_)), _)
            );
            let mut next = Vec::new();
            for value in parts {
                value.descend(key, &mut next);
            }
            parts = next;
        }
        Self { parts, projected }
    }

    fn is_subset(&self, other: &Self, insensitive: bool) -> bool {
        self.projected
            && other.projected
            && self
                .parts
                .iter()
                .all(|a| other.parts.iter().any(|b| compare(a, b, "=", insensitive)))
    }
}

impl Attribute<'_> {
    pub(super) fn matches(&self, vertex: &Vertex<'_>, context: Option<&Context<'_>>) -> bool {
        let root = Part::Shape(vertex, context);
        match self {
            Self::Plain(path, comparison) => {
                let lhs = Resolved::resolve(root, path);
                comparison
                    .as_ref()
                    .map_or_else(|| !lhs.parts.is_empty(), |test| test.matches(&lhs, root))
            }
            // Bind once per element, not once per assertion.
            Self::Scoped(path, assertions) => {
                Resolved::resolve(root, path)
                    .parts
                    .into_iter()
                    .any(|scope| {
                        assertions
                            .iter()
                            .all(|(lhs, test)| test.matches(&lhs.resolve(scope), scope))
                    })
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
    fn matches(&self, lhs: &Resolved<'_>, scope: Part<'_>) -> bool {
        self.values.iter().any(|value| {
            let rhs = value.resolve(scope);
            let i = self.insensitive;
            match self.operator {
                "?=" => {
                    !rhs.projected
                        && rhs.parts.first().and_then(Part::text).as_deref()
                            == Some(if lhs.parts.is_empty() {
                                "false"
                            } else {
                                "true"
                            })
                }
                "{<}" => lhs.is_subset(&rhs, i),
                "{<<}" => lhs.is_subset(&rhs, i) && !rhs.is_subset(lhs, i),
                "{=}" | "{!=}" => {
                    (lhs.is_subset(&rhs, i) && rhs.is_subset(lhs, i)) == (self.operator == "{=}")
                }
                op => lhs
                    .parts
                    .iter()
                    .any(|a| rhs.parts.iter().any(|b| compare(a, b, op, i))),
            }
        })
    }
}

fn compare(a: &Part<'_>, b: &Part<'_>, operator: &str, insensitive: bool) -> bool {
    let (Some(text), Some(expected)) = (a.text(), b.text()) else {
        return false;
    };
    let (lower, pattern);
    let (left, right) = if insensitive {
        lower = text.to_lowercase();
        pattern = expected.to_lowercase();
        (lower.as_str(), pattern.as_str())
    } else {
        (text.as_ref(), expected.as_ref())
    };
    match operator {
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
}
