use std::cell::OnceCell;
use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusty_smithy_ast::{Member, Shape, SimpleType, Target};

use crate::graph::add_cycles;
use crate::shape_id::{root_case_collision, set_member_id};
use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, Model, ResolvedShape, SourceRange, Traits,
    UNIT, prelude,
};

use crate::defaults::ID as DEFAULT;
const REQUIRED: &str = "smithy.api#required";

pub(super) const STRING_TARGET_KINDS: [&str; 2] = ["string", "enum"];

pub(super) fn is_string_kind(kind: &str) -> bool {
    STRING_TARGET_KINDS.contains(&kind)
}

pub(super) enum Origin<'a> {
    Named(NamedOrigin<'a>),
    Inline {
        target: &'a Target,
        span: &'a std::ops::Range<usize>,
        rejected: Option<ResolvedShape>,
        reused: bool,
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
    pub file_index: usize,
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

pub(super) type MemberCaseConflicts<'a> = BTreeMap<&'a str, BTreeSet<usize>>;

#[derive(Clone, Copy)]
pub(super) enum TargetKinds<'a, 'd> {
    Model,
    Local(&'a Declarations<'d>, usize, &'a HashSet<String>),
    Witness(&'a Declarations<'d>, usize),
    Skip,
}

impl<'a, 'd> TargetKinds<'a, 'd> {
    pub(super) fn for_file(
        (declarations, selected): (&'a Declarations<'d>, Option<&[bool]>),
        file: usize,
        rejected: &'a HashSet<String>,
    ) -> Self {
        match selected {
            None => Self::Local(declarations, file, rejected),
            Some(files) if files[file] => Self::Witness(declarations, file),
            Some(_) => Self::Skip,
        }
    }

    pub(super) fn local_declaration(
        self,
        target: &str,
    ) -> Option<(usize, &'a crate::Declaration<'d>)> {
        let Self::Local(declarations, file, _) = self else {
            return None;
        };
        Some((file, declarations.get(target)?))
    }

    pub(super) fn has_local_member_target(
        self,
        id: &str,
        syntax: Option<&Target>,
        occurrences: &crate::mixins::Occurrences,
    ) -> bool {
        let Self::Local(_, file, rejected) = self else {
            return false;
        };
        match syntax {
            Some(Target::Absolute(_) | Target::Relative(_)) => true,
            // Inherited members, elisions and inline collections can have a
            // resolved target. A rejected override cannot borrow a fallback.
            None | Some(Target::Elided(_) | Target::List { .. } | Target::Map { .. }) => {
                !occurrences
                    .is_rejected(id, file)
                    .unwrap_or_else(|| rejected.contains(id))
            }
            _ => false,
        }
    }

    pub(super) fn uses_occurrence_default(
        self,
        id: &str,
        target: &str,
        defaults: &crate::defaults::Sources,
    ) -> bool {
        let Self::Local(declarations, _, _) = self else {
            return false;
        };
        let root = id.split_once('$').map_or(id, |(root, _)| root);
        [root, target]
            .iter()
            .any(|id| declarations.get(*id).is_some_and(|d| d.has_kind_conflict))
            || defaults.occurrences.affects_default(root, id, target)
            || defaults.enum_wires.checked.contains_key(target)
    }

    fn map_key_kind(
        self,
        target: &str,
        syntax: Option<&Target>,
        model: &Model,
        namespace: &str,
    ) -> Option<&'static str> {
        let model_kind = || model.member_target_kind(namespace, target);
        let (declarations, file, witness) = match self {
            // Decoded models retain rejected edges. A privacy or dedicated
            // I/O error must not mask a non-string key on the same target.
            Self::Model => return model.default_target_kind(target),
            Self::Local(declarations, file, _) => (declarations, file, false),
            Self::Witness(declarations, file) => (declarations, file, true),
            Self::Skip => return None,
        };
        if let Some(declaration) = declarations.get(target)
            && declaration.has_kind_conflict
        {
            // A direct key and its target declaration in one document need no
            // graph selection. Inherited or external targets still do.
            let local = matches!(syntax, Some(Target::Absolute(_) | Target::Relative(_)))
                .then(|| declaration.in_file(file))
                .flatten();
            return match (local, witness) {
                (Some(shape), false)
                    if !model.is_trait(target)
                        && !model.is_mixin(target)
                        && !model.has_dedicated_io_marker(target) =>
                {
                    Some(shape.kind.keyword())
                }
                (None, true) => model_kind(),
                _ => None,
            };
        }
        model_kind()
    }
}

pub(super) fn collection_member_names(kind: &str) -> &'static [&'static str] {
    match kind {
        "list" => &["member"],
        "map" => &["key", "value"],
        _ => &[],
    }
}

pub(super) fn is_map_key(kind: &str, name: &str) -> bool {
    kind == "map" && name == "key"
}

impl ResolvedShape {
    fn is_unexpected_collection_member(&self, name: &str) -> bool {
        let names = collection_member_names(self.keyword());
        !names.is_empty() && !names.contains(&name)
    }

    fn is_invalid_unit_target(&self, target: &str) -> bool {
        target == UNIT && !matches!(self, Self::Union(_) | Self::Enum(..))
    }
}

impl Origin<'_> {
    pub(super) fn default_range(
        &self,
        source: &str,
        shape: &ResolvedShape,
        index: Option<usize>,
    ) -> SourceRange {
        let span = match self {
            Self::Named(origin) => origin.member_name_span(shape, index),
            Self::Inline { span, .. } => index
                .and_then(|index| self.member_target(shape, index))
                .and_then(Target::span)
                .unwrap_or(span),
        };
        SourceRange::new(source, span)
    }

    pub(super) fn member_target(&self, resolved: &ResolvedShape, index: usize) -> Option<&Target> {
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
    /// Check aggregate constraints after checking exact name uniqueness, resolving
    /// targets and rejecting reserved declarations with [`prelude::is_reserved_declaration`].
    ///
    /// # Errors
    /// Returns the first case-only user ID collision, invalid member set, target
    /// type, default target or recursive definition.
    pub fn validate_aggregates(&self) -> Result<(), DiagnosticKind> {
        self.visit_aggregate_errors(Err)
    }

    /// Visit aggregate failures in validation order, including later target errors.
    ///
    /// # Errors
    /// Stops at the first error returned by `report`.
    pub fn visit_aggregate_errors<E>(
        &self,
        mut report: impl FnMut(DiagnosticKind) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut folded_ids = HashMap::<_, &str>::with_capacity(self.shapes.len());
        for (id, shape) in &self.shapes {
            if let Some(previous) = root_case_collision(id, &mut folded_ids) {
                report(DiagnosticKind::ShapeCaseCollision(id.clone(), previous))?;
            }
            for (_, kind) in
                self.aggregate_errors(id, shape, None, true, (TargetKinds::Model, None))
            {
                report(kind)?;
            }
        }
        for id in self.invalid_recursions(|_| false, |_| false) {
            report(DiagnosticKind::InvalidRecursion(id.to_owned()))?;
        }
        Ok(())
    }

    pub(super) fn check_aggregates<'a, E>(
        &self,
        aggregates: &'a [(&str, Aggregate<'_>)],
        checks: crate::defaults::Checks<'_, '_>,
        (declarations, selected, rejected): (&Declarations<'_>, Option<&[bool]>, &HashSet<String>),
        incomplete: Option<&BTreeSet<String>>,
        emit: &mut Emit<'_, E>,
    ) -> Result<MemberCaseConflicts<'a>, E> {
        let (defaults, _) = checks;
        let recursive = self.invalid_recursions(
            |id| {
                defaults.incomplete_mixins.contains(id)
                    || incomplete.is_some_and(|ids| ids.contains(id))
            },
            |id| defaults.has_unproven_relationships(id, incomplete),
        );
        let mut case_conflicts = MemberCaseConflicts::new();
        for (source, aggregate) in aggregates {
            self.check_aggregate(
                (
                    source,
                    TargetKinds::for_file((declarations, selected), aggregate.file_index, rejected),
                ),
                aggregate,
                &recursive,
                checks,
                &mut case_conflicts,
                emit,
            )?;
        }
        Ok(case_conflicts)
    }

    fn check_aggregate<'a, E>(
        &self,
        file: (&str, TargetKinds<'_, '_>),
        aggregate: &'a Aggregate<'_>,
        recursive: &BTreeSet<&str>,
        checks: crate::defaults::Checks<'_, '_>,
        case_conflicts: &mut MemberCaseConflicts<'a>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let (defaults, _) = checks;
        let (source, map_keys) = file;
        let mut inline = aggregate.inline.iter().peekable();
        if let Some((id, origin)) = &aggregate.definition {
            let rejected = match origin {
                Origin::Inline { rejected, .. } => rejected.as_ref(),
                Origin::Named(..) => None,
            };
            let shape = rejected.unwrap_or_else(|| &self.shapes[id]);
            let mut errors = self.aggregate_errors(
                id,
                shape,
                Some(origin),
                !defaults.incomplete_mixins.contains(id),
                (map_keys, Some(defaults)),
            );
            if matches!(origin, Origin::Inline { reused: true, .. }) {
                // Interning retains one graph shape, but each map key has a source.
                errors.retain(|(_, kind)| matches!(kind, DiagnosticKind::InvalidMapKey(_)));
            } else if rejected.is_none() && recursive.contains(id.as_str()) {
                errors.push((Position::End, DiagnosticKind::InvalidRecursion(id.clone())));
            }
            for (position, kind) in errors {
                // Positions also disambiguate overlapping or identical source spans.
                while let Some((_, child)) =
                    inline.next_if(|(member, _)| Position::Member(*member) < position)
                {
                    self.check_aggregate(file, child, recursive, checks, case_conflicts, emit)?;
                }
                if rejected.is_none()
                    && let (Position::Member(index), DiagnosticKind::MemberCaseConflict(..)) =
                        (position, &kind)
                {
                    let _ = case_conflicts.entry(id).or_default().insert(index);
                }
                emit(Diagnostic {
                    primary: SourceRange::new(source, origin.span(shape, position, &kind)),
                    related: match &kind {
                        DiagnosticKind::MemberCaseConflict(id, previous) if id == previous => {
                            if let Origin::Named(origin) = origin
                                && !matches!(shape, ResolvedShape::Enum(..))
                            {
                                origin
                                    .shape
                                    .kind
                                    .members()
                                    .iter()
                                    .find(|m| {
                                        id.split_once('$')
                                            .is_some_and(|(_, name)| name == m.name.value)
                                    })
                                    .map(|m| SourceRange::new(source, &m.name.span))
                            } else {
                                None
                            }
                        }
                        DiagnosticKind::InvalidDefaultTarget(target) => defaults
                            .locations
                            .get(target)
                            .map(crate::traits::Site::to_range),
                        _ => None,
                    },
                    kind,
                })?;
            }
            if rejected.is_none() && !matches!(origin, Origin::Inline { reused: true, .. }) {
                crate::defaults::check_occurrence(
                    self,
                    id,
                    shape,
                    (source, origin),
                    (map_keys, !defaults.incomplete_mixins.contains(id)),
                    checks,
                    emit,
                )?;
            }
        }
        for (_, child) in inline {
            self.check_aggregate(file, child, recursive, checks, case_conflicts, emit)?;
        }
        Ok(())
    }

    pub(super) fn check_candidate_aggregate(
        &self,
        id: &str,
        definition: &ResolvedShape,
        (source, shape): (&str, &Shape),
        (complete, map_keys): (bool, TargetKinds<'_, '_>),
        checks: crate::defaults::Checks<'_, '_>,
        findings: &mut Vec<Diagnostic>,
    ) {
        let (defaults, _) = checks;
        let origin = Origin::Named(NamedOrigin::new(shape));
        for (position, kind) in self.aggregate_errors(
            id,
            definition,
            Some(&origin),
            complete,
            (map_keys, Some(defaults)),
        ) {
            let related = match &kind {
                // Resolution and cross-declaration comparison already link these spans.
                DiagnosticKind::MemberCaseConflict(..) => continue,
                DiagnosticKind::InvalidDefaultTarget(target) => defaults
                    .locations
                    .get(target)
                    .map(crate::traits::Site::to_range),
                _ => None,
            };
            findings.push(Diagnostic {
                primary: SourceRange::new(source, origin.span(definition, position, &kind)),
                related,
                kind,
            });
        }
        let Ok(()) = crate::defaults::check_occurrence(
            self,
            id,
            definition,
            (source, &origin),
            (map_keys, complete),
            checks,
            &mut |diagnostic| {
                findings.push(diagnostic);
                Ok::<_, std::convert::Infallible>(())
            },
        );
    }

    fn aggregate_errors(
        &self,
        id: &str,
        shape: &ResolvedShape,
        origin: Option<&Origin<'_>>,
        has_complete_members: bool,
        (map_keys, defaults): (TargetKinds<'_, '_>, Option<&crate::defaults::Sources>),
    ) -> Vec<(Position, DiagnosticKind)> {
        let namespace = id.split_once('#').map_or("", |(namespace, _)| namespace);
        let mut errors = Vec::new();
        if self
            .traits
            .get(id)
            .is_some_and(|traits| traits.contains_key(DEFAULT))
            && self.forbids_aggregate_default(shape, namespace, None)
            && !defaults.is_some_and(|defaults| map_keys.uses_occurrence_default(id, id, defaults))
        {
            errors.push((
                Position::Start,
                DiagnosticKind::InvalidDefaultTarget(id.to_owned()),
            ));
        }
        match shape {
            ResolvedShape::Union(members) if has_complete_members && members.is_empty() => {
                errors.push((Position::Start, DiagnosticKind::EmptyUnion(id.to_owned())));
                return errors;
            }
            ResolvedShape::Enum(_, members) if has_complete_members && members.is_empty() => {
                errors.push((Position::Start, DiagnosticKind::EmptyEnum(id.to_owned())));
                return errors;
            }
            _ => {}
        }
        let is_enum = matches!(shape, ResolvedShape::Enum(..));
        let mut key = String::new();
        let mut reported_enum_defaults = HashSet::new();
        for (i, (member, earlier)) in member_spellings(shape.members()).enumerate() {
            let target = &member.target;
            let name = member.name.as_str();
            if is_enum && target != UNIT {
                errors.push((
                    Position::Member(i),
                    DiagnosticKind::InvalidEnumTarget(format!("{id}${name}")),
                ));
            }
            if let Some(earlier) = earlier {
                errors.push((
                    Position::Member(i),
                    DiagnosticKind::MemberCaseConflict(
                        format!("{id}${name}"),
                        format!("{id}${earlier}"),
                    ),
                ));
                if !is_enum {
                    continue;
                }
            }
            set_member_id(&mut key, id, name);
            let kind = if shape.is_unexpected_collection_member(name) {
                DiagnosticKind::UnexpectedMember(key.clone())
            } else if shape.is_invalid_unit_target(target) {
                DiagnosticKind::UnitTarget(key.clone())
            } else if !matches!(map_keys, TargetKinds::Skip)
                && is_map_key(shape.keyword(), name)
                && let Some(non_string) = self.non_string_target(
                    namespace,
                    target,
                    origin.and_then(|o| o.member_target(shape, i)),
                    map_keys,
                )
            {
                DiagnosticKind::InvalidMapKey(non_string.to_owned())
            } else if !matches!(origin, Some(Origin::Inline { .. }))
                && self.has_invalid_member_default(
                    &key,
                    shape,
                    (namespace, target),
                    (map_keys, defaults),
                )
                && (!is_enum || reported_enum_defaults.insert(name))
            {
                DiagnosticKind::InvalidDefaultTarget(key.clone())
            } else {
                continue;
            };
            errors.push((Position::Member(i), kind));
        }
        if has_complete_members {
            for name in collection_member_names(shape.keyword()) {
                if !shape.members().iter().any(|member| member.name == *name) {
                    errors.push((
                        Position::End,
                        DiagnosticKind::MissingMember(format!("{id}${name}")),
                    ));
                }
            }
        }
        errors
    }

    fn has_invalid_member_default(
        &self,
        member: &str,
        shape: &ResolvedShape,
        (namespace, target): (&str, &str),
        (scope, defaults): (TargetKinds<'_, '_>, Option<&crate::defaults::Sources>),
    ) -> bool {
        self.traits
            .get(member)
            .is_some_and(|traits| traits.contains_key(DEFAULT))
            && !defaults
                .is_some_and(|defaults| scope.uses_occurrence_default(member, target, defaults))
            && self.forbids_aggregate_default(shape, namespace, Some(target))
    }

    fn user_data_target(&self, target: &str) -> Option<&ResolvedShape> {
        self.shapes.get(target).filter(|_| {
            !self.is_trait(target) && !self.is_mixin(target) && !self.is_operation_or_io(target)
        })
    }

    // Leave unresolved and forbidden targets to the resolution diagnostic.
    fn member_target_kind(&self, namespace: &str, target: &str) -> Option<&'static str> {
        self.user_data_target(target)
            .map(ResolvedShape::keyword)
            .or_else(|| prelude::member_target_from(target, namespace).map(|shape| shape.kind))
    }

    // Rejected member edges create no index requirements on either end.
    pub(super) fn eligible_member_target_kind(
        &self,
        owner: &str,
        shape: &ResolvedShape,
        member: &crate::ResolvedMember,
    ) -> Option<&'static str> {
        let name = &member.name;
        let target = &member.target;
        let namespace = crate::mixins::namespace(owner);
        if shape.is_unexpected_collection_member(name)
            || shape.is_invalid_unit_target(target)
            || self.is_target_private_from(target, namespace)
        {
            return None;
        }
        let kind = self.member_target_kind(namespace, target)?;
        (!matches!(kind, "service" | "resource")
            && (!is_map_key(shape.keyword(), name) || is_string_kind(kind)))
        .then_some(kind)
    }

    pub(super) fn forbids_aggregate_default(
        &self,
        shape: &ResolvedShape,
        namespace: &str,
        member_target: Option<&str>,
    ) -> bool {
        crate::defaults::forbids_default(
            shape,
            member_target.is_some(),
            member_target.and_then(|target| self.member_target_kind(namespace, target)),
        )
    }

    pub(super) fn is_invalid_structure_default_target(
        &self,
        namespace: &str,
        target: &str,
    ) -> bool {
        self.member_target_kind(namespace, target)
            .is_some_and(is_invalid_structure_default_kind)
    }

    pub(super) fn is_string_target(&self, namespace: &str, target: &str) -> bool {
        self.member_target_kind(namespace, target)
            .is_some_and(is_string_kind)
    }

    fn non_string_target<'target>(
        &self,
        namespace: &str,
        target: &'target str,
        syntax: Option<&Target>,
        map_keys: TargetKinds<'_, '_>,
    ) -> Option<&'target str> {
        if target.is_empty() {
            // A failed collection still has a known type even without a graph edge.
            return match syntax {
                Some(Target::List { .. }) => Some("list"),
                Some(Target::Map { .. }) => Some("map"),
                _ => None,
            };
        }
        map_keys
            .map_key_kind(target, syntax, self, namespace)
            .filter(|kind| !is_string_kind(kind))
            .map(|_| target)
    }

    fn invalid_recursions(
        &self,
        is_incomplete: impl Fn(&str) -> bool,
        is_unproven: impl Fn(&str) -> bool,
    ) -> BTreeSet<&str> {
        let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut remaining = HashMap::new();
        let mut pending_unions = HashSet::new();
        let mut parents: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut terminating = Vec::new();
        let mut key = String::new();
        // Scalar targets cannot participate in either recursion graph.
        // Filter them before constructing member IDs or resolving markers.
        let records: HashSet<_> = self
            .shapes
            .iter()
            .filter_map(|(id, shape)| {
                matches!(shape, ResolvedShape::Structure(_) | ResolvedShape::Union(_))
                    .then_some(id.as_str())
            })
            .collect();
        let has_unions = self
            .shapes
            .values()
            .any(|shape| matches!(shape, ResolvedShape::Union(_)));
        'shapes: for (id, shape) in &self.shapes {
            let id = id.as_str();
            if is_unproven(id) {
                continue;
            }
            let mut accepted_fields = member_spellings(shape.members())
                .filter_map(|(member, earlier)| earlier.is_none().then_some(member));
            let target = |field: &crate::ResolvedMember| {
                (self.shapes.contains_key(&field.target) && !is_unproven(&field.target))
                    .then(|| self.eligible_member_target_kind(id, shape, field))
                    .flatten()
            };
            match shape {
                ResolvedShape::List(_) | ResolvedShape::Map(_) => {
                    let name = if matches!(shape, ResolvedShape::List(_)) {
                        "member"
                    } else {
                        "value"
                    };
                    if let Some(field) = accepted_fields.find(|m| m.name == name)
                        && matches!(target(field), Some("list" | "map"))
                    {
                        edges.entry(id).or_default().push(&field.target);
                    }
                }
                ResolvedShape::Structure(_) => {
                    let mut count = 0;
                    for field in accepted_fields {
                        if !records.contains(field.target.as_str()) {
                            continue;
                        }
                        set_member_id(&mut key, id, &field.name);
                        if !is_required(self.traits.get(&key)) {
                            continue;
                        }
                        match target(field) {
                            Some("structure") => {
                                edges.entry(id).or_default().push(&field.target);
                            }
                            Some("union") => {}
                            _ => continue,
                        }
                        if has_unions {
                            count += 1;
                            parents.entry(&field.target).or_default().push(id);
                        }
                    }
                    if !has_unions {
                        continue;
                    }
                    if count == 0 {
                        terminating.push(id);
                    } else {
                        let _ = remaining.insert(id, count);
                    }
                }
                ResolvedShape::Union(fields) if fields.is_empty() || is_incomplete(id) => {
                    // Empty unions are checked separately; incomplete ones may inherit an exit.
                    terminating.push(id);
                }
                ResolvedShape::Union(_) => {
                    for field in accepted_fields {
                        if !records.contains(field.target.as_str())
                            || !matches!(target(field), Some("union" | "structure"))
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
        let mut invalid = nonterminating_unions(pending_unions, remaining, parents, terminating);
        add_cycles(&edges, &mut invalid, |_| true);
        invalid
    }
}

fn nonterminating_unions<'a>(
    mut pending_unions: HashSet<&'a str>,
    mut remaining: HashMap<&'a str, usize>,
    mut parents: HashMap<&'a str, Vec<&'a str>>,
    mut terminating: Vec<&'a str>,
) -> BTreeSet<&'a str> {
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
        // Prune edges to terminating parents before copying the transpose.
        let is_blocked = |id: &str| {
            pending_unions.contains(id) || remaining.get(id).is_some_and(|&count| count > 0)
        };
        parents.retain(|_, dependents| {
            dependents.retain(|parent| is_blocked(parent));
            !dependents.is_empty()
        });
        add_cycles(&parents, &mut invalid, |id| pending_unions.contains(id));
    }
    invalid
}

pub(super) fn is_invalid_structure_default_kind(kind: &str) -> bool {
    !matches!(kind, "list" | "map" | "enum" | "intEnum") && SimpleType::from_keyword(kind).is_none()
}

// Preserve the first spelling even when that occurrence has an invalid target.
// Small aggregates need neither a hash table nor lowercase copies.
pub(super) fn member_spellings(
    members: &[crate::ResolvedMember],
) -> impl Iterator<Item = (&crate::ResolvedMember, Option<&str>)> {
    let mut names = HashMap::new();
    members.iter().enumerate().map(move |(i, member)| {
        let name = member.name.as_str();
        let earlier = if members.len() <= 16 {
            members[..i]
                .iter()
                .find(|m| m.name.eq_ignore_ascii_case(name))
                .map(|m| m.name.as_str())
        } else {
            earlier_spelling(&mut names, name, || name).copied()
        };
        (member, earlier)
    })
}

pub(super) fn earlier_spelling<'a, T>(
    names: &'a mut HashMap<String, T>,
    name: &str,
    value: impl FnOnce() -> T,
) -> Option<&'a T> {
    match names.entry(name.to_ascii_lowercase()) {
        Entry::Occupied(entry) => Some(entry.into_mut()),
        Entry::Vacant(entry) => {
            let _ = entry.insert(value());
            None
        }
    }
}

fn is_required(traits: Option<&Traits>) -> bool {
    traits.is_some_and(|traits| traits.contains_key(REQUIRED))
}
