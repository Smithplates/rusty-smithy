//! Only `with` edges participate in the dependency order, never data targets.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, btree_map::Entry};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Document, Emit, MetadataValue as Value,
    Model, ResolvedMember, ResolvedService, ResolvedShape, SourceRange, SpannedText, Traits,
    namespace, shapes,
    target::Resolver,
    traits::{Origin, Origins},
};

const MIXIN: &str = "smithy.api#mixin";
type Parents = BTreeMap<String, Vec<String>>;
pub(super) type SelectedParents<'a> = Vec<(&'a str, Vec<&'a str>)>;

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

pub(super) fn select_idl_parents<'a>(
    traits: &BTreeMap<String, Traits>,
    ordered: &[&'a str],
    parents: &'a Parents,
    declarations: &Declarations<'_>,
    files: &[(&str, &Document)],
    bindings: &[BTreeMap<&str, &SpannedText>],
    diagnostics: &mut Vec<Diagnostic>,
) -> SelectedParents<'a> {
    if ordered.is_empty() {
        return Vec::new();
    }
    let participants: HashSet<_> = parents.keys().chain(parents.values().flatten()).collect();
    // Member compatibility uses target identities before effective traits can
    // affect reference validation. The normal resolver reports those findings.
    let mut resolver = Resolver {
        declarations,
        model: Model {
            shapes: BTreeMap::new(),
            metadata: BTreeMap::new(),
            traits: BTreeMap::new(),
        },
        ordered: Vec::new(),
    };
    let mut local = HashMap::new();
    for (&(source, document), imports) in files.iter().zip(bindings) {
        let namespace = namespace(document);
        for shape in shapes(document) {
            let id = format!("{namespace}#{}", shape.name.value);
            if participants.contains(&id)
                && declarations
                    .get(&id)
                    .is_some_and(|d| std::ptr::eq(d.shape, shape))
            {
                let Ok(fields) = resolver.resolve_members(
                    source,
                    namespace,
                    imports,
                    shape.kind.members(),
                    &mut |_| Ok::<_, std::convert::Infallible>(()),
                );
                drop(local.insert(id, (shape.kind.keyword(), fields)));
            }
        }
    }
    let Ok(selected) = select_parents(
        traits,
        ordered,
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
    selected
}

fn select_parents<'a, 'm, E>(
    traits: &BTreeMap<String, Traits>,
    ordered: &[&'a str],
    parents: &'a Parents,
    shape: impl Fn(&str) -> Option<(&'static str, &'m [ResolvedMember])>,
    mut reject: impl FnMut(&str, usize, Kind) -> Result<(), E>,
) -> Result<SelectedParents<'a>, E> {
    let mut selected = Vec::with_capacity(ordered.len());
    let mut effective_members = HashMap::<&str, Vec<&ResolvedMember>>::new();
    for &id in ordered {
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
        let mut seen = HashSet::new();
        for (position, parent) in parents[id].iter().enumerate() {
            if !seen.insert(parent) {
                continue;
            }
            let Some((base_kind, base)) = shape(parent) else {
                reject(id, position, Kind::UnknownTarget(parent.clone()))?;
                continue;
            };
            if let Err(kind) = check_parent(parent, local_kind, base_kind, traits.get(parent)) {
                reject(id, position, kind)?;
                continue;
            }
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
        selected.push((id, accepted));
    }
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

fn check_parent(
    parent: &str,
    local_kind: &str,
    base_kind: &str,
    values: Option<&Traits>,
) -> Result<(), Kind> {
    if !values.is_some_and(|values| values.contains_key(MIXIN)) {
        return Err(Kind::NotAMixin(parent.into()));
    }
    if base_kind != local_kind {
        return Err(Kind::MixinKind(parent.into()));
    }
    Ok(())
}

// Operation and data targets depend on effective input, output and error traits.
pub(super) fn inherit_shape_traits(
    traits: &mut BTreeMap<String, Traits>,
    selected: &SelectedParents<'_>,
    origins: &mut TraitOrigins<'_>,
) {
    for (id, parents) in selected {
        let mut inherited = InheritedTraits::default();
        for &parent in parents {
            inherited.overlay(parent, inheritable(&traits[parent]), origins);
        }
        inherited.apply((*id).into(), traits, origins);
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
        let selected = select_parents(
            &self.traits,
            &ordered,
            parents,
            |id| {
                self.shapes
                    .get(id)
                    .map(|shape| (shape.keyword(), shape.members()))
            },
            |_, _, kind| Err(kind),
        )?;
        let applied = Origins::new();
        let mut origins = TraitOrigins::new(&applied);
        inherit_shape_traits(&mut self.traits, &selected, &mut origins);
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
                    member_traits
                        .entry(target)
                        .or_default()
                        .overlay(&source, values, origins);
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
