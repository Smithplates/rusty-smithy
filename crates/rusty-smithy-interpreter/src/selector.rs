//! Trait targets are the *outputs* of selectors over the complete model.

use std::cell::{OnceCell, RefCell};
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque, btree_map::Entry};
use std::ops::Deref;
use std::rc::Rc;

use crate::aggregate::{MemberCaseConflicts, STRING_TARGET_KINDS};
use crate::mixins::MIXIN;
use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue, Model, Traits,
    ValidationSources, defaults, indexes,
};
use attribute::Attribute;
use choices::{Condition, Coverage, Guard, Witness};
use graph::{Graph, Vertex, VertexLayout};

mod attribute;
mod choices;
mod graph;
mod kinds;
mod parser;
mod variables;

const TRAIT: &str = "smithy.api#trait";
type Matches = BTreeSet<usize>;

fn union_outputs(outputs: impl Iterator<Item = Rc<Matches>>) -> Rc<Matches> {
    let mut outputs = outputs.filter(|set| !set.is_empty());
    let mut combined = outputs.next().unwrap_or_default();
    for mut output in outputs {
        // Keep a shared hub intact when many paths return the same set,
        // possibly alongside an individual exit already contained in it.
        if Rc::ptr_eq(&combined, &output) {
            continue;
        }
        if output.len() > combined.len() {
            std::mem::swap(&mut combined, &mut output);
        }
        if Rc::strong_count(&combined) > 1 && output.is_subset(&combined) {
            continue;
        }
        Rc::make_mut(&mut combined).extend(output.iter().copied());
    }
    combined
}

// Each :root has a unique source position and a single continuation in
// each enclosing selector. Caches belong to one parse on one graph.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Seed {
    Root(usize),
    Intersection(usize, usize),
}

type Fixed = BTreeMap<Seed, Rc<Matches>>;
type RootAnswers = BTreeMap<Seed, Output>;
type Cache = RefCell<Fixed>;
type SeedUnions = (Vec<Seed>, Vec<Seed>);

#[derive(Default)]
struct ErrorCache {
    position: usize,
    transient: bool,
    defer_completion: bool,
    roots: RootAnswers,
    intersections: BTreeMap<SeedUnions, (Seed, Rc<Matches>)>,
}

impl ErrorCache {
    fn root(&mut self, root: Seed, evaluate: impl FnOnce() -> Output) -> Output {
        let defer_completion = self.defer_completion;
        self.roots
            .entry(root)
            .or_insert_with(|| {
                let mut output = evaluate();
                if defer_completion {
                    output = output.group_pending(None);
                    if let Some(pending) = &mut output.pending
                        && pending.branches.len() > 1
                    {
                        Rc::make_mut(pending).share_branches();
                    }
                }
                let pending = output.pending.take();
                let selected = output.collect();
                let fixed = if selected.is_empty() {
                    Fixed::new()
                } else {
                    Fixed::from([(root, selected)])
                };
                Output {
                    local: Rc::default(),
                    fixed,
                    pending,
                }
            })
            .clone()
    }

    // Intersect the two unions once per distinct combination of seeds.
    fn intersect(&mut self, a: &Fixed, b: &Fixed) -> (Seed, Rc<Matches>) {
        let mut key = (a.keys().copied().collect(), b.keys().copied().collect());
        if key.0 > key.1 {
            std::mem::swap(&mut key.0, &mut key.1);
        }
        let index = self.intersections.len();
        self.intersections
            .entry(key)
            .or_insert_with(|| {
                let mut shared = union_outputs(a.values().cloned());
                Rc::make_mut(&mut shared).retain(|i| b.values().any(|set| set.contains(i)));
                (Seed::Intersection(self.position, index), shared)
            })
            .clone()
    }
}

struct Selector<'a> {
    attribute_reads: AttributeReads,
    is_local: bool,
    steps: Vec<Step<'a>>,
    // Stream through the last binding access. Only the remaining steps
    // distribute over sets and can share rooted continuations.
    stream_len: usize,
    continuations: Box<[Cache; Evidence::COUNT]>,
    error_continuations: [RefCell<ErrorCache>; 2],
}

// Parse at the definition. Only build a graph if a reference actually
// resolves, and share the result across repeated trait values and list items.
#[derive(Default)]
pub(super) struct References<'a> {
    graph: OnceCell<Graph<'a>>,
    pending: BTreeMap<&'a str, Result<Selector<'a>, usize>>,
    outputs: BTreeMap<&'a str, Rc<Matches>>,
    retained: usize,
}

impl<'a> References<'a> {
    pub(super) fn check(
        &mut self,
        model: &'a Model,
        text: &'a str,
        target: Option<&str>,
    ) -> Result<bool, usize> {
        if text == "*" {
            return Ok(true);
        }
        let Some(target) = target else {
            if !self.outputs.contains_key(text) {
                let _ = self
                    .pending
                    .entry(text)
                    .or_insert_with(|| parser::parse(text))
                    .as_ref()
                    .map_err(|&offset| offset)?;
            }
            return Ok(true);
        };
        // Graph construction adds only the synthetic enum trait to known
        // roots. Its presence (including the @enum alias) depends on members.
        if self.graph.get().is_none()
            && !target.contains('$')
            && let Some(kind) = model.default_target_kind(target)
            && let Ok(selector) = self
                .pending
                .entry(text)
                .or_insert_with(|| parser::parse(text))
            && let [Step::Attribute(attr)] = selector.steps.as_slice()
        {
            let traits = model.schema_traits(target);
            if let Some(id) = attr.trait_presence_id(traits)
                && !(kind == "enum"
                    && matches!(id.as_ref(), "smithy.api#enum" | graph::SYNTHETIC_ENUM))
            {
                return Ok(traits.contains_key(id.as_ref()));
            }
        }
        let graph = self.graph.get_or_init(|| Graph::new(model, None));
        let Some(index) = graph.ids.get(target) else {
            return Ok(false);
        };
        if let Some(outputs) = self.outputs.get(text) {
            return Ok(outputs.contains(index));
        }
        // Drop the evaluated selector's internal traversal caches. Retain only
        // final indices, with the same linear budget as recursive frontiers.
        let selector = self
            .pending
            .remove(text)
            .unwrap_or_else(|| parser::parse(text))?;
        let outputs = graph.all(&selector, Evidence::ORDINARY);
        if self.retained + outputs.len() > 4 * graph.nodes.len() {
            self.outputs.clear();
            self.retained = 0;
        }
        self.retained += outputs.len();
        let matched = outputs.contains(index);
        drop(self.outputs.insert(text, outputs));
        Ok(matched)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum AttributeReads {
    #[default]
    None,
    Other,
    Error,
}

type Branches = BTreeMap<Condition, Output>;
type Prefixes = Rc<BTreeSet<Condition>>;
type RootContinuation = Shared<Branches>;

#[derive(Clone)]
struct Shared<T>(Rc<T>);

impl<T: Eq> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0) || *self.0 == *other.0
    }
}

impl<T: Eq> Eq for Shared<T> {}

impl<T> Deref for Shared<T> {
    type Target = T;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl<T: Ord> PartialOrd for Shared<T> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(Ord::cmp(self, other))
    }
}

impl<T: Ord> Ord for Shared<T> {
    fn cmp(&self, other: &Self) -> Ordering {
        if Rc::ptr_eq(&self.0, &other.0) {
            Ordering::Equal
        } else {
            self.0.cmp(&other.0)
        }
    }
}

#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Pending {
    branches: Branches,
    // A prefix can reach every branch of a cached root, including when
    // those branches lead to distinct output sets.
    continuations: BTreeMap<RootContinuation, Prefixes>,
}

impl Pending {
    fn is_empty(&self) -> bool {
        self.branches.is_empty() && self.continuations.is_empty()
    }

    fn include_branch(&mut self, guard: Condition, output: Output) {
        let old = self.branches.entry(guard).or_default();
        *old = Output::union([std::mem::take(old), output].into_iter());
    }

    fn include_continuation(&mut self, continuation: RootContinuation, prefixes: Prefixes) {
        if prefixes.is_empty() {
            return;
        }
        match self.continuations.entry(continuation) {
            Entry::Vacant(entry) => {
                let _ = entry.insert(prefixes);
            }
            Entry::Occupied(mut entry) if !Rc::ptr_eq(entry.get(), &prefixes) => {
                Rc::make_mut(entry.get_mut()).extend(prefixes.iter().cloned());
            }
            Entry::Occupied(_) => {}
        }
    }

    fn share_branches(&mut self) {
        let continuation = Shared(Rc::new(std::mem::take(&mut self.branches)));
        let prefixes = Rc::new(BTreeSet::from([Condition::positive(Witness::Pass)]));
        self.include_continuation(continuation, prefixes);
    }

    fn for_outputs(&self, project: bool) -> impl Iterator<Item = (Condition, &Output)> {
        self.branches
            .iter()
            .map(|(guard, branch)| (guard.clone(), branch))
            .chain(self.continuations.iter().filter(move |_| project).flat_map(
                |(continuation, prefixes)| {
                    let prefix = Condition::any(prefixes.iter().cloned());
                    continuation.0.iter().map(move |(guard, branch)| {
                        (prefix.and(guard, ErrorEvidence::Ordinary), branch)
                    })
                },
            ))
    }
}

#[derive(Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
struct Output {
    local: Rc<Matches>,
    fixed: Fixed,
    // Each guarded branch holds an unguarded output. A root may share its
    // set among branches even when the paths to that set differ.
    pending: Option<Rc<Pending>>,
}

impl Output {
    fn union(outputs: impl Iterator<Item = Self>) -> Self {
        let mut fixed = Fixed::new();
        let mut pending = None;
        let local = union_outputs(outputs.map(|output| {
            fixed.extend(output.fixed);
            if let Some(paths) = output.pending {
                if let Some(previous) = &mut pending {
                    if Rc::ptr_eq(previous, &paths) {
                        return output.local;
                    }
                    let combined: &mut Pending = Rc::make_mut(previous);
                    for (guard, branch) in &paths.branches {
                        combined.include_branch(guard.clone(), branch.clone());
                    }
                    for (continuation, prefixes) in &paths.continuations {
                        combined.include_continuation(continuation.clone(), Rc::clone(prefixes));
                    }
                } else {
                    pending = Some(paths);
                }
            }
            output.local
        }));
        Self {
            local,
            fixed,
            pending,
        }
    }

    fn complete(self, goal: Goal, cache: &mut ErrorCache) -> Self {
        if cache.defer_completion {
            return self;
        }
        let Some(paths) = &self.pending else {
            return self;
        };
        if matches!(goal, Goal::Exists | Goal::ContainsShape(..)) {
            if !goal.satisfied(&self)
                && self.witness(goal, ErrorEvidence::Definite) == Witness::Pass
                && let Some(branch) = paths
                    .branches
                    .values()
                    .find(|branch| goal.satisfied(branch))
            {
                return Self::union([branch.clone(), self].into_iter());
            }
            return self;
        }
        // Single-pin paths can share large root sets. Intersect those
        // once per pair of seeds, without enumerating the sets per pin.
        let shared = Self::union(paths.branches.iter().filter_map(|(guard, client)| {
            match guard.unrestricted() {
                Some(Witness::Pin((id, 0))) => paths
                    .branches
                    .get(&Condition::positive(Witness::Pin((*id, 1))))
                    .map(|server| client.clone().common(server.clone(), cache)),
                _ => None,
            }
        }));
        let mut shared = Self::union([self, shared].into_iter());
        if let Some(paths) = &shared.pending
            && paths.branches.keys().any(|guard| matches!(guard.unrestricted(), Some(witness) if !matches!(witness, Witness::Pin(_))))
        {
            let proven = Self::complete_mixed(&paths.branches);
            shared.local = union_outputs([shared.local, proven].into_iter());
        }
        shared
    }

    fn complete_mixed(paths: &BTreeMap<Condition, Self>) -> Rc<Matches> {
        // Collect choices for each shared set once, then visit only the
        // outputs in that set. Many guards can reuse a root continuation.
        let mut sets = BTreeMap::new();
        for (guard, branch) in paths {
            let Some(guard) = guard.unrestricted() else {
                continue;
            };
            for set in std::iter::once(&branch.local).chain(branch.fixed.values()) {
                if !set.is_empty() {
                    let (_, guards) = sets
                        .entry(Rc::as_ptr(set))
                        .or_insert_with(|| (set, Vec::new()));
                    if guards.last() != Some(&guard) {
                        guards.push(guard);
                    }
                }
            }
        }
        let mut proven = Vec::new();
        let mut guards_by_set = Vec::new();
        let mut reached = BTreeMap::<usize, Vec<usize>>::new();
        for (set, guards) in sets.into_values() {
            if guards.len() > 1
                && Witness::union(guards.iter().copied().cloned(), ErrorEvidence::Definite)
                    == Witness::Pass
            {
                proven.push(Rc::clone(set));
            } else {
                for &output in set.iter() {
                    reached.entry(output).or_default().push(guards_by_set.len());
                }
                guards_by_set.push(guards);
            }
        }
        // Outputs reached by the same sets need the same coverage proof.
        let mut coverage = BTreeMap::new();
        let overlaps = reached
            .into_iter()
            .filter(|(_, sets)| sets.len() > 1)
            .filter_map(|(output, sets)| {
                coverage
                    .entry(sets)
                    .or_insert_with_key(|sets| {
                        let guards = sets.iter().flat_map(|&index| guards_by_set[index].iter());
                        Witness::union(guards.copied().cloned(), ErrorEvidence::Definite)
                            == Witness::Pass
                    })
                    .then_some(output)
            })
            .collect();
        proven.push(Rc::new(overlaps));
        union_outputs(proven.into_iter())
    }

    fn witness(&self, goal: Goal, evidence: ErrorEvidence) -> Witness {
        if goal.satisfied(self) {
            return Witness::Pass;
        }
        Witness::union(
            self.pending
                .iter()
                .flat_map(|paths| paths.branches.iter())
                .filter(|(_, branch)| goal.satisfied(branch))
                .filter_map(|(guard, _)| guard.unrestricted().cloned()),
            evidence,
        )
    }

    fn condition(&self, goal: Goal) -> Condition {
        if goal.satisfied(self) {
            return Condition::positive(Witness::Pass);
        }
        let Some(paths) = &self.pending else {
            return Condition::positive(Witness::Fail);
        };
        let reached = |branches: &Branches| {
            Condition::any(
                branches
                    .iter()
                    .filter(|(_, branch)| goal.satisfied(branch))
                    .map(|(guard, _)| guard.clone()),
            )
        };
        let continued = paths.continuations.iter().map(|(continuation, prefixes)| {
            Condition::any(prefixes.iter().cloned())
                .and(&reached(&continuation.0), ErrorEvidence::Ordinary)
        });
        Condition::any(std::iter::once(reached(&paths.branches)).chain(continued))
    }

    // Invert the guarded outputs by set identity without enumerating the
    // members of a shared root. Attach one choice to each resulting set.
    fn group_pending(mut self, mut coverage: Option<&mut Coverage>) -> Self {
        let Some(paths) = self.pending.take() else {
            return self;
        };
        let project = coverage.is_some();
        let mut sets = BTreeMap::new();
        for (guard, branch) in paths.for_outputs(project) {
            let fixed = branch.fixed.iter().map(|(&seed, set)| (Some(seed), set));
            for (seed, set) in std::iter::once((None, &branch.local)).chain(fixed) {
                if !set.is_empty() {
                    let (_, _, guards) = sets
                        .entry(Rc::as_ptr(set))
                        .or_insert_with(|| (seed, Rc::clone(set), Vec::new()));
                    if guards.last() != Some(&guard) {
                        guards.push(guard.clone());
                    }
                }
            }
        }
        if !project && !paths.continuations.is_empty() {
            self.pending = Some(Rc::new(Pending {
                continuations: paths.continuations.clone(),
                ..Pending::default()
            }));
        }
        let grouped = sets.into_values().map(|(seed, set, guards)| {
            let mut branch = Self::default();
            if let Some(seed) = seed {
                drop(branch.fixed.insert(seed, set));
            } else {
                branch.local = set;
            }
            let condition = Condition::any(guards);
            let guard = match &mut coverage {
                Some(cache) => Condition::positive(condition.coverage(cache)),
                None => condition,
            };
            branch.gated(&guard, Evidence::ORDINARY)
        });
        Self::union(std::iter::once(self).chain(grouped))
    }

    fn gated(&self, guard: &Condition, evidence: Evidence) -> Self {
        match guard.unrestricted() {
            Some(Witness::Pass) => return self.clone(),
            Some(Witness::Fail) => return Self::default(),
            _ => {}
        }
        let mut pending = Pending::default();
        let mut guaranteed = Vec::new();
        let base = Self {
            pending: None,
            ..self.clone()
        };
        let mut record = |guard: Condition, branch: Self| {
            if branch.local.is_empty() && branch.fixed.is_empty() {
                return;
            }
            match guard.unrestricted() {
                Some(Witness::Fail) => {}
                Some(Witness::Pass) => guaranteed.push(branch),
                _ => {
                    pending.include_branch(guard, branch);
                }
            }
        };
        record(guard.clone(), base);
        if let Some(paths) = &self.pending {
            for (suffix, branch) in &paths.branches {
                // Apply all required pins before projecting a suffix
                // witness. Choices of other endpoints remain conditional.
                record(guard.and(suffix, evidence.errors), branch.clone());
            }
            for (continuation, prefixes) in &paths.continuations {
                let prefixes = prefixes
                    .iter()
                    .map(|prefix| guard.and(prefix, evidence.errors))
                    .filter(|prefix| prefix.unrestricted() != Some(&Witness::Fail))
                    .collect();
                pending.include_continuation(continuation.clone(), Rc::new(prefixes));
            }
        }
        let mut output = Self::union(guaranteed.into_iter());
        output.pending = (!pending.is_empty()).then(|| Rc::new(pending));
        output
    }

    fn choose(
        id: usize,
        pair: [Self; 2],
        goal: Goal,
        cache: &mut ErrorCache,
        evidence: Evidence,
    ) -> Self {
        if pair[0] == pair[1] {
            let [shared, _] = pair;
            return shared;
        }
        Self::union(pair.iter().enumerate().map(|(value, output)| {
            output.gated(&Condition::positive(Witness::Pin((id, value))), evidence)
        }))
        .complete(goal, cache)
    }

    fn release_choice(mut self, state: ErrorState) -> Self {
        // A recursive frontier stores assigned vertices as distinct indices.
        // Once this split is resolved, the exit is fresh again.
        let assigned = frontier_index(state);
        if self.local.contains(&assigned) {
            let local = Rc::make_mut(&mut self.local);
            let _ = local.remove(&assigned);
            let _ = local.insert(state.0);
        }
        self
    }

    fn optional_choice(
        branches: [Self; 3],
        goal: Goal,
        cache: &mut ErrorCache,
        evidence: Evidence,
    ) -> Self {
        if evidence.allows_unknown_errors() {
            return Self::union(branches.into_iter()).complete(goal, cache);
        }
        if branches.iter().any(Self::has_symbolic_guards)
            || cache.defer_completion && branches.iter().any(|branch| branch.pending.is_some())
        {
            if matches!(goal, Goal::Exists | Goal::ContainsShape(..)) {
                let guard = branches
                    .iter()
                    .fold(Condition::positive(Witness::Pass), |shared, branch| {
                        shared.and(&branch.condition(goal), evidence.errors)
                    });
                return branches
                    .iter()
                    .flat_map(Self::guarded_outputs)
                    .find(|(_, output)| goal.satisfied(output))
                    .map_or_else(Self::default, |(_, output)| output.gated(&guard, evidence));
            }
            let [absent, client, server] = branches;
            return absent
                .intersect_guarded(&client, cache)
                .intersect_guarded(&server, cache);
        }
        let coverage = |goal| {
            branches.iter().fold(Witness::Pass, |shared, output| {
                shared.and(&output.witness(goal, evidence.errors), evidence.errors)
            })
        };
        if matches!(goal, Goal::Exists | Goal::ContainsShape(..)) {
            let guard = coverage(goal);
            if guard == Witness::Fail {
                return Self::default();
            }
            return branches
                .iter()
                .flat_map(|output| {
                    std::iter::once(output)
                        .chain(output.pending.iter().flat_map(|p| p.branches.values()))
                })
                .find(|output| goal.satisfied(output))
                .map_or_else(Self::default, |output| {
                    output.gated(&Condition::positive(guard), evidence)
                });
        }
        let [absent, client, server] = branches.each_ref().map(|branch| Self {
            pending: None,
            ..branch.clone()
        });
        let shared = absent.common(client, cache).common(server, cache);
        if branches.iter().all(|branch| branch.pending.is_none()) {
            return shared;
        }
        // An output that cannot appear in one arm cannot be guaranteed.
        let candidates = branches.each_ref().map(|branch| {
            union_outputs(
                std::iter::once(branch.clone().collect()).chain(
                    branch
                        .pending
                        .iter()
                        .flat_map(|p| p.branches.values())
                        .cloned()
                        .map(Self::collect),
                ),
            )
        });
        let mut by_guard = BTreeMap::<Witness, Matches>::new();
        if let Some(smallest) = candidates.iter().min_by_key(|set| set.len()) {
            for &i in smallest.iter() {
                let goal = Goal::Contains(i);
                if !goal.satisfied(&shared) && candidates.iter().all(|set| set.contains(&i)) {
                    let guard = coverage(goal);
                    if guard != Witness::Fail {
                        let _ = by_guard.entry(guard).or_default().insert(i);
                    }
                }
            }
        }
        Self::union(
            std::iter::once(shared).chain(by_guard.into_iter().map(|(guard, set)| {
                Self {
                    local: Rc::new(set),
                    ..Self::default()
                }
                .gated(&Condition::positive(guard), evidence)
            })),
        )
    }

    fn has_symbolic_guards(&self) -> bool {
        self.pending.as_ref().is_some_and(|paths| {
            !paths.continuations.is_empty()
                || paths
                    .branches
                    .keys()
                    .any(|guard| guard.unrestricted().is_none())
        })
    }

    fn guarded_outputs(&self) -> impl Iterator<Item = (Condition, Self)> {
        let base = Self {
            pending: None,
            ..self.clone()
        };
        std::iter::once((Condition::positive(Witness::Pass), base)).chain(
            self.pending
                .iter()
                .flat_map(|paths| paths.for_outputs(true))
                .map(|(guard, branch)| (guard, branch.clone())),
        )
    }

    // Each optional value needs an answer. Retain the joint guards so
    // exclusions can still meet predicates before the optional split.
    fn intersect_guarded(&self, other: &Self, cache: &mut ErrorCache) -> Self {
        if self == other {
            return self.clone();
        }
        Self::union(self.guarded_outputs().map(|(left_guard, left)| {
            Self::union(other.guarded_outputs().filter_map(|(right_guard, right)| {
                let guard = left_guard.and(&right_guard, ErrorEvidence::Ordinary);
                if guard.unrestricted() == Some(&Witness::Fail) {
                    return None;
                }
                let shared = left.clone().common(right, cache);
                Some(shared.gated(&guard, Evidence::ORDINARY))
            }))
        }))
    }

    // Factor out common roots before intersecting the remaining paths.
    // A local witness in one arm can also belong to a root in the other.
    fn common(mut self, mut other: Self, cache: &mut ErrorCache) -> Self {
        if Rc::ptr_eq(&self.local, &other.local) && self.fixed.is_empty() {
            return self;
        }
        let mut fixed = Fixed::new();
        self.fixed.retain(|root, set| {
            if other.fixed.remove(root).is_some() {
                drop(fixed.insert(*root, Rc::clone(set)));
                false
            } else {
                true
            }
        });
        if !self.fixed.is_empty() && !other.fixed.is_empty() {
            let (key, shared) = cache.intersect(&self.fixed, &other.fixed);
            if !shared.is_empty() {
                drop(fixed.insert(key, shared));
            }
        }
        let mut local = std::mem::take(&mut self.local);
        Rc::make_mut(&mut local).retain(|&i| Goal::Contains(i).satisfied(&other));
        Rc::make_mut(&mut local).extend(
            other
                .local
                .iter()
                .copied()
                .filter(|&i| Goal::Contains(i).satisfied(&self)),
        );
        Self {
            local,
            fixed,
            pending: None,
        }
    }

    fn collect(self) -> Rc<Matches> {
        union_outputs(std::iter::once(self.local).chain(self.fixed.into_values()))
    }

    // Seed identities belong to a single round's cache. Keep the actual
    // witnesses, including those waiting for a complementary traversal.
    fn materialize(mut self) -> Self {
        if let Some(paths) = &mut self.pending {
            let uses_seeds =
                |branches: &Branches| branches.values().any(|branch| !branch.fixed.is_empty());
            let materialize = |branches: &mut Branches| {
                for branch in branches.values_mut() {
                    branch.local = std::mem::take(branch).collect();
                }
            };
            if uses_seeds(&paths.branches) {
                materialize(&mut Rc::make_mut(paths).branches);
            }
            if paths
                .continuations
                .keys()
                .any(|continuation| uses_seeds(&continuation.0))
            {
                let paths = Rc::make_mut(paths);
                for (mut continuation, prefixes) in std::mem::take(&mut paths.continuations) {
                    if uses_seeds(&continuation.0) {
                        materialize(Rc::make_mut(&mut continuation.0));
                    }
                    paths.include_continuation(continuation, prefixes);
                }
            }
        }
        let pending = self.pending.take();
        Self {
            local: self.collect(),
            fixed: Fixed::new(),
            pending,
        }
    }
}

#[derive(Default)]
struct RecursiveCache {
    filtered: Cache,
    ordinary: [FrontierCache; Evidence::COUNT],
    layered: [FrontierCache; Evidence::COUNT],
    definite_steps: [RefCell<ErrorCache>; 2],
    possible_steps: [RefCell<ErrorCache>; 2],
    mixin_steps: [RefCell<ErrorCache>; 2],
}

#[derive(Default)]
struct FrontierCache {
    fixed: Cache,
    local: RefCell<Frontiers>,
}

impl FrontierCache {
    fn search(
        &self,
        starts: Rc<Matches>,
        goal: Goal,
        vertices: usize,
        advance: impl Fn(Rc<Matches>, Goal) -> Output,
    ) -> Output {
        if let Some(output) = self.local.borrow().completed.get(&starts) {
            return output.clone();
        }
        let output = Graph::frontier(&advance, Rc::clone(&starts), Some(&self.fixed), goal);
        // Successful predicate searches can stop before the full closure.
        if !goal.satisfied(&output) {
            self.local.borrow_mut().remember(starts, &output, vertices);
        }
        output
    }
}

#[derive(Default)]
struct Frontiers {
    completed: BTreeMap<Rc<Matches>, Output>,
    size: usize,
}

impl Frontiers {
    fn remember(&mut self, starts: Rc<Matches>, output: &Output, vertices: usize) {
        // Count stored indices and shared root handles, not just queries:
        // retaining every suffix of a long chain would take quadratic space.
        let cost = starts.len() + output.local.len() + output.fixed.len();
        let budget = 4 * vertices;
        if cost > budget {
            return;
        }
        if self.size + cost > budget {
            self.completed.clear();
            self.size = 0;
        }
        self.size += cost;
        drop(self.completed.insert(starts, output.clone()));
    }
}

#[derive(Clone, Copy)]
enum Goal {
    Set,
    TargetSet,
    Exists,
    Contains(usize),
    ContainsShape(usize, VertexLayout),
    // A recursive miss must still emit the next frontier.
    Reach(usize),
}

impl Goal {
    fn accepts_index(self, index: usize) -> bool {
        match self {
            Self::Set | Self::TargetSet => false,
            Self::Exists => true,
            Self::Contains(i) | Self::Reach(i) => index == i,
            Self::ContainsShape(i, layout) => layout.origin(i) == layout.origin(index),
        }
    }

    fn accepts(self, set: &Matches) -> bool {
        match self {
            Self::Set | Self::TargetSet => false,
            Self::Exists => !set.is_empty(),
            Self::Contains(i) | Self::Reach(i) => set.contains(&i),
            Self::ContainsShape(i, layout) => {
                let origin = layout.origin(i);
                set.contains(&i)
                    || set.contains(&origin)
                    || set.iter().any(|&state| layout.origin(state) == origin)
            }
        }
    }

    fn satisfied(self, output: &Output) -> bool {
        self.accepts(&output.local) || output.fixed.values().any(|set| self.accepts(set))
    }
}

#[derive(Default)]
struct Group<'a> {
    definitions: Vec<&'a str>,
    applications: Vec<(&'a str, &'a str)>,
}

#[derive(Default)]
struct RootCache {
    seeds: [OnceCell<Rc<Matches>>; Evidence::COUNT],
    filtered: OnceCell<Rc<Matches>>,
    emissions: [OnceCell<Rc<variables::Candidates>>; Evidence::COUNT],
}

enum Step<'a> {
    Type(&'a str),
    Attribute(Attribute<'a>),
    Store(&'a str, Selector<'a>),
    Get(&'a str),
    Local(Vec<Step<'a>>),
    Neighbor(bool, Vec<&'a str>, Option<&'a str>),
    Closure,
    Union(Vec<Selector<'a>>),
    Test(Vec<Predicate<'a>>),
    Not(Box<Predicate<'a>>),
    In(Box<Predicate<'a>>),
    Root(usize, Selector<'a>, Box<RootCache>),
    Recursive(Selector<'a>, Box<RecursiveCache>),
    TopDown(Vec<Predicate<'a>>),
}

// A true alternative decides a union; a false filter decides a sequence.
fn local_result(results: impl Iterator<Item = Option<bool>>, decisive: bool) -> Option<bool> {
    let mut result = Some(!decisive);
    for value in results {
        if value == Some(decisive) {
            return value;
        }
        if value.is_none() {
            result = None;
        }
    }
    result
}

impl<'a> Step<'a> {
    fn needs_error_layers(&self) -> bool {
        match self {
            Self::Union(args) => ErrorFlow::union(args).needs_layers(),
            Self::Root(_, arg, _) => arg.error_flow().needs_layers(),
            Self::Recursive(arg, _) => arg.needs_error_choices(false),
            Self::Test(args) => args
                .iter()
                .any(|arg| arg.selector.needs_error_choices(false)),
            Self::In(arg) | Self::Not(arg) => arg.selector.needs_error_choices(false),
            Self::Local(_) => self.has_guarded_filter(),
            Self::TopDown(_) => self.reads_attribute(Attribute::reads_error_value),
            _ => false,
        }
    }

    fn has_guarded_filter(&self) -> bool {
        match self {
            Self::TopDown(_) => true,
            Self::Test(args) => args
                .iter()
                .any(|arg| arg.selector.needs_error_choices(false)),
            Self::In(arg) | Self::Not(arg) => arg.selector.needs_error_choices(false),
            Self::Local(_) => !self.is_local(),
            Self::Union(arms) => arms
                .iter()
                .any(|arm| arm.steps.iter().any(Self::has_guarded_filter)),
            _ => false,
        }
    }

    fn carries_exclusions(&self) -> bool {
        match self {
            Self::Not(_) => self.has_guarded_filter(),
            Self::Test(args) => args
                .iter()
                .any(|arg| arg.selector.steps.iter().any(Self::carries_exclusions)),
            Self::In(arg) => arg.selector.steps.iter().any(Self::carries_exclusions),
            Self::Union(arms) => arms
                .iter()
                .flat_map(|arm| &arm.steps)
                .any(Self::carries_exclusions),
            Self::Local(steps) => steps.iter().any(Self::carries_exclusions),
            Self::Root(_, arg, _) | Self::Recursive(arg, _) => {
                arg.steps.iter().any(Self::carries_exclusions)
            }
            _ => false,
        }
    }

    fn reads_attribute(&self, reads: impl Fn(&Attribute<'a>) -> bool + Copy) -> bool {
        let sequence = |steps: &[Self]| steps.iter().any(|step| step.reads_attribute(reads));
        match self {
            Self::Attribute(attr) => reads(attr),
            Self::Local(steps) => sequence(steps),
            Self::Test(args) | Self::TopDown(args) => {
                args.iter().any(|arg| sequence(&arg.selector.steps))
            }
            Self::Not(arg) | Self::In(arg) => sequence(&arg.selector.steps),
            Self::Union(args) => args.iter().any(|arg| sequence(&arg.steps)),
            Self::Root(_, arg, _) | Self::Recursive(arg, _) => sequence(&arg.steps),
            _ => false,
        }
    }

    fn needs_optional_layers(&self, following_reads: impl FnOnce() -> usize) -> bool {
        let reads = match self {
            Self::Recursive(arg, _) => arg.recursive_exit_reads(following_reads()),
            Self::Root(..) | Self::Union(_) => following_reads(),
            Self::TopDown(_) => return self.needs_top_down_choices(following_reads()),
            _ => return false,
        };
        reads != 0 && self.reads_attribute(Attribute::reads_error_value)
    }

    fn needs_top_down_choices(&self, following_reads: usize) -> bool {
        if !matches!(self, Self::TopDown(_)) {
            return false;
        }
        let reads = Self::input_reads(std::slice::from_ref(self), 0);
        reads != 0 && reads + following_reads > 1
    }

    fn is_simple_filter(&self) -> bool {
        matches!(self, Self::Type(_) | Self::Attribute(_) | Self::Local(_))
    }

    // Capture-free variadic tests are parsed as one union predicate.
    fn graph_predicate(&self) -> Option<&Predicate<'_>> {
        match self {
            Self::Test(args) => args.first().filter(|_| args.len() == 1),
            Self::In(arg) | Self::Not(arg) => Some(arg),
            _ => None,
        }
    }

    // Unlike a union of filters, these emit the input at most once.
    fn is_single_filter(&self) -> bool {
        (self.is_simple_filter() || matches!(self, Self::Test(_) | Self::Not(_) | Self::In(_)))
            && !self.uses_variables()
    }

    // Local arms either retain their input or emit nothing. Keep one error
    // value through the entire expression, never across a traversal.
    fn is_local(&self) -> bool {
        match self {
            Self::Type(_) | Self::Attribute(_) => true,
            Self::Local(steps) => steps.iter().all(Self::is_local),
            Self::Union(args) => args.iter().all(|arg| arg.is_local),
            Self::Test(args) => args.iter().all(|arg| arg.selector.is_local),
            Self::Not(arg) | Self::In(arg) => arg.selector.is_local,
            _ => false,
        }
    }

    fn local_match(&self, node: &Vertex<'_>, error: attribute::Scope<'_>) -> Option<bool> {
        match self {
            Self::Type(name) => Some(is_kind(node.kind, name)),
            Self::Attribute(attr) => attr.matches_shape(node, error),
            Self::Local(steps) => {
                let check = |scope: attribute::Scope<'_>| local_sequence(steps, node, scope);
                if node.traits.is_none() || self.uses_variables() {
                    error.optional_error_result(check)
                } else {
                    check(error)
                }
            }
            Self::Union(args) => {
                local_result(args.iter().map(|arg| arg.local_match(node, error)), true)
            }
            Self::Test(args) => local_result(
                args.iter().map(|arg| arg.selector.local_match(node, error)),
                true,
            ),
            // No local output does not rule out a traversal match.
            Self::Not(arg) if arg.selector.is_local => {
                arg.selector.local_match(node, error).map(|value| !value)
            }
            Self::Not(_) => None,
            Self::In(arg) => arg.selector.local_match(node, error),
            // Traversals contribute only to graph evaluation.
            _ => Some(false),
        }
    }

    fn is_filter(&self) -> bool {
        match self {
            Self::Union(args) => args.iter().all(|arg| arg.steps.iter().all(Self::is_filter)),
            Self::Recursive(arg, _) => arg.steps.iter().all(Self::is_filter),
            Self::Type(_)
            | Self::Attribute(_)
            | Self::Local(_)
            | Self::Store(..)
            | Self::Test(_)
            | Self::Not(_)
            | Self::In(_) => true,
            _ => false,
        }
    }
}

fn local_sequence(
    steps: &[Step<'_>],
    node: &Vertex<'_>,
    scope: attribute::Scope<'_>,
) -> Option<bool> {
    local_result(
        steps.iter().map(|step| step.local_match(node, scope)),
        false,
    )
}

impl Selector<'_> {
    fn any_step(&self, test: fn(&Step<'_>) -> bool) -> bool {
        self.steps.iter().any(|step| {
            test(step)
                || match step {
                    Step::Union(args) => args.iter().any(|arg| arg.any_step(test)),
                    Step::Local(steps) => steps.iter().any(test),
                    Step::Test(args) | Step::TopDown(args) => {
                        args.iter().any(|arg| arg.selector.any_step(test))
                    }
                    Step::Not(arg) | Step::In(arg) => arg.selector.any_step(test),
                    Step::Recursive(arg, _) | Step::Root(_, arg, _) | Step::Store(_, arg) => {
                        arg.any_step(test)
                    }
                    _ => false,
                }
        })
    }

    fn reads_open_vertices(&self) -> bool {
        self.any_step(|step| match step {
            Step::Neighbor(_, labels, _) => labels.contains(&"trait"),
            Step::Attribute(attr) => attr.reads_open_vertex(),
            _ => false,
        })
    }

    fn local_match(&self, node: &Vertex<'_>, error: attribute::Scope<'_>) -> Option<bool> {
        local_sequence(&self.steps, node, error)
    }
}

// A nested union or recursion needs its enclosing suffix when a traversal
// can bring an unresolved error to it.
#[derive(Default)]
struct ErrorFlow {
    reaches_error: bool,
    branches: bool,
    gates: bool,
}

impl ErrorFlow {
    fn needs_layers(&self) -> bool {
        self.branches || self.gates
    }

    fn union(args: &[Selector<'_>]) -> Self {
        let mut flow = Self::default();
        let mut parallel = false;
        for arg in args {
            let arm = arg.error_flow();
            parallel |= flow.reaches_error && arm.reaches_error;
            flow.branches |= arm.branches;
            flow.gates |= arm.gates;
            flow.reaches_error |= arm.reaches_error;
        }
        flow.branches |= parallel
            && args
                .iter()
                .any(|arg| arg.reads_attribute(Attribute::reads_error_class));
        flow
    }

    fn of(steps: &[Step<'_>]) -> Self {
        let mut flow = Self::default();
        for step in steps {
            match step {
                Step::Recursive(arg, _) => {
                    flow.branches |= arg.needs_error_choices(flow.reaches_error);
                    flow.reaches_error = true;
                }
                Step::TopDown(_) => {
                    flow.branches |= step.reads_attribute(Attribute::reads_error_class);
                    flow.reaches_error = true;
                }
                Step::Neighbor(..) | Step::Closure => flow.reaches_error = true,
                Step::Test(args) => {
                    let reaches = args
                        .iter()
                        .any(|arg| arg.selector.error_flow().reaches_error);
                    flow.gates |= reaches && step.reads_attribute(Attribute::reads_error_class);
                    flow.reaches_error |= reaches;
                }
                Step::In(arg) | Step::Not(arg) => {
                    let predicate = arg.selector.error_flow();
                    // Positive filters may let different starts reach the
                    // same suffix under complementary choices.
                    flow.gates |= predicate.reaches_error
                        && step.reads_attribute(Attribute::reads_error_class);
                    flow.reaches_error |= predicate.reaches_error;
                }
                Step::Local(steps) => {
                    let local = Self::of(steps);
                    flow.branches |= local.branches;
                    flow.gates |= local.gates;
                    flow.reaches_error |= local.reaches_error;
                }
                Step::Root(_, arg, _) => {
                    let root = arg.error_flow();
                    flow.branches |= root.branches;
                    flow.gates |= root.gates;
                    flow.reaches_error |= root.reaches_error;
                }
                Step::Union(args) => {
                    let arms = Self::union(args);
                    flow.branches |= flow.reaches_error && !step.preserves_input() || arms.branches;
                    flow.gates |= arms.gates;
                    flow.reaches_error |= arms.reaches_error;
                }
                _ => {}
            }
            if flow.branches {
                break;
            }
        }
        flow
    }
}

impl<'a> Selector<'a> {
    // Local gates retain the input vertex. Once their outcomes agree,
    // roots and their projected predicates have the same existence answer.
    // A union before a suffix must also preserve the input in every arm.
    fn presence_gates(
        &self,
        graph: &Graph<'_>,
        i: usize,
        evidence: Evidence,
        gates: &mut Vec<bool>,
        preserve_input: bool,
    ) -> bool {
        for (index, step) in self.steps.iter().enumerate() {
            match step {
                Step::Root(..) => return !preserve_input,
                Step::Type(_) | Step::Attribute(_) | Step::Local(_) => {
                    if step.has_guarded_filter() {
                        return false;
                    }
                    let Some(passed) =
                        graph.error_filter((i, ErrorValue::Unassigned), step, evidence)
                    else {
                        return false;
                    };
                    gates.push(passed);
                }
                Step::Test(args) => {
                    if !args.iter().all(|arg| {
                        arg.selector
                            .presence_gates(graph, i, evidence, gates, false)
                    }) {
                        return false;
                    }
                }
                Step::Not(arg) | Step::In(arg) => {
                    if !arg.selector.presence_gates(
                        graph,
                        i,
                        evidence,
                        gates,
                        matches!(step, Step::In(_)),
                    ) {
                        return false;
                    }
                }
                Step::Union(args) => {
                    let local = preserve_input || index + 1 < self.steps.len();
                    if !args
                        .iter()
                        .all(|arm| arm.presence_gates(graph, i, evidence, gates, local))
                    {
                        return false;
                    }
                }
                _ => return false,
            }
        }
        true
    }

    fn reads_attribute(&self, reads: impl Fn(&Attribute<'a>) -> bool + Copy) -> bool {
        self.steps.iter().any(|step| step.reads_attribute(reads))
    }

    fn needs_error_choices(&self, starts_at_error: bool) -> bool {
        self.reads_attribute(Attribute::reads_error_class)
            && (starts_at_error || self.error_flow().reaches_error)
    }

    fn has_branching_error_values(&self) -> bool {
        self.reads_attribute(Attribute::reads_error_class) && self.error_flow().branches
    }

    fn error_flow(&self) -> ErrorFlow {
        ErrorFlow::of(&self.steps)
    }

    fn recursive_exit_reads(&self, suffix_reads: usize) -> usize {
        // An exit can feed either the next iteration or the enclosing suffix.
        (Step::input_reads(&self.steps, 0) + suffix_reads).min(2)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum ErrorEvidence {
    Ordinary,
    // Probe optional traits on reached suppliers, retaining ordinary
    // client/server convergence on independent error paths.
    MixinPossible,
    Definite,
    Possible,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct Evidence {
    errors: ErrorEvidence,
    // Negation flips the edge bound without changing how errors are resolved.
    include_excluded_edges: bool,
}

impl Evidence {
    const COUNT: usize = (ErrorEvidence::Possible as usize + 1) * 2;

    const ORDINARY: Self = Self {
        errors: ErrorEvidence::Ordinary,
        include_excluded_edges: false,
    };

    const POSSIBLE: Self = Self {
        errors: ErrorEvidence::Possible,
        ..Self::ORDINARY
    };

    fn is_ordinary(self) -> bool {
        !matches!(
            self.errors,
            ErrorEvidence::Definite | ErrorEvidence::Possible
        )
    }

    fn allows_unknown_errors(self) -> bool {
        self.errors == ErrorEvidence::Possible
    }

    fn probes_mixins(self) -> bool {
        matches!(self.errors, ErrorEvidence::MixinPossible)
    }

    fn allows_inherited_traits(self) -> bool {
        self.allows_unknown_errors() || self.probes_mixins()
    }

    fn with_mixin_probe(mut self, probe: bool) -> Self {
        if self.is_ordinary() {
            self.errors = if probe {
                ErrorEvidence::MixinPossible
            } else {
                ErrorEvidence::Ordinary
            };
        }
        self
    }

    fn negate_errors(mut self) -> Self {
        self.errors = match self.errors {
            ErrorEvidence::Definite => ErrorEvidence::Possible,
            ErrorEvidence::Possible => ErrorEvidence::Definite,
            other => other,
        };
        self
    }

    fn edge_index(self) -> usize {
        usize::from(self.include_excluded_edges)
    }

    fn index(self) -> usize {
        self.errors as usize * 2 + self.edge_index()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ErrorValue {
    Unassigned,
    Client,
    Server,
    Absent,
}

impl ErrorValue {
    const PRESENT: [Self; 2] = [Self::Client, Self::Server];
    const OPTIONAL: [Self; 3] = [Self::Absent, Self::Client, Self::Server];
    const FRONTIER: [Self; 4] = [Self::Unassigned, Self::Client, Self::Server, Self::Absent];

    fn class(self) -> Option<&'static str> {
        match self {
            Self::Client => Some(crate::operation::ERROR_CLASSES[0]),
            Self::Server => Some(crate::operation::ERROR_CLASSES[1]),
            Self::Unassigned | Self::Absent => None,
        }
    }
}

type ErrorState = (usize, ErrorValue);
type States = BTreeSet<ErrorState>;
type Results = BTreeMap<ErrorState, Output>;

// Local recursive filters preserve the assumed value. The tag does not
// depend on the number of path contexts discovered during traversal.
const FRONTIER_STRIDE: usize = 1 << (usize::BITS - 2);

fn frontier_index((i, value): ErrorState) -> usize {
    debug_assert!(i < FRONTIER_STRIDE);
    i + FRONTIER_STRIDE * value as usize
}

// Build the reachable states forward, then feed final outputs back through
// the same branches. Union arms share both their input and their suffix.
enum Layer {
    Paths(Vec<(ErrorState, Vec<ErrorState>)>),
    Predicates(BTreeMap<ErrorState, Vec<GuardedExit>>, Evidence),
    Choices(States, Evidence, VertexLayout),
    Union(Vec<Vec<Self>>),
    Root(Seed, States, States),
    Recursive(Rc<Recursion>, OnceCell<States>),
}

enum GuardedExit {
    Path(ErrorState, Condition),
    OptionalChild(usize, [Witness; 3]),
}

impl GuardedExit {
    fn add_states(&self, states: &mut States) {
        match self {
            Self::Path(state, _) => {
                let _ = states.insert(*state);
            }
            Self::OptionalChild(id, choices) => {
                states.extend(ErrorValue::OPTIONAL.into_iter().zip(choices).filter_map(
                    |(value, witness)| (*witness != Witness::Fail).then_some((*id, value)),
                ));
            }
        }
    }

    fn unconditional(&self) -> Option<ErrorState> {
        match self {
            Self::Path(state, guard) if guard.unrestricted() == Some(&Witness::Pass) => {
                Some(*state)
            }
            _ => None,
        }
    }

    fn resolve(
        &self,
        outputs: &Results,
        goal: Goal,
        cache: &mut ErrorCache,
        evidence: Evidence,
    ) -> Output {
        match self {
            Self::Path(state, guard) => outputs[state].gated(guard, evidence),
            Self::OptionalChild(id, choices) => {
                let branches = std::array::from_fn(|index| {
                    let witness = &choices[index];
                    if *witness == Witness::Fail {
                        return Output::default();
                    }
                    let state = (*id, ErrorValue::OPTIONAL[index]);
                    outputs[&state]
                        .clone()
                        .release_choice(state)
                        .gated(&Condition::positive(witness.clone()), evidence)
                });
                Output::optional_choice(branches, goal, cache, evidence)
            }
        }
    }
}

// One forward construction per selector position and starting frontier.
// The table lives only while building the current layer graph.
type Plans = BTreeMap<(usize, Rc<States>, usize), Rc<Recursion>>;

#[derive(Clone, Copy)]
struct LayerSuffix {
    goal: Goal,
    reads: usize,
}

struct Recursion {
    inputs: Rc<States>,
    ends: States,
    rounds: Vec<Vec<Layer>>,
    has_choices: bool,
    recent: RefCell<Vec<(Results, Results)>>,
}

impl Recursion {
    fn resolve(&self, suffix: &Results, goal: Goal, defer_completion: bool) -> Results {
        // Other union arms can add unrelated exits. Only this plan's exits
        // affect its answer. Keep the initial and updated continuations of
        // a cycle without retaining every intermediate fixed point.
        let exits: Results = self.ends.iter().map(|&s| (s, suffix[&s].clone())).collect();
        let mut recent = self.recent.borrow_mut();
        if let Some((_, result)) = recent.iter().find(|(key, _)| *key == exits) {
            return result.clone();
        }
        let result = self.closure(&exits, goal, &States::new(), defer_completion);
        if recent.len() == 2 {
            drop(recent.remove(0));
        }
        recent.push((exits, result.clone()));
        result
    }

    fn aggregate(&self, suffix: &Results, goal: Goal, defer_completion: bool) -> Output {
        if !self.has_choices {
            return Output::union(self.ends.iter().map(|state| suffix[state].clone()));
        }
        // Every unconditionally reached state can continue independently.
        // Collect its one-step answers directly instead of copying an entire
        // chain's suffix back to each predecessor.
        Output::union(
            self.closure(suffix, goal, &self.inputs, defer_completion)
                .into_values(),
        )
    }

    fn independent_exits(&self, inputs: &States) -> States {
        let mut starts = inputs.clone();
        let mut ends = States::new();
        for round in &self.rounds {
            let next = Layer::unconditional(round, &starts, None);
            starts.extend(&next);
            ends.extend(next);
        }
        ends
    }

    // A path can stop after any positive number of iterations. Feed the
    // suffix and already proven longer paths through each one-step relation
    // before intersecting client/server outcomes. Cycles add no witnesses
    // until some exit succeeds.
    fn closure(
        &self,
        suffix: &Results,
        goal: Goal,
        independent: &States,
        defer_completion: bool,
    ) -> Results {
        let mut stops = independent.clone();
        if !independent.is_empty() {
            stops.extend(self.independent_exits(independent));
        }
        let mut reached = Results::new();
        let mut exits: Results = self.ends.iter().map(|&s| (s, suffix[&s].clone())).collect();
        // For any assignment, repeating a state only adds requirements.
        // A shortest positive path (or a cycle returning to its start)
        // visits each exit state at most once. Each sweep propagates at
        // least one more step, even if equivalent guards are regrouped.
        for _ in 0..=self.ends.len() {
            let mut changed = false;
            for round in self.rounds.iter().rev() {
                // Root continuations change as more exits become reachable.
                let mut cache = ErrorCache {
                    defer_completion,
                    ..ErrorCache::default()
                };
                let paths = Layer::resolve(round, &exits, goal, &mut cache);
                for (state, output) in paths {
                    let output = output.materialize();
                    let previous = reached.entry(state).or_default();
                    if *previous == output {
                        continue;
                    }
                    *previous = output;
                    if !stops.contains(&state)
                        && let Some(exit) = exits.get_mut(&state)
                    {
                        // A new pin can complete an earlier path without
                        // growing the definite set. Accumulate both so the
                        // finite set of witnesses only grows around cycles.
                        let mut completion = ErrorCache {
                            defer_completion,
                            ..ErrorCache::default()
                        };
                        let next = Output::union([exit.clone(), previous.clone()].into_iter())
                            .complete(goal, &mut completion);
                        if *exit != next {
                            *exit = next;
                            changed = true;
                        }
                    }
                }
            }
            if !changed {
                break;
            }
        }
        // These starts are guaranteed to be unioned at the caller.
        // Route their collective answer through one such start.
        if let Some(&first) = independent.first() {
            let shared = Output::union(stops.iter().filter_map(|s| reached.remove(s)));
            drop(reached.insert(first, shared));
        }
        reached.retain(|state, _| self.inputs.contains(state));
        for &state in &*self.inputs {
            let _ = reached.entry(state).or_default();
        }
        reached
    }
}

impl Layer {
    // Follow only paths that introduce no assumptions. A split replaces a
    // fresh state with two pinned states; neither is independently reachable.
    fn unconditional(layers: &[Self], starts: &States, aggregate: Option<&ErrorCache>) -> States {
        let mut current = None;
        for layer in layers {
            let inputs = current.as_ref().unwrap_or(starts);
            current = Some(match layer {
                Self::Paths(paths) => paths
                    .iter()
                    .filter(|(state, _)| inputs.contains(state))
                    .flat_map(|(_, path)| path.iter().copied())
                    .collect(),
                Self::Predicates(filters, ..) => filters
                    .iter()
                    .filter(|(state, _)| inputs.contains(state))
                    .flat_map(|(_, paths)| paths)
                    .filter_map(GuardedExit::unconditional)
                    .collect(),
                Self::Choices(..) => continue,
                Self::Union(arms) => {
                    let ends = arms
                        .iter()
                        .flat_map(|arm| Self::unconditional(arm, inputs, aggregate))
                        .collect();
                    // A cached root must get its own exact continuation,
                    // even when a sibling also reaches some of its exits.
                    if aggregate.is_some_and(|cache| !cache.transient)
                        && arms.iter().flatten().any(Self::has_root)
                    {
                        return States::new();
                    }
                    ends
                }
                Self::Root(_, sources, seeds) if !sources.is_disjoint(inputs) => seeds.clone(),
                Self::Recursive(plan, independent)
                    if !plan.has_choices && plan.inputs.is_subset(inputs) =>
                {
                    if aggregate.is_some() {
                        drop(independent.set((*plan.inputs).clone()));
                    }
                    plan.ends.clone()
                }
                Self::Recursive(plan, independent) if aggregate.is_some() => {
                    let known = independent
                        .get_or_init(|| plan.inputs.intersection(inputs).copied().collect());
                    plan.independent_exits(known)
                }
                Self::Root(..) | Self::Recursive(..) => States::new(),
            });
        }
        current.unwrap_or_default()
    }

    fn has_root(&self) -> bool {
        match self {
            Self::Root(..) => true,
            Self::Union(arms) => arms.iter().flatten().any(Self::has_root),
            _ => false,
        }
    }

    // The forward frontier already includes every uncached root's exits.
    // Fold them together only when no separate continuation is needed.
    // A cache hit has no forward seeds and must replay its saved result.
    fn can_fold(&self, fold_roots: bool) -> bool {
        match self {
            Self::Paths(_) => true,
            Self::Predicates(..) => !self.has_choices(),
            Self::Recursive(plan, _) => !plan.has_choices,
            Self::Union(arms) => arms
                .iter()
                .flatten()
                .all(|layer| layer.can_fold(fold_roots)),
            Self::Root(_, _, seeds) => fold_roots && !seeds.is_empty(),
            Self::Choices(..) => false,
        }
    }

    fn aggregate(
        mut layers: &[Self],
        suffix: &Results,
        goal: Goal,
        cache: &mut ErrorCache,
    ) -> Output {
        // A union arm may reach only part of the shared suffix. Keep its
        // final layer to identify those exits, skipping local prefixes.
        let mut outer_root = None;
        while let [first, tail @ ..] = layers
            && !tail.is_empty()
        {
            if let Self::Root(root, ..) = first {
                // Only the outer root owns the shared continuation. A
                // cached root is always terminal and handled by resolve.
                outer_root = outer_root.or(Some(*root));
            } else if !first.can_fold(cache.transient || outer_root.is_some()) {
                break;
            }
            layers = tail;
        }
        let output = match layers {
            [Self::Recursive(plan, _), tail @ ..] => {
                let resolved = (!tail.is_empty()).then(|| Self::resolve(tail, suffix, goal, cache));
                plan.aggregate(
                    resolved.as_ref().unwrap_or(suffix),
                    goal,
                    cache.defer_completion,
                )
            }
            [Self::Union(arms), tail @ ..] => {
                let resolved = (!tail.is_empty()).then(|| Self::resolve(tail, suffix, goal, cache));
                let outputs = resolved.as_ref().unwrap_or(suffix);
                Output::union(
                    arms.iter()
                        .map(|arm| Self::aggregate(arm, outputs, goal, cache)),
                )
            }
            _ => Output::union(Self::resolve(layers, suffix, goal, cache).into_values()),
        }
        .complete(goal, cache);
        if let Some(root) = outer_root {
            cache.root(root, || output)
        } else {
            output
        }
    }

    fn has_choices(&self) -> bool {
        match self {
            Self::Choices(..) => true,
            Self::Predicates(filters, ..) => filters
                .values()
                .flatten()
                .any(|exit| exit.unconditional().is_none()),
            Self::Union(arms) => arms.iter().flatten().any(Self::has_choices),
            Self::Recursive(plan, _) => plan.has_choices,
            Self::Paths(_) | Self::Root(..) => false,
        }
    }

    fn resolve(layers: &[Self], suffix: &Results, goal: Goal, cache: &mut ErrorCache) -> Results {
        let mut resolved = None;
        for layer in layers.iter().rev() {
            let outputs = resolved.as_ref().unwrap_or(suffix);
            resolved = Some(match layer {
                Self::Recursive(plan, independent) => match independent.get() {
                    Some(starts) if !starts.is_empty() => {
                        plan.closure(outputs, goal, starts, cache.defer_completion)
                    }
                    _ => plan.resolve(outputs, goal, cache.defer_completion),
                },
                Self::Predicates(filters, evidence) => filters
                    .iter()
                    .map(|(state, paths)| {
                        let output = Output::union(
                            paths
                                .iter()
                                .map(|exit| exit.resolve(outputs, goal, cache, *evidence)),
                        );
                        (*state, output.complete(goal, cache))
                    })
                    .collect(),
                Self::Paths(paths) => paths
                    .iter()
                    .map(|(state, path)| {
                        (
                            *state,
                            Output::union(path.iter().map(|next| outputs[next].clone())),
                        )
                    })
                    .collect(),
                Self::Root(root, inputs, seeds) => {
                    let shared = cache.root(*root, || {
                        Output::union(seeds.iter().map(|state| outputs[state].clone()))
                    });
                    inputs
                        .iter()
                        .map(|&state| (state, shared.clone()))
                        .collect()
                }
                Self::Union(arms) => {
                    let mut combined = Results::new();
                    for arm in arms {
                        for (state, set) in Self::resolve(arm, outputs, goal, cache) {
                            let previous = combined.entry(state).or_default();
                            *previous = Output::union([std::mem::take(previous), set].into_iter());
                        }
                    }
                    for output in combined.values_mut() {
                        *output = std::mem::take(output).complete(goal, cache);
                    }
                    combined
                }
                Self::Choices(states, evidence, layout) => states
                    .iter()
                    .map(|&state| {
                        if let Some(output) = outputs.get(&state) {
                            return (state, output.clone());
                        }
                        let branch = |value| {
                            let choice = (state.0, value);
                            outputs[&choice].clone().release_choice(choice)
                        };
                        let client = branch(ErrorValue::Client);
                        let server = branch(ErrorValue::Server);
                        let output = if outputs.contains_key(&(state.0, ErrorValue::Absent)) {
                            Output::optional_choice(
                                [branch(ErrorValue::Absent), client, server],
                                goal,
                                cache,
                                *evidence,
                            )
                        } else {
                            Output::choose(
                                layout.origin(state.0),
                                [client, server],
                                goal,
                                cache,
                                *evidence,
                            )
                        };
                        (state, output)
                    })
                    .collect(),
            });
        }
        resolved.unwrap_or_default()
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Projection {
    Input(ErrorState),
    Membership(ErrorState, usize),
    Gates(Vec<bool>),
}

impl Projection {
    fn input(state: ErrorState, goal: Goal) -> Self {
        match goal {
            Goal::Contains(target) | Goal::ContainsShape(target, _) => {
                Self::Membership(state, target)
            }
            _ => Self::Input(state),
        }
    }
}

// Nested predicates can revisit the same vertex along many paths. Cache
// only the answer per assumption; root continuations are shared by all.
struct Predicate<'a> {
    selector: Selector<'a>,
    results: RefCell<BTreeMap<(Projection, usize), Option<bool>>>,
    // Keep only the latest binding generation for each input.
    binding_results: RefCell<BTreeMap<usize, (usize, bool)>>,
    ordinary: RefCell<BTreeMap<(Projection, usize), bool>>,
    witnesses: RefCell<BTreeMap<(Projection, usize), Witness>>,
    conditions: RefCell<BTreeMap<(Projection, usize), Condition>>,
    mixin_continuations: [RefCell<ErrorCache>; 2],
    definite_continuations: [RefCell<ErrorCache>; 2],
    possible_continuations: [RefCell<ErrorCache>; 2],
}

impl<'a> Predicate<'a> {
    fn new(selector: Selector<'a>) -> Self {
        Self {
            selector,
            results: RefCell::default(),
            binding_results: RefCell::default(),
            ordinary: RefCell::default(),
            witnesses: RefCell::default(),
            conditions: RefCell::default(),
            mixin_continuations: Default::default(),
            definite_continuations: Default::default(),
            possible_continuations: Default::default(),
        }
    }

    fn test(&self, graph: &Graph<'_>, i: usize, membership: bool, evidence: Evidence) -> bool {
        let goal = graph.predicate_goal(i, membership);
        *self
            .ordinary
            .borrow_mut()
            .entry((
                Projection::input((i, ErrorValue::Unassigned), goal),
                evidence.index(),
            ))
            .or_insert_with(|| {
                if evidence.probes_mixins() {
                    return matches!(
                        self.witness(graph, (i, ErrorValue::Unassigned), goal, evidence),
                        Witness::Pass
                    );
                }
                if graph.has_missing_errors && self.selector.has_branching_error_values() {
                    let mode = Evidence {
                        errors: ErrorEvidence::Definite,
                        ..evidence
                    };
                    return matches!(
                        self.witness(graph, (i, ErrorValue::Unassigned), goal, mode),
                        Witness::Pass
                    );
                }
                // A local, type-only suffix can only retain or drop each
                // neighbor. Existence needs neither ordering nor deduplication.
                if !membership
                    && evidence == Evidence::ORDINARY
                    && self.selector.stream_len == 0
                    && self.selector.attribute_reads == AttributeReads::None
                    && !graph.has_partial_vertices()
                    && !graph.has_excluded_edges()
                    && let [Step::Neighbor(reverse, labels, kind), tail @ ..] =
                        self.selector.steps.as_slice()
                    && tail.iter().all(Step::is_local)
                {
                    return graph
                        .neighbors_of_kind(i, *reverse, labels, *kind, evidence)
                        .any(|j| {
                            attribute::alternatives(graph, None, |scope| {
                                local_sequence(tail, graph.vertex(j), scope)
                            }) == Some(true)
                        });
                }
                goal.satisfied(&graph.evaluate(
                    &self.selector,
                    Rc::new(Matches::from([i])),
                    goal,
                    evidence,
                ))
            })
    }

    fn excludes(&self, graph: &Graph<'_>, i: usize, evidence: Evidence) -> bool {
        !self.test(graph, i, false, self.negated_mode(graph, evidence))
    }

    fn negated_mode(&self, graph: &Graph<'_>, evidence: Evidence) -> Evidence {
        let probe = !evidence.probes_mixins()
            && !graph.open_trait_sources.is_empty()
            && self.selector.reads_open_vertices();
        graph.negated_evidence(evidence).with_mixin_probe(probe)
    }

    fn check(
        &self,
        graph: &Graph<'_>,
        state: ErrorState,
        goal: Goal,
        evidence: Evidence,
    ) -> Option<bool> {
        *self
            .results
            .borrow_mut()
            .entry((Projection::input(state, goal), evidence.index()))
            .or_insert_with(|| {
                if let [step] = self.selector.steps.as_slice()
                    && step.is_single_filter()
                {
                    return graph.error_filter(state, step, evidence);
                }
                Witness::check(|errors| {
                    self.witness(graph, state, goal, Evidence { errors, ..evidence })
                })
            })
    }

    fn cached_binding(
        &self,
        i: usize,
        generation: usize,
        evaluate: impl FnOnce() -> (bool, bool),
    ) -> bool {
        if let Some(&(previous, result)) = self.binding_results.borrow().get(&i)
            && previous == generation
        {
            return result;
        }
        let (result, reusable) = evaluate();
        if reusable {
            let _ = self
                .binding_results
                .borrow_mut()
                .insert(i, (generation, result));
        }
        result
    }

    fn resolve(
        &self,
        graph: &Graph<'_>,
        state: ErrorState,
        goal: Goal,
        evidence: Evidence,
    ) -> Output {
        let edge = evidence.edge_index();
        let cache = match evidence.errors {
            ErrorEvidence::Ordinary => &self.selector.error_continuations[edge],
            ErrorEvidence::MixinPossible => &self.mixin_continuations[edge],
            ErrorEvidence::Definite => &self.definite_continuations[edge],
            ErrorEvidence::Possible => &self.possible_continuations[edge],
        };
        graph.resolve_errors(
            States::from([state]),
            &self.selector.steps,
            goal,
            evidence,
            Some(cache),
        )
    }

    fn projection(
        &self,
        graph: &Graph<'_>,
        state: ErrorState,
        goal: Goal,
        evidence: Evidence,
    ) -> Projection {
        let mut gates = Vec::new();
        if state.1 == ErrorValue::Unassigned
            && matches!(goal, Goal::Exists)
            && (state.0 < graph.root_count
                || matches!(self.selector.steps.first(), Some(Step::Root(..))))
            && self
                .selector
                .presence_gates(graph, state.0, evidence, &mut gates, false)
        {
            Projection::Gates(gates)
        } else {
            Projection::input(state, goal)
        }
    }

    fn condition(
        &self,
        graph: &Graph<'_>,
        state: ErrorState,
        goal: Goal,
        evidence: Evidence,
    ) -> Condition {
        let key = self.projection(graph, state, goal, evidence);
        self.conditions
            .borrow_mut()
            .entry((key, evidence.index()))
            .or_insert_with(|| self.resolve(graph, state, goal, evidence).condition(goal))
            .clone()
    }

    fn witness(
        &self,
        graph: &Graph<'_>,
        state: ErrorState,
        goal: Goal,
        evidence: Evidence,
    ) -> Witness {
        let key = self.projection(graph, state, goal, evidence);
        self.witnesses
            .borrow_mut()
            .entry((key, evidence.index()))
            .or_insert_with(|| {
                let output = self.resolve(graph, state, goal, evidence);
                if evidence.errors == ErrorEvidence::Ordinary {
                    output.condition(goal).coverage(&mut Coverage::default())
                } else {
                    output.witness(goal, evidence.errors)
                }
            })
            .clone()
            .under((graph.origin(state.0), state.1), evidence.errors)
    }
}

fn is_kind(kind: &str, selector: &str) -> bool {
    let aggregate = matches!(kind, "list" | "map" | "structure" | "union");
    let service = matches!(kind, "operation" | "service" | "resource");
    match selector {
        "*" => true,
        "simpleType" => !aggregate && !service && !matches!(kind, "member" | "dataType"),
        "aggregateType" => aggregate,
        "serviceType" => service,
        "dataType" => !service && kind != "member",
        "collection" => kind == "list",
        "number" => matches!(
            kind,
            "byte"
                | "short"
                | "integer"
                | "intEnum"
                | "long"
                | "float"
                | "double"
                | "bigInteger"
                | "bigDecimal"
        ),
        "string" => STRING_TARGET_KINDS.contains(&kind),
        "integer" => matches!(kind, "integer" | "intEnum"),
        _ => kind == selector,
    }
}

impl Graph<'_> {
    fn has_partial_vertices(&self) -> bool {
        self.nodes.len() > self.root_count || !self.open_trait_sources.is_empty()
    }

    fn select(
        &self,
        selector: &Selector<'_>,
        mut current: Rc<Matches>,
        goal: Goal,
        evidence: Evidence,
    ) -> Rc<Matches> {
        let (stream, tail) = selector.steps.split_at(selector.stream_len);
        if !stream.is_empty() {
            // Complementary emissions can converge in the read-only suffix.
            let can_read_uncertain = (self.has_missing_errors
                && selector.attribute_reads != AttributeReads::None)
                || (self.has_partial_vertices()
                    && selector.attribute_reads == AttributeReads::Error);
            if evidence == Evidence::ORDINARY
                && can_read_uncertain
                && stream.iter().any(Step::is_conditional_producer)
            {
                return variables::guaranteed_outputs(self, &selector.steps, &current, goal);
            }
            let probe = (evidence != Evidence::ORDINARY).then_some(evidence);
            current = Rc::new(variables::evaluate(self, stream, &current, probe));
        }
        self.evaluate_steps(tail, current, goal, None, evidence)
            .collect()
    }

    fn predicate_goal(&self, index: usize, membership: bool) -> Goal {
        if !membership {
            return Goal::Exists;
        }
        let origin = self.origin(index);
        if self.has_scopes() && self.vertex(origin).kind != "service" {
            Goal::ContainsShape(index, self.vertex_layout())
        } else {
            Goal::Contains(origin)
        }
    }
    // Steps distribute over unions. Run the local part through every stage,
    // and finish each reached root's continuation once, even across arms.
    fn evaluate(
        &self,
        selector: &Selector<'_>,
        current: Rc<Matches>,
        goal: Goal,
        evidence: Evidence,
    ) -> Output {
        self.evaluate_steps(
            &selector.steps[selector.stream_len..],
            current,
            goal,
            Some(selector),
            evidence,
        )
    }

    fn evaluate_steps(
        &self,
        steps: &[Step<'_>],
        mut current: Rc<Matches>,
        goal: Goal,
        selector: Option<&Selector<'_>>,
        evidence: Evidence,
    ) -> Output {
        let mut fixed = Fixed::new();
        let mut recovered = Output::default();
        for (index, step) in steps.iter().enumerate() {
            if current.is_empty() {
                break;
            }
            // Value-independent recursion distributes over all starts.
            // Expand a converged frontier once, then split at its suffix.
            let (suffix, tail) = (&steps[index..], &steps[index + 1..]);
            if self.has_missing_errors && step.needs_error_layers()
                || self.has_optional_errors
                    && step.needs_optional_layers(|| Step::input_reads(tail, 0))
            {
                let output = self.error_suffix(&current, suffix, goal, selector, evidence);
                current = output.local;
                fixed.extend(output.fixed);
                break;
            }
            let union = matches!(step, Step::Union(_));
            let optional = OnceCell::new();
            let choices: Matches = current
                .range(self.root_count..)
                .filter(|&&i| {
                    union && self.vertex(i).requires_error()
                        || self.has_unassigned_optional_error((i, ErrorValue::Unassigned))
                            && *optional.get_or_init(|| Step::input_reads(suffix, 0) > 1)
                })
                .copied()
                .collect();
            if !choices.is_empty() {
                for i in &choices {
                    let _ = Rc::make_mut(&mut current).remove(i);
                }
                let output = self.error_suffix(&choices, suffix, goal, selector, evidence);
                recovered = Output::union([recovered, output].into_iter());
                if goal.satisfied(&recovered) || current.is_empty() {
                    break;
                }
            }
            if tail.is_empty() {
                let output = self.advance_graph(step, current, goal, evidence);
                current = output.local;
                fixed.extend(output.fixed);
                break;
            }
            let output = self.advance_graph(step, current, Goal::Set, evidence);
            let Some(selector) = selector else {
                current = output.collect();
                continue;
            };
            current = output.local;
            for (root, seed) in output.fixed {
                let mut cache = selector.continuations[evidence.index()].borrow_mut();
                let result = cache.entry(root).or_insert_with(|| {
                    // Existence allows different witnesses. Membership needs
                    // the full set because the requested vertex can vary.
                    if matches!(goal, Goal::Exists | Goal::TargetSet) {
                        self.evaluate_steps(tail, seed, goal, None, evidence)
                            .collect()
                    } else {
                        self.apply_steps(tail, seed, evidence)
                    }
                });
                if !result.is_empty() {
                    drop(fixed.insert(root, Rc::clone(result)));
                    if goal.accepts(result) {
                        return Output {
                            local: Rc::default(),
                            fixed,
                            pending: None,
                        };
                    }
                }
            }
        }
        Output::union(
            [
                Output {
                    local: current,
                    fixed,
                    pending: None,
                },
                recovered,
            ]
            .into_iter(),
        )
    }

    fn targets(
        &self,
        source: &str,
        selector: &Selector<'_>,
        applications: &[(&str, &str)],
    ) -> Rc<Matches> {
        if !self.has_scopes() {
            return self.evaluate_targets(selector, applications);
        }
        let mut graph = self.clone();
        let mut selected = graph.evaluate_targets(selector, applications);
        // Reverse paths initially admit scopes that have not been checked.
        // Replay with exact exclusions for scopes the selector encounters.
        while graph.activate_reverse_checks() {
            let Ok(steps) = parser::parse(source) else {
                break;
            };
            selected = graph.evaluate_targets(&steps, applications);
        }
        selected
    }

    fn evaluate_targets(
        &self,
        selector: &Selector<'_>,
        applications: &[(&str, &str)],
    ) -> Rc<Matches> {
        // Filters preserve their inputs. A traversal can reach an application
        // from another shape, so we must also account for its starting point.
        let goal = if self.has_scopes() {
            Goal::TargetSet
        } else {
            Goal::Set
        };
        let applied = || {
            applications
                .iter()
                .filter_map(|&(target, _)| self.ids.get(target).map(|&i| self.root_vertex(i)))
                .collect::<Matches>()
        };
        let targets = if selector.steps.iter().all(Step::is_filter) {
            self.select(selector, Rc::new(applied()), goal, Evidence::ORDINARY)
        } else if selector.stream_len == 0
            && !self.has_partial_vertices()
            && !self.has_required_traits
            && !self.has_excluded_edges()
            && let [
                Step::Type(kind),
                Step::Neighbor(false, labels, _),
                tail @ ..,
            ] = selector.steps.as_slice()
            && !labels.contains(&"bound")
            && tail.iter().all(Step::is_filter)
        {
            // For `structure > member :test(...)` and similar selectors, only
            // applied targets need the predicate. Check the original forward
            // label at the source; `bound` has no symmetric incoming edge.
            let mut candidates = applied();
            // Shared targets can have quadratic fan-in. Limit the reverse
            // probe to the cost of scanning the original root range.
            let incoming: usize = candidates
                .iter()
                .map(|&i| self.nodes[i].edges(true).len())
                .sum();
            if incoming > self.root_count {
                return self.select_roots(selector, goal, Evidence::ORDINARY);
            }
            candidates.retain(|&i| {
                self.nodes[i].edges(true).any(|(label, source)| {
                    let owner = self.nodes[source].kind;
                    is_kind(owner, kind) && graph::is_selected_label(owner, label, labels)
                })
            });
            self.evaluate_steps(tail, Rc::new(candidates), goal, None, Evidence::ORDINARY)
                .collect()
        } else {
            self.select_roots(selector, goal, Evidence::ORDINARY)
        };
        if self.has_scopes() {
            Rc::new(targets.iter().map(|&i| self.origin(i)).collect())
        } else {
            targets
        }
    }

    fn possible_targets(
        &self,
        (model, evidence): (&Model, &OnceCell<Option<[Self; 2]>>),
        selector: &str,
        steps: &Selector<'_>,
        applications: &[(&str, &str)],
    ) -> Rc<Matches> {
        let mut matches = self.typed_targets(selector, steps, applications);
        // Only matches relying on declared service operations need to
        // survive removal of rejected relationships. Never add
        // matches created by negation on a reduced graph.
        if !matches.is_empty()
            && let Some(graphs) = evidence.get_or_init(|| self.evidence_graphs(model))
        {
            let mut supported = Matches::new();
            for graph in graphs {
                let Ok(steps) = parser::parse(selector) else {
                    break;
                };
                let targets = graph.typed_targets(selector, &steps, applications);
                supported.extend(matches.intersection(&targets).copied());
                if supported.len() == matches.len() {
                    break;
                }
            }
            Rc::make_mut(&mut matches).retain(|index| supported.contains(index));
        }
        matches
    }

    fn typed_targets(
        &self,
        selector: &str,
        steps: &Selector<'_>,
        applications: &[(&str, &str)],
    ) -> Rc<Matches> {
        let mut recovered = self.recover_data_targets(selector, steps, applications);
        if !self.string_targets.is_empty()
            && let Ok(steps) = parser::parse(selector)
        {
            // Probe the other legal string-target kind independently of
            // generic data targets. Named compatible edges share a vertex.
            let mut graph = self.clone();
            for &i in &self.string_targets {
                graph.nodes_mut()[i].kind = STRING_TARGET_KINDS[1];
            }
            Rc::make_mut(&mut recovered).extend(
                graph
                    .recover_data_targets(selector, &steps, applications)
                    .iter()
                    .copied(),
            );
        }
        recovered
    }

    fn recover_data_targets(
        &self,
        selector: &str,
        steps: &Selector<'_>,
        applications: &[(&str, &str)],
    ) -> Rc<Matches> {
        let partial = self.targets(selector, steps, applications);
        let targets: Vec<_> = (self.root_count..self.nodes.len())
            .filter(|&i| self.nodes[i].kind == "dataType")
            .collect();
        if targets.is_empty() {
            return partial;
        }
        let mut pending: Matches = applications
            .iter()
            .filter_map(|&(target, _)| self.ids.get(target).copied())
            .filter(|&i| partial.contains(&i) || self.nodes[i].unresolved_member)
            .collect();
        let mut graph = self.clone();
        let mut rescued = Matches::new();
        // A partial match must also survive with a concrete data kind.
        // Otherwise negation could succeed only on the dataType placeholder.
        // As before, an unresolved member application can match directly
        // through its possible target kind. Probe one kind at a time, not
        // every combination across missing vertices.
        for &kind in kinds::DATA_KINDS.iter() {
            if pending.is_empty() {
                break;
            }
            for &i in &targets {
                graph.nodes_mut()[i].kind = kind;
            }
            let Ok(steps) = parser::parse(selector) else {
                break;
            };
            let selected = graph.targets(selector, &steps, applications);
            rescued.extend(pending.intersection(&selected).copied());
            pending.retain(|i| !selected.contains(i));
        }
        Rc::new(rescued)
    }

    // Advance only the local frontier. Each reached fixed seed contributes
    // its whole closure, including any other seeds reached through gates.
    fn frontier(
        advance: &impl Fn(Rc<Matches>, Goal) -> Output,
        mut current: Rc<Matches>,
        cache: Option<&Cache>,
        goal: Goal,
    ) -> Output {
        let mut fixed = Fixed::new();
        let goal = match goal {
            Goal::Contains(i) => Goal::Reach(i),
            other => other,
        };
        let mut visited = Matches::new();
        let starts = Rc::clone(&current);
        while !current.is_empty() {
            let output = advance(current, goal);
            if goal.satisfied(&output) {
                return output;
            }
            current = output.local;
            for (root, seed) in output.fixed {
                if let Entry::Vacant(entry) = fixed.entry(root) {
                    if let Some(cache) = cache {
                        let mut closures = cache.borrow_mut();
                        let closure = closures.entry(root).or_insert_with(|| {
                            let reached =
                                Self::frontier(advance, Rc::clone(&seed), None, Goal::Set);
                            union_outputs([seed, reached.local].into_iter())
                        });
                        let _ = entry.insert(Rc::clone(closure));
                        if goal.accepts(closure) {
                            return Output {
                                local: current,
                                fixed,
                                pending: None,
                            };
                        }
                    } else {
                        // Computing a closure: enqueue each seed only once.
                        Rc::make_mut(&mut current).extend(seed.iter().copied());
                        let _ = entry.insert(seed);
                    }
                }
            }
            Rc::make_mut(&mut current).retain(|&i| {
                (cache.is_none() || !fixed.values().any(|set| set.contains(&i)))
                    // A cycle can emit a start, but its edges were already expanded.
                    && visited.insert(i)
                    && !starts.contains(&i)
            });
        }
        Output {
            local: Rc::new(visited),
            fixed,
            pending: None,
        }
    }

    fn apply_steps(
        &self,
        steps: &[Step<'_>],
        current: Rc<Matches>,
        evidence: Evidence,
    ) -> Rc<Matches> {
        self.evaluate_steps(steps, current, Goal::Set, None, evidence)
            .collect()
    }

    // Build one layer per step, sharing paths that reach the same state.
    // A local path keeps its value; a traversal starts a fresh choice.
    fn error_suffix(
        &self,
        starts: &Matches,
        steps: &[Step<'_>],
        goal: Goal,
        selector: Option<&Selector<'_>>,
        evidence: Evidence,
    ) -> Output {
        let states = starts
            .iter()
            .map(|&i| (i, ErrorValue::Unassigned))
            .collect();
        let output = self.resolve_errors(
            states,
            steps,
            goal,
            evidence,
            selector
                .filter(|_| evidence.errors == ErrorEvidence::Ordinary)
                .map(|s| &s.error_continuations[evidence.edge_index()]),
        );
        if evidence.errors == ErrorEvidence::Ordinary && steps.iter().any(Step::carries_exclusions)
        {
            output
                .group_pending(Some(&mut Coverage::default()))
                .complete(goal, &mut ErrorCache::default())
        } else {
            output
        }
    }

    fn resolve_errors(
        &self,
        mut states: States,
        steps: &[Step<'_>],
        goal: Goal,
        evidence: Evidence,
        cache: Option<&RefCell<ErrorCache>>,
    ) -> Output {
        let mut cache = cache.map(RefCell::borrow_mut);
        let mut temporary = ErrorCache {
            transient: true,
            ..ErrorCache::default()
        };
        let cache = cache.as_deref_mut().unwrap_or(&mut temporary);
        let starts = states.clone();
        let mut plans = Plans::new();
        let continuation = LayerSuffix { goal, reads: 0 };
        let layers = self.error_layers(
            &mut states,
            steps,
            evidence,
            &cache.roots,
            continuation,
            &mut plans,
        );
        // Track guaranteed inputs through the shared suffix once. A later
        // split or nested union must not turn them into per-choice queries.
        if !plans.is_empty() {
            drop(Layer::unconditional(&layers, &starts, Some(cache)));
        }
        // Layer keys are still scoped traversal states. Only the completed
        // answers are canonicalized before intersecting error alternatives.
        cache.defer_completion = evidence.errors == ErrorEvidence::Ordinary
            && steps.iter().any(Step::carries_exclusions);
        let output = Self::union_states(states, &layers, goal, cache, |(i, _)| {
            if matches!(goal, Goal::TargetSet) {
                self.origin(i)
            } else {
                i
            }
        });
        cache.defer_completion = false;
        output
    }

    fn union_states(
        states: States,
        layers: &[Layer],
        goal: Goal,
        cache: &mut ErrorCache,
        index: impl Fn(ErrorState) -> usize,
    ) -> Output {
        if layers.iter().all(|layer| layer.can_fold(cache.transient)) {
            return Output {
                local: Rc::new(states.into_iter().map(index).collect()),
                fixed: Fixed::new(),
                pending: None,
            };
        }
        Layer::aggregate(layers, &Self::state_outputs(states, index), goal, cache)
    }

    fn state_outputs(states: States, index: impl Fn(ErrorState) -> usize) -> Results {
        states
            .into_iter()
            .map(|state| {
                (
                    state,
                    Output {
                        local: Rc::new(Matches::from([index(state)])),
                        fixed: Fixed::new(),
                        pending: None,
                    },
                )
            })
            .collect()
    }

    fn is_fresh_error(&self, (i, value): ErrorState) -> bool {
        value == ErrorValue::Unassigned && self.vertex(i).requires_error()
    }

    fn split_errors(
        &self,
        states: &mut States,
        evidence: Evidence,
        layers: &mut Vec<Layer>,
        input_reads: impl Fn() -> usize,
    ) {
        let optional = OnceCell::new();
        let splits_optional = |state| {
            self.has_unassigned_optional_error(state) && *optional.get_or_init(|| input_reads() > 1)
        };
        if states
            .iter()
            .any(|&s| self.is_fresh_error(s) || splits_optional(s))
        {
            let inputs = std::mem::take(states);
            for &state in &inputs {
                if self.is_fresh_error(state) {
                    states.extend(ErrorValue::PRESENT.map(|value| (state.0, value)));
                } else if splits_optional(state) {
                    states.extend(ErrorValue::OPTIONAL.map(|value| (state.0, value)));
                } else {
                    let _ = states.insert(state);
                }
            }
            layers.push(Layer::Choices(inputs, evidence, self.vertex_layout()));
        }
    }

    fn recursive_plan(
        &self,
        inputs: States,
        arg: &Selector<'_>,
        evidence: Evidence,
        reads: usize,
        plans: &mut Plans,
    ) -> Rc<Recursion> {
        let inputs = Rc::new(inputs);
        let key = (
            arg.error_continuations[evidence.edge_index()]
                .borrow()
                .position,
            Rc::clone(&inputs),
            reads,
        );
        if let Some(plan) = plans.get(&key) {
            return Rc::clone(plan);
        }
        let mut rounds = Vec::new();
        let mut ends = States::new();
        let mut pending = (*inputs).clone();
        while !pending.is_empty() {
            let mut round = self.error_layers(
                &mut pending,
                &arg.steps,
                evidence,
                &RootAnswers::new(),
                LayerSuffix {
                    goal: Goal::Set,
                    reads,
                },
                plans,
            );
            // Stopping here and continuing must use the same choice.
            self.split_errors(&mut pending, evidence, &mut round, || reads);
            rounds.push(round);
            pending.retain(|state| ends.insert(*state) && !inputs.contains(state));
        }
        let plan = Rc::new(Recursion {
            inputs,
            ends,
            has_choices: rounds.iter().flatten().any(Layer::has_choices),
            rounds,
            recent: RefCell::default(),
        });
        drop(plans.insert(key, Rc::clone(&plan)));
        plan
    }

    fn error_layers(
        &self,
        states: &mut States,
        steps: &[Step<'_>],
        evidence: Evidence,
        fixed: &RootAnswers,
        continuation: LayerSuffix,
        plans: &mut Plans,
    ) -> Vec<Layer> {
        let mut layers = Vec::new();
        for (index, step) in steps.iter().enumerate() {
            if states.is_empty() {
                break;
            }
            if evidence.allows_inherited_traits()
                && step.is_filter()
                && (index == 0 || !steps[index - 1].is_filter())
                && let Some(layer) = self.compatible_member_ids(states, &steps[index..])
            {
                layers.push(layer);
            }
            let tail = &steps[index + 1..];
            let goal = if tail.is_empty() {
                continuation.goal
            } else {
                Goal::Set
            };
            let following_reads = || {
                if self.has_optional_errors {
                    Step::input_reads(tail, continuation.reads)
                } else {
                    0
                }
            };
            let following = || LayerSuffix {
                goal,
                reads: following_reads(),
            };
            let nested = |states: &mut States, steps: &[Step<'_>], plans: &mut Plans| {
                self.error_layers(states, steps, evidence, fixed, following(), plans)
            };
            // A positive closure has a witness iff its first step does.
            // Keep each choice's witness and shared roots in the same layers.
            if let Step::Recursive(arg, _) = step
                && arg.stream_len == 0
                && matches!(goal, Goal::Exists)
            {
                layers.extend(nested(states, &arg.steps, plans));
                continue;
            }
            if let Step::Root(root, arg, cache) = step {
                layers.push(self.root_layer(*root, arg, cache, states, fixed, evidence));
                if arg.stream_len == 0 && !states.is_empty() {
                    layers.extend(nested(states, &arg.steps, plans));
                }
                continue;
            }
            let guarded_group = match step {
                Step::Local(group) if step.has_guarded_filter() => Some(group),
                _ => None,
            };
            self.split_errors(states, evidence, &mut layers, || match guarded_group {
                Some(_) => 2,
                None => Step::input_reads(&steps[index..], continuation.reads),
            });
            if let Some(group) = guarded_group {
                // Feed the enclosing suffix through the group before
                // projecting ordinary exclusions into coverage.
                layers.extend(nested(states, group, plans));
                continue;
            }
            let inputs = std::mem::take(states);
            // Possible paths need the same pinned transitions and suffix
            // as definite ones. A vertex-only frontier loses their guards.
            if let Step::Recursive(arg, _) = step
                && (arg.needs_error_choices(false)
                    || self.has_optional_errors && step.needs_optional_layers(following_reads))
            {
                let reads = if self.has_optional_errors {
                    arg.recursive_exit_reads(following_reads())
                } else {
                    0
                };
                let plan = self.recursive_plan(inputs, arg, evidence, reads, plans);
                states.extend(plan.ends.iter().copied());
                layers.push(Layer::Recursive(plan, OnceCell::new()));
            } else if let Step::Union(args) = step
                && !args.is_empty()
            {
                let mut arms = Vec::new();
                let following = following();
                for arg in args {
                    let mut arm = inputs.clone();
                    arms.push(
                        self.error_layers(&mut arm, &arg.steps, evidence, fixed, following, plans),
                    );
                    states.append(&mut arm);
                }
                layers.push(Layer::Union(arms));
            } else {
                layers.push(self.error_paths(
                    inputs,
                    states,
                    step,
                    evidence,
                    fixed,
                    following_reads,
                ));
            }
        }
        layers
    }

    fn root_layer(
        &self,
        root: usize,
        arg: &Selector<'_>,
        cache: &RootCache,
        states: &mut States,
        fixed: &RootAnswers,
        evidence: Evidence,
    ) -> Layer {
        let root = Seed::Root(root);
        let inputs = std::mem::take(states);
        if !fixed.contains_key(&root) {
            if arg.stream_len == 0 {
                // Share the pure root continuation under the current evidence.
                states.extend(self.roots().map(|i| (i, ErrorValue::Unassigned)));
            } else {
                let seeds = self.root_seeds(arg, cache, evidence);
                states.extend(seeds.iter().map(|&i| (i, ErrorValue::Unassigned)));
            }
        }
        Layer::Root(root, inputs, states.clone())
    }

    fn compatible_member_ids(&self, states: &mut States, steps: &[Step<'_>]) -> Option<Layer> {
        if !states
            .iter()
            .any(|&(i, _)| matches!(self.vertex(i).id, graph::VertexId::InheritedMember(_)))
        {
            return None;
        }
        let filters: Vec<_> = steps
            .iter()
            .take_while(|step| step.is_filter())
            .filter_map(|step| match step {
                Step::Attribute(attr) => attr.identity_filter(),
                _ => None,
            })
            .collect();
        if filters.len() < 2 {
            return None;
        }
        let anchor = filters
            .iter()
            .filter_map(|filter| filter.equality_fold().map(|fold| (fold, filter)))
            .min_by_key(|&(fold, _)| fold)?
            .1;
        let compatible = |i| match &self.vertex(i).id {
            graph::VertexId::InheritedMember(owner) => {
                anchor.shares_member_identity(owner, &filters)
            }
            _ => true,
        };
        let mut rejected = States::new();
        states.retain(|&state| {
            compatible(state.0) || {
                let _ = rejected.insert(state);
                false
            }
        });
        (!rejected.is_empty()).then(|| {
            Layer::Paths(
                states
                    .iter()
                    .map(|&state| (state, vec![state]))
                    .chain(rejected.into_iter().map(|state| (state, Vec::new())))
                    .collect(),
            )
        })
    }

    fn error_paths(
        &self,
        inputs: States,
        states: &mut States,
        step: &Step<'_>,
        evidence: Evidence,
        fixed: &RootAnswers,
        following_reads: impl FnOnce() -> usize,
    ) -> Layer {
        if step.has_guarded_filter() {
            let split_children = self.has_optional_errors
                && matches!(step, Step::TopDown(_))
                && step.needs_top_down_choices(following_reads());
            let filters = inputs
                .into_iter()
                .map(|state| {
                    let paths = self.guarded_paths(step, state, evidence, split_children);
                    for exit in &paths {
                        exit.add_states(states);
                    }
                    (state, paths)
                })
                .collect();
            return Layer::Predicates(filters, evidence);
        }
        let mut paths = Vec::new();
        let mut roots = BTreeMap::new();
        for state in inputs {
            let path: Vec<_> = if step.is_single_filter() {
                let matched = if evidence.is_ordinary() && state.1 == ErrorValue::Unassigned {
                    self.matches_filter(step, state.0, evidence)
                } else {
                    self.error_filter(state, step, evidence)
                        .unwrap_or(evidence.allows_unknown_errors())
                };
                matched.then_some(state).into_iter().collect()
            } else {
                // Traversal starts a fresh choice. Group recursive fixed
                // outputs by seed so each suffix runs once, not per input.
                let output = if let Step::Recursive(arg, cache) = step {
                    self.error_frontier(arg, cache, state, evidence)
                } else {
                    self.advance_graph(step, Rc::new(Matches::from([state.0])), Goal::Set, evidence)
                };
                for (root, seed) in output.fixed {
                    let (sources, _) = roots.entry(root).or_insert_with(|| (States::new(), seed));
                    let _ = sources.insert(state);
                }
                output
                    .local
                    .iter()
                    .map(|&j| Self::frontier_state(j))
                    .collect()
            };
            states.extend(path.iter().copied());
            paths.push((state, path));
        }
        if roots.is_empty() {
            return Layer::Paths(paths);
        }
        let mut arms = vec![vec![Layer::Paths(paths)]];
        for (root, (sources, seed)) in roots {
            let mut seeds = States::new();
            if !fixed.contains_key(&root) {
                seeds.extend(seed.iter().map(|&i| Self::frontier_state(i)));
                states.extend(seeds.iter().copied());
            }
            arms.push(vec![Layer::Root(root, sources, seeds)]);
        }
        Layer::Union(arms)
    }

    fn guarded_paths(
        &self,
        step: &Step<'_>,
        state: ErrorState,
        evidence: Evidence,
        split_children: bool,
    ) -> Vec<GuardedExit> {
        let branching = step
            .graph_predicate()
            .is_some_and(|arg| arg.selector.has_branching_error_values());
        let mode = if evidence.is_ordinary()
            && !evidence.probes_mixins()
            && (state.1 != ErrorValue::Unassigned
                || matches!(step, Step::Not(_)) && self.has_unassigned_optional_error(state)
                || matches!(step, Step::Local(_))
                    && (self.has_unassigned_optional_error(state)
                        || step.reads_attribute(Attribute::reads_error_class))
                || branching && !matches!(step, Step::Not(_)))
        {
            Evidence {
                errors: ErrorEvidence::Definite,
                ..evidence
            }
        } else {
            evidence
        };
        let positive = |arg: &Predicate<'_>, goal| {
            if mode.errors == ErrorEvidence::Ordinary && step.carries_exclusions() {
                arg.condition(self, state, goal, mode)
            } else {
                Condition::positive(arg.witness(self, state, goal, mode))
            }
        };
        let guard = match step {
            Step::TopDown(args) => {
                let evidence = if mode.errors == ErrorEvidence::Ordinary
                    && self.has_missing_errors
                    && step.reads_attribute(Attribute::reads_error_class)
                {
                    Evidence {
                        errors: ErrorEvidence::Definite,
                        ..mode
                    }
                } else {
                    mode
                };
                return self.guarded_top_down(args, [state], evidence, split_children);
            }
            Step::Test(args) => Condition::any(args.iter().map(|arg| positive(arg, Goal::Exists))),
            Step::In(arg) => positive(arg, self.predicate_goal(state.0, true)),
            Step::Not(arg) if mode.errors == ErrorEvidence::Ordinary => {
                let possible = self.predicate_witness(
                    arg,
                    state,
                    Evidence {
                        errors: ErrorEvidence::Possible,
                        ..mode
                    },
                    true,
                );
                let definite = self.predicate_witness(
                    arg,
                    state,
                    Evidence {
                        errors: ErrorEvidence::Definite,
                        ..mode
                    },
                    true,
                );
                Condition::Leaf(Guard::exclusion(possible, definite))
            }
            Step::Not(arg) => Condition::positive(self.predicate_witness(arg, state, mode, true)),
            Step::Local(steps) => Condition::positive(self.local_witness(steps, state, mode)),
            _ => Condition::positive(Witness::Fail),
        };
        if guard.unrestricted() == Some(&Witness::Fail) {
            Vec::new()
        } else {
            vec![GuardedExit::Path(state, guard)]
        }
    }

    fn frontier_state(index: usize) -> ErrorState {
        (
            index % FRONTIER_STRIDE,
            ErrorValue::FRONTIER[index / FRONTIER_STRIDE],
        )
    }

    fn error_frontier(
        &self,
        arg: &Selector<'_>,
        cache: &RecursiveCache,
        start: ErrorState,
        evidence: Evidence,
    ) -> Output {
        let edge = evidence.edge_index();
        let steps = match evidence.errors {
            ErrorEvidence::Ordinary => &arg.error_continuations[edge],
            ErrorEvidence::MixinPossible => &cache.mixin_steps[edge],
            ErrorEvidence::Definite => &cache.definite_steps[edge],
            ErrorEvidence::Possible => &cache.possible_steps[edge],
        };
        let advance = |current: Rc<Matches>, goal| {
            let mut states = current.iter().map(|&i| Self::frontier_state(i)).collect();
            let mut steps = steps.borrow_mut();
            let layers = self.error_layers(
                &mut states,
                &arg.steps,
                evidence,
                &steps.roots,
                LayerSuffix { goal, reads: 0 },
                &mut Plans::new(),
            );
            Self::union_states(states, &layers, goal, &mut steps, frontier_index)
        };
        cache.layered[evidence.index()].search(
            Rc::new(Matches::from([frontier_index(start)])),
            Goal::Set,
            self.nodes.len(),
            advance,
        )
    }

    fn local_witness(&self, steps: &[Step<'_>], state: ErrorState, mode: Evidence) -> Witness {
        let evaluate = |value| {
            self.resolve_errors(
                States::from([(state.0, value)]),
                steps,
                Goal::Exists,
                mode,
                None,
            )
        };
        let witness = |value| {
            let output = evaluate(value);
            if mode.errors == ErrorEvidence::Ordinary {
                output
                    .condition(Goal::Exists)
                    .coverage(&mut Coverage::default())
            } else {
                output.witness(Goal::Exists, mode.errors)
            }
        };
        if !self.has_unassigned_optional_error(state) {
            return witness(state.1);
        }
        let branches = ErrorValue::OPTIONAL.into_iter().map(witness);
        if mode.allows_unknown_errors() {
            Witness::union(branches, mode.errors)
        } else {
            branches.fold(Witness::Pass, |shared, branch| {
                shared.and(&branch, mode.errors)
            })
        }
    }

    fn has_unassigned_optional_error(&self, (i, value): ErrorState) -> bool {
        let node = self.vertex(i);
        value == ErrorValue::Unassigned && node.traits.is_none() && node.required_trait.is_none()
    }

    fn error_filter(&self, state: ErrorState, step: &Step<'_>, evidence: Evidence) -> Option<bool> {
        let node = self.vertex(state.0);
        match step {
            Step::Local(steps) if step.has_guarded_filter() => Witness::check(|errors| {
                self.local_witness(steps, state, Evidence { errors, ..evidence })
            }),
            Step::Type(name) => Some(is_kind(node.kind, name)),
            Step::Attribute(_) | Step::Local(_) => {
                attribute::with_assumption(self, node, state.1, |scope| {
                    step.local_match(node, scope)
                })
            }
            Step::Union(arms) => local_result(
                arms.iter().map(|arm| {
                    local_result(
                        arm.steps
                            .iter()
                            .map(|step| self.error_filter(state, step, evidence)),
                        false,
                    )
                }),
                true,
            ),
            Step::Test(args) => local_result(
                args.iter()
                    .map(|arg| arg.check(self, state, Goal::Exists, evidence)),
                true,
            ),
            Step::Not(arg) => arg
                .check(self, state, Goal::Exists, self.negated_evidence(evidence))
                .map(|value| !value),
            Step::In(arg) => arg.check(self, state, self.predicate_goal(state.0, true), evidence),
            _ => None,
        }
    }

    fn negated_evidence(&self, mut evidence: Evidence) -> Evidence {
        evidence.include_excluded_edges ^= self.has_excluded_edges();
        evidence
    }

    fn matches_filter(&self, step: &Step<'_>, i: usize, evidence: Evidence) -> bool {
        let node = self.vertex(i);
        if node.requires_error() {
            let mut choices = ErrorValue::PRESENT
                .into_iter()
                .map(|value| self.error_filter((i, value), step, evidence));
            return if evidence.allows_unknown_errors() {
                choices.any(|choice| choice != Some(false))
            } else {
                choices.all(|choice| choice == Some(true))
            };
        }
        if node.traits.is_none()
            && matches!(step, Step::Not(arg) if arg.selector.is_local || arg.selector.reads_open_vertices())
        {
            // Negation needs definite evidence about the placeholder.
            return self
                .error_filter((i, ErrorValue::Unassigned), step, evidence)
                .unwrap_or(evidence.allows_unknown_errors());
        }
        match step {
            Step::Type(name) => is_kind(node.kind, name),
            Step::Local(steps)
                if node.traits.is_some()
                    && evidence == Evidence::ORDINARY
                    && (step.carries_exclusions()
                        || !step.reads_attribute(Attribute::reads_error_class)) =>
            {
                self.local_witness(steps, (i, ErrorValue::Unassigned), evidence) == Witness::Pass
            }
            Step::Attribute(_) | Step::Local(_) if node.eligible_traits.is_some() => self
                .error_filter((i, ErrorValue::Unassigned), step, evidence)
                .unwrap_or(evidence.allows_inherited_traits()),
            Step::Attribute(attr) => attr.matches(self, node, None),
            Step::Local(_) => self
                .error_filter((i, ErrorValue::Unassigned), step, evidence)
                .unwrap_or(evidence.allows_unknown_errors()),
            Step::Test(args) => args.iter().any(|arg| arg.test(self, i, false, evidence)),
            Step::Not(arg) => arg.excludes(self, i, evidence),
            Step::In(arg) => arg.test(self, i, true, evidence),
            _ => false,
        }
    }

    fn has_neighbor(
        &self,
        starts: &Matches,
        reverse: bool,
        labels: &[&str],
        target: usize,
        evidence: Evidence,
    ) -> bool {
        // The opposite direction can select a different context at a service.
        if self.has_scopes() || (evidence.allows_inherited_traits() && labels.contains(&"trait")) {
            return starts.iter().any(|&i| {
                self.neighbors(i, reverse, labels, evidence)
                    .any(|j| j == target)
            });
        }
        // Stop estimating as soon as probing from the target is cheaper.
        let node = &self.nodes[target];
        let mut incoming = node.edges(!reverse);
        // `bound` always walks from resource to owner. Probe the owner's
        // outgoing resource edges even for a forward selector.
        let bound = labels.contains(&"bound");
        let mut children = node.edges(false);
        let mut budget = incoming.len() + if bound { children.len() } else { 0 };
        for &i in starts {
            let source = &self.nodes[i];
            let extra = if !reverse && bound {
                source.edges(true).len()
            } else {
                0
            };
            let Some(left) = budget.checked_sub(source.edges(reverse).len() + extra + 1) else {
                return incoming.any(|(label, j)| {
                    starts.contains(&j)
                        && graph::is_selected_label(self.nodes[j].kind, label, labels)
                        && self.edge_is_evidence(j, label, target, reverse, evidence)
                }) || (bound
                    && children.any(|(label, j)| {
                        label == "resource"
                            && self.nodes[j].kind == "resource"
                            && starts.contains(&j)
                            && self.edge_is_evidence(target, label, j, false, evidence)
                    }));
            };
            budget = left;
        }
        starts.iter().any(|&i| {
            self.neighbors(i, reverse, labels, evidence)
                .any(|j| j == target)
        })
    }

    fn advance_graph(
        &self,
        step: &Step<'_>,
        mut current: Rc<Matches>,
        goal: Goal,
        evidence: Evidence,
    ) -> Output {
        let mut fixed = Fixed::new();
        match step {
            Step::Type(name) => {
                Rc::make_mut(&mut current).retain(|&i| is_kind(self.vertex(i).kind, name));
            }
            Step::Attribute(_) | Step::Local(_) | Step::Test(_) | Step::Not(_) | Step::In(_) => {
                Rc::make_mut(&mut current).retain(|&i| self.matches_filter(step, i, evidence));
            }
            Step::Store(..) | Step::Get(_) => unreachable!("evaluated per path"),
            Step::Neighbor(reverse, labels, kind) => {
                let neighbors = current
                    .iter()
                    .flat_map(|&i| self.neighbors_of_kind(i, *reverse, labels, *kind, evidence));
                current = Rc::new(match goal {
                    Goal::Contains(i) => (kind
                        .is_none_or(|kind| is_kind(self.vertex(i).kind, kind))
                        && self.has_neighbor(&current, *reverse, labels, i, evidence))
                    .then_some(i)
                    .into_iter()
                    .collect(),
                    Goal::Exists => neighbors.take(1).collect(),
                    _ => neighbors.collect(),
                });
            }
            Step::Closure => {
                current = Rc::new(self.closure(&current, evidence));
            }
            Step::Union(args) => {
                let mut local = Vec::new();
                for arg in args {
                    let output = self.evaluate(arg, Rc::clone(&current), goal, evidence);
                    if goal.satisfied(&output) {
                        return output;
                    }
                    fixed.extend(output.fixed);
                    local.push(output.local);
                }
                current = union_outputs(local.into_iter());
            }
            Step::Root(_, arg, _) if matches!(goal, Goal::TargetSet) => {
                return self.evaluate(arg, Rc::new(self.roots().collect()), goal, evidence);
            }
            Step::Root(root, arg, cache) => {
                let seed = self.root_seeds(arg, cache, evidence);
                if !seed.is_empty() {
                    drop(fixed.insert(Seed::Root(*root), Rc::clone(seed)));
                }
                current = Rc::default();
            }
            Step::Recursive(arg, cache) => {
                let goal = if matches!(goal, Goal::TargetSet) {
                    Goal::Set
                } else {
                    goal
                };
                return cache.ordinary[evidence.index()].search(
                    current,
                    goal,
                    self.nodes.len(),
                    |starts, goal| self.evaluate(arg, starts, goal, evidence),
                );
            }
            Step::TopDown(args) => {
                current = Rc::new(self.top_down(args, &current, evidence));
            }
        }
        Output {
            local: current,
            fixed,
            pending: None,
        }
    }

    fn root_seeds<'cache>(
        &self,
        arg: &Selector<'_>,
        cache: &'cache RootCache,
        evidence: Evidence,
    ) -> &'cache Rc<Matches> {
        cache.seeds[evidence.index()].get_or_init(|| {
            if evidence.is_ordinary() && !evidence.probes_mixins() {
                return self.all(arg, evidence);
            }
            let starts = self.roots();
            if arg.stream_len == 0 {
                self.resolve_errors(
                    starts.map(|i| (i, ErrorValue::Unassigned)).collect(),
                    &arg.steps,
                    Goal::Set,
                    evidence,
                    None,
                )
                .collect()
            } else {
                Rc::new(variables::evaluate(
                    self,
                    &arg.steps,
                    &starts.collect(),
                    Some(evidence),
                ))
            }
        })
    }

    fn all(&self, selector: &Selector<'_>, evidence: Evidence) -> Rc<Matches> {
        self.select_roots(selector, Goal::Set, evidence)
    }

    fn select_roots(&self, selector: &Selector<'_>, goal: Goal, evidence: Evidence) -> Rc<Matches> {
        // For traversals like `structure > member`, filter the dense root
        // range before allocating a set. Keep recovery and streams intact.
        if selector.stream_len == 0
            && !self.has_partial_vertices()
            && !self.has_scopes()
            && let [Step::Type(kind), rest @ ..] = selector.steps.as_slice()
        {
            let roots = (0..self.root_count)
                .filter(|&i| is_kind(self.nodes[i].kind, kind))
                .collect();
            return self
                .evaluate_steps(rest, Rc::new(roots), goal, None, evidence)
                .collect();
        }
        self.select(selector, Rc::new(self.roots().collect()), goal, evidence)
    }

    fn closure(&self, starts: &Matches, evidence: Evidence) -> Matches {
        let mut pending: Vec<_> = starts.iter().map(|&i| (i, self.origin(i))).collect();
        let mut visited = BTreeMap::new();
        let mut result = Matches::new();
        while let Some((i, origin)) = pending.pop() {
            // Two distinct origins suffice: at least one is different from
            // any vertex reached along the rest of this path.
            match visited.entry(i) {
                Entry::Vacant(entry) => {
                    let _ = entry.insert(Some(origin));
                }
                Entry::Occupied(mut entry) if entry.get().is_some_and(|first| first != origin) => {
                    let _ = entry.insert(None);
                }
                Entry::Occupied(_) => continue,
            }
            if self.origin(i) != origin {
                let _ = result.insert(i);
            }
            pending.extend(
                self.neighbors(i, false, &[], evidence)
                    .map(|next| (next, origin)),
            );
        }
        result
    }

    fn predicate_witness(
        &self,
        arg: &Predicate<'_>,
        state: ErrorState,
        mode: Evidence,
        exclude: bool,
    ) -> Witness {
        let bound = if exclude {
            arg.negated_mode(self, mode.negate_errors())
        } else {
            mode
        };
        if mode.is_ordinary() && !mode.probes_mixins() {
            return if arg.test(self, state.0, false, bound) == exclude {
                Witness::Fail
            } else {
                Witness::Pass
            };
        }
        if exclude {
            arg.witness(self, state, Goal::Exists, bound)
                .negate(mode.errors)
        } else {
            arg.witness(self, state, Goal::Exists, bound)
        }
    }

    fn guarded_top_down(
        &self,
        args: &[Predicate<'_>],
        current: impl IntoIterator<Item = ErrorState>,
        evidence: Evidence,
        split_children: bool,
    ) -> Vec<GuardedExit> {
        let mut pending: Vec<_> = current
            .into_iter()
            .map(|state| (state, Witness::Fail))
            .collect();
        let mut incoming = BTreeMap::new();
        let mut result = BTreeMap::new();
        let mut optional = BTreeMap::new();
        while let Some((state, inherited)) = pending.pop() {
            let node = self.vertex(state.0);
            if !is_kind(node.kind, "serviceType") {
                continue;
            }
            let inherited = match incoming.entry(state) {
                Entry::Vacant(entry) => entry.insert(inherited),
                Entry::Occupied(mut entry) => {
                    let combined = entry.get().clone().or(inherited, evidence.errors);
                    if combined == *entry.get() {
                        continue;
                    }
                    drop(entry.insert(combined));
                    entry.into_mut()
                }
            };
            if split_children && self.has_unassigned_optional_error(state) {
                // Unresolved operations and resources are containment leaves.
                // Keep their own choices separate until the suffix is known.
                debug_assert!(
                    self.neighbors(state.0, false, &["resource", "operation"], evidence)
                        .next()
                        .is_none()
                );
                let choices = ErrorValue::OPTIONAL.map(|value| {
                    self.top_down_witness(args, (state.0, value), evidence, inherited)
                });
                drop(optional.insert(state.0, choices));
                continue;
            }
            let matched = self.top_down_witness(args, state, evidence, inherited);
            if result.get(&state) == Some(&matched) {
                continue;
            }
            pending.extend(
                self.neighbors(state.0, false, &["resource", "operation"], evidence)
                    .map(|next| ((next, ErrorValue::Unassigned), matched.clone())),
            );
            drop(result.insert(state, matched));
        }
        result
            .into_iter()
            .filter_map(|(state, witness)| {
                (witness != Witness::Fail)
                    .then(|| GuardedExit::Path(state, Condition::positive(witness)))
            })
            .chain(
                optional
                    .into_iter()
                    .map(|(id, choices)| GuardedExit::OptionalChild(id, choices)),
            )
            .collect()
    }

    fn top_down(&self, args: &[Predicate<'_>], current: &Matches, evidence: Evidence) -> Matches {
        let mut output = Matches::new();
        let mut expanded = BTreeSet::new();
        let share = !self.has_scopes() && current.len() > 1;
        for &start in current {
            let mut walk = Walk::new(start);
            while let Some((i, ())) = walk.top_down(
                self,
                evidence,
                |i, inherited| {
                    let inherited = if inherited.is_some() {
                        Witness::Pass
                    } else {
                        Witness::Fail
                    };
                    (self.top_down_witness(args, (i, ErrorValue::Unassigned), evidence, &inherited)
                        != Witness::Fail)
                        .then_some(())
                },
                |i, matched| {
                    !share || !self.independent_subtrees()[i] || expanded.insert((i, matched))
                },
            ) {
                let _ = output.insert(i);
            }
        }
        output
    }

    fn top_down_witness(
        &self,
        args: &[Predicate<'_>],
        state: ErrorState,
        evidence: Evidence,
        inherited: &Witness,
    ) -> Witness {
        let mode = if evidence.errors == ErrorEvidence::Ordinary
            && (state.1 != ErrorValue::Unassigned || self.has_unassigned_optional_error(state))
        {
            Evidence {
                errors: ErrorEvidence::Definite,
                ..evidence
            }
        } else {
            evidence
        };
        let mut matched = inherited.clone();
        if matched != Witness::Pass {
            matched = matched.or(
                self.predicate_witness(&args[0], state, mode, false),
                mode.errors,
            );
        }
        if matched != Witness::Fail
            && let Some(arg) = args.get(1)
        {
            matched = matched.and(&self.predicate_witness(arg, state, mode, true), mode.errors);
        }
        matched
    }

    fn walk_closure(&self, start: usize, evidence: Evidence) -> impl Iterator<Item = usize> + '_ {
        let mut walk = Walk::<()>::new(start);
        std::iter::from_fn(move || {
            let (i, _) = walk.next()?;
            // Walker visits siblings before their descendants.
            walk.pending
                .push_back((Box::new(self.neighbors(i, false, &[], evidence)), None));
            Some(i)
        })
        .skip(1)
    }
}

type Shapes<'a> = Box<dyn Iterator<Item = usize> + 'a>;

// Keep one cursor per open neighbor list, not one entry per edge.
struct Walk<'a, T> {
    pending: VecDeque<(Shapes<'a>, Option<T>)>,
    visited: Matches,
}

impl<'g, T: Clone> Walk<'g, T> {
    fn new(start: usize) -> Self {
        let first: Shapes<'g> = Box::new(std::iter::once(start));
        Self {
            pending: VecDeque::from([(first, None)]),
            visited: Matches::new(),
        }
    }

    fn descend(&mut self, children: impl Iterator<Item = usize> + 'g, matched: Option<T>) {
        self.pending.push_front((Box::new(children), matched));
    }

    fn next(&mut self) -> Option<(usize, Option<T>)> {
        while let Some((children, matched)) = self.pending.front_mut() {
            if let Some(i) = children.find(|&i| self.visited.insert(i)) {
                return Some((i, matched.clone()));
            }
            drop(self.pending.pop_front());
        }
        None
    }

    fn top_down(
        &mut self,
        graph: &'g Graph<'_>,
        evidence: Evidence,
        mut qualify: impl FnMut(usize, Option<T>) -> Option<T>,
        mut should_expand: impl FnMut(usize, bool) -> bool,
    ) -> Option<(usize, T)> {
        while let Some((i, inherited)) = self.next() {
            let node = graph.vertex(i);
            if !is_kind(node.kind, "serviceType") {
                continue;
            }
            let matched = qualify(i, inherited);
            if !should_expand(i, matched.is_some()) {
                continue;
            }
            let resources = graph.neighbors(i, false, &["resource"], evidence);
            let operations = graph.neighbors(i, false, &["operation"], evidence);
            if node.kind == "resource" {
                self.descend(resources.chain(operations), matched.clone());
            } else {
                self.descend(operations.chain(resources), matched.clone());
            }
            if let Some(qualification) = matched {
                return Some((i, qualification));
            }
        }
        None
    }
}

fn constraint(traits: &Traits) -> Option<&str> {
    let MetadataValue::Object(definition) = traits.get(TRAIT)? else {
        return None;
    };
    match definition.get("selector")? {
        MetadataValue::String(selector) => Some(selector),
        _ => None, // Non-string values are trait schema errors.
    }
}

pub(super) struct Recovery<'a> {
    pub service: Option<&'a str>,
    pub settled_traits: &'a HashMap<String, HashSet<String>>,
    pub unavailable_mixins: &'a BTreeSet<&'a str>,
    pub missing_errors: &'a BTreeMap<String, BTreeSet<String>>,
    pub member_target_failures: &'a BTreeMap<String, crate::target::MemberTargetFailure>,
    pub member_case_conflicts: &'a MemberCaseConflicts<'a>,
}

impl Recovery<'_> {
    fn is_empty(&self) -> bool {
        self.service.is_none()
            && self.settled_traits.is_empty()
            && self.unavailable_mixins.is_empty()
            && self.missing_errors.is_empty()
            && self.member_target_failures.is_empty()
            && self.member_case_conflicts.is_empty()
    }
}

/// Keep selector checks from repeating a more specific application error.
#[derive(Default)]
pub(super) struct Rejected(BTreeMap<String, BTreeSet<String>>);

impl Rejected {
    pub(super) fn record(&mut self, kind: &DiagnosticKind) {
        let (target, id) = match kind {
            DiagnosticKind::InvalidDefaultTarget(target) => (target, defaults::ID),
            DiagnosticKind::InvalidMixinTrait { target, .. } => (target, MIXIN),
            DiagnosticKind::IndexTarget(target) | DiagnosticKind::IndexRange(target) => {
                (target, indexes::IDX)
            }
            DiagnosticKind::IndexedTarget(target) | DiagnosticKind::InvalidIndexedValue(target) => {
                (target, indexes::INDEXED)
            }
            DiagnosticKind::InvalidTraitValue {
                target, trait_id, ..
            } => (target, trait_id.as_str()),
            _ => return,
        };
        let _ = self.0.entry(target.clone()).or_default().insert(id.into());
    }
}

impl Model {
    /// Select absolute shape and member IDs from a valid model, including the prelude.
    ///
    /// # Errors
    /// Returns the byte offset of an invalid selector.
    pub fn select(&self, selector: &str) -> Result<BTreeSet<String>, String> {
        let selector = parser::parse(selector)
            .map_err(|offset| format!("invalid selector at byte {offset}"))?;
        let graph = Graph::new(self, None);
        let outputs = graph.all(&selector, Evidence::ORDINARY);
        Ok(graph
            .ids
            .iter()
            .filter(|&(_, index)| outputs.contains(index))
            .map(|(id, _)| id.as_ref().to_owned())
            .collect())
    }

    /// Validate selector definitions and applications on a resolved model.
    ///
    /// # Errors
    /// Returns the first invalid selector or incompatible target.
    pub fn validate_trait_selectors(&self) -> Result<(), DiagnosticKind> {
        self.visit_selectors(None, |_, _, kind| Err(kind))
            .map(|_| ())
    }

    /// Whether the model's own `@trait` selectors use no variables and read
    /// only IDs, service IDs and versions, or trait presence. Excludes scoped assertions,
    /// projections and malformed selectors. Does not validate applications.
    #[must_use]
    pub fn has_only_simple_trait_selectors(&self) -> bool {
        use attribute::Segment::Key;

        let is_complex = |attr: &Attribute<'_>| match attr {
            Attribute::Plain(path, comparison) => !matches!(
                (path.as_slice(), comparison),
                ([Key("id")] | [Key("id" | "service"), Key(_)], _) | ([Key("trait"), Key(_)], None)
            ),
            Attribute::Scoped(..) => true,
        };
        self.traits.values().filter_map(constraint).all(|text| {
            parser::parse(text).is_ok_and(|selector| {
                selector
                    .steps
                    .iter()
                    .all(|step| !step.uses_variables() && !step.reads_attribute(is_complex))
            })
        })
    }

    // Only the immutable graph crosses threads. No findings are emitted by
    // the probe: failures still need source locations and recovery checks.
    pub(super) fn with_selector_probe<T, E>(
        &self,
        findings: crate::Findings,
        enabled: bool,
        validate: impl FnOnce() -> Result<T, E>,
    ) -> Result<(T, bool), E> {
        // Fail-fast assembly can stop before selectors are needed at all.
        if matches!(findings, crate::Findings::First)
            || !enabled
            || self.shapes.len() < 512
            || !std::thread::available_parallelism().is_ok_and(|n| n.get() > 1)
        {
            return Ok((validate()?, false));
        }
        std::thread::scope(|scope| {
            let probe = std::thread::Builder::new().spawn_scoped(scope, || {
                self.visit_selectors(None, |_, _, _| Err(())) == Ok(true)
            });
            let result = validate()?;
            let passed = probe.is_ok_and(|task| {
                task.join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            });
            Ok((result, passed))
        })
    }

    pub(super) fn check_selectors<E>(
        &self,
        sources: &ValidationSources,
        declarations: &Declarations<'_>,
        (rejected, member_case_conflicts): (&Rejected, &MemberCaseConflicts<'_>),
        service: Option<&str>,
        selectors_passed: bool,
        emit: &mut Emit<'_, E>,
    ) -> Result<bool, E> {
        let recovery = Recovery {
            service,
            settled_traits: &sources.settled_traits,
            missing_errors: &sources.io_uses.missing_errors,
            member_target_failures: &sources.member_target_failures,
            member_case_conflicts,
            unavailable_mixins: &sources
                .defaults
                .incomplete_mixins
                .iter()
                .map(String::as_str)
                .collect(),
        };
        if selectors_passed && recovery.is_empty() {
            return Ok(true);
        }
        let mut valid = true;
        let ordinary = self.check_recovered_selectors(&recovery, |target, id, kind| {
            // Even suppressed findings invalidate the ordinary writer check.
            valid = false;
            // Dedicated checks already report these invalid targets.
            if rejected.0.get(target).is_some_and(|ids| ids.contains(id))
                || (matches!(
                    id,
                    "smithy.api#input" | "smithy.api#output" | "smithy.api#error"
                ) && sources.io_uses.invalid_targets.contains(target))
            {
                return Ok(());
            }
            let site = sources
                .origins
                .get(target)
                .and_then(|values| values.get(id));
            // Aggregate validation checked this application against its local
            // target kind. The merged graph may contain a conflicting kind.
            if id == defaults::ID
                && site.is_some_and(|origin| sources.defaults.was_checked(target, origin))
            {
                return Ok(());
            }
            let primary = site
                .filter(|site| !site.is_inherited)
                .map(|site| site.first.to_range())
                .or_else(|| {
                    declarations
                        .get(crate::shape_id::ShapeId::split(target).root)
                        .map(crate::Declaration::name_range)
                });
            if let Some(primary) = primary {
                emit(Diagnostic {
                    kind,
                    primary,
                    related: site
                        .filter(|site| site.is_inherited)
                        .map(|site| site.first.to_range()),
                })?;
            }
            Ok(())
        })?;
        Ok(valid && ordinary)
    }

    fn check_recovered_selectors<E>(
        &self,
        recovery: &Recovery<'_>,
        mut report: impl FnMut(&str, &str, DiagnosticKind) -> Result<(), E>,
    ) -> Result<bool, E> {
        let Some(service) = recovery.service else {
            return self.visit_selectors(Some(recovery), report);
        };
        let mut original = Vec::new();
        let mut failed = BTreeSet::new();
        let mut malformed = BTreeSet::new();
        let _ = self.visit_selectors(Some(recovery), |target, id, kind| {
            if matches!(kind, DiagnosticKind::InvalidTraitTarget { .. }) {
                let _ = failed.insert((target, id));
            } else if let DiagnosticKind::InvalidTraitSelector { offset, .. } = kind {
                let _ = malformed.insert((target, id, offset));
            }
            original.push((target, id, kind));
            Ok::<(), E>(())
        })?;
        if !failed.is_empty()
            && let Some(corrected) = self.repair_service_operation(service)
        {
            // A fresh visit isolates predicate and :root caches. A new failure
            // invalidates the replacement, even if it fixed another application.
            let mut remaining = BTreeSet::new();
            let checked = corrected.visit_selectors(None, |target, id, kind| match kind {
                DiagnosticKind::InvalidTraitSelector { offset, .. }
                    if malformed.contains(&(target, id, offset)) =>
                {
                    Ok(())
                }
                DiagnosticKind::InvalidTraitTarget { .. } if failed.contains(&(target, id)) => {
                    let _ = remaining.insert((target, id));
                    Ok(())
                }
                _ => Err(()),
            });
            if checked.is_ok() {
                original.retain(|&(target, id, ref kind)| {
                    !matches!(kind, DiagnosticKind::InvalidTraitTarget { .. })
                        || remaining.contains(&(target, id))
                });
            }
        }
        for (target, id, kind) in original {
            report(target, id, kind)?;
        }
        Ok(false)
    }

    fn selector_groups(&self) -> BTreeMap<&str, Group<'_>> {
        let mut groups = BTreeMap::<&str, Group<'_>>::new();
        let mut constraints = HashMap::new();
        for (target, traits) in &self.traits {
            if let Some(selector) = constraint(traits) {
                groups.entry(selector).or_default().definitions.push(target);
            }
            for id in traits.keys() {
                if let Some(selector) = *constraints
                    .entry(id.as_str())
                    .or_insert_with(|| constraint(self.schema_traits(id)))
                {
                    groups
                        .entry(selector)
                        .or_default()
                        .applications
                        .push((target, id));
                }
            }
        }
        groups
    }

    fn visit_selectors<'a, E>(
        &'a self,
        recovery: Option<&Recovery<'_>>,
        mut report: impl FnMut(&'a str, &'a str, DiagnosticKind) -> Result<(), E>,
    ) -> Result<bool, E> {
        let mut ordinary = recovery.is_none_or(Recovery::is_empty);
        let graph = OnceCell::new();
        let stripped = OnceCell::new();
        let incomplete = OnceCell::new();
        let stripped_incomplete = OnceCell::new();
        for (selector, group) in self.selector_groups() {
            let applications = group.applications;
            let steps = match parser::parse(selector) {
                Ok(steps) => steps,
                Err(offset) => {
                    let error = |id: &str| DiagnosticKind::InvalidTraitSelector {
                        trait_id: id.into(),
                        offset,
                    };
                    if group.definitions.is_empty() {
                        for (target, id) in applications {
                            report(target, id, error(id))?;
                        }
                    }
                    for id in group.definitions {
                        report(id, TRAIT, error(id))?;
                    }
                    continue;
                }
            };
            if selector == "*" || applications.is_empty() {
                continue;
            }
            // A known root matching a single type filter needs no edges.
            // Leave failures and missing roots to the recovery graph.
            if let [Step::Type(kind)] = steps.steps.as_slice()
                && applications.iter().all(|&(id, _)| {
                    self.shapes
                        .get(id)
                        .is_some_and(|shape| is_kind(shape.keyword(), kind))
                })
            {
                continue;
            }
            let graph = graph.get_or_init(|| {
                if ordinary {
                    // Unresolved service operations can enable recovery even
                    // with empty maps. They require a placeholder vertex.
                    let complete = Graph::new(self, None);
                    ordinary = complete.nodes.len() == complete.root_count;
                    if ordinary || recovery.is_none() {
                        return complete;
                    }
                }
                Graph::new(self, recovery)
            });
            let matches =
                graph.possible_targets((self, &stripped), selector, &steps, &applications);
            let incomplete = || {
                incomplete
                    .get_or_init(|| {
                        let recovery = recovery?;
                        graph.with_inherited_edges(recovery.unavailable_mixins)
                    })
                    .as_ref()
            };
            let recovered = OnceCell::new();
            for &(target, id) in &applications {
                let Some(&index) = graph.ids.get(target) else {
                    continue;
                };
                if !matches.contains(&index) {
                    // Unavailable mixins may supply edges, but need not.
                    // Each graph needs its own selector caches.
                    let rescued = recovered.get_or_init(|| {
                        let graph = incomplete()?;
                        let steps = parser::parse(selector).ok()?;
                        Some(graph.possible_targets(
                            (self, &stripped_incomplete),
                            selector,
                            &steps,
                            &applications,
                        ))
                    });
                    if rescued.as_ref().is_some_and(|set| set.contains(&index)) {
                        continue;
                    }
                    report(
                        target,
                        id,
                        DiagnosticKind::InvalidTraitTarget {
                            target: target.into(),
                            trait_id: id.into(),
                            selector: selector.into(),
                        },
                    )?;
                }
            }
        }
        Ok(ordinary)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        Condition, Coverage, ErrorCache, ErrorValue, Evidence, Goal, Graph, Guard, Model, Output,
        Predicate, References, Seed, Witness, constraint, parser,
    };
    use crate::{ResolvedOperation, ResolvedShape};
    use std::collections::{BTreeMap, BTreeSet};
    use std::rc::Rc;

    #[test]
    fn applied_selector_checks_the_owner_before_filtering_the_member() {
        let mut model = Model::default();
        let list = ResolvedShape::List(vec![crate::ResolvedMember {
            name: "member".into(),
            target: "smithy.api#Integer".into(),
        }]);
        drop(model.shapes.insert("example#Numbers".into(), list));
        let graph = Graph::new(&model, None);
        let targets = [
            ("example#Numbers$member", "example#value"),
            ("example#Missing", "example#value"),
            ("smithy.api#length$min", "example#value"),
            ("smithy.api#length$min", "example#alias"),
            ("smithy.api#metadata$key", "example#value"),
            ("smithy.api#http$uri", "example#value"),
        ];
        let text = "structure > member :test(> number)";
        let result = graph.targets(text, &parser::parse(text).unwrap(), &targets);
        assert_eq!(
            *result,
            BTreeSet::from([graph.ids["smithy.api#length$min"]])
        );
    }

    #[test]
    fn neighbor_type_test_distinguishes_existence_from_membership() {
        let model = Model::default();
        let graph = Graph::new(&model, None);
        let predicate = Predicate::new(parser::parse("> :test(boolean, number)").unwrap());
        let min = graph.ids["smithy.api#length$min"];
        let key = graph.ids["smithy.api#metadata$key"];
        assert!(predicate.test(&graph, min, false, Evidence::ORDINARY));
        assert!(!predicate.test(&graph, min, true, Evidence::ORDINARY));
        assert!(!predicate.test(&graph, key, false, Evidence::ORDINARY));
    }

    #[test]
    fn neighbor_predicate_follows_nested_traversals() {
        let model = Model::default();
        let graph = Graph::new(&model, None);
        let predicate = Predicate::new(parser::parse("> :test(> string)").unwrap());
        let metadata = graph.ids["smithy.api#metadata"];
        assert!(predicate.test(&graph, metadata, false, Evidence::ORDINARY));
    }

    #[test]
    fn select_returns_traversal_outputs_including_members_and_prelude_targets() {
        let mut model = Model::default();
        let shape = ResolvedShape::Structure(vec![crate::ResolvedMember {
            name: "value".into(),
            target: "smithy.api#String".into(),
        }]);
        drop(model.shapes.insert("example#Box".into(), shape));
        assert_eq!(
            model.select("[id|namespace=example] :is(*, member >)"),
            Ok(BTreeSet::from([
                "example#Box".into(),
                "example#Box$value".into(),
                "smithy.api#String".into(),
            ]))
        );
    }

    #[test]
    fn select_reports_invalid_syntax() {
        assert_eq!(
            Model::default().select("member ["),
            Err("invalid selector at byte 8".into())
        );
    }

    #[test]
    fn reference_trait_presence_reuses_parsed_selector_without_graph() {
        let model = Model {
            shapes: BTreeMap::from([("example#Target".into(), ResolvedShape::Structure(vec![]))]),
            traits: BTreeMap::from([(
                "example#Target".into(),
                BTreeMap::from([("example#trait".into(), crate::MetadataValue::Null)]),
            )]),
            ..Model::default()
        };
        let mut references = References::default();
        let text = "[trait|trait]";
        assert_eq!(references.check(&model, text, None), Ok(true));
        assert_eq!(
            references.check(&model, text, Some("smithy.api#required")),
            Ok(true)
        );
        assert_eq!(
            references.check(&model, text, Some("smithy.api#timestampFormat")),
            Ok(true)
        );
        assert_eq!(
            references.check(&model, text, Some("example#Target")),
            Ok(false)
        );
        assert!(references.graph.get().is_none());
        assert_eq!(
            references.check(&model, "[trait|enum]", Some("smithy.api#timestampFormat")),
            Ok(true)
        );
    }

    #[test]
    fn broad_reference_selectors_share_a_bounded_output_cache() {
        let model = Model::default();
        let selectors: Vec<_> = (0..64)
            .map(|i| format!(":root(:not([id|name=Absent{i}]))"))
            .collect();
        let mut references = References::default();
        for text in selectors.iter().chain(&selectors) {
            assert_eq!(references.check(&model, text, None), Ok(true));
            assert_eq!(
                references.check(&model, text, Some("smithy.api#String")),
                Ok(true)
            );
            assert!(references.pending.is_empty());
            assert!((1..=4).contains(&references.outputs.len()));
        }
    }

    #[test]
    fn generated_prelude_selectors_parse_and_evaluate() {
        let model = Model::default();
        let graph = Graph::new(&model, None);
        for node in graph.nodes.iter() {
            if let Some(selector) = node.traits.as_deref().and_then(constraint) {
                let steps = parser::parse(selector)
                    .unwrap_or_else(|at| panic!("{:?}: {selector} at {at}", node.id));
                drop(graph.all(&steps, Evidence::ORDINARY));
            }
        }
    }

    #[test]
    fn conditional_root_witness_cache_keeps_excluded_edge_polarity() {
        let operation = "example#Read";
        let model = Model {
            shapes: BTreeMap::from([(
                operation.into(),
                ResolvedShape::Operation(ResolvedOperation {
                    errors: vec!["example#Missing".into()],
                    ..ResolvedOperation::default()
                }),
            )]),
            ..Model::default()
        };
        let mut graph = Graph::new(&model, None);
        let owner = graph.ids[operation];
        let lower = Evidence::ORDINARY;
        let error = graph
            .neighbors(owner, false, &["error"], lower)
            .next()
            .unwrap();
        let _ = graph.uncertain_edges.insert((owner, "error", error));
        let upper = graph.negated_evidence(lower);
        let state = (owner, ErrorValue::Unassigned);
        let predicate = Predicate::new(
            parser::parse(":root(operation -[error]-> [trait|error=client])").unwrap(),
        );

        assert!(predicate.witness(&graph, state, Goal::Exists, upper) == Witness::Pin((error, 0)));
        assert!(matches!(
            predicate.witness(&graph, state, Goal::Exists, lower),
            Witness::Fail
        ));
        assert_eq!(
            predicate.check(&graph, state, Goal::Exists, lower),
            Some(false)
        );
        assert_eq!(predicate.check(&graph, state, Goal::Exists, upper), None);
    }

    #[test]
    fn distinct_root_outputs_retain_one_shared_continuation() {
        let exclude = |id, value| {
            let allowed = Witness::Pin((id, value));
            Condition::Leaf(Guard::exclusion(allowed.clone(), allowed))
        };
        for count in [256, 512, 1024] {
            let mut cache = ErrorCache {
                defer_completion: true,
                ..ErrorCache::default()
            };
            let root = cache.root(Seed::Root(0), || {
                Output::union((0..count).map(|id| {
                    let branch = Output {
                        local: Rc::new(BTreeSet::from([id])),
                        ..Output::default()
                    };
                    branch.gated(&exclude(id, 0), Evidence::ORDINARY)
                }))
            });
            let joined =
                Output::union((0..count).map(|id| root.gated(&exclude(id, 1), Evidence::ORDINARY)));
            let pending = joined.pending.as_ref().unwrap();
            assert!(pending.branches.is_empty());
            assert_eq!(pending.continuations.len(), 1);
            let (continuation, prefixes) = pending.continuations.first_key_value().unwrap();
            assert_eq!(continuation.0.len(), count);
            assert_eq!(prefixes.len(), count);
            cache.defer_completion = false;
            let projected = joined
                .group_pending(Some(&mut Coverage::default()))
                .complete(Goal::Set, &mut cache);
            assert_eq!(projected.collect().len(), count);
        }
    }
}
