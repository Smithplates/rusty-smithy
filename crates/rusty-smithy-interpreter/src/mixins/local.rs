use std::collections::{BTreeMap, HashMap, HashSet};
use std::convert::Infallible;
use std::rc::Rc;

use rusty_smithy_ast::EnumKind;

use crate::{
    Declaration, Declarations, DiagnosticKind, Emit, Model, ResolvedShape, SourceRange,
    ValidationSources,
    aggregate::NamedOrigin,
    defaults,
    enums::{ENUM_VALUE, LocalWires, Wire, Wires, wire_key},
    reconcile::{Candidate, ComparisonTarget, MixinRejections, Rejections, sorted_targets},
    traits::Relationships,
};

use super::{
    Exclusions, Inheritance, MemberSites, Parent, Parents, elision_spans, is_directly_private,
};

pub(in crate::mixins) struct Provider<'d> {
    pub(super) definition: ResolvedShape,
    rejections: Rejections,
    pub(super) origins: MemberSites<'d>,
    enum_inheritance: Option<EnumInheritance>,
    source: &'d str,
}

type Occurrence = (String, usize);
type MemberDefaultContexts<'a> = HashMap<(&'a str, usize), HashMap<DefaultGroup, usize>>;

#[derive(Default)]
pub(crate) struct Occurrences {
    roots: HashMap<String, HashMap<usize, usize>>,
    incompatible: HashSet<String>,
    members: HashMap<String, BTreeMap<usize, MemberSite>>,
    rejected: HashMap<String, HashSet<usize>>,
    contested: HashSet<String>,
    default_consumers: HashSet<String>,
}

struct MemberSite {
    target: String,
    target_group: TargetGroup,
    unindexed_target_file: Option<usize>,
    owner_group: usize,
    rejected: bool,
}

#[derive(Clone, Copy)]
pub(crate) enum DefaultSelection {
    Anchored(usize),
    Unique(usize),
    Ambiguous,
    Missing,
}

impl DefaultSelection {
    pub(crate) fn file(self) -> Option<usize> {
        match self {
            Self::Anchored(file) | Self::Unique(file) => Some(file),
            Self::Ambiguous | Self::Missing => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TargetGroup {
    Indexed(usize),
    Unindexed,
    Ambiguous,
}

#[derive(PartialEq, Eq, Hash)]
pub(crate) enum DefaultGroup {
    Indexed(usize, Option<usize>),
    Unindexed(usize),
    // The member owner group is known, but the target group needs consumer context.
    Unanchored(usize),
}

impl Occurrences {
    pub(crate) fn is_incompatible(&self, root: &str) -> bool {
        self.incompatible.contains(root)
    }

    pub(crate) fn affects_default(&self, root: &str, id: &str, target: &str) -> bool {
        self.contested.contains(id)
            || self.is_incompatible(target)
            || self.default_consumers.contains(root)
            || self.default_consumers.contains(target)
    }

    fn index_default_consumers(&mut self, order: &[(&str, usize, Vec<Parent<'_>>)]) {
        // All conflicts are indexed before this provider-first pass.
        for &(root, _, ref parents) in order {
            if parents.iter().any(|parent| {
                !parent.cyclic
                    && (self.is_incompatible(parent.id)
                        || self.default_consumers.contains(parent.id))
            }) {
                let _ = self.default_consumers.insert(root.into());
            }
        }
    }

    fn group_at(&self, root: &str, file: usize) -> Option<usize> {
        self.roots.get(root)?.get(&file).copied()
    }

    pub(crate) fn select_root(
        &self,
        root: &str,
        anchors: impl IntoIterator<Item = usize>,
        fallback: Option<usize>,
    ) -> DefaultSelection {
        if let Some(file) = anchors
            .into_iter()
            .find(|&file| self.group_at(root, file).is_some())
        {
            DefaultSelection::Anchored(file)
        } else if self.is_incompatible(root) {
            DefaultSelection::Ambiguous
        } else {
            fallback.map_or(DefaultSelection::Missing, DefaultSelection::Unique)
        }
    }

    pub(crate) fn default_parent_file(
        &self,
        parent: &str,
        owner: usize,
        fallback: usize,
    ) -> Option<usize> {
        let root = parent.split_once('$').map_or(parent, |(root, _)| root);
        self.select_root(root, [owner], Some(fallback)).file()
    }

    pub(crate) fn is_rejected(&self, member: &str, file: usize) -> Option<bool> {
        let (root, _) = member.split_once('$')?;
        self.roots.get(root)?.contains_key(&file).then(|| {
            self.rejected
                .get(member)
                .is_some_and(|files| files.contains(&file))
        })
    }

    pub(crate) fn has_member_in_file(&self, id: &str, file: usize) -> Option<bool> {
        let (root, _) = id.split_once('$')?;
        self.roots.get(root)?.contains_key(&file).then(|| {
            self.members
                .get(id)
                .is_some_and(|members| members.contains_key(&file))
        })
    }

    fn application_target_group(&self, site: &MemberSite, file: usize) -> Option<TargetGroup> {
        self.group_at(&site.target, file)
            .map(TargetGroup::Indexed)
            .or_else(|| {
                (site.unindexed_target_file == Some(file)).then_some(TargetGroup::Unindexed)
            })
    }

    pub(crate) fn default_group(
        &self,
        id: &str,
        owner: usize,
        application: Option<usize>,
    ) -> Option<DefaultGroup> {
        if let Some(site) = self.members.get(id).and_then(|members| members.get(&owner)) {
            let target = application
                .and_then(|file| self.application_target_group(site, file))
                .unwrap_or(site.target_group);
            return match target {
                TargetGroup::Indexed(group) => {
                    Some(DefaultGroup::Indexed(site.owner_group, Some(group)))
                }
                TargetGroup::Unindexed => Some(DefaultGroup::Indexed(site.owner_group, None)),
                TargetGroup::Ambiguous => None,
            };
        }
        Some(
            self.group_at(id, owner)
                .map_or(DefaultGroup::Unindexed(owner), |group| {
                    DefaultGroup::Indexed(group, None)
                }),
        )
    }

    pub(crate) fn unanchored_default_group(&self, id: &str, owner: usize) -> Option<DefaultGroup> {
        let site = self.members.get(id)?.get(&owner)?;
        Some(DefaultGroup::Unanchored(site.owner_group))
    }

    pub(crate) fn application_default_group(
        &self,
        id: &str,
        owner: usize,
        file: usize,
    ) -> Option<DefaultGroup> {
        self.default_group(id, owner, Some(file))
            .or_else(|| self.unanchored_default_group(id, owner))
    }

    pub(crate) fn external_default_owner(
        &self,
        id: &str,
        file: usize,
        canonical: usize,
    ) -> DefaultSelection {
        let Some(members) = self.members.get(id) else {
            return self.select_root(id, [file], Some(canonical));
        };
        let (anchored, mut matching) = self.matching_default_owners(id, file);
        let Some((&owner, site)) = matching.next() else {
            return if members.contains_key(&canonical) {
                DefaultSelection::Unique(canonical)
            } else {
                DefaultSelection::Missing
            };
        };
        let key = |site: &MemberSite| {
            let natural = site.target_group;
            let target = if anchored {
                self.application_target_group(site, file).unwrap_or(natural)
            } else {
                natural
            };
            (site.owner_group, target)
        };
        let group = key(site);
        if matching.any(|(_, site)| key(site) != group) {
            return DefaultSelection::Ambiguous;
        }
        if anchored {
            DefaultSelection::Anchored(owner)
        } else {
            DefaultSelection::Unique(owner)
        }
    }

    fn matching_default_owners(
        &self,
        id: &str,
        file: usize,
    ) -> (bool, impl Iterator<Item = (&usize, &MemberSite)>) {
        let eligible = self
            .members
            .get(id)
            .into_iter()
            .flatten()
            .filter(|(_, site)| !site.rejected);
        let matches_anchor = move |site: &MemberSite| {
            self.application_target_group(site, file)
                .is_some_and(|group| {
                    site.target_group == group || site.target_group == TargetGroup::Ambiguous
                })
        };
        let anchored = eligible.clone().any(|(_, site)| matches_anchor(site));
        (
            anchored,
            eligible.filter(move |(_, site)| !anchored || matches_anchor(site)),
        )
    }

    pub(crate) fn possible_default_groups(
        &self,
        id: &str,
        file: usize,
    ) -> impl Iterator<Item = DefaultGroup> {
        let (_, members) = self.matching_default_owners(id, file);
        let roots = self.roots.get(id).into_iter().flat_map(HashMap::keys);
        members
            .map(|(owner, _)| owner)
            .chain(roots)
            .filter_map(move |&owner| self.application_default_group(id, owner, file))
    }
}

#[derive(PartialEq, Eq, Hash)]
struct DefinitionKey<'a> {
    root: &'a str,
    kind: &'static str,
    members: Vec<(&'a str, ComparisonTarget<'a>)>,
    parents: Vec<(&'a str, Option<usize>)>,
    enum_group: Option<usize>,
}

struct DefaultParents {
    owner: Occurrence,
    parents: Vec<Occurrence>,
    members: Vec<(String, Vec<Occurrence>)>,
    incomplete: bool,
}

impl DefaultParents {
    fn new<'a>(
        (id, definition): (&str, &ResolvedShape),
        inheritance: &Inheritance<'_>,
        exclusions: &Exclusions,
        parent_file: &impl Fn(&str) -> Option<usize>,
        local_parent: impl Fn(&str) -> Option<&'a ResolvedShape>,
        has_errors: bool,
    ) -> Self {
        let parents = inheritance
            .parents
            .iter()
            .filter_map(|&parent| {
                let super::MixinMarker::Valid(local) = exclusions.get(parent)? else {
                    return None;
                };
                let file = parent_file(parent)?;
                (!local.contains(defaults::ID)).then(|| (parent.to_owned(), file))
            })
            .collect();
        let members = if let ResolvedShape::Structure(fields) = definition {
            Self::member_suppliers(id, fields, inheritance, parent_file, local_parent)
        } else {
            Vec::new()
        };
        Self {
            owner: (id.to_owned(), parent_file(id).expect("indexed mixin")),
            parents,
            members,
            incomplete: has_errors || inheritance.last_missing_parent.is_some(),
        }
    }

    fn member_suppliers<'a>(
        id: &str,
        fields: &[crate::ResolvedMember],
        inheritance: &Inheritance<'_>,
        parent_file: &impl Fn(&str) -> Option<usize>,
        local_parent: impl Fn(&str) -> Option<&'a ResolvedShape>,
    ) -> Vec<(String, Vec<Occurrence>)> {
        let mut suppliers = vec![Vec::new(); fields.len()];
        let positions: HashMap<_, _> = fields
            .iter()
            .enumerate()
            .map(|(index, field)| (field.name.as_str(), index))
            .collect();
        for &parent in &inheritance.parents {
            let Some((file, shape)) = parent_file(parent).zip(local_parent(parent)) else {
                continue;
            };
            for member in shape.members() {
                if let Some(&index) = positions.get(member.name.as_str())
                    && fields[index].target == member.target
                    && !inheritance.ambiguous.contains(&member.name)
                    && inheritance.supplies_target(parent, member)
                {
                    suppliers[index].push((format!("{parent}${}", member.name), file));
                }
            }
        }
        fields
            .iter()
            .zip(suppliers)
            .map(|(field, parents)| (format!("{id}${}", field.name), parents))
            .collect()
    }
}

struct EnumInheritance {
    parents: Vec<Occurrence>,
    declared_parents: Vec<String>,
    last_missing_parent: Option<usize>,
    ambiguous: HashSet<String>,
    inaccessible: HashSet<String>,
    complete: bool,
}

impl EnumInheritance {
    fn without_parents(complete: bool) -> Self {
        Self {
            parents: Vec::new(),
            declared_parents: Vec::new(),
            last_missing_parent: None,
            ambiguous: HashSet::new(),
            inaccessible: HashSet::new(),
            complete,
        }
    }
}

#[derive(PartialEq, Eq, Hash)]
struct EnumGroupKey<'a> {
    id: &'a str,
    kind: &'static str,
    members: Vec<(&'a str, ComparisonTarget<'a>)>,
    declared_parents: &'a [String],
    parent_groups: Vec<usize>,
    last_missing_parent: Option<usize>,
    complete: bool,
}

#[derive(Default)]
pub(crate) struct LocalMixins<'d> {
    providers: HashMap<String, HashMap<usize, Provider<'d>>>,
    enum_order: Vec<Occurrence>,
    enum_groups: HashMap<String, HashMap<usize, usize>>,
    enum_representatives: Vec<Occurrence>,
    enum_member_groups: HashMap<String, HashMap<String, Vec<usize>>>,
    default_parents: Vec<DefaultParents>,
    pub(crate) occurrences: Rc<Occurrences>,
}

impl<'d> LocalMixins<'d> {
    pub(crate) fn definition(&self, id: &str, file: usize) -> Option<&ResolvedShape> {
        Some(&self.provider(id, file)?.definition)
    }

    pub(in crate::mixins) fn provider(&self, id: &str, file: usize) -> Option<&Provider<'d>> {
        self.providers.get(id)?.get(&file)
    }

    pub(in crate::mixins) fn rejections(&self, id: &str, file: usize) -> Option<&Rejections> {
        Some(&self.provider(id, file)?.rejections)
    }

    pub(crate) fn enum_group(&self, id: &str, file: usize) -> Option<usize> {
        self.enum_groups.get(id)?.get(&file).copied()
    }

    pub(crate) fn enum_member_groups(&self, id: &str, member: &str) -> &[usize] {
        self.enum_member_groups
            .get(id)
            .and_then(|members| members.get(member))
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn enum_kind(&self, group: usize) -> EnumKind {
        let (id, file) = &self.enum_representatives[group];
        let ResolvedShape::Enum(kind, _) = self.providers[id][file].definition else {
            unreachable!("scheduled enum");
        };
        kind
    }

    pub(crate) fn build(
        model: &mut Model,
        parents: &Parents<'_>,
        candidates: &[Candidate<'d>],
        declarations: &Declarations<'d>,
        (exclusions, relationships): (&Exclusions, &Relationships<'_>),
        rejected: &HashMap<String, Rejections>,
    ) -> Self {
        let mut result = Self::default();
        let mut pending = pending_occurrences(model, parents, declarations, candidates);
        if pending.is_empty() {
            return result;
        }
        let occurrences: HashMap<_, _> = candidates
            .iter()
            .map(|c| ((c.id.as_str(), c.file_index), c))
            .collect();
        let parent_file = |id: &str, file| {
            declarations.get(id).map(|d| {
                if d.in_file(file).is_some() {
                    file
                } else {
                    d.file_index
                }
            })
        };
        let node_id = |id: &str, file| format!("{file}:{id}");
        // Schedule repeated declarations, their consumers and ancestors by source occurrence.
        let mut raw = BTreeMap::new();
        let mut nodes = HashMap::new();
        while let Some((id, file)) = pending.pop() {
            let key = node_id(id, file);
            if nodes.contains_key(&key) {
                continue;
            }
            let bases: Vec<_> = occurrences.get(&(id, file)).map_or_else(
                || {
                    parents
                        .get(id)
                        .into_iter()
                        .flatten()
                        .map(|edge| edge.id)
                        .collect()
                },
                |c| c.parents.iter().map(String::as_str).collect(),
            );
            let dependencies = bases
                .iter()
                .map(|&base| {
                    let occurrence = parent_file(base, file);
                    if let Some(file) = occurrence {
                        pending.push((base, file));
                    }
                    node_id(base, occurrence.unwrap_or(file))
                })
                .collect();
            drop(raw.insert(key.clone(), dependencies));
            drop(nodes.insert(key, ((id, file), bases)));
        }
        // An authored root has no dependency edges but can still be a local provider.
        let mut schedule = super::unique_parents(&raw);
        let Ok(order) = super::order(&mut schedule, |_, _| Ok::<_, Infallible>(()));
        let mut definition_order = Vec::new();
        for key in order {
            let ((id, file), bases) = &nodes[key];
            let (id, file) = (*id, *file);
            let candidate = occurrences.get(&(id, file));
            let (definition, rejections) = candidate.map_or_else(
                || {
                    (
                        model.shapes[id].clone(),
                        rejected.get(id).cloned().unwrap_or_default(),
                    )
                },
                |c| (c.definition.clone(), c.rejections.clone()),
            );
            let edges: Vec<_> = schedule[key]
                .iter()
                .map(|edge| Parent {
                    id: bases[edge.position],
                    position: edge.position,
                    cyclic: edge.cyclic,
                    blocks_markers: false,
                })
                .collect();
            let provider = result.compose_provider(
                model,
                (
                    id,
                    declarations[id].shape_for(Some(file)),
                    candidate.map_or(declarations[id].source, |c| c.source),
                ),
                (definition, rejections),
                (&edges, exclusions),
                |parent| parent_file(parent, file),
                |target, ns| is_directly_private(target, ns, relationships, declarations),
            );
            if provider.enum_inheritance.is_some() {
                result.enum_order.push((id.into(), file));
            }
            definition_order.push((id, file, edges));
            let providers = result.providers.entry(id.into()).or_default();
            drop(providers.insert(file, provider));
        }
        result.index_enum_groups();
        result.occurrences = Rc::new(result.index_occurrences(&definition_order, parent_file));
        result
    }

    pub(crate) fn settle_defaults(&self, defaults: &mut defaults::Sources) {
        let contexts = self.member_default_contexts();
        for scope in &self.default_parents {
            let (id, file) = &scope.owner;
            defaults.inherit_occurrence_default(
                id,
                (*file, None),
                (&scope.parents, scope.incomplete),
            );
            for (member, parents) in &scope.members {
                if let Some(targets) = contexts.get(&(member.as_str(), *file)) {
                    for &target_file in targets.values() {
                        defaults.inherit_occurrence_default(
                            member,
                            (*file, Some(target_file)),
                            (parents, scope.incomplete),
                        );
                    }
                }
            }
        }
    }

    fn member_default_contexts(&self) -> MemberDefaultContexts<'_> {
        let mut contexts = MemberDefaultContexts::new();
        // Pass each distinct consumer target group to its suppliers before
        // settling defaults in provider order.
        for scope in self.default_parents.iter().rev() {
            let owner = scope.owner.1;
            for (member, parents) in &scope.members {
                let key = (member.as_str(), owner);
                let mut targets = contexts.remove(&key).unwrap_or_default();
                if let Some(group) = self.occurrences.default_group(member, owner, None) {
                    let _ = targets.entry(group).or_insert(owner);
                }
                for (parent, file) in parents {
                    let Some(provider) = self.occurrences.default_parent_file(parent, owner, *file)
                    else {
                        continue;
                    };
                    let supplied = contexts.entry((parent.as_str(), provider)).or_default();
                    for &target_file in targets.values() {
                        if let Some(group) =
                            self.occurrences
                                .default_group(parent, provider, Some(target_file))
                        {
                            let _ = supplied.entry(group).or_insert(target_file);
                        }
                    }
                }
                drop(contexts.insert(key, targets));
            }
        }
        contexts
    }

    fn index_occurrences<'a>(
        &'a self,
        order: &[(&'a str, usize, Vec<Parent<'a>>)],
        parent_file: impl Fn(&str, usize) -> Option<usize>,
    ) -> Occurrences {
        let mut index = Occurrences::default();
        let mut keys = HashMap::new();
        for &(root, file, ref parents) in order {
            let provider = &self.providers[root][&file];
            let key = DefinitionKey {
                root,
                kind: provider.definition.keyword(),
                members: sorted_targets(&provider.definition, &provider.rejections),
                enum_group: self.enum_group(root, file),
                parents: parents
                    .iter()
                    .map(|edge| {
                        let group = (!edge.cyclic)
                            .then(|| {
                                index
                                    .roots
                                    .get(edge.id)?
                                    .get(&parent_file(edge.id, file)?)
                                    .copied()
                            })
                            .flatten();
                        (edge.id, group)
                    })
                    .collect(),
            };
            let next = keys.len();
            let group = *keys.entry(key).or_insert(next);
            let groups = index.roots.entry(root.into()).or_default();
            if groups.values().next().is_some_and(|&first| first != group) {
                let _ = index.incompatible.insert(root.into());
            }
            let _ = groups.insert(file, group);
            for member in provider.rejections.rejected_members(root) {
                let _ = index.rejected.entry(member).or_default().insert(file);
            }
            for member in provider.definition.members() {
                let id = format!("{root}${}", member.name);
                let rejected = provider.rejections.has_rejected_member(&member.name);
                drop(index.members.entry(id).or_default().insert(
                    file,
                    MemberSite {
                        target: member.target.clone(),
                        target_group: TargetGroup::Unindexed,
                        unindexed_target_file: None,
                        owner_group: group,
                        rejected,
                    },
                ));
            }
        }
        let mut members = std::mem::take(&mut index.members);
        for (id, files) in &mut members {
            for (&file, site) in &mut *files {
                let fallback = parent_file(&site.target, file);
                let selection = index.select_root(&site.target, [file], fallback);
                if matches!(selection, DefaultSelection::Ambiguous) {
                    site.target_group = TargetGroup::Ambiguous;
                } else if let Some(group) = selection
                    .file()
                    .and_then(|target_file| index.group_at(&site.target, target_file))
                {
                    site.target_group = TargetGroup::Indexed(group);
                } else {
                    site.unindexed_target_file = fallback;
                }
            }
            let (root, _) = id.split_once('$').expect("indexed member ID");
            if files.len() != index.roots[root].len()
                || files.values().next().is_some_and(|first| {
                    files.values().any(|site| {
                        (
                            site.owner_group,
                            site.target_group,
                            &site.target,
                            site.rejected,
                        ) != (
                            first.owner_group,
                            first.target_group,
                            &first.target,
                            first.rejected,
                        )
                    })
                })
            {
                let _ = index.contested.insert(id.clone());
            }
        }
        index.members = members;
        index.index_default_consumers(order);
        index
    }

    fn index_enum_groups(&mut self) {
        // Parent groups are settled in topological order. Hash each signature
        // once instead of comparing a declaration with every other repeat.
        let mut groups = HashMap::new();
        for (id, file) in &self.enum_order {
            let provider = &self.providers[id][file];
            let scope = provider.enum_inheritance.as_ref().expect("scheduled enum");
            let key = EnumGroupKey {
                id,
                kind: provider.definition.keyword(),
                members: sorted_targets(&provider.definition, &provider.rejections),
                declared_parents: &scope.declared_parents,
                parent_groups: scope
                    .parents
                    .iter()
                    .map(|(id, file)| self.enum_groups[id][file])
                    .collect(),
                last_missing_parent: scope.last_missing_parent,
                complete: scope.complete,
            };
            let group = *groups.entry(key).or_insert_with(|| {
                let group = self.enum_representatives.len();
                self.enum_representatives.push((id.clone(), *file));
                group
            });
            let _ = self
                .enum_groups
                .entry(id.clone())
                .or_default()
                .insert(*file, group);
            if *file < self.enum_representatives[group].1 {
                self.enum_representatives[group].1 = *file;
            }
        }
        for (group, (id, file)) in self.enum_representatives.iter().enumerate() {
            let groups = self.enum_member_groups.entry(id.clone()).or_default();
            for member in self.providers[id][file].definition.members() {
                let occurrences = groups.entry(member.name.clone()).or_default();
                if occurrences.last() != Some(&group) {
                    occurrences.push(group);
                }
            }
        }
    }

    fn compose_provider(
        &mut self,
        model: &mut Model,
        (id, shape, source): (&str, &'d rusty_smithy_ast::Shape, &'d str),
        (definition, mut rejections): (ResolvedShape, Rejections),
        (edges, exclusions): (&[Parent<'_>], &Exclusions),
        parent_file: impl Fn(&str) -> Option<usize>,
        private: impl Fn(&str, &str) -> bool,
    ) -> Provider<'d> {
        let mut local_sites: MemberSites<'_> = Declaration::member_spans(shape)
            .into_iter()
            .filter(|(name, _)| !rejections.has_rejected_member(name))
            .map(|(name, span)| (name, (source, span)))
            .collect();
        if edges.is_empty() {
            return Provider {
                enum_inheritance: matches!(definition, ResolvedShape::Enum(..))
                    .then(|| EnumInheritance::without_parents(shape.mixins.is_empty())),
                definition,
                rejections,
                origins: local_sites,
                source,
            };
        }
        // Resolve the occurrence with the ordinary composition rules, while
        // leaving the canonical model and its diagnostic traversal intact.
        let original = model
            .shapes
            .insert(id.into(), definition)
            .expect("indexed mixin");
        let mut rejected_targets = MixinRejections::new(model.shapes[id].members());
        let mut has_errors = false;
        let Ok(inheritance) = model.inherit(
            (id, false),
            edges,
            exclusions,
            (private, |parent| {
                self.definition(parent, parent_file(parent)?)
            }),
            (
                &elision_spans(shape),
                std::mem::take(&mut rejections.ambiguous),
            ),
            |_, kind, _| {
                has_errors = true;
                rejected_targets.capture(&kind);
                if let DiagnosticKind::MixinConflict(member) = kind
                    && let Some((_, name)) = member.split_once('$')
                {
                    let _ = local_sites.remove(name);
                }
                Ok::<_, Infallible>(())
            },
        );
        let definition = model
            .shapes
            .insert(id.into(), original)
            .expect("indexed mixin");
        let default_parents = DefaultParents::new(
            (id, &definition),
            &inheritance,
            exclusions,
            &parent_file,
            |id| self.definition(id, parent_file(id)?),
            has_errors,
        );
        self.default_parents.push(default_parents);
        let accepted = inheritance
            .parents
            .iter()
            .filter_map(|parent| self.rejections(parent, parent_file(parent)?));
        rejected_targets.merge(definition.members(), &mut rejections, accepted);
        let local_parent = |parent: &str| self.provider(parent, parent_file(parent)?);
        let mut origins = inheritance.collect_member_origins(
            model,
            |parent| local_parent(parent).map(|p| &p.definition),
            |parent, name| {
                local_parent(parent)?
                    .origins
                    .get_key_value(name)
                    .map(|(&name, &site)| (name, site))
            },
        );
        origins.extend(local_sites);
        let enum_inheritance = matches!(definition, ResolvedShape::Enum(..)).then(|| {
            let complete = !has_errors
                && inheritance.is_complete(edges, |parent| {
                    local_parent(parent)
                        .and_then(|provider| provider.enum_inheritance.as_ref())
                        .is_none_or(|scope| !scope.complete)
                });
            EnumInheritance {
                parents: inheritance
                    .parents
                    .iter()
                    .filter_map(|&parent| Some((parent.to_owned(), parent_file(parent)?)))
                    .collect(),
                declared_parents: edges.iter().map(|parent| parent.id.to_owned()).collect(),
                last_missing_parent: inheritance.last_missing_parent,
                ambiguous: inheritance.ambiguous,
                inaccessible: inheritance.inaccessible,
                complete,
            }
        });
        Provider {
            definition,
            rejections,
            origins,
            enum_inheritance,
            source,
        }
    }

    pub(crate) fn check_enum_occurrences<E>(
        &self,
        declarations: &Declarations<'_>,
        merged_model: &Model,
        merged_sources: &mut ValidationSources,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let contested: HashSet<_> = self
            .enum_representatives
            .iter()
            .filter(|(id, file)| {
                declarations[id].has_kind_conflict || *file != declarations[id].file_index
            })
            .map(|(id, _)| id.as_str())
            .collect();
        if contested.is_empty() {
            return Ok(());
        }
        // Member inheritance has not run on the merged model yet. Use the
        // direct applications merged by the production pass for its group.
        let merged: HashMap<_, _> = self
            .enum_representatives
            .iter()
            .enumerate()
            .filter(|(_, (id, file))| *file == declarations[id].file_index)
            .map(|(group, (id, _))| {
                (
                    group,
                    effective_wires(id, &merged_model.shapes[id], merged_model, merged_sources),
                )
            })
            .collect();
        let wires = &mut merged_sources.defaults.enum_wires;
        let mut effective = HashMap::<usize, Wires>::new();
        let mut checked = HashMap::new();
        for (id, file) in &self.enum_order {
            let group = self.enum_groups[id][file];
            if effective.contains_key(&group) {
                continue;
            }
            let (id, file) = &self.enum_representatives[group];
            let provider = &self.providers[id][file];
            let scope = provider.enum_inheritance.as_ref().expect("scheduled enum");
            let affected = contested.contains(id.as_str())
                || scope
                    .parents
                    .iter()
                    .any(|(id, file)| checked.contains_key(&self.enum_groups[id][file]));
            let (mut model, sources) =
                self.enum_group_model(group, merged.get(&group), wires, &effective);
            drop(effective.insert(
                group,
                effective_wires(id, &provider.definition, &model, &sources),
            ));
            if affected {
                model.infer_enum_values(&sources);
                let origin = NamedOrigin::new(declarations[id].shape_for(Some(*file)));
                let values = model.check_enum(
                    id,
                    &sources,
                    scope.complete,
                    |index, _| {
                        let name = &provider.definition.members()[index].name;
                        provider.origins.get(name.as_str()).map_or_else(
                            || {
                                SourceRange::new(
                                    provider.source,
                                    origin.member_name_span(&provider.definition, Some(index)),
                                )
                            },
                            |(source, span)| SourceRange::new(source, span),
                        )
                    },
                    &mut |diagnostic| wires.emit_finding(diagnostic, emit),
                )?;
                drop(checked.insert(group, Rc::new(values)));
            }
        }
        for (id, file) in &self.enum_order {
            if let Some(values) = checked.get(&self.enum_groups[id][file]) {
                drop(
                    wires
                        .checked
                        .entry(id.clone())
                        .or_default()
                        .insert(*file, Rc::clone(values)),
                );
            }
        }
        Ok(())
    }

    fn enum_group_model(
        &self,
        group: usize,
        merged: Option<&Wires>,
        wires: &LocalWires,
        effective: &HashMap<usize, Wires>,
    ) -> (Model, ValidationSources) {
        let (root, file) = &self.enum_representatives[group];
        let provider = &self.providers[root][file];
        let scope = provider.enum_inheritance.as_ref().expect("scheduled enum");
        let mut model = Model::default();
        let mut sources = ValidationSources::default();
        for (id, file) in &scope.parents {
            let base = &self.providers[id][file];
            drop(model.shapes.insert(id.clone(), base.definition.clone()));
            if base.enum_inheritance.as_ref().is_some_and(|p| !p.complete) {
                let _ = sources.uncertain_member_suppliers.insert(id.clone());
            }
            for (id, wire) in &effective[&self.enum_groups[id][file]] {
                load_wire(&mut model, &mut sources, id, wire);
            }
        }
        drop(
            model
                .shapes
                .insert(root.clone(), provider.definition.clone()),
        );
        let ResolvedShape::Enum(kind, members) = &provider.definition else {
            unreachable!("scheduled enum");
        };
        for member in members {
            let id = format!("{root}${}", member.name);
            let application = match merged {
                Some(wires) => wires.get(&id),
                None => wires.application(group, &id),
            };
            if let Some(wire) = application {
                let wire = match wire {
                    Wire::Known(value, _) if wire_key(*kind, &id, Some(value)).is_ok() => wire,
                    _ => &Wire::Unavailable,
                };
                load_wire(&mut model, &mut sources, &id, wire);
            }
        }
        let inheritance = Inheritance {
            parents: scope.parents.iter().map(|(id, _)| id.as_str()).collect(),
            declarations: Vec::new(),
            last_missing_parent: scope.last_missing_parent,
            ambiguous: scope.ambiguous.clone(),
            inaccessible: scope.inaccessible.clone(),
        };
        model.inherit_member_traits(root, inheritance, &mut sources);
        (model, sources)
    }
}

fn pending_occurrences<'a>(
    model: &Model,
    parents: &'a Parents<'_>,
    declarations: &'a Declarations<'_>,
    candidates: &'a [Candidate<'_>],
) -> Vec<(&'a str, usize)> {
    let alternates = candidates.iter().map(|c| (c.id.as_str(), c.file_index));
    let canonical = candidates
        .iter()
        .map(|c| (c.id.as_str(), declarations[&c.id].file_index));
    let mut pending: Vec<_> = alternates.chain(canonical).collect();
    if !pending.is_empty() {
        // A unique consumer can still select a noncanonical mixin occurrence.
        pending.extend(parents.keys().map(|&id| (id, declarations[id].file_index)));
        // A unique member owner can also reference competing default targets.
        pending.extend(declarations.iter().filter_map(|(id, declaration)| {
            (declaration.repeats.is_empty()
                && model.shapes.get(id)?.members().iter().any(|member| {
                    declarations
                        .get(&member.target)
                        .is_some_and(|target| !target.repeats.is_empty())
                }))
            .then_some((id.as_str(), declaration.file_index))
        }));
    }
    pending
}

fn load_wire(model: &mut Model, sources: &mut ValidationSources, id: &str, wire: &Wire) {
    if let Wire::Known(value, origin) = wire {
        drop(
            model
                .traits
                .entry(id.into())
                .or_default()
                .insert(ENUM_VALUE.into(), value.clone()),
        );
        drop(
            sources
                .origins
                .entry(id.into())
                .or_default()
                .insert(ENUM_VALUE.into(), origin.clone()),
        );
        drop(sources.enum_values.insert(id.into(), origin.first.clone()));
    } else {
        sources.record_failure(ENUM_VALUE, id.into());
    }
}

fn effective_wires(
    root: &str,
    definition: &ResolvedShape,
    model: &Model,
    sources: &ValidationSources,
) -> Wires {
    definition
        .members()
        .iter()
        .filter_map(|member| {
            let id = format!("{root}${}", member.name);
            if sources.constraint_status(&id).is_unavailable(ENUM_VALUE) {
                return Some((id, Wire::Unavailable));
            }
            let value = model.traits.get(&id)?.get(ENUM_VALUE)?;
            let origin = sources.origins.get(&id)?.get(ENUM_VALUE)?;
            Some((id, Wire::Known(value.clone(), origin.clone())))
        })
        .collect()
}
