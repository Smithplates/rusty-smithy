//! Only `with` edges participate in the dependency order, never data targets.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, btree_map::Entry};

use rusty_smithy_ast::{Document, is_valid_absolute_root_id};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, ImportBinding, MetadataValue as Value,
    Model, ResolvedMember, ResolvedService, ResolvedShape, Scope, ShapeId, SourceRange, Traits,
    indexes::{IDX, IndexLocations, is_constructible_trait},
    shapes,
};

pub(super) const MIXIN: &str = "smithy.api#mixin";
type Parents = BTreeMap<String, Vec<String>>;

pub(super) fn collect_parents(
    document: &Document,
    namespace: &str,
    imports: &BTreeMap<&str, ImportBinding<'_>>,
    declarations: &Declarations<'_>,
    mixins: &mut Parents,
) {
    let scope = Scope::File { namespace, imports };
    for shape in shapes(document).filter(|s| !s.mixins.is_empty()) {
        let id = format!("{namespace}#{}", shape.name.value);
        if declarations
            .get(&id)
            .is_some_and(|d| std::ptr::eq(d.shape, shape))
        {
            let parents = shape
                .mixins
                .iter()
                .map(|m| ShapeId::split(&m.value).resolve(scope, declarations).0)
                .collect();
            drop(mixins.insert(id, parents));
        }
    }
}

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
        let mut locations = BTreeMap::new();
        for (_, parent) in distinct_parents(&parents[id]) {
            if let Some(base) = declarations.get(parent) {
                locations.extend(
                    base.member_locations
                        .iter()
                        .map(|(&name, &location)| (name, location)),
                );
            }
        }
        if let Some(declaration) = declarations.get_mut(id) {
            locations.append(&mut declaration.member_locations);
            declaration.member_locations = locations;
        }
    }
    Ok(ordered)
}

pub(super) fn expand<'a, E>(
    model: &mut Model,
    ordered: &[&str],
    parents: &'a Parents,
    declarations: &Declarations<'_>,
    index_locations: &mut IndexLocations,
    emit: &mut Emit<'_, E>,
) -> Result<BTreeSet<&'a str>, E> {
    // Cycle-blocked shapes are absent from the expansion order.
    let mut incomplete: BTreeSet<_> = parents.keys().map(String::as_str).collect();
    for &id in ordered {
        if let Err((position, kind)) = model.inherit(id, &parents[id], index_locations) {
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
        } else if parents[id]
            .iter()
            .all(|parent| !incomplete.contains(parent.as_str()))
        {
            let _ = incomplete.remove(id);
        }
    }
    model.infer_enum_values();
    Ok(incomplete)
}

#[derive(Default)]
struct InheritedTraits {
    values: BTreeMap<String, (Value, Option<SourceRange>)>,
}

impl InheritedTraits {
    fn insert(&mut self, id: &str, value: &Value, parent: &str, index_locations: &IndexLocations) {
        // Keep malformed protocol traits on their original applications.
        if !is_constructible_trait(id, value) {
            return;
        }
        let location = index_locations
            .get(id)
            .and_then(|ranges| ranges.get(parent))
            .cloned();
        drop(self.values.insert(id.into(), (value.clone(), location)));
    }

    fn apply(
        self,
        traits: &mut BTreeMap<String, Traits>,
        target: impl Into<String>,
        index_locations: &mut IndexLocations,
    ) {
        if self.values.is_empty() {
            return;
        }
        let target = target.into();
        let local = traits.entry(target.clone()).or_default();
        for (id, (value, location)) in self.values {
            if let Entry::Vacant(entry) = local.entry(id) {
                if let Some(location) = location {
                    drop(
                        index_locations
                            .entry(entry.key().clone())
                            .or_default()
                            .insert(target.clone(), location),
                    );
                }
                let _ = entry.insert(value);
            }
        }
    }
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
    index_locations: &mut IndexLocations,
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
        let mut inherited = InheritedTraits::default();
        for (_, parent) in distinct_parents(&parents[id]) {
            if let Some(local) = exclusions.get(parent)
                && let Some(parent_kind) = keyword(parent)
                && let Ok(values) =
                    check_parent(id, local_kind, parent, parent_kind, traits.get(parent))
            {
                for (trait_id, value) in values {
                    if trait_id != MIXIN && !local.contains(trait_id) {
                        inherited.insert(trait_id, value, parent, index_locations);
                    }
                }
            }
        }
        inherited.apply(traits, id, index_locations);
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
        let mut index_locations = IndexLocations::new();
        inherit_shape_traits(
            &mut self.traits,
            &ordered,
            parents,
            &mut index_locations,
            |id| self.shapes.get(id).map(ResolvedShape::keyword),
            |_, kind| Err(kind),
        )?;
        for id in ordered {
            self.inherit(id, &parents[id], &mut index_locations)
                .map_err(|(_, kind)| kind)?;
        }
        self.infer_enum_values();
        Ok(())
    }

    fn inherit(
        &mut self,
        id: &str,
        parents: &[String],
        index_locations: &mut IndexLocations,
    ) -> Result<(), (usize, Kind)> {
        let local = self
            .shapes
            .get(id)
            .ok_or_else(|| (0, Kind::UnknownTarget(id.into())))?;
        let mut member_traits = BTreeMap::<String, InheritedTraits>::new();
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
                let parent_member = format!("{parent}${}", field.name);
                let values = self.traits.get(&parent_member);
                // A later implicit string value supersedes an earlier explicit value.
                if matches!(
                    base,
                    ResolvedShape::Enum(rusty_smithy_ast::EnumKind::String, _)
                ) && !values.is_some_and(|traits| traits.contains_key(crate::ENUM_VALUE))
                    && let Some(previous) = member_traits.get_mut(&format!("{id}${}", field.name))
                {
                    drop(previous.values.remove(crate::ENUM_VALUE));
                }
                if let Some(values) = values {
                    // A mixin member's index is invalid and stays on its declaration.
                    let inherited = member_traits
                        .entry(format!("{id}${}", field.name))
                        .or_default();
                    for (id, value) in values {
                        if id != IDX {
                            inherited.insert(id, value, &parent_member, index_locations);
                        }
                    }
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
            inherited.apply(&mut self.traits, target, index_locations);
        }
        Ok(())
    }
}
