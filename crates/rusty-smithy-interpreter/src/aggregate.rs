use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusty_smithy_ast::{Member, Shape, SimpleType, Target};

use crate::shape_id::root_case_collision;
use crate::{
    Diagnostic, DiagnosticKind, Emit, Model, ResolvedShape, SourceRange, Traits, UNIT, prelude,
};

use crate::defaults::ID as DEFAULT;
const REQUIRED: &str = "smithy.api#required";

pub(super) enum Origin<'a> {
    Named(NamedOrigin<'a>),
    Inline {
        target: &'a Target,
        span: &'a std::ops::Range<usize>,
        rejected: Option<ResolvedShape>,
    },
}

pub(super) struct NamedOrigin<'a> {
    shape: &'a Shape,
    mixed_members: OnceCell<HashMap<&'a str, &'a Member>>,
    rejected: Vec<usize>,
}

impl<'a> NamedOrigin<'a> {
    pub(super) const fn new(shape: &'a Shape, rejected: Vec<usize>) -> Self {
        Self {
            shape,
            mixed_members: OnceCell::new(),
            rejected,
        }
    }

    pub(super) fn is_rejected(&self, index: usize) -> bool {
        self.rejected.binary_search(&index).is_ok()
    }

    pub(super) fn rejected(&self) -> &[usize] {
        &self.rejected
    }

    fn local_member(&self, shape: &ResolvedShape, index: usize) -> Option<&'a Member> {
        if self.shape.mixins.is_empty() {
            return self.shape.kind.members().get(index);
        }
        let name = &shape.members().get(index)?.name;
        // Effective positions can differ from the positions in the declaration.
        let members = self.mixed_members.get_or_init(|| {
            let mut index = HashMap::new();
            for member in self.shape.kind.members() {
                let _ = index.entry(member.name.value.as_str()).or_insert(member);
            }
            index
        });
        members.get(name.as_str()).copied()
    }

    pub(super) fn member_name_span(
        &self,
        shape: &ResolvedShape,
        index: Option<usize>,
    ) -> &'a std::ops::Range<usize> {
        index
            .and_then(|i| self.local_member(shape, i))
            .map_or(&self.shape.name.span, |member| &member.name.span)
    }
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

    pub(super) fn align_members(&mut self, shapes: &BTreeMap<String, ResolvedShape>) {
        let Some((id, Origin::Named(origin))) = &mut self.definition else {
            return;
        };
        if (self.inline.is_empty() && origin.rejected.is_empty()) || origin.shape.mixins.is_empty()
        {
            return;
        }
        let positions: HashMap<_, _> = shapes[id]
            .members()
            .iter()
            .enumerate()
            .map(|(i, member)| (member.name.as_str(), i))
            .collect();
        for index in self
            .inline
            .iter_mut()
            .map(|(index, _)| index)
            .chain(&mut origin.rejected)
        {
            let name = &origin.shape.kind.members()[*index].name.value;
            *index = positions[name.as_str()];
        }
        self.inline.sort_by_key(|(index, _)| *index);
        origin.rejected.sort_unstable();
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Position {
    Start,
    Member(usize),
    End,
}

impl Origin<'_> {
    fn member_target(&self, resolved: &ResolvedShape, index: usize) -> Option<&Target> {
        match self {
            Self::Named(origin) => origin.local_member(resolved, index).map(|m| &m.target),
            Self::Inline { target, .. } => match (target, index) {
                (Target::List { member, .. }, 0) => Some(member),
                (Target::Map { key, .. }, 0) => Some(key),
                (Target::Map { value, .. }, 1) => Some(value),
                _ => None,
            },
        }
    }

    fn span(
        &self,
        resolved: &ResolvedShape,
        position: Position,
        kind: &DiagnosticKind,
    ) -> &std::ops::Range<usize> {
        let index = match position {
            Position::Member(index) => Some(index),
            Position::Start | Position::End => None,
        };
        match self {
            Self::Named(origin) => index.and_then(|i| origin.local_member(resolved, i)).map_or(
                &origin.shape.name.span,
                |member| {
                    if matches!(
                        kind,
                        DiagnosticKind::UnexpectedMember(_)
                            | DiagnosticKind::MemberCaseConflict(..)
                            | DiagnosticKind::InvalidDefaultTarget(_)
                    ) {
                        &member.name.span
                    } else {
                        member.target.span().unwrap_or(&member.name.span)
                    }
                },
            ),
            Self::Inline { span, .. } => index
                .and_then(|i| self.member_target(resolved, i))
                .and_then(Target::span)
                .unwrap_or(span),
        }
    }
}

impl Model {
    /// Check aggregate constraints after checking unique names and resolving targets.
    ///
    /// # Errors
    /// Returns the first case-only ID collision, invalid member set, target type,
    /// default target or recursive definition.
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
        if let Some(id) = self.invalid_recursions(&HashMap::new()).first() {
            return Err(DiagnosticKind::InvalidRecursion((*id).to_owned()));
        }
        Ok(())
    }

    pub(super) fn check_aggregates<E>(
        &self,
        aggregates: &[(&str, Aggregate<'_>)],
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        // Named members retain rejected IDs for local diagnostics, not graph edges.
        let rejected_members = aggregates
            .iter()
            .filter_map(|(_, aggregate)| match &aggregate.definition {
                Some((id, Origin::Named(origin))) if !origin.rejected.is_empty() => {
                    Some((id.as_str(), origin.rejected.as_slice()))
                }
                _ => None,
            })
            .collect();
        let recursive = self.invalid_recursions(&rejected_members);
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
                    self.check_aggregate(source, child, recursive, emit)?;
                }
                emit(Diagnostic {
                    primary: SourceRange::new(source, origin.span(shape, position, &kind)),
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
        let namespace = id.split_once('#').map_or("", |(namespace, _)| namespace);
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
        let mut names = HashMap::new();
        for (i, (member, traits)) in self.members_with_traits(id, shape).enumerate() {
            let target = &member.target;
            let name = member.name.as_str();
            let earlier = match names.entry(name.to_ascii_lowercase()) {
                std::collections::hash_map::Entry::Occupied(entry) => Some(*entry.get()),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let _ = entry.insert(name);
                    None
                }
            };
            let kind = if is_enum && target != UNIT {
                DiagnosticKind::InvalidEnumTarget(format!("{id}${name}"))
            } else if let Some(earlier) = earlier {
                DiagnosticKind::MemberCaseConflict(
                    format!("{id}${name}"),
                    format!("{id}${earlier}"),
                )
            } else if !required.is_empty() && !required.contains(&name) {
                DiagnosticKind::UnexpectedMember(format!("{id}${name}"))
            } else if target == UNIT && !is_enum && !matches!(shape, ResolvedShape::Union(_)) {
                DiagnosticKind::UnitTarget(format!("{id}${name}"))
            } else if matches!(shape, ResolvedShape::Map(_))
                && name == "key"
                && let Some(non_string) = self.non_string_target(
                    namespace,
                    target,
                    origin.and_then(|o| o.member_target(shape, i)),
                )
            {
                DiagnosticKind::InvalidMapKey(non_string.to_owned())
            } else if !matches!(origin, Some(Origin::Inline { .. }))
                && traits.is_some_and(|traits| traits.contains_key(DEFAULT))
                && (!matches!(shape, ResolvedShape::Structure(_))
                    || !matches!(origin, Some(Origin::Named(origin)) if origin.is_rejected(i))
                        && self.is_invalid_structure_default_target(namespace, target))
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
            .filter(|_| !self.is_trait(target) && !self.is_mixin(target))
    }

    // Leave unresolved and forbidden targets to the resolution diagnostic.
    fn member_target_kind(&self, namespace: &str, target: &str) -> Option<&'static str> {
        self.user_data_target(target)
            .filter(|_| !self.is_operation_or_io(target))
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

    fn invalid_recursions(&self, rejected_members: &HashMap<&str, &[usize]>) -> BTreeSet<&str> {
        let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut remaining = HashMap::new();
        let mut pending_unions = BTreeSet::new();
        let mut parents: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut terminating = Vec::new();
        'shapes: for (id, shape) in &self.shapes {
            let id = id.as_str();
            let rejected = rejected_members.get(id).copied().unwrap_or_default();
            let is_rejected = |index| rejected.binary_search(&index).is_ok();
            match shape {
                ResolvedShape::List(fields) | ResolvedShape::Map(fields) => {
                    let name = if matches!(shape, ResolvedShape::List(_)) {
                        "member"
                    } else {
                        "value"
                    };
                    if let Some((index, field)) =
                        fields.iter().enumerate().find(|(_, m)| m.name == name)
                        && !is_rejected(index)
                        && matches!(
                            self.user_data_target(&field.target),
                            Some(ResolvedShape::List(_) | ResolvedShape::Map(_))
                        )
                    {
                        edges.entry(id).or_default().push(&field.target);
                    }
                }
                ResolvedShape::Structure(_) => {
                    let mut count = 0;
                    for (index, (field, traits)) in self.members_with_traits(id, shape).enumerate()
                    {
                        if is_rejected(index) || !is_required(traits) {
                            continue;
                        }
                        match self.user_data_target(&field.target) {
                            Some(ResolvedShape::Structure(_)) => {
                                edges.entry(id).or_default().push(&field.target);
                            }
                            Some(ResolvedShape::Union(_)) => {}
                            _ => continue,
                        }
                        count += 1;
                        parents.entry(&field.target).or_default().push(id);
                    }
                    if count == 0 {
                        terminating.push(id);
                    } else {
                        let _ = remaining.insert(id, count);
                    }
                }
                ResolvedShape::Union(fields) if fields.is_empty() => {
                    // The empty-union diagnostic already accounts for this failure.
                    terminating.push(id);
                }
                ResolvedShape::Union(fields) => {
                    for (index, field) in fields.iter().enumerate() {
                        if is_rejected(index)
                            || !matches!(
                                self.user_data_target(&field.target),
                                Some(ResolvedShape::Union(_) | ResolvedShape::Structure(_))
                            )
                        {
                            terminating.push(id);
                            continue 'shapes;
                        }
                        parents.entry(&field.target).or_default().push(id);
                    }
                    let _ = pending_unions.insert(id);
                }
                _ => {}
            }
        }
        while !pending_unions.is_empty()
            && let Some(id) = terminating.pop()
        {
            for parent in parents.remove(id).into_iter().flatten() {
                // A union needs one terminating alternative, a structure
                // needs every required member (including repeated targets).
                let is_terminating = if let Some(count) = remaining.get_mut(parent) {
                    *count -= 1;
                    *count == 0
                } else {
                    pending_unions.remove(parent)
                };
                if is_terminating {
                    terminating.push(parent);
                }
            }
        }
        let mut invalid = BTreeSet::new();
        if !pending_unions.is_empty() {
            // Report only unions in a cycle, excluding incoming paths.
            let is_blocked = |id: &str| {
                pending_unions.contains(id) || remaining.get(id).is_some_and(|&count| count > 0)
            };
            parents.retain(|id, dependents| {
                dependents.retain(|parent| is_blocked(parent));
                is_blocked(id) && !dependents.is_empty()
            });
            add_cycles(&parents, &mut invalid);
            invalid.retain(|id| pending_unions.contains(id));
        }
        add_cycles(&edges, &mut invalid);
        invalid
    }
}

// Iterative Kosaraju traversal. Only cyclic components are errors; a
// required path leading into one does not make the prefix a cycle.
fn add_cycles<'a>(edges: &HashMap<&'a str, Vec<&'a str>>, invalid: &mut BTreeSet<&'a str>) {
    let mut reverse: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut visited = HashSet::new();
    let mut finished = Vec::new();
    let mut stack = Vec::new();
    let children = |id| {
        edges
            .get(id)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .rev()
            .copied()
    };
    for &root in edges.keys() {
        if !visited.insert(root) {
            continue;
        }
        stack.push((root, children(root)));
        // Suspend each vertex at its next edge until its descendants finish.
        while let Some((id, next)) = stack.last_mut() {
            if let Some(child) = next.next() {
                reverse.entry(child).or_default().push(*id);
                if visited.insert(child) {
                    stack.push((child, children(child)));
                }
            } else {
                finished.push(*id);
                let _ = stack.pop();
            }
        }
    }
    let mut component = Vec::new();
    for root in finished.into_iter().rev() {
        if !visited.remove(root) {
            continue;
        }
        component.clear();
        component.push(root);
        let mut cursor = 0;
        while let Some(&id) = component.get(cursor) {
            cursor += 1;
            if let Some(parents) = reverse.get(id) {
                for &parent in parents {
                    if visited.remove(parent) {
                        component.push(parent);
                    }
                }
            }
        }
        if component.len() > 1 || edges.get(root).is_some_and(|next| next.contains(&root)) {
            invalid.extend(component.iter().copied());
        }
    }
}

fn is_required(traits: Option<&Traits>) -> bool {
    traits.is_some_and(|traits| traits.contains_key(REQUIRED))
}
