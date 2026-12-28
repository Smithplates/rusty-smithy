use crate::{
    AssembledModel, Declarations, Diagnostic, DiagnosticKind as Kind, Emit, IntroducedBindings,
    Model, ResolvedMember, ResolvedShape, SourceRange, aggregate::TargetKinds, entity, mixins,
    namespace, operation, shape_id, top_level_shapes,
};
use rusty_smithy_ast::{
    Document, EntityPropertyKind as Property, Shape, ShapeKind, SpannedText, Target,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::convert::Infallible;

pub(super) type Index<'a> = (Declarations<'a>, HashMap<String, String>);
pub(super) struct GraphChecks<'a> {
    pub incomplete: &'a mut BTreeSet<String>,
    pub entities: &'a mut Vec<Diagnostic>,
    // Stable declarations from other files can still supply context.
    pub selected: Option<&'a [bool]>,
}

// Resolve before pruning: a missing local name can fall back to the prelude.
// Service traversal sees dangling entity IDs, but resolution can discard
// members, inline collections, operation errors and resource elisions entirely.
fn dropped_edges(
    files: &[(&str, &Document)],
    declarations: &Declarations<'_>,
    omitted: &BTreeSet<String>,
) -> BTreeSet<String> {
    let mut parents = BTreeMap::new();
    let Ok(states) =
        crate::collect_file_state(files, declarations, omitted, &mut parents, &mut |_| {
            Ok::<_, Infallible>(())
        });
    let mut affected = BTreeSet::new();
    let mut missing_fields = HashSet::new();
    for (id, d) in declarations {
        let (ShapeKind::Resource(properties) | ShapeKind::Service(properties)) = &d.shape.kind
        else {
            continue;
        };
        let scope = states[d.file_index].scope();
        let missing = |text: &SpannedText| {
            omitted.contains(&shape_id::resolve(&text.value, scope, declarations).0)
        };
        for property in properties {
            let lost = match &property.kind {
                Property::Identifiers(fields) | Property::Properties(fields) => {
                    let before = missing_fields.len();
                    missing_fields.extend(
                        fields
                            .iter()
                            .filter(|(_, t)| missing(t))
                            .map(|(name, _)| (id.as_str(), name.value.as_str())),
                    );
                    missing_fields.len() != before
                }
                Property::Errors(ids)
                | Property::Operations(ids)
                | Property::Resources(ids)
                | Property::CollectionOperations(ids) => ids.iter().any(missing),
                Property::Lifecycle(_, target) => missing(target),
                Property::Version(_) | Property::Rename(_) => false,
            };
            if lost {
                let _ = affected.insert(id.clone());
            }
        }
    }
    for (id, d) in declarations {
        let scope = states[d.file_index].scope();
        let resolve = |name: &str| shape_id::resolve(name, scope, declarations).0;
        let missing = |text: &SpannedText| omitted.contains(&resolve(&text.value));
        let lost = if let ShapeKind::Operation { properties, .. } = &d.shape.kind {
            properties
                .iter()
                .any(|property| operation::references(property).0.iter().any(missing))
        } else {
            let resource = d.shape.resource.as_ref().map(|r| resolve(&r.target.value));
            d.shape.kind.members().iter().any(|member| {
                if matches!(member.target, Target::Elided(_)) {
                    return resource.as_ref().is_some_and(|r| {
                        omitted.contains(r)
                            || missing_fields.contains(&(r.as_str(), member.name.value.as_str()))
                    });
                }
                targets(&member.target).any(|t| match t {
                    Target::Relative(text) | Target::Absolute(text) => missing(text),
                    _ => false,
                })
            })
        };
        if lost
            || parents
                .get(id)
                .is_some_and(|ids| ids.iter().any(|p| omitted.contains(p)))
        {
            let _ = affected.insert(id.clone());
        }
    }
    affected
}

fn targets(target: &Target) -> impl Iterator<Item = &Target> {
    let mut pending = vec![target];
    std::iter::from_fn(move || {
        let target = pending.pop()?;
        match target {
            Target::List { member, .. } => pending.push(member),
            Target::Map { key, value, .. } => {
                pending.push(value);
                pending.push(key);
            }
            _ => {}
        }
        Some(target)
    })
}

// Keep rejected references out of the graph, but compare their qualified
// identities before mixin recovery or empty targets erase the difference.
type RejectedTargets = BTreeSet<Vec<String>>;
type RejectedMembers = BTreeMap<String, RejectedTargets>;
pub(super) type ComparisonTarget<'a> = (&'a str, Option<&'a RejectedTargets>);

#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Rejections {
    // Consumed during composition, before comparing rejected target identities.
    pub ambiguous: HashSet<String>,
    members: RejectedMembers,
    pub errors: BTreeSet<String>,
}

impl Rejections {
    pub(super) fn has_rejected_member(&self, name: &str) -> bool {
        self.members.contains_key(name)
    }

    pub(super) fn rejected_members(&self, id: &str) -> HashSet<String> {
        self.members
            .keys()
            .map(|name| format!("{id}${name}"))
            .collect()
    }

    fn comparison_target<'a>(&'a self, member: &'a ResolvedMember) -> ComparisonTarget<'a> {
        let rejected = self.members.get(&member.name);
        // A single known ID can match an explicit target without restoring an edge.
        if let Some(ids) = rejected
            && ids.len() == 1
            && let Some([id]) = ids.first().map(Vec::as_slice)
            && id.contains('#')
            && (member.target.is_empty() || member.target == *id)
        {
            return (id, None);
        }
        (&member.target, rejected)
    }

    pub(super) fn record_member(
        &mut self,
        name: &str,
        target: &Target,
        file: &crate::FileResolver<'_, '_>,
        mut identity: Vec<String>,
    ) {
        // Prefix order preserves inline collection structure. Qualified IDs
        // always contain '#', so they cannot alias the collection markers.
        if !matches!(target, Target::Elided(_)) {
            identity.extend(targets(target).map(|t| match t {
                Target::Relative(text) | Target::Absolute(text) => {
                    shape_id::resolve(&text.value, file.state.scope(), file.declarations).0
                }
                Target::List { .. } => "list".into(),
                Target::Map { .. } => "map".into(),
                Target::Elided(_) | Target::EnumValue(_) => String::new(),
            }));
        }
        let _ = self
            .members
            .entry(name.into())
            .or_default()
            .insert(identity);
    }
}

pub(super) struct MixinRejections {
    local: HashMap<String, String>,
    inherited: Rejections,
}

impl MixinRejections {
    pub(super) fn new(members: &[ResolvedMember]) -> Self {
        Self {
            local: members
                .iter()
                .filter(|field| !field.target.is_empty())
                .map(|field| (field.name.clone(), field.target.clone()))
                .collect(),
            inherited: Rejections::default(),
        }
    }

    pub(super) fn capture(&mut self, kind: &Kind) {
        if let Kind::PrivateInheritedOperationError { target, .. } = kind {
            let _ = self.inherited.errors.insert(target.clone());
        } else if let Kind::PrivateInheritedTarget { member, target } = kind
            && let Some((_, name)) = member.split_once('$')
        {
            let _ = self
                .inherited
                .members
                .entry(name.into())
                .or_default()
                .insert(vec![target.clone()]);
        }
    }

    pub(super) fn merge<'a>(
        mut self,
        members: &[ResolvedMember],
        rejections: &mut Rejections,
        parents: impl Iterator<Item = &'a Rejections>,
    ) {
        // Errors accumulate; inherited identities only fill unresolved member slots.
        rejections.errors.extend(self.inherited.errors);
        for parent in parents {
            rejections.errors.extend(parent.errors.iter().cloned());
            for (name, targets) in &parent.members {
                self.inherited
                    .members
                    .entry(name.clone())
                    .or_default()
                    .extend(targets.iter().cloned());
            }
        }
        for field in members {
            // Recovery may clear a slot or keep the inherited target instead.
            if let Some((name, target)) = self.local.remove_entry(&field.name)
                && target != field.target
            {
                let _ = rejections
                    .members
                    .entry(name)
                    .or_default()
                    .insert(vec![target]);
            } else if field.target.is_empty()
                && let Some((name, targets)) = self.inherited.members.remove_entry(&field.name)
            {
                let _ = rejections.members.entry(name).or_insert(targets);
            }
        }
    }
}

// Propagate lost edges in parent-first expansion order.
pub(super) fn propagate_omissions(
    checks: &mut Option<GraphChecks<'_>>,
    order: &[&str],
    parents: &mixins::Parents<'_>,
) {
    let Some(GraphChecks { incomplete, .. }) = checks else {
        return;
    };
    if incomplete.is_empty() {
        return;
    }
    for &id in order {
        if parents[id].iter().any(|p| incomplete.contains(p.id)) {
            let _ = incomplete.insert(id.to_owned());
        }
    }
}

#[derive(Default)]
struct Graph {
    incomplete: BTreeSet<String>,
    early: Vec<Diagnostic>,
    late: Vec<Diagnostic>,
    map_keys: Vec<Diagnostic>,
}

impl Graph {
    fn collect<'a>(
        &mut self,
        files: &[(&'a str, &'a Document)],
        index: Index<'a>,
        omitted: &'a BTreeSet<String>,
        blocked: bool,
        selected: Option<&[bool]>,
        mut local: impl FnMut(Diagnostic),
    ) -> AssembledModel {
        let mut entities = Vec::new();
        let mut http = Vec::new();
        let checks = GraphChecks {
            incomplete: &mut self.incomplete,
            entities: &mut entities,
            selected,
        };
        let Ok(model) = crate::assemble_pass(
            files,
            index,
            omitted,
            Some(checks),
            blocked,
            crate::Findings::All,
            &mut |d| {
                match d.kind {
                    Kind::MixinCycle(_) | Kind::ReusedOperationIo(_) => self.early.push(d),
                    Kind::MissingIndex(_) | Kind::DuplicateIndex(..) | Kind::IndexGap(..) => {
                        self.late.push(d);
                    }
                    Kind::InvalidRecursion(_) if selected.is_some() => self.late.push(d),
                    Kind::InvalidMapKey(_) if selected.is_some() => self.map_keys.push(d),
                    Kind::HttpResponseCodeSemantics(_) | Kind::UnexpectedHttpPayload(_) => {
                        http.push(d);
                    }
                    _ => local(d),
                }
                Ok::<_, Infallible>(())
            },
        );
        // A missing mixin can hide a privacy marker until the next witness.
        self.early.retain(
            |d| !matches!(&d.kind, Kind::ReusedOperationIo(id) if self.incomplete.contains(id)),
        );
        self.late.extend(entities);
        self.late.extend(http);
        model
    }
}

pub(super) fn validate<'a, E>(
    files: &[(&'a str, &'a Document)],
    index: Index<'a>,
    blocked: bool,
    emit: &mut Emit<'_, E>,
) -> Result<AssembledModel, E> {
    let kind_changes: HashSet<_> = index
        .0
        .iter()
        .filter(|(_, d)| d.has_kind_conflict)
        .map(|(id, _)| id.clone())
        .collect();
    let mut local = Vec::new();
    let mut graph = Graph::default();
    // Witnesses refine diagnostics only. Keep the original model paired
    // with the selector checks performed on that exact graph.
    let model = graph.collect(files, index, &BTreeSet::new(), blocked, None, |d| {
        local.push(d);
    });
    let conflicts: BTreeSet<_> = local
        .iter()
        .filter_map(|d| match &d.kind {
            Kind::IncompatibleShape(id) => Some(id.as_str()),
            _ => None,
        })
        .collect();
    if !conflicts.is_empty() {
        // Keep file-local findings independently of the bounded witnesses.
        // Report contested keys before their definition conflict.
        let is_contested_key = |d: &Diagnostic| matches!(&d.kind, Kind::InvalidMapKey(id) if kind_changes.contains(id));
        graph = witnesses(files, &conflicts, is_contested_key);
        let position = local
            .iter()
            .position(|d| matches!(d.kind, Kind::IncompatibleShape(_)) || is_contested_key(d))
            .expect("at least one conflict");
        graph
            .map_keys
            .extend(local.extract_if(.., |d| is_contested_key(d)));
        drop(local.splice(position..position, graph.map_keys));
        local.retain(|d| !matches!(d.kind, Kind::InvalidRecursion(_)));
    }
    for diagnostic in graph.early.into_iter().chain(local).chain(graph.late) {
        emit(diagnostic)?;
    }
    Ok(model)
}

const MAX_WITNESSES: usize = 8;

fn selection_layer(shape: &Shape) -> &'static str {
    match shape.kind {
        // List members and map values participate in the same recursion graph.
        ShapeKind::List { .. } | ShapeKind::Map { .. } => "collection",
        // Required structure members and union alternatives form another graph.
        ShapeKind::Structure { .. } | ShapeKind::Union { .. } => "record",
        _ => shape.kind.keyword(),
    }
}

// Each document claims every contested ID it declares, even if its
// declaration was first, identical to the first, or has no outgoing edges.
fn witnesses(
    files: &[(&str, &Document)],
    conflicts: &BTreeSet<&str>,
    is_contested_key: impl Fn(&Diagnostic) -> bool,
) -> Graph {
    let mut kinds = HashMap::<_, BTreeSet<_>>::new();
    let claims: Vec<Vec<_>> = files
        .iter()
        .map(|&(_, doc)| {
            let ns = namespace(doc);
            top_level_shapes(doc)
                .flat_map(operation::definitions)
                .filter_map(|(shape, _)| {
                    let &id = conflicts.get(format!("{ns}#{}", shape.name.value).as_str())?;
                    let _ = kinds.entry(id).or_default().insert(selection_layer(shape));
                    Some(id)
                })
                .collect()
        })
        .collect();
    // A kind change contests both layers in every document claiming that ID.
    let layers: Vec<BTreeSet<_>> = claims
        .iter()
        .map(|ids| {
            ids.iter()
                .flat_map(|id| kinds[id].iter().copied())
                .collect()
        })
        .collect();
    let mut covered = vec![false; files.len()];
    let mut results = Graph::default();
    let mut reported = HashSet::new();
    let mut reported_keys = HashSet::new();
    for _ in 0..MAX_WITNESSES {
        let mut selected = vec![false; files.len()];
        let mut taken = BTreeSet::new();
        // Prefer uncovered documents, then fill in compatible earlier choices.
        for previous in [false, true] {
            for (file, ids) in claims.iter().enumerate() {
                if covered[file] == previous && ids.iter().all(|id| !taken.contains(id)) {
                    selected[file] = true;
                    taken.extend(ids.iter().copied());
                }
            }
        }
        // Stable layers (e.g. a service above alternative resources) remain
        // available. Within a contested layer take the whole file, including
        // unique owners that could otherwise supply a phantom back edge.
        let include = |file: usize, shape: &Shape| {
            selected[file] || !layers[file].contains(selection_layer(shape))
        };
        let mut folded = HashMap::new();
        let Ok(mut declarations) =
            crate::index_declarations(files, &mut folded, &mut |_| Ok::<_, Infallible>(()));
        let mut omitted = BTreeSet::new();
        for (id, d) in &mut declarations {
            let generated = d.io_owner.is_some();
            let retained = d.select(files, |file, shape| {
                include(file, shape)
                    && (!generated || selected[file] || !layers[file].contains("operation"))
            });
            if !retained {
                let _ = omitted.insert(id.clone());
            }
        }
        let mut graph = Graph::default();
        if !omitted.is_empty() {
            graph.incomplete = dropped_edges(files, &declarations, &omitted);
            declarations.retain(|id, _| !omitted.contains(id));
            graph.incomplete.extend(omitted.iter().cloned());
        }
        folded.retain(|_, id| declarations.contains_key(id));
        drop(graph.collect(
            files,
            (declarations, folded),
            &omitted,
            true,
            Some(&selected),
            |_| {},
        ));
        results
            .map_keys
            .extend(graph.map_keys.into_iter().filter(|d| {
                is_contested_key(d) && reported_keys.insert((d.kind.clone(), d.primary.clone()))
            }));
        let mut fresh = HashSet::new();
        for (source, target) in [
            (graph.early, &mut results.early),
            (graph.late, &mut results.late),
        ] {
            for d in source {
                if !reported.contains(&d.kind) {
                    let _ = fresh.insert(d.kind.clone());
                    target.push(d);
                }
            }
        }
        reported.extend(fresh);
        for (seen, chosen) in covered.iter_mut().zip(selected) {
            *seen |= chosen;
        }
        if covered.iter().all(|&seen| seen) {
            break;
        }
    }
    results
}

pub(super) struct Candidate<'a> {
    pub id: String,
    pub source: &'a str,
    pub file_index: usize,
    pub shape: &'a Shape,
    pub definition: ResolvedShape,
    pub parents: Vec<String>,
    pub locations: entity::Locations,
    pub rejections: Rejections,
}

pub(super) fn compare(
    candidates: Vec<Candidate<'_>>,
    model: &mut Model,
    parents: &mixins::Parents<'_>,
    (expansion, rejected): (&mut mixins::Expansion<'_>, &HashSet<String>),
    composition: &mixins::Composition<'_, '_>,
    (checks, selected): (crate::defaults::Checks<'_, '_>, Option<&[bool]>),
) -> Vec<Diagnostic> {
    let mut findings = Vec::new();
    if candidates.is_empty() {
        return findings;
    }
    let mut cases = HashMap::new();
    let declarations = composition.declarations;
    let cyclic = mixins::cyclic_parent_ids(parents);
    let empty = Rejections::default();
    for Candidate {
        id,
        source,
        file_index,
        shape,
        mut definition,
        parents: raw,
        locations,
        rejections: mut candidate_rejections,
    } in candidates
    {
        let first = &declarations[&id];
        let edges = mixins::distinct(&raw, |parent| cyclic.contains(parent));
        let local = if model.introduced_bindings.contains_key(&id) {
            IntroducedBindings::capture(&definition)
        } else {
            None
        };
        let same_parents =
            mixins::has_same_parents(parents.get(id.as_str()).map(Vec::as_slice), &edges);
        let mut origins = HashMap::new();
        let mut complete = true;
        let mut local_rejected = candidate_rejections.rejected_members(&id);
        if !edges.is_empty() {
            // Expand only this declaration against the settled parent definitions.
            swap_candidate(model, &id, &mut definition);
            let start = findings.len();
            let inheritance = composition.compose(
                model,
                &id,
                &edges,
                (source, shape, file_index),
                (&mut local_rejected, Some(&mut candidate_rejections)),
                (&mut findings, &mut expansion.failures),
            );
            complete = start == findings.len()
                && inheritance.is_complete(&edges, |p| checks.0.incomplete_mixins.contains(p));
            swap_candidate(model, &id, &mut definition);
            origins = inheritance.member_origins(
                model,
                declarations,
                &expansion.origins,
                rejected,
                (composition.local_mixins, file_index),
            );
        }
        let occurrence = (source, shape);
        let kinds = TargetKinds::for_file((declarations, selected), file_index, &local_rejected);
        model.check_candidate_aggregate(
            &id,
            &definition,
            occurrence,
            (complete, kinds),
            checks,
            &mut findings,
        );
        let canonical = &model.shapes[&id];
        let rejections = composition.rejections.get(&id).unwrap_or(&empty);
        if !same_parents
            || !canonical.is_equivalent(&definition, (rejections, &candidate_rejections))
        {
            let names = cases.entry(id.clone()).or_insert_with(|| {
                canonical_spellings(&id, canonical, expansion, declarations, rejected)
            });
            check_cases(
                &id,
                names,
                &definition,
                occurrence,
                (&origins, &local_rejected),
                &mut findings,
            );
            findings.push(Diagnostic {
                kind: Kind::IncompatibleShape(id.clone()),
                primary: SourceRange::new(source, &shape.name.span),
                related: Some(first.name_range()),
            });
        } else if let Some(mut local) = local {
            // Keep the last declaration's explicit bindings, but replay them
            // in the first effective order when equivalent error sets differ.
            if canonical != &definition {
                local.align_errors(canonical, model, &edges);
            }
            drop(model.introduced_bindings.insert(id.clone(), local));
        }
        let local_file = selected.is_none().then_some(file_index);
        check_candidate_entities(
            model,
            (&id, &definition, &locations),
            (declarations, local_file),
            &mut findings,
        );
    }
    findings
}

fn swap_candidate(model: &mut Model, id: &str, definition: &mut ResolvedShape) {
    let canonical = model.shapes.get_mut(id).expect("indexed shape");
    std::mem::swap(canonical, definition);
}

fn check_candidate_entities(
    model: &Model,
    (id, definition, locations): (&str, &ResolvedShape, &entity::Locations),
    scope: (&Declarations<'_>, Option<usize>),
    findings: &mut Vec<Diagnostic>,
) {
    let (declarations, local_file) = scope;
    let Ok(()) = locations.check(
        declarations,
        |_| local_file,
        |report| model.check_candidate(id, definition, scope, report),
        &mut |d| {
            findings.push(d);
            Ok::<_, Infallible>(())
        },
    );
}

type Spellings = HashMap<String, (String, SourceRange, bool)>;

fn canonical_spellings(
    id: &str,
    shape: &ResolvedShape,
    expansion: &mixins::Expansion<'_>,
    declarations: &Declarations<'_>,
    rejected: &HashSet<String>,
) -> Spellings {
    let mut names = HashMap::new();
    for field in shape.members() {
        let name = &field.name;
        let _ = crate::aggregate::earlier_spelling(&mut names, name, || {
            let member = format!("{id}${name}");
            let site = expansion.target_range(&member, declarations, rejected);
            let inherited = expansion
                .origins
                .get(id)
                .is_some_and(|sites| sites.contains_key(name.as_str()))
                && (!declarations[id].members.contains_key(name.as_str())
                    || rejected.contains(&member));
            (name.clone(), site, inherited)
        });
    }
    names
}

fn check_cases(
    id: &str,
    names: &mut Spellings,
    definition: &ResolvedShape,
    (source, shape): (&str, &Shape),
    (origins, rejected): (&mixins::MemberSites<'_>, &HashSet<String>),
    findings: &mut Vec<Diagnostic>,
) {
    let locals: HashMap<_, _> = shape
        .kind
        .members()
        .iter()
        .map(|m| (m.name.value.as_str(), &m.name.span))
        .collect();
    let location = |name: &str| {
        let own = locals
            .get(name)
            .map(|span| (SourceRange::new(source, span), false));
        let inherited = || {
            origins
                .get(name)
                .map(|&(file, span)| (SourceRange::new(file, span), true))
        };
        if !rejected.is_empty() && rejected.contains(&format!("{id}${name}")) {
            inherited().or(own)
        } else {
            own.or_else(inherited)
        }
    };
    for field in definition.members() {
        let name = &field.name;
        let here = || {
            location(name).unwrap_or_else(|| (SourceRange::new(source, &shape.name.span), false))
        };
        if let Some((previous, prior, inherited)) =
            crate::aggregate::earlier_spelling(names, name, || {
                let (site, inherited) = here();
                (name.clone(), site, inherited)
            })
            && previous != name
        {
            let (site, is_inherited) = here();
            let mut later = (name, site, is_inherited);
            // A local override should point to the member it actually inherited.
            let (site, is_inherited) =
                location(previous).unwrap_or_else(|| (prior.clone(), *inherited));
            let mut earlier = (previous, site, is_inherited);
            if later.2 && !earlier.2 {
                std::mem::swap(&mut earlier, &mut later);
            }
            findings.push(Diagnostic {
                kind: Kind::MemberCaseConflict(
                    format!("{id}${}", later.0),
                    format!("{id}${}", earlier.0),
                ),
                primary: later.1,
                related: Some(earlier.1),
            });
        }
    }
}

impl IntroducedBindings {
    fn align_errors(
        &mut self,
        canonical: &ResolvedShape,
        model: &Model,
        parents: &[mixins::Parent<'_>],
    ) {
        let (Self::Operation(last), ResolvedShape::Operation(first)) = (self, canonical) else {
            return;
        };
        let inherited: HashSet<_> = parents
            .iter()
            .filter_map(|parent| match model.shapes.get(parent.id) {
                Some(ResolvedShape::Operation(base)) => Some(&base.errors),
                _ => None,
            })
            .flatten()
            .map(String::as_str)
            .collect();
        let ordered = first
            .errors
            .iter()
            .filter(|id| !inherited.contains(id.as_str()));
        // Explicit repeats of inherited errors do not affect effective order.
        for (slot, id) in last
            .iter_mut()
            .filter(|id| !inherited.contains(id.as_str()))
            .zip(ordered)
        {
            slot.clone_from(id);
        }
    }
}

impl ResolvedShape {
    pub(super) fn is_equivalent(
        &self,
        other: &Self,
        (left, right): (&Rejections, &Rejections),
    ) -> bool {
        if self == other && left == right {
            return true;
        }
        // Compare without reordering the first declaration's vectors.
        if let (Self::Operation(a), Self::Operation(b)) = (self, other) {
            return a.input == b.input
                && a.output == b.output
                && a.errors.iter().chain(&left.errors).collect::<BTreeSet<_>>()
                    == b.errors
                        .iter()
                        .chain(&right.errors)
                        .collect::<BTreeSet<_>>();
        }
        if self.keyword() != other.keyword()
            || self.members().is_empty()
            || self.members().len() != other.members().len()
        {
            return false;
        }
        let left_members = sorted_targets(self, left);
        let right_members = sorted_targets(other, right);
        left_members == right_members
    }
}

pub(super) fn sorted_targets<'a>(
    shape: &'a ResolvedShape,
    rejections: &'a Rejections,
) -> Vec<(&'a str, ComparisonTarget<'a>)> {
    let mut targets: Vec<_> = shape
        .members()
        .iter()
        .map(|member| (member.name.as_str(), rejections.comparison_target(member)))
        .collect();
    targets.sort_unstable();
    targets
}

#[cfg(test)]
mod tests {
    use crate::AssembledModel;
    use rusty_smithy_parser::parse_document;

    #[test]
    fn compatible_declarations_keep_the_original_selector_check() {
        let first =
            parse_document("namespace ns\nstructure Input { @required id: String }").unwrap();
        let second = parse_document("namespace ns\nstructure Input { id: String }").unwrap();
        let (model, diagnostics) =
            AssembledModel::assemble(&[("first", &first), ("second", &second)]);
        assert!(diagnostics.is_empty(), "{diagnostics:?}");
        assert!(model.unwrap().selectors_checked);
    }
}
