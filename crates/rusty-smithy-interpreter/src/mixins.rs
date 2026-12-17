//! Only `with` edges participate in the dependency order, never data targets.

use std::collections::{BTreeMap, BTreeSet, HashMap, btree_map::Entry};

use rusty_smithy_ast::Target;

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, MetadataValue as Value, Model,
    ResolvedMember, ResolvedService, ResolvedShape, SourceRange, Traits,
    traits::{Origin, Origins},
};

const MIXIN: &str = "smithy.api#mixin";
type Parents = BTreeMap<String, Vec<String>>;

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
        let mut names = BTreeMap::new();
        for parent in &parents[id] {
            if let Some(base) = declarations.get(parent) {
                names.extend(
                    base.inherited
                        .iter()
                        .map(|(&name, &location)| (name, location)),
                );
                names.extend(
                    base.shape
                        .kind
                        .members()
                        .iter()
                        .map(|m| (m.name.value.as_str(), (base.source, m))),
                );
            }
        }
        if let Some(declaration) = declarations.get_mut(id) {
            declaration.inherited = names;
        }
    }
    Ok(ordered)
}

pub(super) fn expand<E>(
    model: &mut Model,
    ordered: &[&str],
    parents: &Parents,
    declarations: &Declarations<'_>,
    origins: &mut TraitOrigins<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    for &id in ordered {
        let declaration = &declarations[id];
        let elision_span = |name: &str| {
            let member = declaration
                .shape
                .kind
                .members()
                .iter()
                .find(|member| member.name.value == name)?;
            if let Target::Elided(span) = &member.target {
                Some(span)
            } else {
                None
            }
        };
        let conflict = |first: &ResolvedMember, second: &ResolvedMember| {
            let name = &first.name;
            if elision_span(name).is_some() {
                Kind::ConflictingElision {
                    member: name.clone(),
                    first: first.target.clone(),
                    second: second.target.clone(),
                }
            } else {
                Kind::MixinConflict(format!("{id}${name}"))
            }
        };
        // Failed IDL resolution keeps an empty target to preserve member positions.
        model.inherit(
            id,
            &parents[id],
            origins,
            str::is_empty,
            conflict,
            |position, kind| {
                let parent = &parents[id][position];
                let span = match &kind {
                    Kind::ConflictingElision { member, .. } => elision_span(member),
                    _ => None,
                };
                emit(Diagnostic {
                    kind,
                    primary: SourceRange::new(
                        declaration.source,
                        span.unwrap_or(&declaration.shape.mixins[position].span),
                    ),
                    related: declarations
                        .get(parent)
                        .map(|d| SourceRange::new(d.source, &d.shape.name.span)),
                })
            },
        )?;
    }
    model.infer_enum_values();
    Ok(())
}

pub(super) struct TraitOrigins<'a> {
    applied: &'a Origins,
    inherited: BTreeMap<String, BTreeMap<String, &'a Origin>>,
}

impl<'a> TraitOrigins<'a> {
    pub(super) fn new(applied: &'a Origins) -> Self {
        Self {
            applied,
            inherited: BTreeMap::new(),
        }
    }

    pub(super) fn get(&self, target: &str, id: &str) -> Option<&'a Origin> {
        self.applied
            .get(target)
            .and_then(|traits| traits.get(id))
            .or_else(|| self.inherited.get(target)?.get(id).copied())
    }
}

#[derive(Default)]
struct InheritedTraits<'a>(BTreeMap<String, (Value, Option<&'a Origin>)>);

impl<'a> InheritedTraits<'a> {
    fn overlay<'b>(
        &mut self,
        parent: &str,
        values: impl IntoIterator<Item = (&'b String, &'b Value)>,
        origins: &TraitOrigins<'a>,
    ) {
        self.0.extend(
            values
                .into_iter()
                .map(|(id, value)| (id.clone(), (value.clone(), origins.get(parent, id)))),
        );
    }

    fn apply(
        self,
        target: String,
        traits: &mut BTreeMap<String, Traits>,
        origins: &mut TraitOrigins<'a>,
    ) {
        if self.0.is_empty() {
            return;
        }
        let values = traits.entry(target.clone()).or_default();
        let mut locations = BTreeMap::new();
        for (id, (value, origin)) in self.0 {
            if let Entry::Vacant(entry) = values.entry(id) {
                if let Some(origin) = origin {
                    let _ = locations.insert(entry.key().clone(), origin);
                }
                let _ = entry.insert(value);
            }
        }
        if !locations.is_empty() {
            drop(origins.inherited.insert(target, locations));
        }
    }
}

fn inheritable(values: &Traits) -> impl Iterator<Item = (&String, &Value)> {
    let local = match values.get(MIXIN) {
        Some(Value::Object(config)) => config.get("localTraits"),
        _ => None,
    };
    values.iter().filter(move |(id, _)| {
        id.as_str() != MIXIN
            && !matches!(local, Some(Value::Array(ids)) if ids.iter().any(|v| matches!(v, Value::String(name) if name == *id)))
    })
}

fn eligible_parent_traits<'a>(
    parent: &str,
    local_kind: &str,
    base_kind: &str,
    values: Option<&'a Traits>,
) -> Result<&'a Traits, Kind> {
    let values = values
        .filter(|values| values.contains_key(MIXIN))
        .ok_or_else(|| Kind::NotAMixin(parent.into()))?;
    if base_kind != local_kind {
        return Err(Kind::MixinKind(parent.into()));
    }
    Ok(values)
}

// Operation and data targets depend on effective input, output and error traits.
pub(super) fn inherit_shape_traits(
    traits: &mut BTreeMap<String, Traits>,
    ordered: &[&str],
    parents: &Parents,
    keyword: impl Fn(&str) -> Option<&'static str>,
    origins: &mut TraitOrigins<'_>,
) {
    for &id in ordered {
        let Some(local_kind) = keyword(id) else {
            continue;
        };
        let mut inherited = InheritedTraits::default();
        let mut seen = BTreeSet::new();
        for parent in &parents[id] {
            if seen.insert(parent)
                && let Some(base_kind) = keyword(parent)
                && let Ok(values) =
                    eligible_parent_traits(parent, local_kind, base_kind, traits.get(parent))
            {
                inherited.overlay(parent, inheritable(values), origins);
            }
        }
        inherited.apply(id.into(), traits, origins);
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

    /// Expand the ordered mixin relationships of a decoded JSON AST.
    ///
    /// # Errors
    /// Returns the first cycle, missing definition or incompatible mixin.
    pub fn expand_mixins(&mut self, parents: &BTreeMap<String, Vec<String>>) -> Result<(), Kind> {
        let ordered =
            order(parents).map_err(|(id, pos)| Kind::MixinCycle(parents[id][pos].clone()))?;
        let applied = Origins::new();
        let mut origins = TraitOrigins::new(&applied);
        inherit_shape_traits(
            &mut self.traits,
            &ordered,
            parents,
            |id| self.shapes.get(id).map(ResolvedShape::keyword),
            &mut origins,
        );
        for id in ordered {
            self.inherit(
                id,
                &parents[id],
                &mut origins,
                |_| false,
                |field, _| Kind::MixinConflict(format!("{id}${}", field.name)),
                |_, kind| Err(kind),
            )?;
        }
        self.infer_enum_values();
        Ok(())
    }

    fn inherit<E>(
        &mut self,
        id: &str,
        parents: &[String],
        origins: &mut TraitOrigins<'_>,
        is_unresolved: impl Fn(&str) -> bool,
        conflict: impl Fn(&ResolvedMember, &ResolvedMember) -> Kind,
        mut reject: impl FnMut(usize, Kind) -> Result<(), E>,
    ) -> Result<(), E> {
        let has_target_conflict = |first: &str, second: &str| {
            first != second && !is_unresolved(first) && !is_unresolved(second)
        };
        let Some(local) = self.shapes.get(id) else {
            return reject(0, Kind::UnknownTarget(id.into()));
        };
        let mut member_traits = BTreeMap::<String, InheritedTraits<'_>>::new();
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
                reject(position, Kind::UnknownTarget(parent.clone()))?;
                continue;
            };
            if let Err(kind) = eligible_parent_traits(
                parent,
                local.keyword(),
                base.keyword(),
                self.traits.get(parent),
            ) {
                reject(position, kind)?;
                continue;
            }
            if let ResolvedShape::Operation(operation) = base {
                errors.extend(operation.errors.iter().cloned());
            } else if let ResolvedShape::Service(base) = base {
                service.overlay(base);
            }
            for field in base.members() {
                if let Some((slot, first_parent)) = slots.get_mut(field.name.as_str()) {
                    let slot = *slot;
                    if is_unresolved(&fields[slot].target) && !is_unresolved(&field.target) {
                        fields[slot].target.clone_from(&field.target);
                        *first_parent = position;
                    } else if has_target_conflict(&fields[slot].target, &field.target) {
                        return reject(position, conflict(&fields[slot], field));
                    }
                } else {
                    let _ = slots.insert(&field.name, (fields.len(), position));
                    fields.push(field.clone());
                }
                let source = format!("{parent}${}", field.name);
                let target = format!("{id}${}", field.name);
                let values = self.traits.get(&source);
                // A later implicit string value supersedes an earlier explicit value.
                if matches!(
                    base,
                    ResolvedShape::Enum(rusty_smithy_ast::EnumKind::String, _)
                ) && !values.is_some_and(|traits| traits.contains_key(crate::ENUM_VALUE))
                    && let Some(previous) = member_traits.get_mut(&target)
                {
                    drop(previous.0.remove(crate::ENUM_VALUE));
                }
                if let Some(values) = values {
                    member_traits
                        .entry(target)
                        .or_default()
                        .overlay(&source, values, origins);
                }
            }
        }
        for field in local.members() {
            if let Some(&(slot, position)) = slots.get(field.name.as_str()) {
                if has_target_conflict(&fields[slot].target, &field.target) {
                    return reject(position, conflict(&fields[slot], field));
                }
                if is_unresolved(&fields[slot].target) {
                    fields[slot].target.clone_from(&field.target);
                }
            } else {
                fields.push(field.clone());
            }
        }
        match self.shapes.get_mut(id) {
            Some(ResolvedShape::Service(local)) => {
                service.overlay(local);
                *local = service;
            }
            Some(ResolvedShape::Operation(operation)) => operation.errors.append(&mut errors),
            Some(
                ResolvedShape::Structure(members)
                | ResolvedShape::Enum(_, members)
                | ResolvedShape::List(members)
                | ResolvedShape::Map(members)
                | ResolvedShape::Union(members),
            ) => *members = fields,
            _ => {}
        }
        for (target, inherited) in member_traits {
            inherited.apply(target, &mut self.traits, origins);
        }
        Ok(())
    }
}
