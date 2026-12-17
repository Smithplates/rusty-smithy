//! Expand compatible mixins in `with` order.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, btree_map::Entry};

use rusty_smithy_ast::{Document, is_valid_absolute_root_id};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, ImportBinding, MetadataValue as Value,
    Model, ResolvedMember, ResolvedService, ResolvedShape, Scope, ShapeId, SourceRange, Traits,
    indexes::{IDX, is_constructible_trait},
    shapes,
    traits::{Origin, Origins},
};

mod idl;
pub(super) use idl::select_idl_parents;

pub(super) const MIXIN: &str = "smithy.api#mixin";
type Parents = BTreeMap<String, Vec<String>>;
pub(super) struct SelectedParents<'a> {
    id: &'a str,
    parents: Vec<&'a str>,
    conflicting_elisions: Vec<String>,
}

pub(super) struct DependencyOrder<'a> {
    ordered: Vec<&'a str>,
    cyclic: HashSet<&'a str>,
    exclusions: HashMap<String, HashSet<String>>,
}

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
) -> Result<DependencyOrder<'_>, E> {
    let mut complete = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut has_cycle = false;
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
                        has_cycle = true;
                    }
                }
            } else {
                let _ = visiting.remove(*id);
                let _ = complete.insert(*id);
                ordered.push(*id);
                let _ = stack.pop();
            }
        }
    }
    let mut cyclic = HashSet::new();
    if has_cycle {
        let mut reverse = HashMap::<_, Vec<_>>::new();
        for (child, bases) in parents {
            for parent in bases {
                reverse
                    .entry(parent.as_str())
                    .or_default()
                    .push(child.as_str());
            }
        }
        crate::graph::visit_reverse(
            &ordered,
            &reverse,
            ordered.iter().copied().collect(),
            |component, is_cyclic| {
                if is_cyclic {
                    cyclic.extend(component.iter().copied());
                }
            },
        );
    }
    // Every back edge targets a cyclic parent. Skipping those parents keeps
    // the order valid while letting cyclic owners use their other parents.
    Ok(DependencyOrder {
        ordered,
        cyclic,
        exclusions: HashMap::new(),
    })
}

pub(super) fn index<'a, E>(
    parents: &'a Parents,
    declarations: &mut Declarations<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<DependencyOrder<'a>, E> {
    let order = order(parents, |id, position| {
        let declaration = &declarations[id];
        emit(Diagnostic {
            kind: Kind::MixinCycle(parents[id][position].clone()),
            primary: SourceRange::new(declaration.source, &declaration.shape.mixins[position].span),
            related: None,
        })
    })?;
    // `apply` and syntactic references can name an inherited member before
    // its traits and target have been resolved.
    for &id in &order.ordered {
        let names = inherited_member_origins(
            distinct_parents(&parents[id]).map(|(_, parent)| parent.as_str()),
            declarations,
            |parent, _| !order.cyclic.contains(parent),
        );
        if let Some(declaration) = declarations.get_mut(id) {
            declaration.inherited = names;
        }
    }
    Ok(order)
}

fn inherited_member_origins<'d, 'p>(
    parents: impl Iterator<Item = &'p str>,
    declarations: &Declarations<'d>,
    includes: impl Fn(&'p str, &str) -> bool,
) -> BTreeMap<&'d str, (&'d str, &'d rusty_smithy_ast::Member)> {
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

fn index_effective_members(
    selection: &SelectedParents<'_>,
    local: &[ResolvedMember],
    suppliers: &HashMap<&str, &str>,
    declarations: &mut Declarations<'_>,
) {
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
    Member(&'a ResolvedMember, &'a ResolvedMember),
}

type Fields<'a> = (&'static str, &'a [ResolvedMember]);

fn select_shape<'a, 'm, 'o, E>(
    id: &'a str,
    parents: &'a [String],
    local: Fields<'m>,
    (order, is_unresolved): (&DependencyOrder<'_>, fn(&str) -> bool),
    shape: impl Fn(&str) -> Option<(Fields<'m>, Option<&'m Traits>)>,
    origins: &TraitOrigins<'o>,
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
    let mut selection = SelectedParents {
        id,
        parents: Vec::new(),
        conflicting_elisions: Vec::new(),
    };
    let mut inherited_traits = InheritedTraits::default();
    for (position, parent) in distinct_parents(parents) {
        if order.cyclic.contains(parent.as_str()) {
            continue;
        }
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
                return Some(ParentError::Member(members[slot], field));
            }
            targets
                .get(name)
                .filter(|local| conflicts(field, local))
                .map(|local| ParentError::Member(field, local))
        }) {
            selection
                .conflicting_elisions
                .extend(reject(position, error)?);
            continue;
        }
        selection.parents.push(parent.as_str());
        if let Some(local) = order.exclusions.get(parent) {
            let inherited = values
                .iter()
                .filter(|(id, _)| id.as_str() != MIXIN && !local.contains(*id));
            inherited_traits.overlay(parent, inherited, origins);
        }
        for field in fields {
            let _ = select_member(&mut slots, &mut members, field, is_unresolved);
        }
    }
    for field in local {
        let _ = select_member(&mut slots, &mut members, field, is_unresolved);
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
        self.inherited
            .get(target)
            .and_then(|traits| traits.get(id).copied())
            .or_else(|| self.applied.get(target)?.get(id))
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
                .filter(|(id, value)| is_constructible_trait(id, value))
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
        let local = origins.applied.get(&target);
        let mut locations = BTreeMap::new();
        for (id, (value, origin)) in self.0 {
            match values.entry(id) {
                Entry::Vacant(entry) => {
                    if let Some(origin) = origin {
                        let _ = locations.insert(entry.key().clone(), origin);
                    }
                    let _ = entry.insert(value);
                }
                Entry::Occupied(entry) => {
                    // Keep the synthetic value and use the inherited marker's source span.
                    if let Some(origin) = origin.filter(|origin| !origin.is_synthetic)
                        && local
                            .and_then(|traits| traits.get(entry.key()))
                            .is_some_and(|origin| origin.is_synthetic)
                    {
                        let _ = locations.insert(entry.key().clone(), origin);
                    }
                }
            }
        }
        if !locations.is_empty() {
            drop(origins.inherited.insert(target, locations));
        }
    }
}

impl DependencyOrder<'_> {
    pub(super) fn check_idl_mixins<E>(
        &mut self,
        traits: &BTreeMap<String, Traits>,
        origins: &Origins,
        emit: &mut Emit<'_, E>,
    ) -> Result<BTreeSet<String>, E> {
        let mut invalid_mixins = BTreeSet::new();
        self.validate_mixins(traits, |id, kind| {
            let _ = invalid_mixins.insert(id.to_owned());
            emit(Diagnostic {
                kind,
                primary: origins[id][MIXIN].first.clone(),
                related: None,
            })
        })?;
        Ok(invalid_mixins)
    }

    pub(super) fn validate_mixins<E>(
        &mut self,
        traits: &BTreeMap<String, Traits>,
        mut invalid: impl FnMut(&str, Kind) -> Result<(), E>,
    ) -> Result<(), E> {
        for (id, applied) in traits {
            if let Some(config) = applied.get(MIXIN) {
                match local_traits(config, applied) {
                    Ok(local) => {
                        drop(self.exclusions.insert(id.clone(), local));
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
        Ok(())
    }
}

pub(super) fn incomplete_mixins<'a>(
    parents: &'a Parents,
    selected: &[SelectedParents<'a>],
) -> BTreeSet<&'a str> {
    let mut incomplete = BTreeSet::new();
    for &SelectedParents {
        id,
        parents: ref accepted,
        ..
    } in selected
    {
        if distinct_parents(&parents[id]).count() != accepted.len()
            || accepted.iter().any(|parent| incomplete.contains(parent))
        {
            let _ = incomplete.insert(id);
        }
    }
    incomplete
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

impl Model {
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
    /// Returns the first cycle, invalid mixin trait, missing definition, private or incompatible mixin.
    pub fn expand_mixins(&mut self, parents: &BTreeMap<String, Vec<String>>) -> Result<(), Kind> {
        let mut order = order(parents, |id, pos| {
            Err(Kind::MixinCycle(parents[id][pos].clone()))
        })?;
        order.validate_mixins(&self.traits, |_, kind| Err(kind))?;
        let applied = Origins::new();
        let mut origins = TraitOrigins::new(&applied);
        let mut selected = Vec::new();
        let mut inherited = BTreeMap::new();
        let mut effective = HashMap::<_, Vec<_>>::new();
        for &id in &order.ordered {
            let local = self
                .shapes
                .get(id)
                .ok_or_else(|| Kind::UnknownTarget(id.into()))?;
            let (selection, fields, overlay) = select_shape(
                id,
                &parents[id],
                (local.keyword(), local.members()),
                (&order, |_| false),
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
                &origins,
                |_, error| {
                    Err(match error {
                        ParentError::Target(kind) => kind,
                        ParentError::Member(field, _) => {
                            Kind::MixinConflict(format!("{id}${}", field.name))
                        }
                    })
                },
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
        self.traits.extend(inherited);
        self.inherit_members(&selected, &mut origins, None);
        Ok(())
    }

    pub(super) fn inherit_members(
        &mut self,
        selected: &[SelectedParents<'_>],
        origins: &mut TraitOrigins<'_>,
        mut declarations: Option<&mut Declarations<'_>>,
    ) {
        for selection in selected {
            self.inherit(selection, origins, declarations.as_deref_mut());
        }
        self.infer_enum_values();
    }

    fn inherit(
        &mut self,
        selection: &SelectedParents<'_>,
        origins: &mut TraitOrigins<'_>,
        declarations: Option<&mut Declarations<'_>>,
    ) {
        let id = selection.id;
        let local = &self.shapes[id];
        let mut member_traits = BTreeMap::<String, InheritedTraits<'_>>::new();
        let mut fields = Vec::new();
        let mut errors = BTreeSet::new();
        let mut service = ResolvedService::default();
        let mut slots = HashMap::new();
        let mut suppliers = HashMap::new();
        for &parent in &selection.parents {
            let base = &self.shapes[parent];
            if let ResolvedShape::Operation(operation) = base {
                errors.extend(operation.errors.iter().cloned());
            } else if let ResolvedShape::Service(base) = base {
                service.overlay(base);
            }
            for field in base.members() {
                if select_member(&mut slots, &mut fields, field, str::is_empty)
                    && declarations.is_some()
                {
                    let _ = suppliers.insert(field.name.as_str(), parent);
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
                    // A mixin member's index is invalid and stays on its declaration.
                    let inherited = values.iter().filter(|(id, _)| id.as_str() != IDX);
                    member_traits
                        .entry(target)
                        .or_default()
                        .overlay(&source, inherited, origins);
                }
            }
        }
        if let Some(declarations) = declarations {
            index_effective_members(selection, local.members(), &suppliers, declarations);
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
    }
}
