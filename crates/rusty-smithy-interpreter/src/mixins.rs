//! Only `with` edges participate in the dependency order, never data targets.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use rusty_smithy_ast::{Member, Shape, Target};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, MetadataValue as Value, Model,
    ResolvedMember, ResolvedService, ResolvedShape, SourceRange, Traits, reconcile,
};

const MIXIN: &str = "smithy.api#mixin";
pub(super) type Parents = BTreeMap<String, Vec<String>>;
pub(super) type MemberOrigins<'a> = BTreeMap<&'a str, (&'a str, &'a Member)>;
pub(super) type Failures<'a> = BTreeMap<&'a str, (&'a str, Kind)>;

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

fn order(parents: &Parents) -> Result<Vec<&str>, (&str, usize)> {
    let mut complete = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut ordered = Vec::new();
    for start in parents.keys() {
        if complete.contains(start.as_str()) {
            continue;
        }
        let mut stack = vec![(start.as_str(), 0)];
        let _ = visiting.insert(start.as_str());
        while let Some((id, next)) = stack.last_mut() {
            if let Some(parent) = parents[*id].get(*next) {
                *next += 1;
                if parents.contains_key(parent) && !complete.contains(parent.as_str()) {
                    if !visiting.insert(parent.as_str()) {
                        return Err((*id, *next - 1));
                    }
                    stack.push((parent, 0));
                }
            } else {
                let _ = visiting.remove(*id);
                let _ = complete.insert(*id);
                ordered.push(*id);
                let _ = stack.pop();
            }
        }
    }
    Ok(ordered)
}

pub(super) fn index<'a, E>(
    parents: &'a Parents,
    declarations: &mut Declarations<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<Vec<&'a str>, E> {
    let ordered = match order(parents) {
        Ok(ids) => ids,
        Err((id, position)) => {
            let declaration = &declarations[id];
            emit(Diagnostic {
                kind: Kind::MixinCycle(parents[id][position].clone()),
                primary: SourceRange::new(
                    declaration.source,
                    &declaration.shape.mixins[position].span,
                ),
                related: None,
            })?;
            return Ok(Vec::new());
        }
    };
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
        && let Some(Target::Elided(elision)) = shape
            .kind
            .members()
            .iter()
            .find(|m| m.name.value == *member)
            .map(|m| &m.target)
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

pub(super) fn expand<'a, E>(
    model: &mut Model,
    ordered: &[&'a str],
    parents: &'a Parents,
    declarations: &mut Declarations<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<Failures<'a>, E> {
    let mut failures = Failures::new();
    for &id in ordered {
        let declaration = &declarations[id];
        let conflict = |first: &ResolvedMember, second: &ResolvedMember| {
            let name = &first.name;
            if declaration
                .shape
                .kind
                .members()
                .iter()
                .any(|m| m.name.value == *name && matches!(m.target, Target::Elided(_)))
            {
                Kind::ConflictingElision {
                    member: name.clone(),
                    first: first.target.clone(),
                    second: second.target.clone(),
                }
            } else {
                Kind::MixinConflict(format!("{id}${name}"))
            }
        };
        let inherited = if let Err((position, kind)) = model.inherit(id, &parents[id], conflict) {
            let parent = &parents[id][position];
            emit(failure_diagnostic(
                declaration.source,
                declaration.shape,
                parent,
                position,
                kind.clone(),
                declarations,
            ))?;
            drop(failures.insert(id, (parent.as_str(), kind)));
            MemberOrigins::new()
        } else {
            let inherited = inherited_members(&parents[id], declarations);
            reconcile::check_inherited_cases(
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
    Ok(failures)
}

fn inherit_traits(into: &mut Traits, from: &Traits) {
    let local = match from.get(MIXIN) {
        Some(Value::Object(config)) => config.get("localTraits"),
        _ => None,
    };
    for (id, value) in from {
        if id == MIXIN
            || matches!(local, Some(Value::Array(ids)) if ids.iter().any(|v| matches!(v, Value::String(name) if name == id)))
        {
            continue;
        }
        drop(into.insert(id.clone(), value.clone()));
    }
}

impl Model {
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
            let mut seen = BTreeSet::new();
            for parent in &parents[id] {
                if seen.insert(parent)
                    && let Some(values) = self.traits.get(parent).filter(|t| t.contains_key(MIXIN))
                {
                    inherit_traits(&mut inherited, values);
                }
            }
            if !inherited.is_empty() {
                let local = self.traits.entry(id.into()).or_default();
                for (name, value) in inherited {
                    let _ = local.entry(name).or_insert(value);
                }
            }
        }
    }

    /// Expand the ordered mixin relationships of a decoded JSON AST.
    ///
    /// # Errors
    /// Returns the first cycle, missing definition or incompatible mixin.
    pub fn expand_mixins(&mut self, parents: &BTreeMap<String, Vec<String>>) -> Result<(), Kind> {
        let ordered =
            order(parents).map_err(|(id, pos)| Kind::MixinCycle(parents[id][pos].clone()))?;
        self.inherit_shape_traits(&ordered, parents);
        for id in ordered {
            self.inherit(id, &parents[id], |field, _| {
                Kind::MixinConflict(format!("{id}${}", field.name))
            })
            .map_err(|(_, kind)| kind)?;
        }
        self.infer_enum_values();
        Ok(())
    }

    fn inherit(
        &mut self,
        id: &str,
        parents: &[String],
        conflict: impl FnMut(&ResolvedMember, &ResolvedMember) -> Kind,
    ) -> Result<(), (usize, Kind)> {
        let (key, mut local) = self
            .shapes
            .remove_entry(id)
            .ok_or_else(|| (0, Kind::UnknownTarget(id.into())))?;
        let mut inherited = BTreeMap::<String, Traits>::new();
        let composed = self.compose(&mut local, parents, conflict, |parent, base, field| {
            let values = self.traits.get(&format!("{parent}${}", field.name));
            // A later implicit string value supersedes an earlier explicit value.
            if matches!(
                base,
                ResolvedShape::Enum(rusty_smithy_ast::EnumKind::String, _)
            ) && !values.is_some_and(|traits| traits.contains_key(crate::ENUM_VALUE))
                && let Some(previous) = inherited.get_mut(&format!("{id}${}", field.name))
            {
                drop(previous.remove(crate::ENUM_VALUE));
            }
            if let Some(values) = values {
                inherited
                    .entry(format!("{id}${}", field.name))
                    .or_default()
                    .extend(values.clone());
            }
        });
        drop(self.shapes.insert(key, local));
        composed?;
        for (target, inherited) in inherited {
            let values = self.traits.entry(target).or_default();
            for (name, value) in inherited {
                let _ = values.entry(name).or_insert(value);
            }
        }
        Ok(())
    }

    // Repeated declarations need the same expansion without reapplying traits.
    pub(super) fn compose(
        &self,
        local: &mut ResolvedShape,
        parents: &[String],
        mut conflict: impl FnMut(&ResolvedMember, &ResolvedMember) -> Kind,
        mut visit_inherited: impl FnMut(&str, &ResolvedShape, &ResolvedMember),
    ) -> Result<(), (usize, Kind)> {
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
                return Err((position, Kind::UnknownTarget(parent.clone())));
            };
            if !self.is_mixin(parent) {
                return Err((position, Kind::NotAMixin(parent.clone())));
            }
            if base.keyword() != local.keyword() {
                return Err((position, Kind::MixinKind(parent.clone())));
            }
            if let ResolvedShape::Operation(operation) = base {
                errors.extend(operation.errors.iter().cloned());
            } else if let ResolvedShape::Service(base) = base {
                service.overlay(base);
            }
            for field in base.members() {
                if let Some(&(slot, _)) = slots.get(field.name.as_str()) {
                    if fields[slot].target != field.target {
                        return Err((position, conflict(&fields[slot], field)));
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
                    return Err((position, conflict(&fields[slot], field)));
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
