//! Only `with` edges participate in the dependency order, never data targets.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;

use rusty_smithy_ast::{EnumKind, Target, is_valid_absolute_root_id};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, IntroducedBindings,
    MetadataValue as Value, Model, ResolvedMember, ResolvedService, ResolvedShape, SourceRange,
    Traits, ValidationSources, defaults,
    indexes::{IDX, is_constructible_trait},
    operation, prelude,
    reconcile::{MixinRejections, Rejections},
    schema::{CONSTRAINTS, GapNodes},
    traits::{Origin, Relationships},
};

mod local;
pub(super) use local::{DefaultGroup, DefaultSelection, LocalMixins, Occurrences};

pub(super) const MIXIN: &str = "smithy.api#mixin";
pub(super) type Parents<'a> = BTreeMap<&'a str, Vec<Parent<'a>>>;
pub(super) type Exclusions = HashMap<String, MixinMarker>;

pub(super) enum MixinMarker {
    Valid(HashSet<String>),
    Invalid,
    Unresolved,
}
// A failed application participates in precedence without supplying a value.
type InheritedTraits<'a> = BTreeMap<&'a str, Option<Candidate<'a>>>;

struct Candidate<'a> {
    value: Option<&'a Value>,
    location: Option<&'a Origin>,
    incomplete: bool,
}

pub(super) struct Parent<'a> {
    pub(super) id: &'a str,
    pub(super) position: usize,
    cyclic: bool,
    pub(super) blocks_markers: bool,
}

pub(super) fn unique_parents(raw: &BTreeMap<String, Vec<String>>) -> Parents<'_> {
    raw.iter()
        .map(|(id, parents)| {
            let edges = distinct(parents, |_| false);
            (id.as_str(), edges)
        })
        .collect()
}

pub(super) fn direct_parents(parents: &Parents<'_>) -> BTreeMap<String, Vec<String>> {
    parents
        .iter()
        .filter(|(_, edges)| !edges.is_empty())
        .map(|(&id, edges)| {
            (
                id.to_owned(),
                edges.iter().map(|edge| edge.id.to_owned()).collect(),
            )
        })
        .collect()
}

pub(super) fn distinct(parents: &[String], is_cyclic: impl Fn(&str) -> bool) -> Vec<Parent<'_>> {
    let mut seen = HashSet::new();
    parents
        .iter()
        .enumerate()
        .filter_map(|(position, parent)| {
            seen.insert(parent).then_some(Parent {
                id: parent,
                position,
                cyclic: is_cyclic(parent),
                blocks_markers: false,
            })
        })
        .collect()
}

pub(super) fn has_same_parents(first: Option<&[Parent<'_>]>, other: &[Parent<'_>]) -> bool {
    first
        .into_iter()
        .flatten()
        .map(|parent| parent.id)
        .eq(other.iter().map(|parent| parent.id))
}

pub(super) fn cyclic_parent_ids<'a>(parents: &Parents<'a>) -> HashSet<&'a str> {
    parents
        .values()
        .flatten()
        .filter(|parent| parent.cyclic)
        .map(|parent| parent.id)
        .collect()
}

fn order<'a, E>(
    parents: &mut Parents<'a>,
    mut cycle: impl FnMut(&str, &Parent<'_>) -> Result<(), E>,
) -> Result<Vec<&'a str>, E> {
    let mut complete = BTreeSet::new();
    let mut visiting = BTreeSet::new();
    let mut has_cycle = false;
    let mut ordered = Vec::new();
    for &start in parents.keys() {
        if complete.contains(start) {
            continue;
        }
        let mut stack = vec![(start, 0)];
        let _ = visiting.insert(start);
        while let Some((id, next)) = stack.last_mut() {
            if let Some(parent) = parents[*id].get(*next) {
                *next += 1;
                if parents.contains_key(parent.id) && !complete.contains(parent.id) {
                    if visiting.insert(parent.id) {
                        stack.push((parent.id, 0));
                    } else {
                        cycle(id, parent)?;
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
    if has_cycle {
        let mut reverse = HashMap::<_, Vec<_>>::new();
        for (&child, bases) in parents.iter() {
            for parent in bases {
                reverse.entry(parent.id).or_default().push(child);
            }
        }
        let mut cyclic = HashSet::<&str>::new();
        crate::graph::walk_components(
            &ordered,
            &reverse,
            ordered.iter().copied().collect(),
            |component, is_cycle| {
                if is_cycle {
                    cyclic.extend(component.iter().copied());
                }
            },
        );
        // Skip cyclic parents, but keep independent parents of cyclic owners.
        for parent in parents.values_mut().flatten() {
            parent.cyclic = cyclic.contains(parent.id);
        }
    }
    Ok(ordered)
}

pub(super) fn index<'a, E>(
    parents: &mut Parents<'a>,
    declarations: &mut Declarations<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<Vec<&'a str>, E> {
    let ordered = order(parents, |id, parent| {
        let declaration = &declarations[id];
        emit(Diagnostic {
            kind: Kind::MixinCycle(parent.id.into()),
            primary: SourceRange::new(
                declaration.source,
                &declaration.shape.mixins[parent.position].span,
            ),
            related: None,
        })
    })?;
    // `apply` and syntactic references can name an inherited member before
    // its traits and target have been resolved.
    let _ = index_members(&ordered, parents, declarations, false, |_, _, _| {
        ParentStatus::Accepted
    });
    Ok(ordered)
}

pub(super) fn inherited_names<'a>(
    parents: &[Parent<'_>],
    declarations: &Declarations<'a>,
    status: impl Fn(&str, &str) -> ParentStatus,
) -> (HashSet<&'a str>, bool) {
    let mut names = HashSet::new();
    let mut unknown = false;
    for parent in parents {
        if parent.cyclic {
            continue;
        }
        let Some(base) = declarations.get(parent.id) else {
            unknown |= !crate::is_prelude_id(parent.id);
            continue;
        };
        match status(parent.id, base.shape.kind.keyword()) {
            ParentStatus::Unresolved => unknown = true,
            ParentStatus::Rejected => {}
            ParentStatus::Accepted => {
                unknown |= base.has_unknown_ancestor;
                names.extend(base.inherited.iter().copied());
                names.extend(base.members.keys().copied());
            }
        }
    }
    (names, unknown)
}

pub(super) enum ParentStatus {
    Accepted,
    Rejected,
    Unresolved,
}

fn index_members(
    ordered: &[&str],
    parents: &Parents<'_>,
    declarations: &mut Declarations<'_>,
    only_remove: bool,
    status: impl Fn(&str, &str, &Declarations<'_>) -> ParentStatus,
) -> bool {
    let mut changed = false;
    for &id in ordered {
        let (mut names, has_unknown_ancestor) =
            inherited_names(&parents[id], declarations, |p, _| {
                status(id, p, declarations)
            });
        if let Some(declaration) = declarations.get_mut(id) {
            if only_remove {
                names.retain(|name| declaration.inherited.contains(name));
            }
            changed |= declaration.inherited != names;
            declaration.inherited = names;
            declaration.has_unknown_ancestor = has_unknown_ancestor;
        }
    }
    changed
}

pub(super) struct Reconciliation<'a, 'b> {
    rounds: usize,
    max_depth: usize,
    members: Vec<HashSet<&'a str>>,
    eligibility: HashMap<&'b str, bool>,
    pub(super) only_remove: bool,
}

impl<'a, 'b> Reconciliation<'a, 'b> {
    pub(super) fn new(declarations: &Declarations<'_>, roots: usize) -> Self {
        // An acyclic dependency path visits each candidate slot and each
        // root's trait eligibility at most once. Independent cycles can have
        // a very long combined period, so do not wait for them to synchronize.
        let slots: usize = declarations.values().map(|d| d.inherited.len()).sum();
        Self {
            rounds: 0,
            max_depth: slots + roots,
            members: Vec::new(),
            eligibility: HashMap::new(),
            only_remove: false,
        }
    }

    // Compare against one checkpoint, doubling the interval between snapshots.
    // A repeated state proves a cycle; a long chain alone does not.
    pub(super) fn record(
        &mut self,
        ordered: &[&str],
        declarations: &Declarations<'a>,
        eligible: &HashMap<&'b str, bool>,
    ) {
        if self.only_remove {
            return;
        }
        self.rounds += 1;
        let members = ordered.iter().map(|id| &declarations[*id].inherited);
        if self.rounds >= self.max_depth
            || (self.rounds > 1
                && self.eligibility == *eligible
                && members.clone().eq(&self.members))
        {
            self.only_remove = true;
        } else if self.rounds.is_power_of_two() {
            self.members = members.cloned().collect();
            self.eligibility.clone_from(eligible);
        }
    }
}

pub(super) fn reconcile_members(
    ordered: &[&str],
    parents: &Parents<'_>,
    declarations: &mut Declarations<'_>,
    traits: &BTreeMap<String, Traits>,
    exclusions: &Exclusions,
    state: &Reconciliation<'_, '_>,
) -> bool {
    // Losing inherited privacy can restore the last rejected edge on a retry.
    // Refresh both names and unknown ancestry even when all parents qualify.
    index_members(
        ordered,
        parents,
        declarations,
        state.only_remove,
        |id, parent, declarations| {
            parent_status(
                id,
                declarations[id].shape.kind.keyword(),
                parent,
                declarations[parent].shape.kind.keyword(),
                traits.get(parent),
                exclusions,
            )
        },
    )
}

#[derive(Default)]
pub(super) struct Inheritance<'a> {
    parents: Vec<&'a str>,
    declarations: Vec<ResolvedMember>,
    // Position among accepted parents where the last unresolved parent would appear.
    last_missing_parent: Option<usize>,
    ambiguous: HashSet<String>,
    inaccessible: HashSet<String>,
}

pub(super) struct Expansion<'a> {
    pub(super) local_mixins: LocalMixins<'a>,
    pub(super) private_bindings: PrivateBindings,
    pub(super) members: Vec<(&'a str, Inheritance<'a>)>,
    pub(super) incomplete: HashSet<String>,
    pub(super) diagnostics: Vec<Diagnostic>,
    pub(super) origins: MemberOrigins<'a>,
    pub(super) conflicts: HashSet<(&'a str, &'a str)>,
    pub(super) failures: Failures,
    conflicting_elisions: Vec<(&'a str, &'a str, &'a str)>,
}

pub(super) type Failures = HashSet<(String, Vec<String>, Kind, Option<String>)>;
type PrivateBindings = HashMap<usize, HashMap<SourceRange, HashSet<String>>>;

type MemberOrigin<'a> = (&'a str, &'a Range<usize>);
pub(super) type MemberSites<'a> = HashMap<&'a str, MemberOrigin<'a>>;
type MemberOrigins<'a> = HashMap<&'a str, MemberSites<'a>>;

fn member_origin<'a>(
    id: &str,
    member: &str,
    declarations: &Declarations<'a>,
    origins: &MemberOrigins<'a>,
    rejected: &HashSet<String>,
) -> Option<(&'a str, MemberOrigin<'a>)> {
    let declaration = declarations.get(id)?;
    if let Some((&name, &span)) = declaration.members.get_key_value(member)
        && !rejected.contains(&format!("{id}${member}"))
    {
        return Some((name, (declaration.source, span)));
    }
    let (&name, &origin) = origins.get(id)?.get_key_value(member)?;
    Some((name, origin))
}

impl<'a> Expansion<'a> {
    pub(super) fn record_contributions(
        &self,
        model: &Model,
        declarations: &Declarations<'a>,
        contributions: &mut crate::binding::Contributions<'a>,
    ) {
        use crate::binding::Contribution;
        contributions.extend(
            self.conflicting_elisions
                .iter()
                .map(|&(owner, name, parent)| Contribution::Conflict(owner, name, parent)),
        );
        for &(id, ref inheritance) in &self.members {
            let declaration = &declarations[id];
            let local_parent =
                |parent: &str| self.local_mixins.definition(parent, declaration.file_index);
            for (parent, field) in inheritance.supplied_targets(model, local_parent) {
                if declaration.inherited.contains(field.name.as_str())
                    || local_parent(parent).is_some()
                {
                    let _ = contributions.insert(Contribution::Inherited {
                        owner: id,
                        name: field.name.clone(),
                        parent,
                        target: field.target.clone(),
                    });
                }
            }
        }
    }

    pub(super) fn locate_member_trait_diagnostics(
        &self,
        declarations: &Declarations<'a>,
        rejected: &HashSet<String>,
        syntax: &mut [Diagnostic],
    ) {
        for diagnostic in syntax {
            if let Kind::NotATrait(id) = &diagnostic.kind
                && diagnostic.related.is_none()
            {
                diagnostic.related = self.member_range(id, declarations, rejected);
            }
        }
    }

    pub(super) fn target_range(
        &self,
        id: &str,
        declarations: &Declarations<'a>,
        rejected: &HashSet<String>,
    ) -> SourceRange {
        self.member_range(id, declarations, rejected)
            .unwrap_or_else(|| {
                let root = id.split_once('$').map_or(id, |(root, _)| root);
                declarations[root].name_range()
            })
    }

    pub(super) fn member_range(
        &self,
        id: &str,
        declarations: &Declarations<'a>,
        rejected: &HashSet<String>,
    ) -> Option<SourceRange> {
        let (root, member) = id.split_once('$')?;
        let (_, (source, span)) =
            member_origin(root, member, declarations, &self.origins, rejected)?;
        Some(SourceRange::new(source, span))
    }
}

fn elision_spans(shape: &rusty_smithy_ast::Shape) -> HashMap<&str, &Range<usize>> {
    shape
        .kind
        .members()
        .iter()
        .filter_map(|member| match &member.target {
            Target::Elided(span) => Some((member.name.value.as_str(), span)),
            _ => None,
        })
        .collect()
}

fn is_directly_private(
    target: &str,
    consumer_namespace: &str,
    relationships: &Relationships<'_>,
    declarations: &Declarations<'_>,
) -> bool {
    // Unmixed targets may still have unlowered annotations in later files.
    namespace(target) != consumer_namespace
        && relationships
            .value(target, "smithy.api#private", declarations)
            .is_some()
}

pub(super) fn expand<'a>(
    model: &mut Model,
    ordered: &[&'a str],
    parents: &Parents<'a>,
    (exclusions, syntax, local_mixins): (&Exclusions, &[Vec<Diagnostic>], LocalMixins<'a>),
    declarations: &Declarations<'a>,
    relationships: &Relationships<'_>,
    (rejected, rejections, comparing): (
        &mut HashSet<String>,
        &mut HashMap<String, Rejections>,
        bool,
    ),
) -> Expansion<'a> {
    // Cyclic and failed parents leave consumers incomplete.
    let mut incomplete: HashSet<_> = parents.keys().copied().collect();
    let mut members = Vec::new();
    let mut diagnostics = Vec::new();
    let mut origins = MemberOrigins::new();
    let mut conflicts = HashSet::new();
    let mut failures = Failures::default();
    let mut conflicting_elisions = Vec::new();
    let mut private_bindings = PrivateBindings::new();
    for (file, diagnostics) in syntax.iter().enumerate() {
        for diagnostic in diagnostics {
            if let Kind::PrivateTarget(target) = &diagnostic.kind {
                let _ = private_bindings
                    .entry(file)
                    .or_default()
                    .entry(diagnostic.primary.clone())
                    .or_default()
                    .insert(target.clone());
            }
        }
    }
    for &id in ordered {
        let edges = &parents[id];
        let declaration = &declarations[id];
        let start = diagnostics.len();
        // Unique intermediate mixins can supply identities to repeated shapes.
        let mut local = rejections
            .remove(id)
            .or_else(|| comparing.then(Rejections::default));
        let composition = Composition {
            declarations,
            relationships,
            exclusions,
            rejections,
            private_bindings: &private_bindings,
            local_mixins: &local_mixins,
        };
        let inheritance = composition.compose(
            model,
            id,
            edges,
            (
                declaration.source,
                declaration.shape,
                declaration.file_index,
            ),
            (rejected, local.as_mut()),
            (&mut diagnostics, &mut failures),
        );
        if let Some(local) = local
            && local != Rejections::default()
        {
            drop(rejections.insert(id.into(), local));
        }
        if !inheritance.ambiguous.is_empty() {
            let elisions = elision_spans(declaration.shape);
            // Block every eligible supplier, including those that agreed before the conflict.
            for (parent, field) in inheritance.supplied_targets(model, |id| {
                local_mixins.definition(id, declaration.file_index)
            }) {
                if inheritance.ambiguous.contains(&field.name)
                    && let Some((&name, _)) = elisions.get_key_value(field.name.as_str())
                {
                    let _ = conflicts.insert((id, parent));
                    conflicting_elisions.push((id, name, parent));
                }
            }
        }
        if diagnostics.len() == start && inheritance.is_complete(edges, |p| incomplete.contains(p))
        {
            let _ = incomplete.remove(id);
        }
        let inherited_origins = inheritance.member_origins(
            model,
            declarations,
            &origins,
            rejected,
            (&local_mixins, declaration.file_index),
        );
        if !inherited_origins.is_empty() {
            drop(origins.insert(id, inherited_origins));
        }
        members.push((id, inheritance));
    }
    Expansion {
        local_mixins,
        private_bindings,
        members,
        incomplete: incomplete.into_iter().map(str::to_owned).collect(),
        diagnostics,
        origins,
        conflicts,
        failures,
        conflicting_elisions,
    }
}

pub(super) struct Composition<'a, 'd> {
    pub declarations: &'a Declarations<'d>,
    pub relationships: &'a Relationships<'a>,
    pub exclusions: &'a Exclusions,
    pub rejections: &'a HashMap<String, Rejections>,
    pub private_bindings: &'a PrivateBindings,
    pub local_mixins: &'a LocalMixins<'d>,
}
impl Composition<'_, '_> {
    pub(super) fn compose<'a>(
        &self,
        model: &mut Model,
        id: &'a str,
        edges: &[Parent<'a>],
        (source, shape, file): (&str, &rusty_smithy_ast::Shape, usize),
        (rejected, mut rejections): (&mut HashSet<String>, Option<&mut Rejections>),
        (diagnostics, failures): (&mut Vec<Diagnostic>, &mut Failures),
    ) -> Inheritance<'a> {
        let Self {
            declarations,
            relationships,
            exclusions,
            rejections: identities,
            private_bindings,
            local_mixins,
        } = *self;
        let elisions = elision_spans(shape);
        let mut original = rejections
            .as_ref()
            .map(|_| MixinRejections::new(model.shapes[id].members()));

        let Ok(inheritance) = model.inherit(
            (id, declarations[id].is_first(file, shape)),
            edges,
            exclusions,
            (
                |target, ns| is_directly_private(target, ns, relationships, declarations),
                |parent| local_mixins.definition(parent, file),
            ),
            (
                &elisions,
                rejections
                    .as_mut()
                    .map_or_else(HashSet::new, |r| std::mem::take(&mut r.ambiguous)),
            ),
            |position, kind, local| {
                let parent = &edges[position];
                let mut span = &shape.mixins[parent.position].span;
                // Recovery can leave the same effective slot after different
                // failed overrides. Compare the original resolved targets.
                if let Some(original) = &mut original {
                    original.capture(&kind);
                }
                if let Kind::PrivateInheritedTarget { member, target } = &kind
                    && let Some((_, name)) = member.split_once('$')
                    && let Some(span) = elisions.get(name)
                {
                    // The same elision may also have failed through a resource.
                    // Keep a finding for every declaration that elides the target.
                    let primary = SourceRange::new(source, span);
                    if !private_bindings
                        .get(&file)
                        .and_then(|sites| sites.get(&primary))
                        .is_some_and(|targets| targets.contains(target))
                    {
                        diagnostics.push(Diagnostic {
                            kind: Kind::PrivateTarget(target.clone()),
                            primary,
                            related: declarations.get(target).map(crate::Declaration::name_range),
                        });
                    }
                    return Ok(());
                }
                match &kind {
                    Kind::MixinConflict(member) => {
                        let _ = rejected.insert(member.clone());
                    }
                    Kind::ConflictingElision { member, .. } => {
                        let _ = rejected.insert(format!("{id}${member}"));
                        span = elisions[member.as_str()];
                    }
                    _ => {}
                }
                if !declarations[id].repeats.is_empty() {
                    let key = (
                        id.to_owned(),
                        edges.iter().map(|p| p.id.to_owned()).collect(),
                        kind.clone(),
                        local.map(str::to_owned),
                    );
                    if !failures.insert(key) {
                        return Ok(());
                    }
                }
                diagnostics.push(Diagnostic {
                    kind,
                    primary: SourceRange::new(source, span),
                    related: declarations.get(parent.id).map(|d| {
                        let local = local_mixins
                            .definition(parent.id, file)
                            .map(|_| (file, source));
                        d.name_range_from(local)
                    }),
                });
                Ok::<_, std::convert::Infallible>(())
            },
        );
        if let Some((original, rejections)) = original.zip(rejections) {
            let accepted = inheritance.parents.iter().filter_map(|p| {
                local_mixins
                    .rejections(p, file)
                    .or_else(|| identities.get(*p))
            });
            original.merge(model.shapes[id].members(), rejections, accepted);
        }
        inheritance
    }
}
impl Inheritance<'_> {
    // A target conflict preserves the member slot, but not the edge.
    fn mark_ambiguous(&mut self, field: &mut ResolvedMember) {
        field.target.clear();
        let _ = self.ambiguous.insert(field.name.clone());
    }

    fn record_declarations(
        &mut self,
        members: &[ResolvedMember],
        slots: &HashMap<&str, (usize, usize)>,
    ) {
        // Mixin-only elisions have no target until composition. Resource
        // elisions already have one and must survive parent replacement.
        let local = members.iter().filter(|field| !field.target.is_empty());
        if local
            .clone()
            .any(|field| slots.contains_key(field.name.as_str()))
        {
            self.declarations.extend(local.cloned());
        }
    }

    pub(super) fn is_complete(
        &self,
        edges: &[Parent<'_>],
        incomplete: impl Fn(&str) -> bool,
    ) -> bool {
        self.inaccessible.is_empty()
            && self.parents.len() == edges.len()
            && edges.iter().all(|parent| !incomplete(parent.id))
    }

    pub(super) fn member_origins<'d>(
        &self,
        model: &Model,
        declarations: &Declarations<'d>,
        origins: &MemberOrigins<'d>,
        rejected: &HashSet<String>,
        (local, file): (&LocalMixins<'d>, usize),
    ) -> MemberSites<'d> {
        self.collect_member_origins(
            model,
            |id| local.definition(id, file),
            |id, name| match local.provider(id, file) {
                Some(provider) => provider
                    .origins
                    .get_key_value(name)
                    .map(|(&name, &site)| (name, site)),
                None => member_origin(id, name, declarations, origins, rejected),
            },
        )
    }

    fn collect_member_origins<'d, 'm>(
        &self,
        model: &'m Model,
        local_parent: impl Fn(&str) -> Option<&'m ResolvedShape>,
        origin: impl Fn(&str, &str) -> Option<(&'d str, MemberOrigin<'d>)>,
    ) -> MemberSites<'d> {
        let mut inherited_origins = HashMap::new();
        for (parent, field) in self.supplied_targets(model, local_parent) {
            if !self.ambiguous.contains(&field.name)
                && let Some((name, origin)) = origin(parent, &field.name)
            {
                let _ = inherited_origins.insert(name, origin);
            }
        }
        inherited_origins
    }
}

fn local_traits(
    config: &Value,
    gaps: &GapNodes,
    is_applied: impl Fn(&str) -> bool,
) -> Result<HashSet<String>, String> {
    let Value::Object(config) = config else {
        return Err("expected an object".into());
    };
    let Some(local) = config
        .get("localTraits")
        .filter(|value| !gaps.is_missing(value))
    else {
        return Ok(HashSet::new());
    };
    let Value::Array(ids) = local else {
        return Err("expected localTraits to be an array".into());
    };
    ids.iter()
        .filter(|id| !gaps.is_missing(id))
        .map(|id| {
            let Value::String(id) = id else {
                return Err("localTraits entries must be strings".into());
            };
            if !is_valid_absolute_root_id(id) {
                return Err(format!(
                    "localTraits entry {id:?} must be an absolute trait ID"
                ));
            }
            if !is_applied(id) {
                return Err(format!(
                    "localTraits entry {id} must be applied directly to the mixin"
                ));
            }
            Ok(id.clone())
        })
        .collect()
}

impl ValidationSources {
    // A disputed localTraits list affects exports, not checks on the mixin itself.
    pub(super) fn dispute_exports(&mut self, target: &str, markers: Option<(&Value, &Value)>) {
        let lists = markers.and_then(|(first, second)| {
            let gaps = GapNodes::default();
            Some((
                local_traits(first, &gaps, |_| true).ok()?,
                local_traits(second, &gaps, |_| true).ok()?,
            ))
        });
        let uncertain = self.uncertain_exports.entry(target.into()).or_default();
        uncertain.extend(inherited_constraints().filter(|id| {
            lists
                .as_ref()
                .is_none_or(|(first, second)| first.contains(*id) != second.contains(*id))
        }));
    }
}

pub(super) fn is_private_from(traits: Option<&Traits>, target: &str, namespace: &str) -> bool {
    traits.is_some_and(|values| values.contains_key("smithy.api#private"))
        && target.split_once('#').map(|(ns, _)| ns) != Some(namespace)
}

pub(super) fn parent_status(
    id: &str,
    keyword: &str,
    parent: &str,
    parent_keyword: &str,
    traits: Option<&Traits>,
    exclusions: &Exclusions,
) -> ParentStatus {
    match exclusions.get(parent) {
        Some(MixinMarker::Unresolved)
            if keyword == parent_keyword && !is_private_from(traits, parent, namespace(id)) =>
        {
            ParentStatus::Unresolved
        }
        Some(MixinMarker::Valid(_))
            if check_parent(id, keyword, parent, parent_keyword, traits).is_ok() =>
        {
            ParentStatus::Accepted
        }
        _ => ParentStatus::Rejected,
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
    if is_private_from(Some(traits), parent, namespace(id)) {
        return Err(Kind::PrivateMixin(parent.into()));
    }
    Ok(traits)
}

pub(super) fn member_marker_error(target: &str) -> Kind {
    Kind::InvalidMixinTrait {
        target: target.into(),
        reason: "@mixin can only be applied to root shapes".into(),
    }
}

pub(super) fn configuration(
    id: &str,
    config: &Value,
    gaps: &GapNodes,
    is_applied: impl Fn(&str) -> bool,
    is_operation: impl Fn(&str) -> bool,
) -> Result<HashSet<String>, Kind> {
    if !matches!(config, Value::Object(_)) && is_operation(id) {
        return Err(Kind::InvalidOperationMixin(id.into()));
    }
    if id.contains('$') {
        return Err(member_marker_error(id));
    }
    local_traits(config, gaps, is_applied).map_err(|reason| Kind::InvalidMixinTrait {
        target: id.into(),
        reason,
    })
}

fn mixin_configurations(
    traits: &BTreeMap<String, Traits>,
    is_incomplete: impl Fn(&str, &str) -> bool,
    is_operation: impl Fn(&str) -> bool,
) -> impl Iterator<Item = (&str, Result<HashSet<String>, Kind>)> {
    traits.iter().filter_map(move |(id, applied)| {
        let config = applied.get(MIXIN)?;
        let result = configuration(
            id,
            config,
            &GapNodes::default(),
            |key| applied.contains_key(key) || is_incomplete(id, key),
            &is_operation,
        );
        Some((id.as_str(), result))
    })
}

pub(super) fn mixin_exclusions<E>(
    traits: &BTreeMap<String, Traits>,
    is_incomplete: impl Fn(&str, &str) -> bool,
    is_operation: impl Fn(&str) -> bool,
    mut invalid: impl FnMut(&str, Kind) -> Result<(), E>,
) -> Result<Exclusions, E> {
    let mut exclusions = HashMap::new();
    for (id, config) in mixin_configurations(traits, is_incomplete, is_operation) {
        let marker = match config {
            Ok(local) => MixinMarker::Valid(local),
            Err(kind) => {
                invalid(id, kind)?;
                MixinMarker::Invalid
            }
        };
        drop(exclusions.insert(id.to_owned(), marker));
    }
    Ok(exclusions)
}

pub(super) type MarkerEdges<'a> = HashSet<(&'a str, &'a str, &'static str)>;

// Record only winning inherited markers, after local and later overrides.
pub(super) fn inherit_shape_traits<'a>(
    traits: &mut BTreeMap<String, Traits>,
    ordered: &[&'a str],
    parents: &Parents<'a>,
    exclusions: &Exclusions,
    sources: &mut ValidationSources,
    keyword: impl Fn(&str) -> Option<&'static str>,
    include: impl Fn(&str) -> bool,
) -> MarkerEdges<'a> {
    let mut edges = MarkerEdges::new();
    for &id in ordered {
        let Some(local_kind) = keyword(id) else {
            continue;
        };
        let mut inherited = InheritedTraits::new();
        let mut provisional = ProvisionalTraits::default();
        let mut providers = HashMap::new();
        for &Parent {
            id: parent,
            blocks_markers,
            ..
        } in parents[id].iter().filter(|edge| !edge.cyclic)
        {
            let Some(parent_kind) = keyword(parent) else {
                if !crate::is_prelude_id(parent) {
                    provisional.missing_parent(&include);
                }
                continue;
            };
            let marker = exclusions.get(parent);
            if matches!(marker, Some(MixinMarker::Unresolved))
                && parent_kind == local_kind
                && !is_private_from(traits.get(parent), parent, namespace(id))
            {
                provisional.missing_parent(&include);
            }
            if let Some(MixinMarker::Valid(local)) = marker
                && let Ok(values) =
                    check_parent(id, local_kind, parent, parent_kind, traits.get(parent))
            {
                let exported = |id: &str| {
                    !local.contains(id)
                        && (!blocks_markers || !operation::is_relationship_trait(id))
                };
                let exports = |id: &str| include(id) && exported(id);
                merge_candidates(&mut inherited, Some(values), parent, sources, exports);
                provisional.inherit(parent, sources, exports, |id| values.contains_key(id));
                provisional.inherit_exports(
                    parent,
                    values.keys().map(String::as_str),
                    sources,
                    local,
                    exported,
                );
                for name in operation::ELISION_MARKERS {
                    if exports(name) && values.contains_key(name) {
                        let _ = providers.insert(name, parent);
                    }
                }
                if let Some(uncertain) = sources.uncertain_exports.get(parent) {
                    provisional.missing(|id| {
                        include(id)
                            && uncertain.contains(id)
                            && (values.contains_key(id)
                                || sources.constraint_status(parent).has_failed(id))
                    });
                }
                if include(defaults::ID)
                    && sources.defaults.unresolved.contains(parent)
                    && !local.contains(defaults::ID)
                {
                    let _ = inherited.insert(defaults::ID, None);
                }
            }
        }
        let inherited = resolve_inherited_traits(id, inherited, traits.get(id), sources);
        provisional.finish(id, traits.get(id), sources);
        for (name, parent) in providers {
            if inherited.values.contains_key(name) {
                let _ = edges.insert((parent, id, name));
            }
        }
        inherited.apply(id, traits, sources);
    }
    edges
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

    /// Check that retained relationships reproduce the effective model.
    ///
    /// # Errors
    /// Returns the first expansion error or inconsistent consumer.
    pub fn validate_mixins(&self) -> Result<(), Kind> {
        for id in self.introduced_bindings.keys() {
            if !self.mixins.contains_key(id) {
                return Err(Kind::MixinConflict(id.clone()));
            }
        }
        if !self.has_mixin_provenance() {
            return self.validate_mixin_traits();
        }
        self.validate_mixin_replay(self.mixin_validation_snapshot())
    }

    fn validate_mixin_replay(&self, mut replay: Self) -> Result<(), Kind> {
        replay.expand_mixins_in_place(&self.mixins)?;
        for id in self.overlapping_declarations.keys() {
            if replay.overlapping_declarations.get(id) != self.overlapping_declarations.get(id) {
                return Err(Kind::MixinConflict(id.clone()));
            }
        }
        for id in self.mixins.keys() {
            if replay.mixins.get(id) != self.mixins.get(id)
                || replay.shapes.get(id) != self.shapes.get(id)
                || replay.introduced_bindings.get(id) != self.introduced_bindings.get(id)
            {
                return Err(Kind::MixinConflict(id.clone()));
            }
        }
        for target in self.inherited.keys().chain(replay.inherited.keys()) {
            if replay.inherited.get(target) != self.inherited.get(target)
                || replay.traits.get(target) != self.traits.get(target)
            {
                return Err(Kind::MixinConflict(target.clone()));
            }
        }
        Ok(())
    }

    /// Validate mixin markers without expanding the model.
    ///
    /// # Errors
    /// Returns the first member marker or invalid configuration.
    pub fn validate_mixin_traits(&self) -> Result<(), Kind> {
        mixin_configurations(
            &self.traits,
            |_, _| false,
            |id| matches!(self.shapes.get(id), Some(ResolvedShape::Operation(_))),
        )
        .try_for_each(|(_, config)| config.map(drop))
    }

    /// Expand the ordered mixin relationships. For consumers with a nonempty
    /// parent list, replay locally introduced applications, members, service
    /// bindings and operation errors. Operation input and output stay local.
    /// Resource-backed elisions survive in memory. Sparse JSON and IDL omit
    /// inherited elisions, so reloading cannot recover their resource targets.
    /// Consumers whose parent lists are absent or empty keep their effective
    /// traits, members and bindings as local. Leave the model unchanged on error.
    ///
    /// # Errors
    /// Returns the first inconsistent provenance, cycle, invalid trait, missing
    /// definition, incompatible mixin, member conflict (including orphaned
    /// overrides), or inaccessible mixin, member target or operation error.
    pub fn expand_mixins(&mut self, parents: &BTreeMap<String, Vec<String>>) -> Result<(), Kind> {
        if parents.values().all(Vec::is_empty) {
            // With no edges, only validation can fail and it precedes all edits.
            return self.replay_mixins(parents);
        }
        let mut staged = self.mixin_snapshot();
        staged.replay_mixins(parents)?;
        self.shapes = staged.shapes;
        self.traits = staged.traits;
        self.mixins = staged.mixins;
        self.inherited = staged.inherited;
        self.introduced_bindings = staged.introduced_bindings;
        self.overlapping_declarations = staged.overlapping_declarations;
        self.inferred_enum_values = staged.inferred_enum_values;
        Ok(())
    }

    fn has_mixin_provenance(&self) -> bool {
        !self.mixins.is_empty()
            || !self.inherited.is_empty()
            || !self.overlapping_declarations.is_empty()
            || !self.introduced_bindings.is_empty()
    }

    fn mixin_snapshot(&self) -> Self {
        Self {
            shapes: self.shapes.clone(),
            traits: self.traits.clone(),
            inferred_enum_values: self.inferred_enum_values.clone(),
            ..self.mixin_provenance_snapshot()
        }
    }

    fn mixin_provenance_snapshot(&self) -> Self {
        Self {
            mixins: self.mixins.clone(),
            inherited: self.inherited.clone(),
            overlapping_declarations: self.overlapping_declarations.clone(),
            introduced_bindings: self.introduced_bindings.clone(),
            ..Self::default()
        }
    }

    fn mixin_validation_snapshot(&self) -> Self {
        // Replay checks every marker after stripping inherited traits and detecting
        // cycles. Keep its shape kind and all applications for localTraits checks.
        let marked = self
            .traits
            .iter()
            .filter(|(_, applied)| applied.contains_key(MIXIN))
            .map(|(id, _)| id);
        let roots: HashSet<_> = self
            .mixins
            .keys()
            .chain(self.mixins.values().flatten())
            .chain(marked)
            .map(String::as_str)
            .collect();
        // Public models can have roots that alias another shape's member IDs,
        // including IDs generated during enum inference.
        if roots.iter().any(|id| id.contains('$')) || self.shapes.keys().any(|id| id.contains('$'))
        {
            return self.mixin_snapshot();
        }
        let in_scope =
            |target: &str| roots.contains(target.split_once('$').map_or(target, |(id, _)| id));
        let mut snapshot = self.mixin_provenance_snapshot();
        for &id in &roots {
            if let Some(shape) = self.shapes.get(id) {
                drop(snapshot.shapes.insert(id.into(), shape.clone()));
            }
        }
        for (target, applied) in &self.traits {
            if in_scope(target) {
                drop(snapshot.traits.insert(target.clone(), applied.clone()));
            } else if let Some(private) = applied.get(operation::PRIVATE) {
                // Member targets and operation errors can be private even without
                // a corresponding shape or an edge in the mixin graph.
                let traits = Traits::from([(operation::PRIVATE.into(), private.clone())]);
                drop(snapshot.traits.insert(target.clone(), traits));
            }
        }
        snapshot.inferred_enum_values.extend(
            self.inferred_enum_values
                .iter()
                .filter(|target| in_scope(target))
                .cloned(),
        );
        snapshot
    }

    /// Expand the ordered mixin relationships as in [`Self::expand_mixins`],
    /// consuming this model.
    ///
    /// # Errors
    /// Returns the first expansion error, as in [`Self::expand_mixins`].
    pub fn into_expanded_mixins(
        mut self,
        parents: &BTreeMap<String, Vec<String>>,
    ) -> Result<Self, Kind> {
        self.replay_mixins(parents)?;
        Ok(self)
    }

    fn replay_mixins(&mut self, parents: &BTreeMap<String, Vec<String>>) -> Result<(), Kind> {
        if self.has_mixin_provenance() {
            self.validate_mixins()?;
        }
        self.expand_mixins_in_place(parents)
    }

    fn prepare_mixin_replay(
        &mut self,
        parents: &BTreeMap<String, Vec<String>>,
    ) -> Result<Vec<String>, Kind> {
        let retains_mixins = |id: &str| parents.get(id).is_some_and(|edges| !edges.is_empty());
        let mut declared = HashSet::new();
        let mut declarations = std::mem::take(&mut self.overlapping_declarations);
        for id in self.mixins.keys().filter(|id| retains_mixins(id)) {
            if let Some(
                ResolvedShape::Structure(members)
                | ResolvedShape::Enum(_, members)
                | ResolvedShape::List(members)
                | ResolvedShape::Map(members)
                | ResolvedShape::Union(members),
            ) = self.shapes.get_mut(id)
            {
                if let Some(local) = declarations.remove(id) {
                    for member in &local {
                        if !declared.insert(format!("{id}${}", member.name)) {
                            return Err(Kind::MixinConflict(format!("{id}${}", member.name)));
                        }
                    }
                    *members = local;
                    continue;
                }
                members.retain(|member| {
                    !self
                        .inherited
                        .contains_key(&format!("{id}${}", member.name))
                });
            }
        }
        let mut overrides = Vec::new();
        for (target, names) in std::mem::take(&mut self.inherited) {
            let (id, member) = target
                .split_once('$')
                .map_or((target.as_str(), false), |(id, _)| (id, true));
            if retains_mixins(id) {
                strip_inherited_traits(&mut self.traits, &target, &names);
                if member && self.traits.contains_key(&target) && !declared.contains(&target) {
                    overrides.push(target);
                }
            }
        }
        Ok(overrides)
    }

    fn expand_mixins_in_place(
        &mut self,
        parents: &BTreeMap<String, Vec<String>>,
    ) -> Result<(), Kind> {
        let overrides = self.prepare_mixin_replay(parents)?;
        let mut parents = unique_parents(parents);
        // Empty lists detach consumers on replay. Local provider schedules
        // still need parentless mixins as leaves.
        parents.retain(|_, edges| !edges.is_empty());
        let ordered = order(&mut parents, |_, parent| {
            Err(Kind::MixinCycle(parent.id.into()))
        })?;
        let mut sources = ValidationSources::default();
        let exclusions = mixin_exclusions(
            &self.traits,
            |_, _| false,
            |id| matches!(self.shapes.get(id), Some(ResolvedShape::Operation(_))),
            |_, kind| Err(kind),
        )?;
        self.restore_introduced_bindings(&parents)?;
        // Replay without materialized defaults, so they neither override a
        // parent's assignment nor become explicit assignments on a mixin.
        self.clear_inferred_enum_values();
        drop(inherit_shape_traits(
            &mut self.traits,
            &ordered,
            &parents,
            &exclusions,
            &mut sources,
            |id| self.shapes.get(id).map(ResolvedShape::keyword),
            |_| true,
        ));
        for id in ordered {
            let edges = &parents[id];
            // Composition deduplicates errors and would hide local duplicates.
            if let Some(ResolvedShape::Operation(operation)) = self.shapes.get(id) {
                operation.validate_unique_errors(id)?;
            }
            let inheritance = self.inherit(
                (id, false),
                edges,
                &exclusions,
                (|_, _| false, |_| None),
                (&HashMap::new(), HashSet::new()),
                |_, kind, _| Err(kind),
            )?;
            self.inherit_member_traits(id, inheritance, &mut sources);
        }
        self.mixins = direct_parents(&parents);
        self.inherited = std::mem::take(&mut sources.inherited);
        self.infer_enum_values(&sources);
        for target in overrides {
            if !self.inherited.contains_key(&target) {
                return Err(Kind::MixinConflict(target));
            }
        }
        Ok(())
    }

    fn restore_introduced_bindings(&mut self, parents: &Parents<'_>) -> Result<(), Kind> {
        for (id, local) in std::mem::take(&mut self.introduced_bindings) {
            if !parents.contains_key(id.as_str()) {
                continue;
            }
            match (self.shapes.get_mut(&id), local) {
                (Some(ResolvedShape::Service(service)), IntroducedBindings::Service(local)) => {
                    *service = local;
                }
                (
                    Some(ResolvedShape::Operation(operation)),
                    IntroducedBindings::Operation(errors),
                ) => {
                    operation.errors = errors;
                }
                _ => return Err(Kind::MixinConflict(id)),
            }
        }
        Ok(())
    }

    fn check_inherited_target(
        id: &str,
        field: &ResolvedMember,
        is_private: impl Fn(&str, &str) -> bool,
    ) -> Result<(), Kind> {
        let target = &field.target;
        let namespace = namespace(id);
        if is_private(target, namespace)
            || (prelude::is_member_target_from(target, "smithy.api")
                && !prelude::is_member_target_from(target, namespace))
        {
            return Err(Kind::PrivateInheritedTarget {
                member: format!("{id}${}", field.name),
                target: target.clone(),
            });
        }
        Ok(())
    }

    fn merge_member_target(
        id: &str,
        first: &mut ResolvedMember,
        next: &ResolvedMember,
        is_elided: impl Fn(&str) -> bool,
    ) -> Result<bool, Kind> {
        // Rejected spellings provide no target, but still reserve member order.
        if next.target.is_empty() {
            return Ok(false);
        }
        if first.target.is_empty() {
            first.target.clone_from(&next.target);
            return Ok(true);
        }
        if first.target != next.target {
            if is_elided(&first.name) {
                return Err(Kind::ConflictingElision {
                    member: first.name.clone(),
                    first: first.target.clone(),
                    second: next.target.clone(),
                });
            }
            return Err(Kind::MixinConflict(format!("{id}${}", next.name)));
        }
        Ok(false)
    }

    /// Whether a user shape's effective `@private` excludes this namespace.
    #[must_use]
    pub fn is_target_private_from(&self, target: &str, namespace: &str) -> bool {
        is_private_from(self.traits.get(target), target, namespace)
    }

    fn inherit_operation_errors<'a, E>(
        operation: &str,
        parent_errors: &'a [String],
        seen: &mut HashSet<&'a str>,
        errors: &mut Vec<String>,
        is_private: impl Fn(&str, &str) -> bool,
        mut report: impl FnMut(Kind) -> Result<(), E>,
    ) -> Result<(), E> {
        for target in parent_errors {
            if !seen.insert(target.as_str()) {
                continue;
            }
            if is_private(target, namespace(operation)) {
                report(Kind::PrivateInheritedOperationError {
                    operation: operation.into(),
                    target: target.clone(),
                })?;
                continue;
            }
            errors.push(target.clone());
        }
        Ok(())
    }

    fn parent_shape<'m>(
        &self,
        id: &str,
        local: &ResolvedShape,
        (parent, base): (&str, Option<&'m ResolvedShape>),
        exclusions: &Exclusions,
        inheritance: &mut Inheritance<'_>,
    ) -> Result<Option<&'m ResolvedShape>, Kind> {
        let Some(base) = base else {
            if !crate::is_prelude_id(parent) {
                inheritance.last_missing_parent = Some(inheritance.parents.len());
            }
            return Err(Kind::UnknownTarget(parent.into()));
        };
        // Marker errors have already been reported at their applications.
        match exclusions.get(parent) {
            Some(MixinMarker::Invalid) => return Ok(None),
            Some(MixinMarker::Unresolved) => {
                if base.keyword() == local.keyword() {
                    if self.is_target_private_from(parent, namespace(id)) {
                        return Err(Kind::PrivateMixin(parent.into()));
                    }
                    inheritance.last_missing_parent = Some(inheritance.parents.len());
                }
                return Ok(None);
            }
            _ => {}
        }
        let _ = check_parent(
            id,
            local.keyword(),
            parent,
            base.keyword(),
            self.traits.get(parent),
        )?;
        Ok(Some(base))
    }

    fn inherit<'a, 'm, E>(
        &mut self,
        (id, prefer_first): (&str, bool),
        parents: &[Parent<'a>],
        exclusions: &Exclusions,
        (is_directly_private, local_parent): (
            impl Fn(&str, &str) -> bool,
            impl Fn(&str) -> Option<&'m ResolvedShape>,
        ),
        (elisions, ambiguous): (&HashMap<&str, &Range<usize>>, HashSet<String>),
        mut report: impl FnMut(usize, Kind, Option<&str>) -> Result<(), E>,
    ) -> Result<Inheritance<'a>, E> {
        let is_elided = |name: &str| elisions.contains_key(name);
        let mut inheritance = Inheritance {
            ambiguous,
            ..Inheritance::default()
        };
        let Some(local) = self.shapes.get(id) else {
            report(0, Kind::UnknownTarget(id.into()), None)?;
            return Ok(inheritance);
        };
        let mut fields = Vec::<ResolvedMember>::new();
        let mut errors = Vec::new();
        let mut seen_errors = HashSet::new();
        let mut service = ResolvedService::default();
        let mut slots = HashMap::<&str, (usize, usize)>::new();
        let is_private = |target: &str, namespace: &str| {
            self.is_target_private_from(target, namespace) || is_directly_private(target, namespace)
        };
        let mut private_elisions = HashSet::new();
        for (position, edge) in parents.iter().enumerate().filter(|(_, edge)| !edge.cyclic) {
            let parent = edge.id;
            let base = self.parent_definition(parent, local_parent(parent), prefer_first);
            let base =
                match self.parent_shape(id, local, (parent, base), exclusions, &mut inheritance) {
                    Ok(Some(base)) => base,
                    Ok(None) => continue,
                    Err(kind) => {
                        report(position, kind, None)?;
                        continue;
                    }
                };
            inheritance.parents.push(parent);
            if let ResolvedShape::Operation(operation) = base {
                Self::inherit_operation_errors(
                    id,
                    &operation.errors,
                    &mut seen_errors,
                    &mut errors,
                    is_private,
                    |kind| report(position, kind, None),
                )?;
            } else if let ResolvedShape::Service(base) = base {
                service.overlay(base);
            }
            for field in base.members() {
                let (slot, origin) = slots.entry(&field.name).or_insert_with(|| {
                    let slot = fields.len();
                    fields.push(ResolvedMember {
                        name: field.name.clone(),
                        target: String::new(),
                    });
                    (slot, position)
                });
                if !field.target.is_empty()
                    && let Err(kind) = Self::check_inherited_target(id, field, is_private)
                {
                    let name = &field.name;
                    let _ = inheritance.inaccessible.insert(format!("{parent}${name}"));
                    if !is_elided(name) || private_elisions.insert((name, &field.target)) {
                        report(position, kind, None)?;
                    }
                    continue;
                }
                if inheritance.ambiguous.contains(&field.name) {
                    continue;
                }
                match Self::merge_member_target(id, &mut fields[*slot], field, is_elided) {
                    Ok(true) => *origin = position,
                    Ok(false) => {}
                    Err(kind) => {
                        inheritance.mark_ambiguous(&mut fields[*slot]);
                        report(position, kind, None)?;
                    }
                }
            }
        }
        inheritance.record_declarations(local.members(), &slots);
        for field in local.members() {
            if let Some(&(slot, position)) = slots.get(field.name.as_str()) {
                if !inheritance.ambiguous.contains(&field.name)
                    && let Err(kind) =
                        Self::merge_member_target(id, &mut fields[slot], field, is_elided)
                {
                    // A rejected override leaves the inherited target intact.
                    if matches!(kind, Kind::ConflictingElision { .. }) {
                        inheritance.mark_ambiguous(&mut fields[slot]);
                    }
                    report(position, kind, Some(&field.target))?;
                }
            } else {
                fields.push(field.clone());
            }
        }
        if !inheritance.parents.is_empty() {
            self.retain_bindings(id);
        }
        if let Some(shape) = self.shapes.get_mut(id) {
            apply_inherited_fields(shape, service, errors, fields);
        }
        Ok(inheritance)
    }

    fn retain_bindings(&mut self, id: &str) {
        if !self.introduced_bindings.contains_key(id)
            && let Some(local) = self.shapes.get(id).and_then(IntroducedBindings::capture)
        {
            drop(self.introduced_bindings.insert(id.into(), local));
        }
    }

    fn inherit_missing_edges(
        &self,
        id: &str,
        inheritance: &Inheritance<'_>,
        sources: &mut ValidationSources,
    ) {
        if sources.io_uses.missing_errors.is_empty() && sources.member_target_failures.is_empty() {
            return;
        }
        for parent in &inheritance.parents {
            let base = &self.shapes[*parent];
            // Preserve failed target evidence for selectors only. Parents
            // precede consumers, including across multiple levels of mixins.
            let errors = &mut sources.io_uses.missing_errors;
            if let Some(inherited) = errors.get(*parent).cloned() {
                errors.entry(id.into()).or_default().extend(inherited);
            }
            if sources.member_target_failures.is_empty() {
                continue;
            }
            for field in base.members() {
                if field.target.is_empty()
                    && !inheritance.ambiguous.contains(&field.name)
                    && let Some(failure) = sources
                        .member_target_failures
                        .get(&format!("{parent}${}", field.name))
                        .cloned()
                {
                    let _ = sources
                        .member_target_failures
                        .entry(format!("{id}${}", field.name))
                        .or_insert(failure);
                }
            }
        }
    }

    fn parent_definition<'m>(
        &'m self,
        parent: &str,
        local: Option<&'m ResolvedShape>,
        prefer_first: bool,
    ) -> Option<&'m ResolvedShape> {
        let first = self.shapes.get(parent);
        let Some(local) = local else {
            return first;
        };
        // Replay sees the first effective parent. Preserve its order without
        // replacing different local definitions or reordering candidate checks.
        if prefer_first
            && (!local.members().is_empty() || matches!(local, ResolvedShape::Operation(_)))
            && let Some(first) = first
        {
            let empty = Rejections::default();
            if first.is_equivalent(local, (&empty, &empty)) {
                return Some(first);
            }
        }
        Some(local)
    }

    pub(super) fn inherit_member_traits(
        &mut self,
        id: &str,
        inheritance: Inheritance<'_>,
        sources: &mut ValidationSources,
    ) {
        self.inherit_missing_edges(id, &inheritance, sources);
        // Only eligible edges can pass on uncertainty about additional members.
        if inheritance.last_missing_parent.is_some()
            || inheritance
                .parents
                .iter()
                .any(|&parent| sources.uncertain_member_suppliers.contains(parent))
        {
            inheritance.record_provisional_member_traits(self, id, sources);
            let _ = sources.uncertain_member_suppliers.insert(id.into());
        }
        let mut member_traits = BTreeMap::<String, InheritedTraits<'_>>::new();
        for parent in &inheritance.parents {
            let base = &self.shapes[*parent];
            for field in base.members() {
                if !inheritance.accepts_member(parent, field) {
                    continue;
                }
                let parent_member = format!("{parent}${}", field.name);
                merge_member_traits(
                    (id, &field.name),
                    base,
                    &parent_member,
                    self.traits.get(&parent_member),
                    sources,
                    &mut member_traits,
                );
            }
        }
        let member_traits: Vec<_> = member_traits
            .into_iter()
            .map(|(target, inherited)| {
                let traits =
                    resolve_inherited_traits(&target, inherited, self.traits.get(&target), sources);
                (target, traits)
            })
            .collect();
        for (target, traits) in member_traits {
            traits.apply(target, &mut self.traits, sources);
        }
        if !inheritance.declarations.is_empty() {
            drop(
                self.overlapping_declarations
                    .insert(id.into(), inheritance.declarations),
            );
        }
    }
}

fn strip_inherited_traits(
    traits: &mut BTreeMap<String, Traits>,
    target: &str,
    names: &BTreeSet<String>,
) {
    if let Some(values) = traits.get_mut(target) {
        values.retain(|key, _| !names.contains(key));
        if values.is_empty() {
            drop(traits.remove(target));
        }
    }
}

fn apply_inherited_fields(
    shape: &mut ResolvedShape,
    mut service: ResolvedService,
    mut errors: Vec<String>,
    fields: Vec<ResolvedMember>,
) {
    match shape {
        ResolvedShape::Service(local) => {
            service.overlay(local);
            *local = service;
        }
        ResolvedShape::Operation(operation) => {
            errors.append(&mut operation.errors);
            operation.set_errors(errors);
        }
        ResolvedShape::Structure(members)
        | ResolvedShape::Enum(_, members)
        | ResolvedShape::List(members)
        | ResolvedShape::Map(members)
        | ResolvedShape::Union(members) => *members = fields,
        ResolvedShape::Resource(_) | ResolvedShape::Simple(_) => {}
    }
}

#[derive(Default)]
struct InheritedApplications {
    values: Traits,
    locations: BTreeMap<String, Origin>,
    incomplete: HashSet<String>,
    failures: Vec<String>,
}

impl InheritedApplications {
    fn apply(
        self,
        target: impl Into<String>,
        traits: &mut BTreeMap<String, Traits>,
        sources: &mut ValidationSources,
    ) {
        let target = target.into();
        if !self.values.is_empty() || target.contains('$') {
            sources
                .inherited
                .entry(target.clone())
                .or_default()
                .extend(self.values.keys().cloned());
        }
        if self.values.is_empty()
            && self.locations.is_empty()
            && self.failures.is_empty()
            && self.incomplete.is_empty()
        {
            return;
        }
        for id in self.failures {
            sources.record_failure(&id, target.clone());
        }
        if !self.locations.is_empty() {
            sources
                .origins
                .entry(target.clone())
                .or_default()
                .extend(self.locations);
        }
        if !self.incomplete.is_empty() {
            sources
                .incomplete_traits
                .entry(target.clone())
                .or_default()
                .extend(self.incomplete);
        }
        if self.values.is_empty() {
            return;
        }
        traits.entry(target).or_default().extend(self.values);
    }
}

impl<'a> Inheritance<'a> {
    fn accepts_member(&self, parent: &str, field: &ResolvedMember) -> bool {
        !self.ambiguous.contains(&field.name) && self.supplies_target(parent, field)
    }

    fn supplied_targets<'m>(
        &self,
        model: &'m Model,
        local_parent: impl Fn(&str) -> Option<&'m ResolvedShape>,
    ) -> impl Iterator<Item = (&'a str, &'m ResolvedMember)> {
        self.parents.iter().flat_map(move |&parent| {
            local_parent(parent)
                .unwrap_or_else(|| &model.shapes[parent])
                .members()
                .iter()
                .filter_map(move |field| {
                    self.supplies_target(parent, field)
                        .then_some((parent, field))
                })
        })
    }

    fn supplies_target(&self, parent: &str, field: &ResolvedMember) -> bool {
        !field.target.is_empty()
            && !self
                .inaccessible
                .contains(&format!("{parent}${}", field.name))
    }

    fn record_provisional_member_traits(
        &self,
        model: &Model,
        id: &str,
        sources: &mut ValidationSources,
    ) {
        let Some(shape) = model.shapes.get(id) else {
            return;
        };
        let is_string_enum = matches!(shape, ResolvedShape::Enum(EnumKind::String, _));
        let parents: Vec<_> = self
            .parents
            .iter()
            .map(|&parent| {
                let fields: HashSet<_> = model.shapes[parent]
                    .members()
                    .iter()
                    .filter(|field| self.accepts_member(parent, field))
                    .map(|field| field.name.as_str())
                    .collect();
                (parent, fields)
            })
            .collect();
        let excluded = HashSet::from([IDX.to_owned()]);
        for member in shape.members() {
            let mut provisional = ProvisionalTraits::default();
            for (position, (parent, fields)) in parents.iter().enumerate() {
                if self.last_missing_parent == Some(position) {
                    provisional.missing_parent(|_| true);
                }
                if fields.contains(member.name.as_str()) {
                    let parent_member = format!("{parent}${}", member.name);
                    let values = model.schema_traits(&parent_member);
                    provisional.inherit(
                        &parent_member,
                        sources,
                        |_| true,
                        // String enum members supply a value even before inference.
                        |id| (id == ENUM_VALUE && is_string_enum) || values.contains_key(id),
                    );
                    let keys = values
                        .keys()
                        .map(String::as_str)
                        .chain(is_string_enum.then_some(ENUM_VALUE));
                    provisional
                        .inherit_exports(&parent_member, keys, sources, &excluded, |id| id != IDX);
                } else if sources.uncertain_member_suppliers.contains(*parent) {
                    provisional.missing_parent(|_| true);
                }
            }
            if self.last_missing_parent == Some(parents.len()) {
                provisional.missing_parent(|_| true);
            }
            let target = format!("{id}${}", member.name);
            provisional.finish(&target, model.traits.get(&target), sources);
        }
    }
}

// Defaults share constraint export precedence but do not constrain trait values.
fn inherited_constraints() -> impl Iterator<Item = &'static str> {
    CONSTRAINTS.into_iter().chain([defaults::ID])
}

#[derive(Default)]
struct ProvisionalTraits {
    constraints: HashSet<&'static str>,
    settled: Option<HashSet<String>>,
}

impl ProvisionalTraits {
    fn missing_parent(&mut self, include: impl Fn(&str) -> bool) {
        self.missing(include);
        self.settled = Some(HashSet::new());
    }

    // A later open parent can replace any earlier value except a settled
    // absence or a non-exported trait. Known exports settle their own keys.
    fn inherit_exports<'a>(
        &mut self,
        parent: &str,
        keys: impl Iterator<Item = &'a str>,
        sources: &ValidationSources,
        local: &HashSet<String>,
        exported: impl Fn(&str) -> bool,
    ) {
        let parent_settled = sources.settled_traits.get(parent);
        if let Some(known) = parent_settled {
            if let Some(settled) = &mut self.settled {
                settled.retain(|id| !exported(id) || known.contains(id));
            } else {
                self.settled = Some(known.union(local).cloned().collect());
            }
        }
        if let Some(settled) = &mut self.settled {
            settled.extend(
                keys.filter(|id| {
                    exported(id) && parent_settled.is_none_or(|known| known.contains(*id))
                })
                .map(str::to_owned),
            );
        }
    }

    fn missing(&mut self, include: impl Fn(&str) -> bool) {
        self.constraints
            .extend(inherited_constraints().filter(|id| include(id)));
    }

    fn inherit(
        &mut self,
        parent: &str,
        sources: &ValidationSources,
        include: impl Fn(&str) -> bool,
        is_applied: impl Fn(&str) -> bool,
    ) {
        let status = sources.constraint_status(parent);
        let provisional = sources.provisional_constraints.get(parent);
        for id in inherited_constraints().filter(|id| include(id)) {
            if provisional.is_some_and(|traits| traits.contains(id)) {
                let _ = self.constraints.insert(id);
            } else if status.has_failed(id) || is_applied(id) {
                let _ = self.constraints.remove(id);
            }
        }
    }

    fn finish(mut self, target: &str, local: Option<&Traits>, sources: &mut ValidationSources) {
        if let Some(mut settled) = self.settled {
            // Relationship traits inherited in the first pass are not local.
            let inherited = sources.inherited.get(target);
            settled.extend(
                local
                    .into_iter()
                    .flat_map(Traits::keys)
                    .filter(|id| inherited.is_none_or(|ids| !ids.contains(*id)))
                    .cloned(),
            );
            let _ = settled.insert(MIXIN.into());
            if target.contains('$') {
                let _ = settled.insert(IDX.into());
            }
            drop(sources.settled_traits.insert(target.into(), settled));
        }
        let status = sources.constraint_status(target);
        self.constraints.retain(|id| {
            !status.has_failed(id) && !local.is_some_and(|local| local.contains_key(*id))
        });
        if !self.constraints.is_empty() {
            drop(
                sources
                    .provisional_constraints
                    .insert(target.into(), self.constraints),
            );
        }
    }
}

fn resolve_inherited_traits(
    target: &str,
    mut inherited: InheritedTraits<'_>,
    local: Option<&Traits>,
    sources: &ValidationSources,
) -> InheritedApplications {
    if sources.defaults.unresolved.contains(target) {
        let _ = inherited.remove(defaults::ID);
    }
    let mut applications = InheritedApplications::default();
    for (id, candidate) in inherited {
        if sources.is_disputed(target, id) || sources.constraint_status(target).has_failed(id) {
            continue;
        }
        let has_local = local.is_some_and(|local| local.contains_key(id));
        let Some(Candidate {
            value,
            location,
            incomplete,
        }) = candidate
        else {
            if !has_local {
                applications.failures.push(id.to_owned());
            }
            continue;
        };
        if has_local {
            // Keep the seeded IO value. Only an inherited marker object can
            // replace its site; unknown fields still warn on the mixin.
            if !matches!(value, Some(Value::Object(_)))
                || location.is_none_or(|site| site.is_synthetic)
                || !sources
                    .origins
                    .get(target)
                    .and_then(|values| values.get(id))
                    .is_some_and(|site| site.is_synthetic)
            {
                continue;
            }
        } else {
            if let Some(value) = value {
                drop(applications.values.insert(id.to_owned(), value.clone()));
            }
            if incomplete {
                let _ = applications.incomplete.insert(id.to_owned());
            }
        }
        if let Some(location) = location {
            drop(
                applications
                    .locations
                    .insert(id.to_owned(), location.inherited()),
            );
        }
    }
    applications
}

fn merge_candidates<'a>(
    inherited: &mut InheritedTraits<'a>,
    values: Option<&'a Traits>,
    parent: &str,
    sources: &'a ValidationSources,
    include: impl Fn(&str) -> bool,
) {
    let incomplete = sources.incomplete_traits.get(parent);
    for (id, value) in values.into_iter().flatten() {
        if id != MIXIN && include(id) {
            let location = sources
                .origins
                .get(parent)
                .and_then(|values| values.get(id));
            let candidate = is_constructible_trait(id, value).then_some(Candidate {
                value: Some(value),
                location,
                incomplete: incomplete.is_some_and(|ids| ids.contains(id)),
            });
            let _ = inherited.insert(id, candidate);
        }
    }
    for id in incomplete.into_iter().flatten() {
        if include(id) && !values.is_some_and(|traits| traits.contains_key(id)) {
            let _ = inherited.insert(
                id,
                Some(Candidate {
                    value: None,
                    location: None,
                    incomplete: true,
                }),
            );
        }
    }
    // An unresolved winner masks earlier parents, but a later parent or
    // local application can still replace it.
    for &id in sources.disputed.get(parent).into_iter().flatten() {
        if include(id) {
            let _ = inherited.insert(id, None);
        }
    }
}

fn merge_member_traits<'a>(
    (shape, member): (&str, &str),
    base: &ResolvedShape,
    parent: &str,
    values: Option<&'a Traits>,
    sources: &'a ValidationSources,
    inherited: &mut BTreeMap<String, InheritedTraits<'a>>,
) {
    let values = values.filter(|values| values.len() > 1 || !values.contains_key(MIXIN));
    let is_implicit = matches!(base, ResolvedShape::Enum(EnumKind::String, _))
        && !values.is_some_and(|traits| traits.contains_key(ENUM_VALUE));
    let failed_default = sources.defaults.unresolved.contains(parent);
    // Sparse replay needs the member entry even when no trait survives.
    let candidates = inherited.entry(format!("{shape}${member}")).or_default();
    if is_implicit {
        let _ = candidates.remove(ENUM_VALUE);
    }
    // A member index on a mixin stays on its invalid original application.
    merge_candidates(candidates, values, parent, sources, |id| id != IDX);
    if failed_default {
        let _ = candidates.insert(defaults::ID, None);
    }
}

pub(super) fn namespace(id: &str) -> &str {
    id.split_once('#').map_or("", |(namespace, _)| namespace)
}

#[cfg(test)]
mod tests;
