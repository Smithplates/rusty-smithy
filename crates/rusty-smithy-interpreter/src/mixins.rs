//! Only `with` edges participate in the dependency order, never data targets.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, btree_map::Entry};

use rusty_smithy_ast::{Document, is_valid_absolute_root_id};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, ImportBinding, MetadataValue as Value,
    Model, ResolvedMember, ResolvedService, ResolvedShape, Scope, ShapeId, SourceRange, Traits,
    indexes::{IDX, is_constructible_trait},
    namespace, shapes, target,
    traits::{Origin, Origins},
};

pub(super) const MIXIN: &str = "smithy.api#mixin";
type Parents = BTreeMap<String, Vec<String>>;
type SelectedParents<'a> = Vec<(&'a str, Vec<&'a str>)>;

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
        crate::graph::add_cyclic_nodes(
            &ordered,
            &reverse,
            ordered.iter().copied().collect(),
            &mut cyclic,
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
        let mut locations = BTreeMap::new();
        for (_, parent) in distinct_parents(&parents[id]) {
            if !order.cyclic.contains(parent.as_str())
                && let Some(base) = declarations.get(parent)
            {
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
    Ok(order)
}

pub(super) fn select_idl_parents<'a>(
    traits: &mut BTreeMap<String, Traits>,
    order: &DependencyOrder<'a>,
    parents: &'a Parents,
    declarations: &Declarations<'_>,
    files: &[(&str, &Document)],
    bindings: &[BTreeMap<&str, ImportBinding<'_>>],
    origins: &mut TraitOrigins<'_>,
) -> (SelectedParents<'a>, Vec<Diagnostic>) {
    if order.ordered.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let participants: HashSet<_> = parents.keys().chain(parents.values().flatten()).collect();
    let mut local = HashMap::new();
    for (&(_, document), imports) in files.iter().zip(bindings) {
        let namespace = namespace(document);
        let scope = Scope::File { namespace, imports };
        for shape in shapes(document) {
            let id = format!("{namespace}#{}", shape.name.value);
            if participants.contains(&id)
                && declarations
                    .get(&id)
                    .is_some_and(|d| std::ptr::eq(d.shape, shape))
            {
                let fields: Vec<_> = shape
                    .kind
                    .members()
                    .iter()
                    .filter_map(|member| {
                        let target =
                            target::identity(&member.target, namespace, scope, declarations, 0)?;
                        Some(ResolvedMember {
                            name: member.name.value.clone(),
                            target,
                        })
                    })
                    .collect();
                drop(local.insert(id, (shape.kind.keyword(), fields)));
            }
        }
    }
    let mut diagnostics = Vec::new();
    let Ok(selected) = select_parents(
        traits,
        origins,
        order,
        parents,
        |id| {
            local
                .get(id)
                .map(|(kind, fields)| (*kind, fields.as_slice()))
        },
        |id, position, kind| {
            let declaration = &declarations[id];
            let parent = &parents[id][position];
            diagnostics.push(Diagnostic {
                kind,
                primary: SourceRange::new(
                    declaration.source,
                    &declaration.shape.mixins[position].span,
                ),
                related: declarations
                    .get(parent)
                    .map(|d| SourceRange::new(d.source, &d.shape.name.span)),
            });
            Ok::<_, std::convert::Infallible>(())
        },
    );
    (selected, diagnostics)
}

// Resolve root traits in dependency order: inherited privacy determines edge
// eligibility, and effective I/O and error traits are needed for target resolution.
fn select_parents<'a, 'm, E>(
    traits: &mut BTreeMap<String, Traits>,
    origins: &mut TraitOrigins<'_>,
    order: &DependencyOrder<'a>,
    parents: &'a Parents,
    shape: impl Fn(&str) -> Option<(&'static str, &'m [ResolvedMember])>,
    mut reject: impl FnMut(&str, usize, Kind) -> Result<(), E>,
) -> Result<SelectedParents<'a>, E> {
    let mut selected = Vec::with_capacity(order.ordered.len());
    let mut effective_members = HashMap::<&str, Vec<&ResolvedMember>>::new();
    let mut effective_traits = BTreeMap::new();
    for &id in &order.ordered {
        let Some((local_kind, local)) = shape(id) else {
            reject(id, 0, Kind::UnknownTarget(id.into()))?;
            continue;
        };
        let mut targets: HashMap<_, _> = local
            .iter()
            .map(|field| (field.name.as_str(), field.target.as_str()))
            .collect();
        let mut inherited = HashSet::new();
        let mut members = Vec::new();
        let mut accepted = Vec::new();
        let mut inherited_traits = InheritedTraits::default();
        for (position, parent) in distinct_parents(&parents[id]) {
            if order.cyclic.contains(parent.as_str()) {
                continue;
            }
            let Some((base_kind, base)) = shape(parent) else {
                reject(id, position, Kind::UnknownTarget(parent.clone()))?;
                continue;
            };
            let values = match check_parent(
                id,
                local_kind,
                parent,
                base_kind,
                effective_traits.get(parent).or_else(|| traits.get(parent)),
            ) {
                Ok(values) => values,
                Err(kind) => {
                    reject(id, position, kind)?;
                    continue;
                }
            };
            let fields = effective_members
                .entry(parent.as_str())
                .or_insert_with(|| base.iter().collect());
            if let Some(field) = fields.iter().find(|field| {
                targets
                    .get(field.name.as_str())
                    .is_some_and(|&target| target != field.target)
            }) {
                reject(
                    id,
                    position,
                    Kind::MixinConflict(format!("{id}${}", field.name)),
                )?;
                continue;
            }
            accepted.push(parent.as_str());
            if let Some(local) = order.exclusions.get(parent) {
                let inherited = values
                    .iter()
                    .filter(|(id, _)| id.as_str() != MIXIN && !local.contains(*id));
                inherited_traits.overlay(parent, inherited, origins);
            }
            for &field in fields.iter() {
                if inherited.insert(field.name.as_str()) {
                    let _ = targets.insert(&field.name, &field.target);
                    members.push(field);
                }
            }
        }
        members.extend(
            local
                .iter()
                .filter(|field| !inherited.contains(field.name.as_str())),
        );
        drop(effective_members.insert(id, members));
        // Stage root overlays until selection succeeds in the fail-fast path.
        if !inherited_traits.0.is_empty() {
            if let Some(local) = traits.get(id) {
                drop(effective_traits.insert(id.into(), local.clone()));
            }
            inherited_traits.apply(id.into(), &mut effective_traits, origins);
        }
        selected.push((id, accepted));
    }
    traits.extend(effective_traits);
    Ok(selected)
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
    selected: &SelectedParents<'a>,
) -> BTreeSet<&'a str> {
    let mut incomplete = BTreeSet::new();
    for &(id, ref accepted) in selected {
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
        let selected = select_parents(
            &mut self.traits,
            &mut origins,
            &order,
            parents,
            |id| {
                self.shapes
                    .get(id)
                    .map(|shape| (shape.keyword(), shape.members()))
            },
            |_, _, kind| Err(kind),
        )?;
        self.inherit_members(&selected, &mut origins);
        Ok(())
    }

    pub(super) fn inherit_members(
        &mut self,
        selected: &SelectedParents<'_>,
        origins: &mut TraitOrigins<'_>,
    ) {
        for (id, parents) in selected {
            self.inherit(id, parents, origins);
        }
        self.infer_enum_values();
    }

    fn inherit(&mut self, id: &str, parents: &[&str], origins: &mut TraitOrigins<'_>) {
        let local = &self.shapes[id];
        let mut member_traits = BTreeMap::<String, InheritedTraits<'_>>::new();
        let mut fields = Vec::<ResolvedMember>::new();
        let mut errors = BTreeSet::new();
        let mut service = ResolvedService::default();
        let mut seen = HashSet::new();
        for &parent in parents {
            let base = &self.shapes[parent];
            if let ResolvedShape::Operation(operation) = base {
                errors.extend(operation.errors.iter().cloned());
            } else if let ResolvedShape::Service(base) = base {
                service.overlay(base);
            }
            for field in base.members() {
                if seen.insert(field.name.as_str()) {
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
                    // A mixin member's index is invalid and stays on its declaration.
                    let inherited = values.iter().filter(|(id, _)| id.as_str() != IDX);
                    member_traits
                        .entry(target)
                        .or_default()
                        .overlay(&source, inherited, origins);
                }
            }
        }
        fields.extend(
            local
                .members()
                .iter()
                .filter(|field| !seen.contains(field.name.as_str()))
                .cloned(),
        );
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
