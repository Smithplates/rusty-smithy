use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusty_smithy_ast::{EnumKind, Member, Shape, SimpleType, Target};

use crate::{
    Diagnostic, DiagnosticKind, Emit, Model, ResolvedMember, ResolvedShape, RootKind, SourceRange,
    Traits, UNIT, lookup_prelude_root, prelude,
};

use crate::defaults::ID as DEFAULT;

pub(super) enum Origin<'a> {
    Named(NamedOrigin<'a>),
    Inline {
        target: &'a Target,
        span: &'a std::ops::Range<usize>,
        incomplete: Option<ResolvedShape>,
    },
}

pub(super) struct NamedOrigin<'a> {
    shape: &'a Shape,
    mixed_members: OnceCell<HashMap<&'a str, &'a Member>>,
}

impl<'a> NamedOrigin<'a> {
    pub(super) const fn new(shape: &'a Shape) -> Self {
        Self {
            shape,
            mixed_members: OnceCell::new(),
        }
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

    pub(super) fn align_inline(&mut self, shapes: &BTreeMap<String, ResolvedShape>) {
        let Some((id, Origin::Named(origin))) = &self.definition else {
            return;
        };
        if self.inline.is_empty() || origin.shape.mixins.is_empty() {
            return;
        }
        let positions: HashMap<_, _> = shapes[id]
            .members()
            .iter()
            .enumerate()
            .map(|(i, member)| (member.name.as_str(), i))
            .collect();
        for (index, _) in &mut self.inline {
            let name = &origin.shape.kind.members()[*index].name.value;
            *index = positions[name.as_str()];
        }
        self.inline.sort_by_key(|(index, _)| *index);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Position {
    Start,
    Member(usize),
    End,
}

// Rejected effective member positions by shape ID.
pub(super) type MemberCaseConflicts<'a> = BTreeMap<&'a str, BTreeSet<usize>>;

impl Origin<'_> {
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
            Self::Inline { target, span, .. } => match (target, index) {
                (Target::List { member, .. }, Some(0)) => member.span(),
                (Target::Map { key, .. }, Some(0)) => key.span(),
                (Target::Map { value, .. }, Some(1)) => value.span(),
                _ => None,
            }
            .unwrap_or(span),
        }
    }
}

impl ResolvedShape {
    const fn collection_member_names(&self) -> &'static [&'static str] {
        match self {
            Self::List(_) => &["member"],
            Self::Map(_) => &["key", "value"],
            _ => &[],
        }
    }

    fn is_unexpected_collection_member(&self, name: &str) -> bool {
        let required = self.collection_member_names();
        !required.is_empty() && !required.contains(&name)
    }

    fn is_invalid_unit_target(&self, target: &str) -> bool {
        target == UNIT && !matches!(self, Self::Union(_) | Self::Enum(..))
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
                .aggregate_errors(id, &self.shapes[id])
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

    pub(super) fn check_aggregates<'a, E>(
        &self,
        aggregates: &'a [(&str, Aggregate<'_>)],
        emit: &mut Emit<'_, E>,
    ) -> Result<MemberCaseConflicts<'a>, E> {
        let recursive = self.invalid_recursions();
        let mut case_conflicts = MemberCaseConflicts::new();
        for (source, aggregate) in aggregates {
            self.check_aggregate(source, aggregate, &recursive, &mut case_conflicts, emit)?;
        }
        Ok(case_conflicts)
    }

    fn check_aggregate<'a, E>(
        &self,
        source: &str,
        aggregate: &'a Aggregate<'_>,
        recursive: &BTreeSet<&str>,
        case_conflicts: &mut MemberCaseConflicts<'a>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let mut inline = aggregate.inline.iter().peekable();
        if let Some((id, origin)) = &aggregate.definition {
            let incomplete = match origin {
                Origin::Inline { incomplete, .. } => incomplete.as_ref(),
                Origin::Named(_) => None,
            };
            let shape = incomplete.unwrap_or_else(|| &self.shapes[id]);
            let mut errors = self.aggregate_errors(id, shape);
            if incomplete.is_none() && recursive.contains(id.as_str()) {
                errors.push((Position::End, DiagnosticKind::InvalidRecursion(id.clone())));
            }
            for (position, kind) in errors {
                // Positions also disambiguate overlapping or identical source spans.
                while let Some((_, child)) =
                    inline.next_if(|(member, _)| Position::Member(*member) < position)
                {
                    self.check_aggregate(source, child, recursive, case_conflicts, emit)?;
                }
                if let (Position::Member(index), DiagnosticKind::MemberCaseConflict(..)) =
                    (position, &kind)
                {
                    let _ = case_conflicts.entry(id).or_default().insert(index);
                }
                emit(Diagnostic {
                    primary: SourceRange::new(source, origin.span(shape, position, &kind)),
                    kind,
                    related: None,
                })?;
            }
        }
        for (_, child) in inline {
            self.check_aggregate(source, child, recursive, case_conflicts, emit)?;
        }
        Ok(())
    }

    fn aggregate_errors(&self, id: &str, shape: &ResolvedShape) -> Vec<(Position, DiagnosticKind)> {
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
        if matches!(shape, ResolvedShape::Union(members) if members.is_empty()) {
            errors.push((Position::Start, DiagnosticKind::EmptyUnion(id.to_owned())));
            return errors;
        }
        let required = shape.collection_member_names();
        let mut names = HashMap::new();
        for (i, (member, traits)) in self.members_with_traits(id, shape).enumerate() {
            let target = &member.target;
            let name = member.name.as_str();
            let earlier = *names.entry(name.to_ascii_lowercase()).or_insert(name);
            let kind = if shape.is_unexpected_collection_member(name) {
                DiagnosticKind::UnexpectedMember(format!("{id}${name}"))
            } else if earlier != name {
                DiagnosticKind::MemberCaseConflict(
                    format!("{id}${name}"),
                    format!("{id}${earlier}"),
                )
            } else if shape.is_invalid_unit_target(target) {
                DiagnosticKind::UnitTarget(format!("{id}${name}"))
            } else if self.is_invalid_map_key(id, shape, member) {
                DiagnosticKind::InvalidMapKey(target.clone())
            } else if traits.is_some_and(|traits| traits.contains_key(DEFAULT))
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

    // Rejected edges do not create index requirements on either end.
    pub(super) fn eligible_member_target_kind(
        &self,
        id: &str,
        container: &ResolvedShape,
        member: &ResolvedMember,
    ) -> Option<&'static str> {
        let target = member.target.as_str();
        if container.is_unexpected_collection_member(&member.name)
            || container.is_invalid_unit_target(target)
            || self.is_invalid_map_key(id, container, member)
        {
            return None;
        }
        let (root, kind) = self
            .shapes
            .get(target)
            .map(|shape| (RootKind::Data, shape.keyword()))
            .or_else(|| {
                let namespace = id.split_once('#').map_or("", |(ns, _)| ns);
                lookup_prelude_root(target, namespace)
            })?;
        self.check_member_target(target, Some(root), Some(kind))
            .ok()?;
        Some(kind)
    }

    fn is_invalid_map_key(
        &self,
        id: &str,
        container: &ResolvedShape,
        member: &ResolvedMember,
    ) -> bool {
        matches!(container, ResolvedShape::Map(_))
            && member.name == "key"
            && self.is_non_string_target(id, &member.target)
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

    // Leave unresolved and forbidden targets to the resolution diagnostic.
    pub(super) fn is_non_string_target(&self, container: &str, target: &str) -> bool {
        match self.shapes.get(target) {
            Some(shape) => {
                !self.is_trait(target)
                    && !self.is_mixin(target)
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
        }
    }

    fn invalid_recursions(&self) -> BTreeSet<&str> {
        let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut remaining = HashMap::new();
        let mut pending_unions = BTreeSet::new();
        let mut parents: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut terminating = Vec::new();
        'shapes: for (id, shape) in &self.shapes {
            let id = id.as_str();
            match shape {
                ResolvedShape::List(fields) | ResolvedShape::Map(fields) => {
                    let name = if matches!(shape, ResolvedShape::List(_)) {
                        "member"
                    } else {
                        "value"
                    };
                    if let Some(field) = fields.iter().find(|m| m.name == name)
                        && matches!(
                            self.shapes.get(&field.target),
                            Some(ResolvedShape::List(_) | ResolvedShape::Map(_))
                        )
                    {
                        edges.entry(id).or_default().push(&field.target);
                    }
                }
                ResolvedShape::Structure(_) => {
                    let mut count = 0;
                    for (field, traits) in self.members_with_traits(id, shape) {
                        if !is_required(traits) {
                            continue;
                        }
                        match self.shapes.get(&field.target) {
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
                ResolvedShape::Union(fields) if !fields.is_empty() => {
                    for field in fields {
                        if matches!(
                            self.shapes.get(&field.target),
                            Some(ResolvedShape::Union(_) | ResolvedShape::Structure(_))
                        ) {
                            parents.entry(&field.target).or_default().push(id);
                        } else {
                            terminating.push(id);
                            continue 'shapes;
                        }
                    }
                    let _ = pending_unions.insert(id);
                }
                _ => {}
            }
        }
        while !pending_unions.is_empty()
            && let Some(id) = terminating.pop()
        {
            if let Some(containers) = parents.remove(id) {
                for parent in containers {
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
        }
        add_cycles(&edges, &mut pending_unions);
        pending_unions
    }
}

// Iterative Kosaraju traversal. Only cyclic components are errors; a
// required path leading into one does not make the prefix a cycle.
fn add_cycles<'a>(edges: &HashMap<&'a str, Vec<&'a str>>, invalid: &mut BTreeSet<&'a str>) {
    let mut reverse: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut visited = HashSet::new();
    let mut finished = Vec::new();
    let mut stack = Vec::new();
    for &root in edges.keys() {
        stack.push((root, false));
        while let Some((id, leaving)) = stack.pop() {
            if leaving {
                finished.push(id);
            } else if visited.insert(id) {
                stack.push((id, true));
                if let Some(children) = edges.get(id) {
                    for &child in children {
                        reverse.entry(child).or_default().push(id);
                        stack.push((child, false));
                    }
                }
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
    traits.is_some_and(|traits| traits.contains_key("smithy.api#required"))
}
