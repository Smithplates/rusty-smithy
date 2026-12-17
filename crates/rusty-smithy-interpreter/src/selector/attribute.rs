use std::borrow::Cow;
use std::collections::HashSet;

use rusty_smithy_ast::lexical::is_valid_number;

use super::graph::Vertex;
use super::variables::Context;
use crate::{MetadataValue as Value, Traits};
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

fn trait_value<'a>(map: &'a Traits, name: &str) -> Option<&'a Value> {
    if name.contains('#') {
        map.get(name)
    } else {
        map.get(&format!("smithy.api#{name}"))
    }
}

impl Part<'_> {
    fn is_anonymous(&self) -> bool {
        matches!(self, Self::Shape(vertex, _) if vertex.id.is_empty())
    }

    fn descend(self, segment: Segment<'_>, out: &mut Vec<Self>) {
        match (self, segment) {
            // Bindings belong to the traversal, even on an anonymous recovery vertex.
            (Self::Shape(_, bindings), Key("var")) if out.is_empty() => {
                out.push(Self::Variables(bindings));
            }
            (Self::Shape(vertex, _) | Self::Service(vertex), Key("id")) => {
                out.push(Self::Id(&vertex.id));
            }
            (Self::Shape(vertex, _), Key("trait")) => out.push(Self::Traits(vertex.traits)),
            (Self::Variables(Some(context)), Key(name)) => {
                out.extend(
                    context
                        .shapes(name)
                        .map(|node| Self::Shape(node, Some(context))),
                );
            }
            (Self::Shape(vertex, _), Key("service")) if vertex.kind == "service" => {
                out.push(Self::Service(vertex));
            }
            (Self::Service(vertex), Key("version")) => out.extend(vertex.version.map(Self::Text)),
            (Self::Id(id) | Self::Text(id), Segment::Length) => {
                out.push(Self::Length(id.chars().count()));
            }
            (Self::Node(Value::String(value)), Segment::Length) => {
                out.push(Self::Length(value.chars().count()));
            }
            (Self::Id(id), Key(property)) => {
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

    fn text(&self, insensitive: bool) -> Option<Cow<'_, str>> {
        if let Self::Node(Value::Number(number)) = self
            && is_valid_number(number)
        {
            let text = crate::metadata::number_text(number);
            return Some(if insensitive {
                Cow::Owned(text.to_lowercase())
            } else {
                text
            });
        }
        let text: &str = match self {
            Self::Shape(vertex, _) if vertex.id.is_empty() => return None,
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
    // Anonymous recovery vertices cannot establish that a property is absent.
    unavailable: bool,
}

impl<'a> Resolved<'a> {
    fn resolve(scope: Part<'a>, path: &[Segment<'_>]) -> Self {
        let mut parts = vec![scope];
        // A projection stays projected through property lookups, even when
        // only one value survives. Selecting its first value consumes it.
        let mut projected = false;
        let mut unavailable = false;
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
                    Some(Part::Traits(_) | Part::Node(Value::Object(_))),
                    Segment::Keys | Segment::Values
                ) | (Some(Part::Node(Value::Array(_))), Segment::Values)
                    | (Some(Part::Variables(_)), Key(_))
            );
            let mut next = Vec::new();
            for value in parts {
                if value.is_anonymous() && !matches!(segment, Key("var")) {
                    unavailable = true;
                } else {
                    value.descend(segment, &mut next);
                }
            }
            parts = next;
        }
        // A direct capture can establish presence without a comparable identity.
        unavailable |= parts.iter().any(Part::is_anonymous);
        Self {
            parts,
            projected,
            unavailable,
        }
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
        if vertex.id.is_empty() && !self.uses_variables() {
            return false;
        }
        let root = Part::Shape(vertex, context);
        match self {
            Self::Plain(path, comparison) => {
                if let [Key("trait"), Key(id)] = path.as_slice()
                    && comparison.is_none()
                {
                    return trait_value(vertex.traits, id).is_some();
                }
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
        if self.operator == "="
            && let Some(left) = lhs.index(self.insensitive)
        {
            // Scalar equality asks for any matching pair, not set equality.
            return self.values.iter().any(|value| {
                value.resolve(scope).parts.iter().any(|part| {
                    let text = part.text(self.insensitive);
                    text.is_some() && left.0.contains(&text)
                })
            });
        }
        if matches!(self.operator, "{<}" | "{<<}" | "{=}" | "{!=}") {
            let left = lhs.index(self.insensitive);
            return self.values.iter().any(|value| {
                let rhs = value.resolve(scope);
                if lhs.unavailable || rhs.unavailable {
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
        self.values.iter().any(|value| {
            let rhs = value.resolve(scope);
            match self.operator {
                "?=" => {
                    let expected = if lhs.parts.is_empty() {
                        if lhs.unavailable {
                            return false;
                        }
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
            }
        })
    }
}

fn compare(a: &Part<'_>, b: &Part<'_>, operator: &str, insensitive: bool) -> bool {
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
