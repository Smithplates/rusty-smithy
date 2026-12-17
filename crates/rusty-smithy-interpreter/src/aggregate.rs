use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusty_smithy_ast::{Shape, SimpleType, Target};

use crate::shape_id::root_case_collision;
use crate::{
    Diagnostic, DiagnosticKind, Emit, Model, ResolvedShape, SourceRange, UNIT, member_traits,
    prelude,
};

use crate::defaults::ID as DEFAULT;
const REQUIRED: &str = "smithy.api#required";

pub(super) enum Origin<'a> {
    // Rejected member indices in syntax order, including inline operation I/O.
    Named(&'a Shape, Vec<usize>),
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
            Self::Named(shape, _) => shape.kind.members().get(index).map(|member| &member.target),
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
            Self::Named(shape, _) => {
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
    /// Check aggregate constraints after checking exact name uniqueness, resolving
    /// targets and rejecting reserved declarations with [`prelude::is_reserved_declaration`].
    ///
    /// # Errors
    /// Returns the first case-only user ID collision, invalid member set, target
    /// type, default target or recursive definition.
    pub fn validate_aggregates(&self) -> Result<(), DiagnosticKind> {
        let mut folded_ids = HashMap::new();
        for id in self.shapes.keys() {
            if let Some(previous) = root_case_collision(id, &mut folded_ids) {
                return Err(DiagnosticKind::ShapeCaseCollision(id.clone(), previous));
            }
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
        default_locations: &BTreeMap<String, SourceRange>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let recursive = self.invalid_recursions();
        for (source, aggregate) in aggregates {
            self.check_aggregate(source, aggregate, &recursive, default_locations, emit)?;
        }
        Ok(())
    }

    fn check_aggregate<E>(
        &self,
        source: &str,
        aggregate: &Aggregate<'_>,
        recursive: &BTreeSet<&str>,
        default_locations: &BTreeMap<String, SourceRange>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let mut inline = aggregate.inline.iter().peekable();
        if let Some((id, origin)) = &aggregate.definition {
            let rejected = match origin {
                Origin::Inline { rejected, .. } => rejected.as_ref(),
                Origin::Named(..) => None,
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
                    self.check_aggregate(source, child, recursive, default_locations, emit)?;
                }
                emit(Diagnostic {
                    primary: SourceRange::new(source, origin.span(position, &kind)),
                    related: match &kind {
                        DiagnosticKind::InvalidDefaultTarget(target) => {
                            default_locations.get(target).cloned()
                        }
                        _ => None,
                    },
                    kind,
                })?;
            }
        }
        for (_, child) in inline {
            self.check_aggregate(source, child, recursive, default_locations, emit)?;
        }
        Ok(())
    }

    fn aggregate_errors(
        &self,
        id: &str,
        shape: &ResolvedShape,
        origin: Option<&Origin<'_>>,
    ) -> Vec<(Position, DiagnosticKind)> {
        let namespace = id.split_once('#').map_or("", |(namespace, _)| namespace);
        let rejected_members = match origin {
            Some(Origin::Named(_, rejected)) => rejected.as_slice(),
            _ => &[],
        };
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
            ResolvedShape::Enum(_, members) if members.is_empty() => {
                errors.push((Position::Start, DiagnosticKind::EmptyEnum(id.to_owned())));
                return errors;
            }
            _ => &[],
        };
        let is_enum = matches!(shape, ResolvedShape::Enum(..));
        let mut names = HashSet::new();
        let mut reported_enum_defaults = HashSet::new();
        for (i, (member, traits)) in self.members_with_traits(id, shape).enumerate() {
            let target = &member.target;
            let name = member.name.as_str();
            if is_enum && target != UNIT {
                errors.push((
                    Position::Member(i),
                    DiagnosticKind::InvalidEnumTarget(format!("{id}${name}")),
                ));
            }
            if !names.insert(name.to_ascii_lowercase()) {
                errors.push((
                    Position::Member(i),
                    DiagnosticKind::MemberCaseCollision(format!("{id}${name}")),
                ));
                if !is_enum {
                    continue;
                }
            }
            let kind = if !required.is_empty() && !required.contains(&name) {
                DiagnosticKind::UnexpectedMember(format!("{id}${name}"))
            } else if target == UNIT && !is_enum && !matches!(shape, ResolvedShape::Union(_)) {
                DiagnosticKind::UnitTarget(format!("{id}${name}"))
            } else if matches!(shape, ResolvedShape::Map(_))
                && name == "key"
                && let Some(non_string) = self.non_string_target(
                    namespace,
                    target,
                    origin.and_then(|o| o.member_target(i)),
                )
            {
                DiagnosticKind::InvalidMapKey(non_string.to_owned())
            } else if !matches!(origin, Some(Origin::Inline { .. }))
                && traits.is_some_and(|traits| traits.contains_key(DEFAULT))
                && (!matches!(shape, ResolvedShape::Structure(_))
                    || rejected_members.binary_search(&i).is_err()
                        && self.is_invalid_structure_default_target(namespace, target))
                && (!is_enum || reported_enum_defaults.insert(name))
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

    fn user_data_target(&self, target: &str) -> Option<&ResolvedShape> {
        self.shapes
            .get(target)
            .filter(|_| !self.is_trait(target) && !self.is_operation_or_io(target))
    }

    // Leave unresolved and forbidden targets to the resolution diagnostic.
    fn member_target_kind(&self, namespace: &str, target: &str) -> Option<&'static str> {
        self.user_data_target(target)
            .map(ResolvedShape::keyword)
            .or_else(|| prelude::member_target_from(target, namespace).map(|shape| shape.kind))
    }

    pub(super) fn is_invalid_structure_default_target(
        &self,
        namespace: &str,
        target: &str,
    ) -> bool {
        self.member_target_kind(namespace, target)
            .is_some_and(|kind| {
                !matches!(kind, "list" | "map" | "enum" | "intEnum")
                    && SimpleType::from_keyword(kind).is_none()
            })
    }

    fn non_string_target<'target>(
        &self,
        namespace: &str,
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
        self.member_target_kind(namespace, target)
            .filter(|kind| !matches!(*kind, "string" | "enum"))
            .map(|_| target)
    }

    fn invalid_recursions(&self) -> BTreeSet<&str> {
        let mut collections = HashMap::new();
        for (id, shape) in &self.shapes {
            let name = match shape {
                ResolvedShape::List(_) => "member",
                ResolvedShape::Map(_) => "value",
                _ => continue,
            };
            if let Some(field) = shape.members().iter().find(|m| m.name == name).filter(|m| {
                matches!(
                    self.user_data_target(&m.target),
                    Some(ResolvedShape::List(_) | ResolvedShape::Map(_))
                )
            }) {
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
                ResolvedShape::Union(members) if members.is_empty() => {
                    // Already invalid on its own; it cannot introduce a recursion edge.
                    terminating.push(id);
                    continue;
                }
                ResolvedShape::Union(_) => true,
                ResolvedShape::Structure(_) => false,
                _ => continue,
            };
            let mut needed = usize::from(is_union);
            for member in shape.members() {
                if !is_union
                    && !member_traits(&self.traits, id, &member.name)
                        .is_some_and(|traits| traits.contains_key(REQUIRED))
                {
                    continue;
                }
                let target = member.target.as_str();
                if matches!(
                    self.user_data_target(target),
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
        parents.retain(|target, dependents| {
            dependents.retain(|id| remaining.contains_key(id));
            remaining.contains_key(target) && !dependents.is_empty()
        });
        cyclic_aggregates(&parents)
    }
}

fn cyclic_aggregates<'a>(parents: &HashMap<&'a str, Vec<&'a str>>) -> BTreeSet<&'a str> {
    // Finishing order over dependency edges, then reverse traversal to isolate
    // strongly connected components. Acyclic dependents also fail to terminate.
    let mut seen = HashSet::new();
    let mut finished = Vec::new();
    let mut stack = Vec::new();
    let mut targets: HashMap<&str, Vec<&str>> = HashMap::new();
    for &start in parents.keys() {
        stack.push((start, false));
        while let Some((id, exiting)) = stack.pop() {
            if exiting {
                finished.push(id);
            } else if seen.insert(id) {
                let _ = targets.entry(id).or_default();
                stack.push((id, true));
                for &parent in parents.get(id).into_iter().flatten() {
                    targets.entry(parent).or_default().push(id);
                    stack.push((parent, false));
                }
            }
        }
    }

    let mut cyclic = BTreeSet::new();
    let mut pending = Vec::new();
    let mut component = Vec::new();
    for root in finished.into_iter().rev() {
        pending.push(root);
        while let Some(id) = pending.pop() {
            if let Some(edges) = targets.remove(id) {
                component.push(id);
                pending.extend(edges);
            }
        }
        if component.len() > 1 || parents.get(root).is_some_and(|edges| edges.contains(&root)) {
            cyclic.extend(&component);
        }
        component.clear();
    }
    cyclic
}
