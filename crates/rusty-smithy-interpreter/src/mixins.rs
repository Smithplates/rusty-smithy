//! Expand compatible mixins in `with` order.

use std::collections::{BTreeMap, BTreeSet, HashMap, btree_map::Entry};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, MetadataValue as Value, Model,
    ResolvedMember, ResolvedService, ResolvedShape, SourceRange, Traits,
    indexes::{IDX, INDEXED, is_valid_indexed_value},
    traits::{Origin, Origins},
};
use rusty_smithy_ast::{Member, Shape};

mod idl;
pub(super) use idl::{Expansion, select_idl_parents};

pub(super) const MIXIN: &str = "smithy.api#mixin";
pub(super) type Parents = BTreeMap<String, Vec<String>>;

pub(super) fn direct_parents(parents: &Parents) -> Parents {
    parents
        .iter()
        .filter(|(_, ids)| !ids.is_empty())
        .map(|(id, ids)| {
            (
                id.clone(),
                distinct_parents(ids)
                    .map(|(_, parent)| parent.clone())
                    .collect(),
            )
        })
        .collect()
}
pub(super) struct SelectedParents<'a> {
    id: &'a str,
    parents: Vec<&'a str>,
    conflicting_elisions: Vec<String>,
}

pub(super) fn distinct_parents(parents: &[String]) -> impl Iterator<Item = (usize, &String)> {
    let mut seen = BTreeSet::new();
    parents
        .iter()
        .enumerate()
        .filter(move |&(_, parent)| seen.insert(parent))
}

pub(super) type MemberOrigins<'a> = BTreeMap<&'a str, (&'a str, &'a Member)>;

struct Cycle<'a, 'stack> {
    from: &'a str,
    target: &'a str,
    position: usize,
    path: &'stack [(&'a str, usize)],
}

fn order<'a, E>(
    parents: &'a Parents,
    on_cycle: impl FnMut(Cycle<'a, '_>) -> Result<(), E>,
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
    mut on_cycle: impl FnMut(Cycle<'a, '_>) -> Result<(), E>,
) -> Result<Vec<&'a str>, E> {
    let mut complete = BTreeSet::new();
    let mut visiting = BTreeMap::new();
    let mut blocked = BTreeSet::new();
    let mut ordered = Vec::new();
    for start in starts {
        if complete.contains(start) {
            continue;
        }
        let mut stack = vec![(start, 0)];
        let _ = visiting.insert(start, 0);
        while let Some((id, next)) = stack.last_mut() {
            if let Some(parent) = parents(id).and_then(|edges| edges.get(*next)) {
                *next += 1;
                if blocked.contains(parent.as_str()) && complete.contains(parent.as_str()) {
                    let _ = blocked.insert(*id);
                } else if parents(parent).is_some() && !complete.contains(parent.as_str()) {
                    if let Some(&begin) = visiting.get(parent.as_str()) {
                        let from = *id;
                        let _ = blocked.insert(from);
                        on_cycle(Cycle {
                            from,
                            target: parent,
                            position: *next - 1,
                            path: &stack[begin..],
                        })?;
                    } else {
                        let _ = visiting.insert(parent.as_str(), stack.len());
                        stack.push((parent, 0));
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

pub(super) type Cycles = BTreeMap<String, BTreeSet<usize>>;

pub(super) fn repeated_cycles(
    replacements: &BTreeMap<&str, &[String]>,
    parents: &Parents,
) -> Cycles {
    let mut cycles = BTreeMap::<_, BTreeSet<_>>::new();
    let Ok(_) = dependency_order(
        replacements.keys().copied(),
        |node| {
            replacements
                .get(node)
                .copied()
                .or_else(|| parents.get(node).map(Vec::as_slice))
        },
        |cycle| {
            // Attribute the cycle to a replacement even if an unchanged edge closes it.
            if let Some(&(owner, next)) = cycle
                .path
                .iter()
                .rev()
                .find(|(id, _)| replacements.contains_key(id))
            {
                let _ = cycles.entry(owner.to_owned()).or_default().insert(next - 1);
            }
            Ok::<_, std::convert::Infallible>(())
        },
    );
    cycles
}

// Search the combined graph once. A back edge is evidence only if every
// replacement document supplying an edge can coexist with the whole path.
pub(super) fn cross_file_cycles(
    files: &[Vec<crate::reconcile::Candidate<'_>>],
    parents: &Parents,
) -> Vec<Cycles> {
    let mut cycles = vec![Cycles::new(); files.len()];
    if files.len() < 2 {
        return cycles;
    }
    let mut edges = Parents::new();
    let mut sources = BTreeMap::<_, BTreeMap<_, _>>::new();
    for (file, candidates) in files.iter().enumerate() {
        for c in candidates {
            for (position, target) in distinct_parents(&c.parents) {
                if parents.get(&c.id).is_some_and(|p| p.contains(target)) {
                    continue;
                }
                let owners = sources.entry((c.id.as_str(), target.as_str())).or_default();
                if owners.is_empty() {
                    edges
                        .entry(c.id.clone())
                        .or_insert_with(|| parents.get(&c.id).cloned().unwrap_or_default())
                        .push(target.clone());
                }
                let _ = owners.insert(file, position);
            }
        }
    }
    let outgoing = |id: &str| edges.get(id).or_else(|| parents.get(id)).map(Vec::as_slice);
    let Ok(_) = dependency_order(edges.keys().map(String::as_str), outgoing, |cycle| {
        let ids = cycle.path.iter().map(|&(id, _)| id);
        let path: BTreeMap<_, _> = ids.clone().zip(ids.cycle().skip(1)).collect();
        let supports_path = |file: usize| {
            files[file].iter().all(|c| {
                path.get(c.id.as_str())
                    .is_none_or(|&target| c.parents.iter().any(|p| p == target))
            })
        };
        let mut common = None::<BTreeSet<usize>>;
        let mut closing = None;
        for &(id, _) in cycle.path {
            let Some(owners) = sources.get(&(id, path[id])) else {
                continue;
            };
            let Some((&file, &position)) = owners.iter().find(|&(&file, _)| supports_path(file))
            else {
                return Ok::<_, std::convert::Infallible>(());
            };
            closing = Some((file, id, position));
            common
                .get_or_insert_with(|| owners.keys().copied().collect())
                .retain(|owner| owners.contains_key(owner));
        }
        // A single document supplying every changed edge was already checked.
        if let Some((file, id, position)) = closing
            && !common.into_iter().flatten().any(supports_path)
        {
            let _ = cycles[file].entry(id.into()).or_default().insert(position);
        }
        Ok(())
    });
    cycles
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
    let ordered = order(parents, |cycle| {
        let declaration = &declarations[cycle.from];
        emit(cycle_diagnostic(
            declaration.source,
            declaration.shape,
            cycle.target,
            cycle.position,
        ))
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

pub(super) fn inherited_members<'d>(
    parents: &[String],
    declarations: &Declarations<'d>,
) -> MemberOrigins<'d> {
    inherited_member_origins(
        distinct_parents(parents).map(|(_, parent)| parent.as_str()),
        declarations,
        |_, _| true,
    )
}

fn inherited_member_origins<'d, 'p>(
    parents: impl Iterator<Item = &'p str>,
    declarations: &Declarations<'d>,
    includes: impl Fn(&'p str, &str) -> bool,
) -> MemberOrigins<'d> {
    let mut names = BTreeMap::new();
    for parent in parents {
        if let Some(base) = declarations.get(parent) {
            names.extend(
                base.shape
                    .kind
                    .members()
                    .iter()
                    .map(|m| (m.name.value.as_str(), (base.source, m)))
                    .chain(base.inherited.iter().map(|(&name, &origin)| (name, origin)))
                    .filter(|&(name, _)| includes(parent, name)),
            );
        }
    }
    names
}

struct MemberIndex<'a, 'd> {
    declarations: &'a mut Declarations<'d>,
    missing_members: &'a mut BTreeMap<String, String>,
}

fn index_effective_members(
    selection: &SelectedParents<'_>,
    local: &[ResolvedMember],
    suppliers: &HashMap<&str, &str>,
    index: &mut MemberIndex<'_, '_>,
) {
    let MemberIndex {
        declarations,
        missing_members,
    } = index;
    // Expansion visits suppliers first. An elision has no target ID of its own.
    if !missing_members.is_empty() {
        for (name, parent) in suppliers {
            if let Some(target) = missing_members.get(&format!("{parent}${name}")).cloned() {
                let _ = missing_members
                    .entry(format!("{}${name}", selection.id))
                    .or_insert(target);
            }
        }
    }
    let mut names = inherited_member_origins(
        selection.parents.iter().copied(),
        declarations,
        |parent, name| {
            suppliers
                .get(name)
                .is_none_or(|&supplier| supplier == parent)
        },
    );
    let unresolved: BTreeSet<_> = local
        .iter()
        .filter(|field| field.target.is_empty())
        .map(|field| field.name.as_str())
        .collect();
    let Some(declaration) = declarations.get_mut(selection.id) else {
        return;
    };
    for member in declaration.shape.kind.members() {
        let name = member.name.value.as_str();
        // A local redeclaration is the origin for descendants unless its target failed.
        if !unresolved.contains(name)
            && !declaration.failed_member_targets.contains_key(name)
            && let Some(origin) = names.get_mut(name)
        {
            *origin = (declaration.source, member);
        }
    }
    declaration.inherited = names;
}

enum ParentError<'a> {
    Target(Kind),
    Member(&'a ResolvedMember, &'a ResolvedMember, Option<usize>),
}

impl ParentError<'_> {
    fn kind(self, id: &str) -> Kind {
        match self {
            Self::Target(kind) => kind,
            Self::Member(field, _, _) => Kind::MixinConflict(format!("{id}${}", field.name)),
        }
    }
}

type Fields<'a> = (&'static str, &'a [ResolvedMember]);

fn select_shape<'a, 'm, 'o, E>(
    id: &'a str,
    parents: &'a [String],
    local: Fields<'m>,
    is_unresolved: impl Fn(&str) -> bool,
    shape: impl Fn(&str) -> Option<(Fields<'m>, Option<&'m Traits>)>,
    origins: Option<&TraitOrigins<'o>>,
    mut reject: impl FnMut(usize, ParentError<'m>) -> Result<Option<String>, E>,
) -> Result<
    (
        SelectedParents<'a>,
        Vec<ResolvedMember>,
        InheritedTraits<'o>,
    ),
    E,
> {
    let conflicts = |a: &ResolvedMember, b: &ResolvedMember| {
        a.target != b.target && !is_unresolved(&a.target) && !is_unresolved(&b.target)
    };
    let (local_kind, local) = local;
    let targets: HashMap<_, _> = local
        .iter()
        .map(|field| (field.name.as_str(), field))
        .collect();
    let mut slots = HashMap::<&str, usize>::new();
    let mut members = Vec::<&ResolvedMember>::new();
    let mut suppliers = Vec::new();
    let mut selection = SelectedParents {
        id,
        parents: Vec::new(),
        conflicting_elisions: Vec::new(),
    };
    let mut inherited_traits = InheritedTraits::default();
    for (position, parent) in distinct_parents(parents) {
        let Some(((base_kind, fields), traits)) = shape(parent) else {
            drop(reject(
                position,
                ParentError::Target(Kind::UnknownTarget(parent.clone())),
            )?);
            continue;
        };
        let values = match check_parent(id, local_kind, parent, base_kind, traits) {
            Ok(values) => values,
            Err(kind) => {
                drop(reject(position, ParentError::Target(kind))?);
                continue;
            }
        };
        if let Some(error) = fields.iter().find_map(|field| {
            let name = field.name.as_str();
            if let Some(&slot) = slots.get(name)
                && conflicts(members[slot], field)
            {
                return Some(ParentError::Member(
                    members[slot],
                    field,
                    Some(suppliers[slot]),
                ));
            }
            targets
                .get(name)
                .filter(|local| conflicts(field, local))
                .map(|local| ParentError::Member(field, local, None))
        }) {
            selection
                .conflicting_elisions
                .extend(reject(position, error)?);
            continue;
        }
        selection.parents.push(parent.as_str());
        if let Some(origins) = origins {
            inherited_traits.overlay(parent, inheritable(values), origins);
        }
        for field in fields {
            if select_member(&mut slots, &mut members, field, &is_unresolved) {
                let slot = slots[field.name.as_str()];
                if slot == suppliers.len() {
                    suppliers.push(position);
                } else {
                    suppliers[slot] = position;
                }
            }
        }
    }
    for field in local {
        let _ = select_member(&mut slots, &mut members, field, &is_unresolved);
    }
    let members = members
        .into_iter()
        .filter(|field| !selection.conflicting_elisions.contains(&field.name))
        .cloned()
        .collect();
    Ok((selection, members, inherited_traits))
}

fn select_member<'a>(
    slots: &mut HashMap<&'a str, usize>,
    members: &mut Vec<&'a ResolvedMember>,
    field: &'a ResolvedMember,
    is_unresolved: impl Fn(&str) -> bool,
) -> bool {
    let slot = *slots.entry(&field.name).or_insert(members.len());
    if slot == members.len() {
        members.push(field);
    } else if is_unresolved(&members[slot].target) || members[slot].target == field.target {
        // An agreeing declaration supplies the later origin without moving the slot.
        members[slot] = field;
    } else {
        return false;
    }
    true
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
    values.iter().filter(move |(id, value)| {
        // Keep a malformed annotation on its original application for validation.
        id.as_str() != MIXIN
            && (id.as_str() != INDEXED || is_valid_indexed_value(value))
            && !matches!(local, Some(Value::Array(ids)) if ids.iter().any(|v| matches!(v, Value::String(name) if name == *id)))
    })
}

pub(super) fn is_private_from(traits: &Traits, target: &str, owner: &str) -> bool {
    traits.contains_key("smithy.api#private")
        && target.split_once('#').map(|(namespace, _)| namespace)
            != owner.split_once('#').map(|(namespace, _)| namespace)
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

    fn record_inherited<'a>(&mut self, id: &str, keys: impl Iterator<Item = &'a String>) {
        let local = self.traits.get(id);
        let names: BTreeSet<_> = keys
            .filter(|name| !local.is_some_and(|map| map.contains_key(*name)))
            .cloned()
            .collect();
        if !names.is_empty() || id.contains('$') {
            drop(self.inherited.insert(id.into(), names));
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
            let shape = self
                .shapes
                .get(id)
                .ok_or_else(|| Kind::UnknownTarget(id.into()))?;
            let (selection, fields, _) = select_shape(
                id,
                targets,
                (shape.keyword(), shape.members()),
                |_| false,
                |parent| {
                    let base = self.shapes.get(parent)?;
                    Some(((base.keyword(), base.members()), self.traits.get(parent)))
                },
                None,
                |_, error| Err(error.kind(id)),
            )?;
            if targets.is_empty() || selection.parents.len() != targets.len() {
                return Err(Kind::MixinConflict(id.into()));
            }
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
            self.compose(&mut effective, &selection, fields);
            if effective != *shape {
                return Err(Kind::MixinConflict(id.into()));
            }
            for parent in targets {
                for member in self.shapes[parent].members() {
                    let values = inherited
                        .entry(format!("{id}${}", member.name))
                        .or_default();
                    if let Some(traits) = self.traits.get(&format!("{parent}${}", member.name)) {
                        values.extend(traits.iter().filter(|(key, _)| key.as_str() != IDX));
                    }
                }
                for (key, value) in inheritable(&self.traits[parent]) {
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
            if (target.contains('$') && !self.inherited.contains_key(&target))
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

    pub(super) fn is_private_target(&self, target: &str, owner: &str) -> bool {
        self.traits
            .get(target)
            .is_some_and(|traits| is_private_from(traits, target, owner))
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

impl Model {
    /// Expand the ordered mixin relationships of a decoded JSON AST.
    ///
    /// # Errors
    /// Returns the first cycle, missing definition, private or incompatible mixin.
    pub fn expand_mixins(&mut self, parents: &BTreeMap<String, Vec<String>>) -> Result<(), Kind> {
        let ordered = order(parents, |cycle| Err(Kind::MixinCycle(cycle.target.into())))?;
        let applied = Origins::new();
        let mut origins = TraitOrigins::new(&applied);
        let mut selected = Vec::new();
        let mut inherited = BTreeMap::new();
        let mut effective = HashMap::<_, Vec<_>>::new();
        for id in ordered {
            let local = self
                .shapes
                .get(id)
                .ok_or_else(|| Kind::UnknownTarget(id.into()))?;
            let (selection, fields, overlay) = select_shape(
                id,
                &parents[id],
                (local.keyword(), local.members()),
                |_| false,
                |parent| {
                    let shape = self.shapes.get(parent)?;
                    let fields = effective
                        .get(parent)
                        .map_or_else(|| shape.members(), Vec::as_slice);
                    Some((
                        (shape.keyword(), fields),
                        inherited.get(parent).or_else(|| self.traits.get(parent)),
                    ))
                },
                Some(&origins),
                |_, error| Err(error.kind(id)),
            )?;
            selected.push(selection);
            drop(effective.insert(id, fields));
            if !overlay.0.is_empty() {
                if let Some(local) = self.traits.get(id) {
                    drop(inherited.insert(id.into(), local.clone()));
                }
                overlay.apply(id.into(), &mut inherited, &mut origins);
            }
        }
        for (id, values) in &inherited {
            self.record_inherited(id, values.keys());
        }
        self.traits.extend(inherited);
        self.inherit_members(&selected, &mut origins, None);
        self.mixins = direct_parents(parents);
        Ok(())
    }

    fn inherit_members(
        &mut self,
        selected: &[SelectedParents<'_>],
        origins: &mut TraitOrigins<'_>,
        mut index: Option<MemberIndex<'_, '_>>,
    ) {
        for selection in selected {
            self.inherit(selection, origins, index.as_mut());
        }
        self.infer_enum_values();
    }

    fn inherit(
        &mut self,
        selection: &SelectedParents<'_>,
        origins: &mut TraitOrigins<'_>,
        index: Option<&mut MemberIndex<'_, '_>>,
    ) {
        let id = selection.id;
        let local = &self.shapes[id];
        if !selection.parents.is_empty()
            && matches!(
                local,
                ResolvedShape::Service(_) | ResolvedShape::Operation(_)
            )
        {
            drop(self.introduced_bindings.insert(id.into(), local.clone()));
        }
        let mut member_traits = BTreeMap::<String, InheritedTraits<'_>>::new();
        let mut fields = Vec::new();
        let mut slots = HashMap::new();
        let mut suppliers = HashMap::new();
        for &parent in &selection.parents {
            let base = &self.shapes[parent];
            for field in base.members() {
                if select_member(&mut slots, &mut fields, field, str::is_empty) && index.is_some() {
                    let _ = suppliers.insert(field.name.as_str(), parent);
                }
                let source = format!("{parent}${}", field.name);
                let target = format!("{id}${}", field.name);
                let member = member_traits.entry(target).or_default();
                let values = self.traits.get(&source);
                // A later implicit string value supersedes an earlier explicit value.
                if matches!(
                    base,
                    ResolvedShape::Enum(rusty_smithy_ast::EnumKind::String, _)
                ) && !values.is_some_and(|traits| traits.contains_key(crate::ENUM_VALUE))
                {
                    drop(member.0.remove(crate::ENUM_VALUE));
                }
                if let Some(values) = values {
                    // A mixin member's index is invalid and stays on its declaration.
                    let inherited = values.iter().filter(|(id, _)| id.as_str() != IDX);
                    member.overlay(&source, inherited, origins);
                }
            }
        }
        if let Some(index) = index {
            index_effective_members(selection, local.members(), &suppliers, index);
        }
        for field in local.members() {
            let _ = select_member(&mut slots, &mut fields, field, str::is_empty);
        }
        let mut fields: Vec<_> = fields.into_iter().cloned().collect();
        // Preserve the slot for diagnostics without treating a disputed target as resolved.
        for name in &selection.conflicting_elisions {
            if let Some(&slot) = slots.get(name.as_str()) {
                fields[slot].target.clear();
            }
        }
        let (key, mut local) = self.shapes.remove_entry(id).unwrap();
        self.compose(&mut local, selection, fields);
        drop(self.shapes.insert(key, local));
        for (target, inherited) in member_traits {
            self.record_inherited(&target, inherited.0.keys());
            inherited.apply(target, &mut self.traits, origins);
        }
    }

    fn compose(
        &self,
        local: &mut ResolvedShape,
        selection: &SelectedParents<'_>,
        fields: Vec<ResolvedMember>,
    ) {
        match local {
            ResolvedShape::Service(local) => {
                let mut service = ResolvedService::default();
                for &parent in &selection.parents {
                    if let ResolvedShape::Service(base) = &self.shapes[parent] {
                        service.overlay(base);
                    }
                }
                service.overlay(local);
                *local = service;
            }
            ResolvedShape::Operation(operation) => {
                for &parent in &selection.parents {
                    if let ResolvedShape::Operation(base) = &self.shapes[parent] {
                        operation.errors.extend(base.errors.iter().cloned());
                    }
                }
            }
            ResolvedShape::Structure(members)
            | ResolvedShape::Enum(_, members)
            | ResolvedShape::List(members)
            | ResolvedShape::Map(members)
            | ResolvedShape::Union(members) => *members = fields,
            _ => {}
        }
    }
}
