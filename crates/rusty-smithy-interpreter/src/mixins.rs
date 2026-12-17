//! Only `with` edges participate in the dependency order, never data targets.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    ops::Range,
};

use rusty_smithy_ast::{Member, Shape, Target};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, MetadataValue as Value, Model,
    ResolvedMember, ResolvedService, ResolvedShape, SourceRange, Traits, reconcile,
};

const MIXIN: &str = "smithy.api#mixin";
pub(super) type Parents = BTreeMap<String, Vec<String>>;

// Keep every source position until diagnostics have been emitted.
pub(super) fn direct_parents(parents: &Parents) -> Parents {
    parents
        .iter()
        .filter(|(_, ids)| !ids.is_empty())
        .map(|(id, ids)| {
            (
                id.clone(),
                reconcile::unique_parents(ids).cloned().collect(),
            )
        })
        .collect()
}
pub(super) type MemberOrigins<'a> = BTreeMap<&'a str, (&'a str, &'a Member)>;

#[derive(Default)]
pub(super) struct Expansion<'a> {
    pub unavailable: BTreeSet<&'a str>,
    pub failures: BTreeMap<String, BTreeSet<(String, FailureCause)>>,
}

#[derive(Eq, Ord, PartialEq, PartialOrd)]
pub(super) enum FailureCause {
    UnknownTarget(String),
    NotAMixin,
    MixinKind,
    Member {
        // The reported parent conflicts with either an earlier parent or a local member.
        earlier_parent: Option<String>,
        name: String,
        first_target: String,
        second_target: String,
        is_elided: bool,
    },
}

impl FailureCause {
    fn member(
        earlier_parent: Option<&str>,
        first: &ResolvedMember,
        second: &ResolvedMember,
        shape: Option<&Shape>,
    ) -> Self {
        Self::Member {
            earlier_parent: earlier_parent.map(str::to_owned),
            name: first.name.clone(),
            first_target: first.target.clone(),
            second_target: second.target.clone(),
            is_elided: shape.is_some_and(|shape| elision_span(shape, &first.name).is_some()),
        }
    }

    pub(super) fn diagnostic_kind(&self, id: &str, parent: &str) -> Kind {
        match self {
            Self::UnknownTarget(target) => Kind::UnknownTarget(target.clone()),
            Self::NotAMixin => Kind::NotAMixin(parent.into()),
            Self::MixinKind => Kind::MixinKind(parent.into()),
            Self::Member {
                name,
                first_target,
                second_target,
                is_elided,
                ..
            } => {
                if *is_elided {
                    Kind::ConflictingElision {
                        member: name.clone(),
                        first: first_target.clone(),
                        second: second_target.clone(),
                    }
                } else {
                    Kind::MixinConflict(format!("{id}${name}"))
                }
            }
        }
    }
}

pub(super) fn inherited_members<'a>(
    parents: &[String],
    declarations: &Declarations<'a>,
) -> MemberOrigins<'a> {
    let mut members = MemberOrigins::new();
    for base in parents.iter().filter_map(|parent| declarations.get(parent)) {
        members.extend(base.inherited.iter().map(|(&name, &origin)| (name, origin)));
        members.extend(
            base.shape
                .kind
                .members()
                .iter()
                .map(|member| (member.name.value.as_str(), (base.source, member))),
        );
    }
    members
}

struct Cycle<'a> {
    from: &'a str,
    target: &'a str,
    position: usize,
    start_position: usize,
}

fn order<'a, E>(
    parents: &'a Parents,
    on_cycle: impl FnMut(Cycle<'a>) -> Result<(), E>,
) -> Result<Vec<&'a str>, E> {
    dependency_order(
        parents.keys().map(String::as_str),
        |id| parents.get(id).map(Vec::as_slice),
        on_cycle,
    )
}

fn dependency_order<'a, E>(
    starts: impl Iterator<Item = &'a str>,
    parents: impl Fn(&str) -> Option<&'a [String]>,
    mut on_cycle: impl FnMut(Cycle<'a>) -> Result<(), E>,
) -> Result<Vec<&'a str>, E> {
    let mut complete = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut blocked = BTreeSet::new();
    let mut ordered = Vec::new();
    for start in starts {
        if complete.contains(start) {
            continue;
        }
        let mut stack = vec![(start, 0)];
        let _ = visiting.insert(start);
        while let Some((id, next)) = stack.last_mut() {
            if let Some(parent) = parents(id).and_then(|edges| edges.get(*next)) {
                *next += 1;
                if blocked.contains(parent.as_str()) && complete.contains(parent.as_str()) {
                    let _ = blocked.insert(*id);
                } else if parents(parent).is_some() && !complete.contains(parent.as_str()) {
                    if visiting.insert(parent.as_str()) {
                        stack.push((parent, 0));
                    } else {
                        let _ = blocked.insert(*id);
                        on_cycle(Cycle {
                            from: id,
                            target: parent,
                            position: *next - 1,
                            start_position: stack[0].1 - 1,
                        })?;
                    }
                }
            } else {
                let id = *id;
                let _ = visiting.remove(id);
                let _ = complete.insert(id);
                let _ = stack.pop();
                if !blocked.contains(id) {
                    ordered.push(id);
                } else if let Some(&(consumer, _)) = stack.last() {
                    // A consumer cannot be expanded before all of its parents.
                    let _ = blocked.insert(consumer);
                }
            }
        }
    }
    Ok(ordered)
}

pub(super) fn repeated_cycle(id: &str, edges: &[String], parents: &Parents) -> Option<usize> {
    dependency_order(
        std::iter::once(id),
        |node| {
            if node == id {
                Some(edges)
            } else {
                parents.get(node).map(Vec::as_slice)
            }
        },
        // Only a cycle through the replacement uses its outgoing edges.
        |cycle| {
            if cycle.target == id {
                Err(cycle)
            } else {
                Ok(())
            }
        },
    )
    .err()
    .map(|cycle| cycle.start_position)
}

pub(super) fn cycle_diagnostic(
    source: &str,
    shape: &Shape,
    parent: &str,
    position: usize,
) -> Diagnostic {
    Diagnostic {
        kind: Kind::MixinCycle(parent.into()),
        primary: SourceRange::new(source, &shape.mixins[position].span),
        related: None,
    }
}

pub(super) fn index<'a, E>(
    parents: &'a Parents,
    declarations: &mut Declarations<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<Vec<&'a str>, E> {
    let mut reported = false;
    let ordered = order(parents, |cycle| {
        if !reported {
            let declaration = &declarations[cycle.from];
            emit(cycle_diagnostic(
                declaration.source,
                declaration.shape,
                cycle.target,
                cycle.position,
            ))?;
            reported = true;
        }
        Ok(())
    })?;
    // `apply` and syntactic references can name an inherited member before
    // its traits and target have been resolved.
    for &id in &ordered {
        let names = inherited_members(&parents[id], declarations);
        if let Some(declaration) = declarations.get_mut(id) {
            declaration.inherited = names;
        }
    }
    Ok(ordered)
}

fn elision_span<'a>(shape: &'a Shape, name: &str) -> Option<&'a Range<usize>> {
    shape.kind.members().iter().find_map(|member| {
        if member.name.value == name
            && let Target::Elided(span) = &member.target
        {
            Some(span)
        } else {
            None
        }
    })
}

pub(super) fn failure_diagnostic(
    source: &str,
    shape: &Shape,
    parent: &str,
    position: usize,
    kind: Kind,
    declarations: &Declarations<'_>,
) -> Diagnostic {
    let mut span = &shape.mixins[position].span;
    if let Kind::ConflictingElision { member, .. } = &kind
        && let Some(elision) = elision_span(shape, member)
    {
        span = elision;
    }
    Diagnostic {
        kind,
        primary: SourceRange::new(source, span),
        related: declarations
            .get(parent)
            .map(|d| SourceRange::new(d.source, &d.shape.name.span)),
    }
}

pub(super) fn expand<'a, 'd, E>(
    model: &mut Model,
    ordered: &[&'a str],
    parents: &'a Parents,
    declarations: &mut Declarations<'d>,
    member_cases: &mut BTreeMap<String, reconcile::MemberCases<'d>>,
    emit: &mut Emit<'_, E>,
) -> Result<Expansion<'a>, E> {
    let mut expansion = Expansion::default();
    expansion
        .unavailable
        .extend(parents.keys().map(String::as_str));
    for id in ordered {
        let _ = expansion.unavailable.remove(id);
    }
    for &id in ordered {
        let declaration = &declarations[id];
        if parents[id]
            .iter()
            .any(|parent| expansion.unavailable.contains(parent.as_str()))
        {
            let _ = expansion.unavailable.insert(id);
        }
        let inherited = if let Err((position, cause)) =
            model.inherit(id, &parents[id], Some(declaration.shape))
        {
            let parent = &parents[id][position];
            let kind = cause.diagnostic_kind(id, parent);
            emit(failure_diagnostic(
                declaration.source,
                declaration.shape,
                parent,
                position,
                kind,
                declarations,
            ))?;
            let _ = expansion.unavailable.insert(id);
            let _ = expansion
                .failures
                .entry(id.into())
                .or_default()
                .insert((parent.clone(), cause));
            MemberOrigins::new()
        } else {
            let inherited = inherited_members(&parents[id], declarations);
            member_cases.entry(id.into()).or_default().check(
                id,
                declaration.source,
                declaration.shape,
                &model.shapes[id],
                &inherited,
                emit,
            )?;
            inherited
        };
        // Downstream consumers can inherit only the members actually composed.
        if let Some(declaration) = declarations.get_mut(id) {
            declaration.inherited = inherited;
        }
    }
    model.infer_enum_values();
    Ok(expansion)
}

fn shared_traits(from: &Traits) -> impl Iterator<Item = (&String, &Value)> {
    let local = match from.get(MIXIN) {
        Some(Value::Object(config)) => config.get("localTraits"),
        _ => None,
    };
    from.iter().filter(move |&(id, _)| {
        id != MIXIN
            && !matches!(local, Some(Value::Array(ids)) if ids.iter().any(|v| matches!(v, Value::String(name) if name == id)))
    })
}

impl Model {
    /// Whether a direct mixin supplies this effective member.
    #[must_use]
    pub fn is_inherited_member(&self, id: &str, name: &str) -> bool {
        self.mixins.contains_key(id) && self.inherited.contains_key(&format!("{id}${name}"))
    }

    /// Applications introduced by a declaration or `apply`, including explicit overrides.
    pub fn introduced_traits<'a>(
        &'a self,
        target: &str,
    ) -> impl Iterator<Item = (&'a String, &'a Value)> + use<'a> {
        let inherited = self.inherited.get(target);
        self.traits
            .get(target)
            .into_iter()
            .flatten()
            .filter(move |(id, _)| !inherited.is_some_and(|names| names.contains(*id)))
    }

    fn add_inherited(&mut self, target: String, inherited: Traits) {
        let names = self.inherited.entry(target.clone()).or_default();
        if !inherited.is_empty() {
            let local = self.traits.entry(target).or_default();
            for (name, value) in inherited {
                if let std::collections::btree_map::Entry::Vacant(slot) = local.entry(name) {
                    let _ = names.insert(slot.key().clone());
                    let _ = slot.insert(value);
                }
            }
        }
    }

    /// Whether the definition is restricted to use as a mixin.
    #[must_use]
    pub fn is_mixin(&self, id: &str) -> bool {
        self.traits
            .get(id)
            .is_some_and(|values| values.contains_key(MIXIN))
    }

    // Operation and data targets depend on effective input, output and error traits.
    pub(super) fn inherit_shape_traits(&mut self, ordered: &[&str], parents: &Parents) {
        for &id in ordered {
            let mut inherited = Traits::new();
            for parent in reconcile::unique_parents(&parents[id]) {
                if let Some(values) = self.traits.get(parent).filter(|t| t.contains_key(MIXIN)) {
                    inherited.extend(
                        shared_traits(values).map(|(id, value)| (id.clone(), value.clone())),
                    );
                }
            }
            if !inherited.is_empty() {
                self.add_inherited(id.into(), inherited);
            }
        }
    }

    /// Check retained relationships before writing a transformed effective model.
    ///
    /// # Errors
    /// Returns an error if expansion would change a member, binding or application.
    pub fn validate_mixins(&self) -> Result<(), Kind> {
        let parents = &self.mixins;
        for id in self.introduced_bindings.keys() {
            if !parents.contains_key(id) {
                return Err(Kind::MixinConflict(id.clone()));
            }
        }
        let ordered = order(parents, |cycle| Err(Kind::MixinCycle(cycle.target.into())))?;
        let mut inherited = BTreeMap::<String, BTreeMap<&String, &Value>>::new();
        for id in ordered {
            let targets = &parents[id];
            if targets.is_empty() || reconcile::unique_parents(targets).count() != targets.len() {
                return Err(Kind::MixinConflict(id.into()));
            }
            let shape = self
                .shapes
                .get(id)
                .ok_or_else(|| Kind::UnknownTarget(id.into()))?;
            let mut effective = match (shape, self.introduced_bindings.get(id)) {
                (ResolvedShape::Service(_) | ResolvedShape::Operation(_), Some(local))
                    if shape.keyword() == local.keyword() =>
                {
                    local.clone()
                }
                (ResolvedShape::Service(_) | ResolvedShape::Operation(_), _) | (_, Some(_)) => {
                    return Err(Kind::MixinConflict(id.into()));
                }
                (_, None) => shape.clone(),
            };
            self.compose(&mut effective, targets, None, |parent, _, member| {
                let values = inherited
                    .entry(format!("{id}${}", member.name))
                    .or_default();
                if let Some(traits) = self.traits.get(&format!("{parent}${}", member.name)) {
                    values.extend(traits);
                }
            })
            .map_err(|(index, cause)| cause.diagnostic_kind(id, &targets[index]))?;
            if effective != *shape {
                return Err(Kind::MixinConflict(id.into()));
            }
            for parent in targets {
                for (key, value) in shared_traits(&self.traits[parent]) {
                    let _ = inherited.entry(id.into()).or_default().insert(key, value);
                }
            }
        }
        for (target, names) in &self.inherited {
            let Some(values) = inherited.get(target) else {
                return Err(Kind::MixinConflict(target.clone()));
            };
            if names.iter().any(|name| {
                values.get(name).is_none_or(|&value| {
                    self.traits.get(target).and_then(|traits| traits.get(name)) != Some(value)
                })
            }) {
                return Err(Kind::MixinConflict(target.clone()));
            }
        }
        for (target, values) in inherited {
            if !self.inherited.contains_key(&target)
                || values.keys().any(|key| {
                    !self
                        .traits
                        .get(&target)
                        .is_some_and(|traits| traits.contains_key(*key))
                })
            {
                return Err(Kind::MixinConflict(target));
            }
        }
        Ok(())
    }

    /// Expand the ordered mixin relationships of a decoded JSON AST.
    ///
    /// # Errors
    /// Returns the first cycle, missing definition or incompatible mixin.
    pub fn expand_mixins(&mut self, parents: &BTreeMap<String, Vec<String>>) -> Result<(), Kind> {
        let ordered = order(parents, |cycle| Err(Kind::MixinCycle(cycle.target.into())))?;
        self.inherit_shape_traits(&ordered, parents);
        for id in ordered {
            self.inherit(id, &parents[id], None)
                .map_err(|(position, cause)| {
                    let parent = parents[id].get(position).map_or(id, String::as_str);
                    cause.diagnostic_kind(id, parent)
                })?;
        }
        self.infer_enum_values();
        self.mixins = direct_parents(parents);
        Ok(())
    }

    fn inherit(
        &mut self,
        id: &str,
        parents: &[String],
        shape: Option<&Shape>,
    ) -> Result<(), (usize, FailureCause)> {
        let (key, mut local) = self
            .shapes
            .remove_entry(id)
            .ok_or_else(|| (0, FailureCause::UnknownTarget(id.into())))?;
        let mut inherited = BTreeMap::<String, Traits>::new();
        if !parents.is_empty()
            && matches!(
                local,
                ResolvedShape::Service(_) | ResolvedShape::Operation(_)
            )
        {
            drop(self.introduced_bindings.insert(id.into(), local.clone()));
        }
        let composed = self.compose(&mut local, parents, shape, |parent, base, field| {
            let values = self.traits.get(&format!("{parent}${}", field.name));
            let member = inherited.entry(format!("{id}${}", field.name)).or_default();
            // A later implicit string value supersedes an earlier explicit value.
            if matches!(
                base,
                ResolvedShape::Enum(rusty_smithy_ast::EnumKind::String, _)
            ) && !values.is_some_and(|traits| traits.contains_key(crate::ENUM_VALUE))
            {
                drop(member.remove(crate::ENUM_VALUE));
            }
            if let Some(values) = values {
                member.extend(values.clone());
            }
        });
        drop(self.shapes.insert(key, local));
        composed?;
        for (target, inherited) in inherited {
            self.add_inherited(target, inherited);
        }
        Ok(())
    }

    // Repeated declarations need the same expansion without reapplying traits.
    pub(super) fn compose(
        &self,
        local: &mut ResolvedShape,
        parents: &[String],
        shape: Option<&Shape>,
        mut visit_inherited: impl FnMut(&str, &ResolvedShape, &ResolvedMember),
    ) -> Result<(), (usize, FailureCause)> {
        let mut fields = Vec::<ResolvedMember>::new();
        let mut errors = BTreeSet::new();
        let mut service = ResolvedService::default();
        let mut slots = HashMap::<&str, (usize, usize)>::new();
        let mut seen = BTreeSet::new();
        for (position, parent) in parents.iter().enumerate() {
            if !seen.insert(parent) {
                continue;
            }
            let Some(base) = self.shapes.get(parent) else {
                return Err((position, FailureCause::UnknownTarget(parent.clone())));
            };
            if !self.is_mixin(parent) {
                return Err((position, FailureCause::NotAMixin));
            }
            if base.keyword() != local.keyword() {
                return Err((position, FailureCause::MixinKind));
            }
            if let ResolvedShape::Operation(operation) = base {
                errors.extend(operation.errors.iter().cloned());
            } else if let ResolvedShape::Service(base) = base {
                service.overlay(base);
            }
            for field in base.members() {
                if let Some(&(slot, earlier)) = slots.get(field.name.as_str()) {
                    if fields[slot].target != field.target {
                        let cause = FailureCause::member(
                            Some(&parents[earlier]),
                            &fields[slot],
                            field,
                            shape,
                        );
                        return Err((position, cause));
                    }
                } else {
                    let _ = slots.insert(&field.name, (fields.len(), position));
                    fields.push(field.clone());
                }
                visit_inherited(parent, base, field);
            }
        }
        for field in local.members() {
            if let Some(&(slot, position)) = slots.get(field.name.as_str()) {
                if fields[slot].target != field.target {
                    return Err((
                        position,
                        FailureCause::member(None, &fields[slot], field, shape),
                    ));
                }
            } else {
                fields.push(field.clone());
            }
        }
        match local {
            ResolvedShape::Service(local) => {
                service.overlay(local);
                *local = service;
            }
            ResolvedShape::Operation(operation) => operation.errors.append(&mut errors),
            ResolvedShape::Structure(members)
            | ResolvedShape::Enum(_, members)
            | ResolvedShape::List(members)
            | ResolvedShape::Map(members)
            | ResolvedShape::Union(members) => *members = fields,
            _ => {}
        }
        Ok(())
    }
}
