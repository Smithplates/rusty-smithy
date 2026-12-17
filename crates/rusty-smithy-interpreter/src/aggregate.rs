use std::collections::{BTreeSet, HashMap, HashSet};

use rusty_smithy_ast::{EnumKind, Shape, SimpleType, Target};

use crate::{Diagnostic, DiagnosticKind, Emit, Model, ResolvedShape, SourceRange, Traits, prelude};

use crate::defaults::ID as DEFAULT;

pub(super) enum Origin<'a> {
    Named(&'a Shape),
    Inline {
        target: &'a Target,
        span: &'a std::ops::Range<usize>,
        rejected: Option<ResolvedShape>,
    },
}

#[derive(Default)]
pub(super) struct Aggregate<'a> {
    pub definition: Option<(String, Origin<'a>)>,
    pub inline: Vec<(usize, Aggregate<'a>)>,
}

impl Aggregate<'_> {
    pub(super) fn add_inline(&mut self, member: usize, aggregate: Self) {
        if aggregate.definition.is_some() || !aggregate.inline.is_empty() {
            self.inline.push((member, aggregate));
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Position {
    Start,
    Member(usize),
    End,
}

impl Origin<'_> {
    fn member_target(&self, index: usize) -> Option<&Target> {
        match self {
            Self::Named(shape) => shape.kind.members().get(index).map(|member| &member.target),
            Self::Inline { target, .. } => match (target, index) {
                (Target::List { member, .. }, 0) => Some(member),
                (Target::Map { key, .. }, 0) => Some(key),
                (Target::Map { value, .. }, 1) => Some(value),
                _ => None,
            },
        }
    }

    fn span(&self, position: Position, kind: &DiagnosticKind) -> &std::ops::Range<usize> {
        let index = match position {
            Position::Member(index) => Some(index),
            Position::Start | Position::End => None,
        };
        match self {
            Self::Named(shape) => {
                index
                    .and_then(|i| shape.kind.members().get(i))
                    .map_or(&shape.name.span, |member| {
                        if matches!(
                            kind,
                            DiagnosticKind::UnexpectedMember(_)
                                | DiagnosticKind::MemberCaseCollision(_)
                                | DiagnosticKind::InvalidDefaultTarget(_)
                        ) {
                            &member.name.span
                        } else {
                            member.target.span().unwrap_or(&member.name.span)
                        }
                    })
            }
            Self::Inline { span, .. } => index
                .and_then(|i| self.member_target(i))
                .and_then(Target::span)
                .unwrap_or(span),
        }
    }
}

impl Model {
    /// Check aggregate constraints after checking unique names and resolving targets.
    ///
    /// # Errors
    /// Returns the first invalid member set, target type, default target or recursive definition.
    pub fn validate_aggregates(&self) -> Result<(), DiagnosticKind> {
        for id in self.shapes.keys() {
            if let Some((_, kind)) = self
                .aggregate_errors(id, &self.shapes[id], None)
                .into_iter()
                .next()
            {
                return Err(kind);
            }
        }
        if let Some(id) = self.invalid_recursions().first() {
            return Err(DiagnosticKind::InvalidRecursion((*id).to_owned()));
        }
        Ok(())
    }

    pub(super) fn check_aggregates<E>(
        &self,
        aggregates: &[(&str, Aggregate<'_>)],
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let recursive = self.invalid_recursions();
        for (source, aggregate) in aggregates {
            self.check_aggregate(source, aggregate, &recursive, emit)?;
        }
        Ok(())
    }

    fn check_aggregate<E>(
        &self,
        source: &str,
        aggregate: &Aggregate<'_>,
        recursive: &BTreeSet<&str>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let mut inline = aggregate.inline.iter().peekable();
        if let Some((id, origin)) = &aggregate.definition {
            let rejected = match origin {
                Origin::Inline { rejected, .. } => rejected.as_ref(),
                Origin::Named(_) => None,
            };
            let shape = rejected.unwrap_or_else(|| &self.shapes[id]);
            let mut errors = self.aggregate_errors(id, shape, Some(origin));
            if rejected.is_none() && recursive.contains(id.as_str()) {
                errors.push((Position::End, DiagnosticKind::InvalidRecursion(id.clone())));
            }
            for (position, kind) in errors {
                // Positions also disambiguate overlapping or identical source spans.
                while let Some((_, child)) =
                    inline.next_if(|(member, _)| Position::Member(*member) < position)
                {
                    self.check_aggregate(source, child, recursive, emit)?;
                }
                emit(Diagnostic {
                    primary: SourceRange::new(source, origin.span(position, &kind)),
                    kind,
                    related: None,
                })?;
            }
        }
        for (_, child) in inline {
            self.check_aggregate(source, child, recursive, emit)?;
        }
        Ok(())
    }

    fn aggregate_errors(
        &self,
        id: &str,
        shape: &ResolvedShape,
        origin: Option<&Origin<'_>>,
    ) -> Vec<(Position, DiagnosticKind)> {
        let mut errors = Vec::new();
        if matches!(shape, ResolvedShape::Structure(_) | ResolvedShape::Union(_))
            && self
                .traits
                .get(id)
                .is_some_and(|traits| traits.contains_key(DEFAULT))
        {
            errors.push((
                Position::Start,
                DiagnosticKind::InvalidDefaultTarget(id.to_owned()),
            ));
        }
        let required: &[&str] = match shape {
            ResolvedShape::List(_) => &["member"],
            ResolvedShape::Map(_) => &["key", "value"],
            ResolvedShape::Union(members) if members.is_empty() => {
                errors.push((Position::Start, DiagnosticKind::EmptyUnion(id.to_owned())));
                return errors;
            }
            _ => &[],
        };
        let mut names = HashSet::new();
        for (i, (member, traits)) in self.members_with_traits(id, shape).enumerate() {
            let target = &member.target;
            let name = member.name.as_str();
            let kind = if !required.is_empty() && !required.contains(&name) {
                DiagnosticKind::UnexpectedMember(format!("{id}${name}"))
            } else if matches!(shape, ResolvedShape::Union(_) | ResolvedShape::Enum(..))
                && !names.insert(name.to_ascii_lowercase())
            {
                DiagnosticKind::MemberCaseCollision(format!("{id}${name}"))
            } else if target == crate::UNIT
                && !matches!(shape, ResolvedShape::Union(_) | ResolvedShape::Enum(..))
            {
                DiagnosticKind::UnitTarget(format!("{id}${name}"))
            } else if matches!(shape, ResolvedShape::Map(_))
                && name == "key"
                && let Some(non_string) =
                    self.non_string_target(id, target, origin.and_then(|o| o.member_target(i)))
            {
                DiagnosticKind::InvalidMapKey(non_string.to_owned())
            } else if !matches!(origin, Some(Origin::Inline { .. }))
                && traits.is_some_and(|traits| traits.contains_key(DEFAULT))
                && (!matches!(shape, ResolvedShape::Structure(_))
                    || self.is_invalid_structure_default_target(target))
            {
                DiagnosticKind::InvalidDefaultTarget(format!("{id}${name}"))
            } else {
                continue;
            };
            errors.push((Position::Member(i), kind));
        }
        for name in required {
            if !shape.members().iter().any(|member| member.name == *name) {
                errors.push((
                    Position::End,
                    DiagnosticKind::MissingMember(format!("{id}${name}")),
                ));
            }
        }
        errors
    }

    // Unknown targets are already diagnosed during resolution.
    pub(super) fn is_invalid_structure_default_target(&self, target: &str) -> bool {
        self.shapes.get(target).map_or_else(
            || {
                prelude::lookup(target).is_some_and(|shape| {
                    !matches!(shape.kind, "list" | "map")
                        && SimpleType::from_keyword(shape.kind).is_none()
                })
            },
            |shape| matches!(shape, ResolvedShape::Structure(_) | ResolvedShape::Union(_)),
        )
    }

    fn non_string_target<'target>(
        &self,
        container: &str,
        target: &'target str,
        syntax: Option<&Target>,
    ) -> Option<&'target str> {
        if target.is_empty() {
            // A failed collection still has a known type even without a graph edge.
            return match syntax {
                Some(Target::List { .. }) => Some("list"),
                Some(Target::Map { .. }) => Some("map"),
                _ => None,
            };
        }
        let is_non_string = match self.shapes.get(target) {
            Some(shape) => {
                !self.is_trait(target)
                    && !matches!(
                        shape,
                        ResolvedShape::Simple(SimpleType::String)
                            | ResolvedShape::Enum(EnumKind::String, _)
                    )
            }
            None => prelude::lookup(target).is_some_and(|shape| {
                let namespace = container.split_once('#').map_or("", |(ns, _)| ns);
                shape.is_visible_from(namespace)
                    && !shape.is_trait
                    && !matches!(shape.kind, "string" | "enum")
            }),
        };
        is_non_string.then_some(target)
    }

    fn invalid_recursions(&self) -> BTreeSet<&str> {
        let mut collections = HashMap::new();
        for (id, shape) in &self.shapes {
            let name = match shape {
                ResolvedShape::List(_) => "member",
                ResolvedShape::Map(_) => "value",
                _ => continue,
            };
            if let Some(field) = shape.members().iter().find(|m| m.name == name) {
                let _ = collections.insert(id.as_str(), field.target.as_str());
            }
        }

        // Each collection has one outgoing value edge. Remove each path once,
        // reporting only its cyclic suffix, never a chain leading into a cycle.
        let mut invalid = self.unterminated_aggregates();
        let mut path = Vec::new();
        for start in self.shapes.keys() {
            let mut id = start.as_str();
            path.clear();
            while let Some(next) = collections.remove(id) {
                path.push(id);
                id = next;
            }
            if let Some(first) = path.iter().position(|&step| step == id) {
                invalid.extend(&path[first..]);
            }
        }
        invalid
    }

    fn unterminated_aggregates(&self) -> BTreeSet<&str> {
        let mut parents: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut remaining = HashMap::new();
        let mut terminating = Vec::new();
        for (id, shape) in &self.shapes {
            let id = id.as_str();
            let is_union = match shape {
                ResolvedShape::Union(members) if !members.is_empty() => true,
                ResolvedShape::Structure(_) => false,
                _ => continue,
            };
            let mut needed = usize::from(is_union);
            for (member, traits) in self.members_with_traits(id, shape) {
                if !is_union && !is_required(traits) {
                    continue;
                }
                let target = member.target.as_str();
                if matches!(
                    self.shapes.get(target),
                    Some(ResolvedShape::Structure(_) | ResolvedShape::Union(_))
                ) {
                    parents.entry(target).or_default().push(id);
                    needed += usize::from(!is_union);
                } else if is_union {
                    needed = 0;
                    break;
                }
            }
            if needed == 0 {
                terminating.push(id);
            } else {
                let _ = remaining.insert(id, needed);
            }
        }
        // A union needs one terminating alternative; a structure needs all required targets.
        while let Some(target) = terminating.pop() {
            for parent in parents.remove(target).into_iter().flatten() {
                if let Some(needed) = remaining.get_mut(parent) {
                    *needed -= 1;
                    if *needed == 0 {
                        let _ = remaining.remove(parent);
                        terminating.push(parent);
                    }
                }
            }
        }
        remaining.into_keys().collect()
    }
}

fn is_required(traits: Option<&Traits>) -> bool {
    traits.is_some_and(|traits| traits.contains_key("smithy.api#required"))
}
