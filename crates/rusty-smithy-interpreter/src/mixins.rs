//! Only `with` edges participate in the dependency order, never data targets.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap, HashSet, btree_map::Entry},
    convert::Infallible,
};

use rusty_smithy_ast::Target;

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Document, Emit, MetadataValue as Value,
    Model, ResolvedMember, ResolvedService, ResolvedShape, SourceRange, SpannedText, Traits,
    indexes::{IDX, INDEXED, is_valid_indexed_value},
    namespace, shapes,
    target::Resolver,
    traits::{Origin, Origins},
};

pub(super) const MIXIN: &str = "smithy.api#mixin";
type Parents = BTreeMap<String, Vec<String>>;
pub(super) struct SelectedParents<'a> {
    id: &'a str,
    parents: Vec<&'a str>,
    conflicting_elisions: Vec<String>,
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
        index_members(
            id,
            distinct_parents(&parents[id]).map(|(_, parent)| parent.as_str()),
            declarations,
        );
    }
    Ok(ordered)
}

pub(super) fn index_selected_members(
    selected: &[SelectedParents<'_>],
    declarations: &mut Declarations<'_>,
) {
    for selection in selected {
        index_members(
            selection.id,
            selection.parents.iter().copied(),
            declarations,
        );
    }
}

fn index_members<'a>(
    id: &'a str,
    parents: impl Iterator<Item = &'a str>,
    declarations: &mut Declarations<'_>,
) {
    let mut names = BTreeMap::new();
    for parent in parents {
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

pub(super) fn select_idl_parents<'a>(
    resolver: &mut Resolver<'_, '_>,
    ordered: &[&'a str],
    parents: &'a Parents,
    files: &[(&str, &Document)],
    bindings: &[BTreeMap<&str, &SpannedText>],
    origins: &mut TraitOrigins<'_>,
) -> (Vec<SelectedParents<'a>>, Vec<Diagnostic>) {
    if ordered.is_empty() {
        return (Vec::new(), Vec::new());
    }
    // Resolve member identities without committing generated shapes or diagnostics.
    let mut preview = Resolver {
        declarations: resolver.declarations,
        model: Model {
            shapes: resolver.model.shapes.clone(),
            metadata: BTreeMap::new(),
            traits: resolver.model.traits.clone(),
        },
        ordered: Vec::new(),
    };
    let participants: HashSet<_> = parents.keys().chain(parents.values().flatten()).collect();
    let local = preview_members(&mut preview, files, bindings, &participants);
    let (mut selected, mut diagnostics, mut inherited) = select_idl(
        &resolver.model.traits,
        ordered,
        parents,
        resolver.declarations,
        origins,
        &local,
    );
    // Effective markers can invalidate a member or resource target that was
    // usable with just its direct traits. Recheck compatibility with those markers.
    if inherited.iter().any(|(id, traits)| {
        [
            "smithy.api#private",
            "smithy.api#trait",
            "smithy.api#input",
            "smithy.api#output",
        ]
        .iter()
        .any(|marker| {
            traits.contains_key(*marker)
                && !resolver
                    .model
                    .traits
                    .get(id)
                    .is_some_and(|local| local.contains_key(*marker))
        })
    }) {
        preview.model.traits.extend(inherited);
        origins.inherited.clear();
        let local = preview_members(&mut preview, files, bindings, &participants);
        (selected, diagnostics, inherited) = select_idl(
            &resolver.model.traits,
            ordered,
            parents,
            resolver.declarations,
            origins,
            &local,
        );
    }
    resolver.model.traits.extend(inherited);
    (selected, diagnostics)
}

fn preview_members<'a>(
    preview: &mut Resolver<'a, '_>,
    files: &[(&'a str, &'a Document)],
    bindings: &[BTreeMap<&str, &SpannedText>],
    participants: &HashSet<&String>,
) -> HashMap<String, (&'static str, Vec<ResolvedMember>)> {
    let mut local = HashMap::new();
    for (&(source, document), imports) in files.iter().zip(bindings) {
        let namespace = namespace(document);
        for shape in shapes(document) {
            let id = format!("{namespace}#{}", shape.name.value);
            if participants.contains(&id)
                && preview
                    .declarations
                    .get(&id)
                    .is_some_and(|d| std::ptr::eq(d.shape, shape))
            {
                let Ok(fields) =
                    preview.resolve_members(source, namespace, imports, shape, &id, &mut |_| {
                        Ok::<_, Infallible>(())
                    });
                drop(local.insert(id, (shape.kind.keyword(), fields)));
            }
        }
    }
    local
}

fn select_idl<'a>(
    traits: &BTreeMap<String, Traits>,
    ordered: &[&'a str],
    parents: &'a Parents,
    declarations: &Declarations<'_>,
    origins: &mut TraitOrigins<'_>,
    local: &HashMap<String, (&'static str, Vec<ResolvedMember>)>,
) -> (
    Vec<SelectedParents<'a>>,
    Vec<Diagnostic>,
    BTreeMap<String, Traits>,
) {
    let mut diagnostics = Vec::new();
    let Ok((selected, inherited)) = select_parents(
        traits,
        origins,
        ordered,
        parents,
        str::is_empty,
        |id| {
            local
                .get(id)
                .map(|(kind, fields)| (*kind, fields.as_slice()))
        },
        |id, position, kind| {
            let declaration = &declarations[id];
            let parent = &parents[id][position];
            let (kind, span) = match kind {
                ParentError::Target(kind) => (kind, &declaration.shape.mixins[position].span),
                ParentError::Member(first, second) => {
                    let name = &first.name;
                    let elision = declaration
                        .shape
                        .kind
                        .members()
                        .iter()
                        .find(|m| m.name.value == *name)
                        .map(|m| &m.target);
                    match elision {
                        Some(Target::Elided(span)) => (
                            Kind::ConflictingElision {
                                member: name.clone(),
                                first: first.target.clone(),
                                second: second.target.clone(),
                            },
                            span,
                        ),
                        _ => (
                            Kind::MixinConflict(format!("{id}${name}")),
                            &declaration.shape.mixins[position].span,
                        ),
                    }
                }
            };
            let elision = match &kind {
                Kind::ConflictingElision { member, .. } => Some(member.clone()),
                _ => None,
            };
            diagnostics.push(Diagnostic {
                kind,
                primary: SourceRange::new(declaration.source, span),
                related: declarations
                    .get(parent)
                    .map(|d| SourceRange::new(d.source, &d.shape.name.span)),
            });
            Ok::<_, Infallible>(elision)
        },
    );
    (selected, diagnostics, inherited)
}

enum ParentError<'a> {
    Target(Kind),
    Member(&'a ResolvedMember, &'a ResolvedMember),
}

// Resolve root traits in dependency order: inherited privacy determines edge
// eligibility, and effective I/O and error traits are needed for target resolution.
fn select_parents<'a, 'm, E>(
    traits: &BTreeMap<String, Traits>,
    origins: &mut TraitOrigins<'_>,
    ordered: &[&'a str],
    parents: &'a Parents,
    is_unresolved: impl Fn(&str) -> bool,
    shape: impl Fn(&str) -> Option<(&'static str, &'m [ResolvedMember])>,
    mut reject: impl FnMut(&str, usize, ParentError<'m>) -> Result<Option<String>, E>,
) -> Result<(Vec<SelectedParents<'a>>, BTreeMap<String, Traits>), E> {
    let mut selected = Vec::with_capacity(ordered.len());
    let mut effective_members = HashMap::<&str, Vec<&ResolvedMember>>::new();
    let mut effective_traits = BTreeMap::new();
    let conflicts = |a: &ResolvedMember, b: &ResolvedMember| {
        a.target != b.target && !is_unresolved(&a.target) && !is_unresolved(&b.target)
    };
    for &id in ordered {
        let Some((local_kind, local)) = shape(id) else {
            drop(reject(
                id,
                0,
                ParentError::Target(Kind::UnknownTarget(id.into())),
            )?);
            continue;
        };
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
        for (position, parent) in distinct_parents(&parents[id]) {
            let Some((base_kind, base)) = shape(parent) else {
                drop(reject(
                    id,
                    position,
                    ParentError::Target(Kind::UnknownTarget(parent.clone())),
                )?);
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
                    drop(reject(id, position, ParentError::Target(kind))?);
                    continue;
                }
            };
            let fields = effective_members
                .entry(parent.as_str())
                .or_insert_with(|| base.iter().collect());
            if let Some(error) = fields.iter().find_map(|&field| {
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
                    .extend(reject(id, position, error)?);
                continue;
            }
            selection.parents.push(parent.as_str());
            inherited_traits.overlay(parent, inheritable(values), origins);
            for &field in fields.iter() {
                select_member(&mut slots, &mut members, field, &is_unresolved);
            }
        }
        for field in local {
            select_member(&mut slots, &mut members, field, &is_unresolved);
        }
        members.retain(|field| !selection.conflicting_elisions.contains(&field.name));
        drop(effective_members.insert(id, members));
        // Stage root overlays until selection succeeds in the fail-fast path.
        if !inherited_traits.0.is_empty() {
            if let Some(local) = traits.get(id) {
                drop(effective_traits.insert(id.into(), local.clone()));
            }
            inherited_traits.apply(id.into(), &mut effective_traits, origins);
        }
        selected.push(selection);
    }
    Ok((selected, effective_traits))
}

fn select_member<'a>(
    slots: &mut HashMap<&'a str, usize>,
    members: &mut Vec<&'a ResolvedMember>,
    field: &'a ResolvedMember,
    is_unresolved: impl Fn(&str) -> bool,
) {
    let slot = *slots.entry(&field.name).or_insert(members.len());
    if slot == members.len() {
        members.push(field);
    } else if is_unresolved(&members[slot].target) {
        members[slot] = field;
    }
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
        let ordered = order(parents, |id, pos| {
            Err(Kind::MixinCycle(parents[id][pos].clone()))
        })?;
        let applied = Origins::new();
        let mut origins = TraitOrigins::new(&applied);
        let (selected, inherited) = select_parents(
            &self.traits,
            &mut origins,
            &ordered,
            parents,
            |_| false,
            |id| {
                self.shapes
                    .get(id)
                    .map(|shape| (shape.keyword(), shape.members()))
            },
            |id, _, error| {
                Err(match error {
                    ParentError::Target(kind) => kind,
                    ParentError::Member(field, _) => {
                        Kind::MixinConflict(format!("{id}${}", field.name))
                    }
                })
            },
        )?;
        self.traits.extend(inherited);
        self.inherit_members(&selected, &mut origins);
        Ok(())
    }

    pub(super) fn inherit_members(
        &mut self,
        selected: &[SelectedParents<'_>],
        origins: &mut TraitOrigins<'_>,
    ) {
        for selection in selected {
            self.inherit(selection, origins);
        }
        self.infer_enum_values();
    }

    fn inherit(&mut self, selection: &SelectedParents<'_>, origins: &mut TraitOrigins<'_>) {
        let id = selection.id;
        let local = &self.shapes[id];
        let mut member_traits = BTreeMap::<String, InheritedTraits<'_>>::new();
        let mut fields = Vec::new();
        let mut errors = BTreeSet::new();
        let mut service = ResolvedService::default();
        let mut slots = HashMap::new();
        for &parent in &selection.parents {
            let base = &self.shapes[parent];
            if let ResolvedShape::Operation(operation) = base {
                errors.extend(operation.errors.iter().cloned());
            } else if let ResolvedShape::Service(base) = base {
                service.overlay(base);
            }
            for field in base.members() {
                select_member(&mut slots, &mut fields, field, str::is_empty);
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
        for field in local.members() {
            select_member(&mut slots, &mut fields, field, str::is_empty);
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
