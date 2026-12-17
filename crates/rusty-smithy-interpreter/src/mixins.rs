//! Only `with` edges participate in the dependency order, never data targets.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusty_smithy_ast::is_valid_absolute_root_id;

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, MetadataValue as Value, Model,
    ResolvedMember, ResolvedService, ResolvedShape, SourceRange, Traits,
};

pub(super) const MIXIN: &str = "smithy.api#mixin";
type Parents = BTreeMap<String, Vec<String>>;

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
        let mut names = BTreeSet::new();
        for parent in &parents[id] {
            if let Some(base) = declarations.get(parent) {
                names.extend(base.inherited.iter().copied());
                names.extend(
                    base.shape
                        .kind
                        .members()
                        .iter()
                        .map(|m| m.name.value.as_str()),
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

fn local_traits(config: &Value, applied: &Traits) -> Result<HashSet<String>, String> {
    let Value::Object(config) = config else {
        return Err("expected an object".into());
    };
    let Some(local) = config.get("localTraits") else {
        return Ok(HashSet::new());
    };
    let Value::Array(ids) = local else {
        return Err("expected localTraits to be an array".into());
    };
    ids.iter()
        .map(|id| {
            let Value::String(id) = id else {
                return Err("localTraits entries must be strings".into());
            };
            if !is_valid_absolute_root_id(id) {
                return Err(format!(
                    "localTraits entry {id:?} must be an absolute trait ID"
                ));
            }
            if !applied.contains_key(id) {
                return Err(format!(
                    "localTraits entry {id} must be applied directly to the mixin"
                ));
            }
            Ok(id.clone())
        })
        .collect()
}

pub(super) fn is_private_from(traits: &Traits, target: &str, owner: &str) -> bool {
    traits.contains_key("smithy.api#private")
        && target.split_once('#').map(|(namespace, _)| namespace)
            != owner.split_once('#').map(|(namespace, _)| namespace)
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
pub(super) fn inherit_shape_traits<E>(
    traits: &mut BTreeMap<String, Traits>,
    ordered: &[&str],
    parents: &Parents,
    keyword: impl Fn(&str) -> Option<&'static str>,
    mut invalid: impl FnMut(&str, Kind) -> Result<(), E>,
) -> Result<(), E> {
    let mut exclusions = HashMap::new();
    for (id, applied) in traits.iter() {
        if let Some(config) = applied.get(MIXIN) {
            match local_traits(config, applied) {
                Ok(local) => {
                    drop(exclusions.insert(id.clone(), local));
                }
                Err(reason) => invalid(
                    id,
                    Kind::InvalidMixinTrait {
                        target: id.clone(),
                        reason,
                    },
                )?,
            }
        }
    }
    for &id in ordered {
        let Some(local_kind) = keyword(id) else {
            continue;
        };
        let mut inherited = Traits::new();
        let mut seen = BTreeSet::new();
        for parent in &parents[id] {
            if seen.insert(parent)
                && let Some(local) = exclusions.get(parent)
                && let Some(parent_kind) = keyword(parent)
                && let Ok(values) =
                    check_parent(id, local_kind, parent, parent_kind, traits.get(parent))
            {
                inherited.extend(
                    values
                        .iter()
                        .filter(|(trait_id, _)| *trait_id != MIXIN && !local.contains(*trait_id))
                        .map(|(trait_id, value)| (trait_id.clone(), value.clone())),
                );
            }
        }
        if !inherited.is_empty() {
            let local = traits.entry(id.into()).or_default();
            for (name, value) in inherited {
                let _ = local.entry(name).or_insert(value);
            }
        }
    }
    Ok(())
}

impl Model {
    /// Expand the ordered mixin relationships of a decoded JSON AST.
    ///
    /// # Errors
    /// Returns the first cycle, invalid mixin trait, missing definition, private or incompatible mixin.
    pub fn expand_mixins(&mut self, parents: &BTreeMap<String, Vec<String>>) -> Result<(), Kind> {
        let ordered = order(parents, |id, pos| {
            Err(Kind::MixinCycle(parents[id][pos].clone()))
        })?;
        inherit_shape_traits(
            &mut self.traits,
            &ordered,
            parents,
            |id| self.shapes.get(id).map(ResolvedShape::keyword),
            |_, kind| Err(kind),
        )?;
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
        let mut seen = BTreeSet::new();
        for (position, parent) in parents.iter().enumerate() {
            if !seen.insert(parent) {
                continue;
            }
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
                    member_traits
                        .entry(format!("{id}${}", field.name))
                        .or_default()
                        .extend(values.clone());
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
            let values = self.traits.entry(target).or_default();
            for (name, value) in inherited {
                let _ = values.entry(name).or_insert(value);
            }
        }
        Ok(())
    }
}
