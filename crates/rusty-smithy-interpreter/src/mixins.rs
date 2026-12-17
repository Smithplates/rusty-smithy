//! Only `with` edges participate in the dependency order, never data targets.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, MetadataValue as Value, Model,
    ResolvedMember, ResolvedService, ResolvedShape, SourceRange, Traits,
    indexes::{IDX, INDEXED, is_valid_indexed_value},
};

pub(super) const MIXIN: &str = "smithy.api#mixin";
type Parents = BTreeMap<String, Vec<String>>;

fn distinct_parents(parents: &[String]) -> impl Iterator<Item = (usize, &String)> {
    let mut seen = BTreeSet::new();
    parents
        .iter()
        .enumerate()
        .filter(move |&(_, parent)| seen.insert(parent))
}

fn order<E>(
    parents: &Parents,
    mut cycle: impl FnMut(&str, usize) -> Result<(), E>,
) -> Result<Vec<&str>, E> {
    let mut complete = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut blocked = BTreeSet::new();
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
                    if visiting.insert(parent.as_str()) {
                        stack.push((parent, 0));
                    } else {
                        cycle(id, *next - 1)?;
                        let _ = blocked.insert(*id);
                    }
                }
            } else {
                let _ = visiting.remove(*id);
                let _ = complete.insert(*id);
                if blocked.contains(id) || parents[*id].iter().any(|p| blocked.contains(p.as_str()))
                {
                    let _ = blocked.insert(*id);
                } else {
                    ordered.push(*id);
                }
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
    let ordered = order(parents, |id, position| {
        let declaration = &declarations[id];
        emit(Diagnostic {
            kind: Kind::MixinCycle(parents[id][position].clone()),
            primary: SourceRange::new(declaration.source, &declaration.shape.mixins[position].span),
            related: None,
        })
    })?;
    // `apply` and syntactic references can name an inherited member before
    // its traits and target have been resolved.
    for &id in &ordered {
        let mut names = BTreeMap::new();
        for (_, parent) in distinct_parents(&parents[id]) {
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
                        .map(|m| (m.name.value.as_str(), (base.source, &m.name))),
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
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    for &id in ordered {
        if let Err((position, kind)) = model.inherit(id, &parents[id]) {
            let declaration = &declarations[id];
            let parent = &parents[id][position];
            emit(Diagnostic {
                kind,
                primary: SourceRange::new(
                    declaration.source,
                    &declaration.shape.mixins[position].span,
                ),
                related: declarations
                    .get(parent)
                    .map(|d| SourceRange::new(d.source, &d.shape.name.span)),
            })?;
        }
    }
    model.infer_enum_values();
    Ok(())
}

// Keep a malformed annotation on its original application for validation.
fn is_malformed_indexed(id: &str, value: &Value) -> bool {
    id == INDEXED && !is_valid_indexed_value(value)
}

fn inherit_traits(into: &mut Traits, from: &Traits) {
    let local = match from.get(MIXIN) {
        Some(Value::Object(config)) => config.get("localTraits"),
        _ => None,
    };
    for (id, value) in from {
        if id == MIXIN
            || is_malformed_indexed(id, value)
            || matches!(local, Some(Value::Array(ids)) if ids.iter().any(|v| matches!(v, Value::String(name) if name == id)))
        {
            continue;
        }
        drop(into.insert(id.clone(), value.clone()));
    }
}

pub(super) fn is_private_from(traits: &Traits, target: &str, owner: &str) -> bool {
    traits.contains_key("smithy.api#private")
        && target.split_once('#').map(|(namespace, _)| namespace)
            != owner.split_once('#').map(|(namespace, _)| namespace)
}

fn add_inherited_traits(
    traits: &mut BTreeMap<String, Traits>,
    target: impl Into<String>,
    inherited: Traits,
) {
    if !inherited.is_empty() {
        let local = traits.entry(target.into()).or_default();
        for (name, value) in inherited {
            let _ = local.entry(name).or_insert(value);
        }
    }
}

fn check_parent<'a>(
    id: &str,
    keyword: &str,
    parent: &str,
    parent_keyword: &str,
    traits: Option<&'a Traits>,
) -> Result<&'a Traits, Kind> {
    let Some(traits) = traits.filter(|values| values.contains_key(MIXIN)) else {
        return Err(Kind::NotAMixin(parent.into()));
    };
    if parent_keyword != keyword {
        return Err(Kind::MixinKind(parent.into()));
    }
    if is_private_from(traits, parent, id) {
        return Err(Kind::PrivateMixin(parent.into()));
    }
    Ok(traits)
}

// Operation and data targets depend on effective input, output and error traits.
pub(super) fn inherit_shape_traits(
    traits: &mut BTreeMap<String, Traits>,
    ordered: &[&str],
    parents: &Parents,
    keyword: impl Fn(&str) -> Option<&'static str>,
) {
    for &id in ordered {
        let Some(local_kind) = keyword(id) else {
            continue;
        };
        let mut inherited = Traits::new();
        for (_, parent) in distinct_parents(&parents[id]) {
            if let Some(parent_kind) = keyword(parent)
                && let Ok(values) =
                    check_parent(id, local_kind, parent, parent_kind, traits.get(parent))
            {
                inherit_traits(&mut inherited, values);
            }
        }
        add_inherited_traits(traits, id, inherited);
    }
}

impl Model {
    /// Expand the ordered mixin relationships of a decoded JSON AST.
    ///
    /// # Errors
    /// Returns the first cycle, missing definition, private or incompatible mixin.
    pub fn expand_mixins(&mut self, parents: &BTreeMap<String, Vec<String>>) -> Result<(), Kind> {
        let ordered = order(parents, |id, pos| {
            Err(Kind::MixinCycle(parents[id][pos].clone()))
        })?;
        inherit_shape_traits(&mut self.traits, &ordered, parents, |id| {
            self.shapes.get(id).map(ResolvedShape::keyword)
        });
        for id in ordered {
            self.inherit(id, &parents[id]).map_err(|(_, kind)| kind)?;
        }
        self.infer_enum_values();
        Ok(())
    }

    fn inherit(&mut self, id: &str, parents: &[String]) -> Result<(), (usize, Kind)> {
        let local = self
            .shapes
            .get(id)
            .ok_or_else(|| (0, Kind::UnknownTarget(id.into())))?;
        let mut member_traits = BTreeMap::<String, Traits>::new();
        let mut fields = Vec::<ResolvedMember>::new();
        let mut errors = BTreeSet::new();
        let mut service = ResolvedService::default();
        let mut slots = HashMap::<&str, (usize, usize)>::new();
        for (position, parent) in distinct_parents(parents) {
            let Some(base) = self.shapes.get(parent) else {
                return Err((position, Kind::UnknownTarget(parent.clone())));
            };
            let _ = check_parent(
                id,
                local.keyword(),
                parent,
                base.keyword(),
                self.traits.get(parent),
            )
            .map_err(|kind| (position, kind))?;
            if let ResolvedShape::Operation(operation) = base {
                errors.extend(operation.errors.iter().cloned());
            } else if let ResolvedShape::Service(base) = base {
                service.overlay(base);
            }
            for field in base.members() {
                if let Some(&(slot, _)) = slots.get(field.name.as_str()) {
                    if fields[slot].target != field.target {
                        return Err((
                            position,
                            Kind::MixinConflict(format!("{id}${}", field.name)),
                        ));
                    }
                } else {
                    let _ = slots.insert(&field.name, (fields.len(), position));
                    fields.push(field.clone());
                }
                let values = self.traits.get(&format!("{parent}${}", field.name));
                // A later implicit string value supersedes an earlier explicit value.
                if matches!(
                    base,
                    ResolvedShape::Enum(rusty_smithy_ast::EnumKind::String, _)
                ) && !values.is_some_and(|traits| traits.contains_key(crate::ENUM_VALUE))
                    && let Some(previous) = member_traits.get_mut(&format!("{id}${}", field.name))
                {
                    drop(previous.remove(crate::ENUM_VALUE));
                }
                if let Some(values) = values {
                    // A mixin member's index is invalid and stays on its declaration.
                    let inherited = values
                        .iter()
                        .filter(|(id, value)| {
                            id.as_str() != IDX && !is_malformed_indexed(id, value)
                        })
                        .map(|(id, value)| (id.clone(), value.clone()));
                    member_traits
                        .entry(format!("{id}${}", field.name))
                        .or_default()
                        .extend(inherited);
                }
            }
        }
        for field in local.members() {
            if let Some(&(slot, position)) = slots.get(field.name.as_str()) {
                if fields[slot].target != field.target {
                    return Err((
                        position,
                        Kind::MixinConflict(format!("{id}${}", field.name)),
                    ));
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
            add_inherited_traits(&mut self.traits, target, inherited);
        }
        Ok(())
    }
}
