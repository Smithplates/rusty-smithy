//! Trait targets are the *outputs* of selectors over the complete model.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque, btree_map::Entry};
use std::rc::Rc;

use crate::aggregate::STRING_TARGET_KINDS;
use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue, Model, Traits,
    ValidationSources, defaults, indexes,
};
use attribute::Attribute;
use choices::{Guard, Witness};
use graph::{Graph, Vertex};

mod attribute;
mod choices;
mod graph;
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
        self.roots
            .entry(root)
            .or_insert_with(|| {
                let mut output = evaluate();
                let pending = output.pending.take();
                Output {
                    local: Rc::default(),
                    fixed: Fixed::from([(root, output.collect())]),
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
    continuations: Cache,
    error_continuations: RefCell<ErrorCache>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
enum AttributeReads {
    #[default]
    None,
    Other,
    Error,
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Output {
    local: Rc<Matches>,
    fixed: Fixed,
    // Each guarded branch holds an unguarded output. A root may share its
    // set among branches even when the paths to that set differ.
    pending: Option<Rc<BTreeMap<Guard, Self>>>,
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
                    let combined: &mut BTreeMap<_, _> = Rc::make_mut(previous);
                    for (guard, branch) in paths.iter() {
                        let old: &mut Self = combined.entry(guard.clone()).or_default();
                        *old = Self::union([std::mem::take(old), branch.clone()].into_iter());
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
        if matches!(goal, Goal::Exists) {
            if !goal.satisfied(&self)
                && self.witness(goal, Evidence::Definite) == Witness::Pass
                && let Some(branch) = paths.values().find(|branch| goal.satisfied(branch))
            {
                return Self::union([branch.clone(), self].into_iter());
            }
            return self;
        }
        // Single-pin paths can share large root sets. Intersect those
        // once per pair of seeds, without enumerating the sets per pin.
        let shared = Self::union(paths.iter().filter_map(|(guard, client)| {
            match guard.unrestricted() {
                Some(Witness::Pin((id, 0))) => paths
                    .get(&Guard::positive(Witness::Pin((*id, 1))))
                    .map(|server| client.clone().common(server.clone(), cache)),
                _ => None,
            }
        }));
        let mut shared = Self::union([self, shared].into_iter());
        if let Some(paths) = &shared.pending
            && paths.keys().any(|guard| matches!(guard.unrestricted(), Some(witness) if !matches!(witness, Witness::Pin(_))))
        {
            let proven = Self::complete_mixed(paths);
            shared.local = union_outputs([shared.local, proven].into_iter());
        }
        shared
    }

    fn complete_mixed(paths: &BTreeMap<Guard, Self>) -> Rc<Matches> {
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
                && Witness::union(guards.iter().copied().cloned(), Evidence::Definite)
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
                        Witness::union(guards.copied().cloned(), Evidence::Definite)
                            == Witness::Pass
                    })
                    .then_some(output)
            })
            .collect();
        proven.push(Rc::new(overlaps));
        union_outputs(proven.into_iter())
    }

    fn witness(&self, goal: Goal, evidence: Evidence) -> Witness {
        if goal.satisfied(self) {
            return Witness::Pass;
        }
        Witness::union(
            self.pending
                .iter()
                .flat_map(|paths| paths.iter())
                .filter(|(_, branch)| goal.satisfied(branch))
                .filter_map(|(guard, _)| guard.unrestricted().cloned()),
            evidence,
        )
    }

    fn finish_exclusions(mut self) -> Self {
        if !self.has_exclusions() {
            return self;
        }
        let paths = self.pending.take().unwrap_or_default();
        let projected = paths.iter().map(|(guard, branch)| {
            branch.gated(&Guard::positive(guard.coverage()), Evidence::Ordinary)
        });
        Self::union(std::iter::once(self).chain(projected))
    }

    fn gated(&self, guard: &Guard, evidence: Evidence) -> Self {
        match guard.unrestricted() {
            Some(Witness::Pass) => return self.clone(),
            Some(Witness::Fail) => return Self::default(),
            _ => {}
        }
        let mut pending = BTreeMap::new();
        let mut guaranteed = Vec::new();
        let base = Self {
            pending: None,
            ..self.clone()
        };
        let mut record = |guard: Guard, branch: Self| {
            if branch.local.is_empty() && branch.fixed.is_empty() {
                return;
            }
            match guard.unrestricted() {
                Some(Witness::Fail) => {}
                Some(Witness::Pass) => guaranteed.push(branch),
                _ => {
                    let old = pending.entry(guard).or_default();
                    *old = Self::union([std::mem::take(old), branch].into_iter());
                }
            }
        };
        record(guard.clone(), base);
        if let Some(paths) = &self.pending {
            for (suffix, branch) in paths.iter() {
                // Apply all required pins before projecting a suffix
                // witness. Choices of other endpoints remain conditional.
                record(guard.and(suffix, evidence), branch.clone());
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
            output.gated(&Guard::positive(Witness::Pin((id, value))), evidence)
        }))
        .complete(goal, cache)
    }

    fn release_choice(mut self, state: ErrorState, vertices: usize) -> Self {
        // A recursive frontier stores assigned vertices as distinct indices.
        // Once this split is resolved, the exit is fresh again.
        let assigned = frontier_index(vertices, state);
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
        if evidence == Evidence::Possible {
            return Self::union(branches.into_iter()).complete(goal, cache);
        }
        if branches.iter().any(Self::has_exclusions) {
            let [absent, client, server] = branches;
            return absent
                .intersect_guarded(&client, goal, cache)
                .intersect_guarded(&server, goal, cache);
        }
        let coverage = |goal| {
            branches.iter().fold(Witness::Pass, |shared, output| {
                shared.and(&output.witness(goal, evidence), evidence)
            })
        };
        if matches!(goal, Goal::Exists) {
            let guard = coverage(goal);
            if guard == Witness::Fail {
                return Self::default();
            }
            return branches
                .iter()
                .flat_map(|output| {
                    std::iter::once(output).chain(output.pending.iter().flat_map(|p| p.values()))
                })
                .find(|output| goal.satisfied(output))
                .map_or_else(Self::default, |output| {
                    output.gated(&Guard::positive(guard), evidence)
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
                        .flat_map(|p| p.values())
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
                .gated(&Guard::positive(guard), evidence)
            })),
        )
    }

    fn has_exclusions(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|paths| paths.keys().any(|guard| guard.unrestricted().is_none()))
    }

    fn guarded_outputs(&self) -> impl Iterator<Item = (Guard, Self)> {
        let base = Self {
            pending: None,
            ..self.clone()
        };
        std::iter::once((Guard::positive(Witness::Pass), base)).chain(
            self.pending
                .iter()
                .flat_map(|paths| paths.iter())
                .map(|(guard, branch)| (guard.clone(), branch.clone())),
        )
    }

    // Each optional value needs an answer. Retain the joint guards so
    // exclusions can still meet predicates before the optional split.
    fn intersect_guarded(&self, other: &Self, goal: Goal, cache: &mut ErrorCache) -> Self {
        if self == other {
            return self.clone();
        }
        Self::union(self.guarded_outputs().map(|(left_guard, left)| {
            Self::union(other.guarded_outputs().filter_map(|(right_guard, right)| {
                let guard = left_guard.and(&right_guard, Evidence::Ordinary);
                if guard.unrestricted() == Some(&Witness::Fail) {
                    return None;
                }
                let shared = if matches!(goal, Goal::Exists) {
                    if !goal.satisfied(&left) || !goal.satisfied(&right) {
                        return None;
                    }
                    left.clone()
                } else {
                    left.clone().common(right, cache)
                };
                Some(shared.gated(&guard, Evidence::Ordinary))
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
        if let Some(paths) = &mut self.pending
            && paths.values().any(|branch| !branch.fixed.is_empty())
        {
            for branch in Rc::make_mut(paths).values_mut() {
                branch.local = std::mem::take(branch).collect();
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
    ordinary: FrontierCache,
    layered: FrontierCache,
    definite: FrontierCache,
    definite_steps: RefCell<ErrorCache>,
    possible: FrontierCache,
    possible_steps: RefCell<ErrorCache>,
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
    Exists,
    Contains(usize),
    // A recursive miss must still emit the next frontier.
    Reach(usize),
}

impl Goal {
    fn predicate(i: usize, membership: bool) -> Self {
        if membership {
            Self::Contains(i)
        } else {
            Self::Exists
        }
    }

    fn accepts(self, set: &Matches) -> bool {
        match self {
            Self::Set => false,
            Self::Exists => !set.is_empty(),
            Self::Contains(i) | Self::Reach(i) => set.contains(&i),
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
    seeds: OnceCell<Rc<Matches>>,
    filtered: OnceCell<Rc<Matches>>,
    definite: OnceCell<Rc<Matches>>,
    possible: OnceCell<Rc<Matches>>,
    emissions: OnceCell<Rc<variables::Candidates>>,
}

enum Step<'a> {
    Type(&'a str),
    Attribute(Attribute<'a>),
    Store(&'a str, Selector<'a>),
    Get(&'a str),
    Local(Vec<Step<'a>>),
    Neighbor(bool, Vec<&'a str>),
    Closure,
    Union(Vec<Selector<'a>>),
    Test(Vec<Predicate<'a>>),
    Not(Predicate<'a>),
    In(Predicate<'a>),
    Root(usize, Selector<'a>, RootCache),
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

fn optional_error_result(check: impl Fn(ErrorValue) -> Option<bool>) -> Option<bool> {
    let absent = check(ErrorValue::Absent)?;
    ErrorValue::PRESENT
        .into_iter()
        .all(|value| check(value) == Some(absent))
        .then_some(absent)
}

impl<'a> Step<'a> {
    fn carries_exclusions(&self) -> bool {
        match self {
            Self::Not(_) => self.has_guarded_filter(),
            Self::Local(steps) => steps.iter().any(Self::carries_exclusions),
            Self::Union(arms) => arms
                .iter()
                .flat_map(|arm| &arm.steps)
                .any(Self::carries_exclusions),
            Self::Root(_, arg, _) | Self::Recursive(arg, _) => {
                arg.steps.iter().any(Self::carries_exclusions)
            }
            _ => false,
        }
    }

    fn needs_error_layers(&self) -> bool {
        match self {
            Self::Union(args) => ErrorFlow::union(args).needs_layers(),
            Self::Root(_, arg, _) => arg.error_flow().needs_layers(),
            Self::Recursive(arg, _) => arg.needs_error_choices(false),
            Self::Test(_) | Self::In(_) | Self::Not(_) | Self::Local(_) => {
                self.has_guarded_filter()
            }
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
            Self::Local(steps) => steps.iter().any(Self::has_guarded_filter),
            Self::Union(arms) => arms
                .iter()
                .any(|arm| arm.steps.iter().any(Self::has_guarded_filter)),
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
                if node.traits.is_none() && node.required_trait.is_none() {
                    error.with_optional_error(check)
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
                // A shared target can also be reached through a member or
                // property, or backwards from the required trait.
                Step::Recursive(arg, _) => {
                    flow.branches = arg.needs_error_choices(flow.reaches_error);
                    flow.reaches_error = true;
                }
                Step::TopDown(_) => {
                    flow.branches = step.reads_attribute(Attribute::reads_error_class);
                    flow.reaches_error = true;
                }
                Step::Neighbor(..) | Step::Closure => {
                    flow.reaches_error = true;
                }
                Step::Test(args) => {
                    let reaches = args
                        .iter()
                        .any(|arg| arg.selector.error_flow().reaches_error);
                    flow.gates |= reaches && step.reads_attribute(Attribute::reads_error_class);
                    flow.reaches_error |= reaches;
                }
                Step::In(arg) | Step::Not(arg) => {
                    let predicate = arg.selector.error_flow();
                    // Predicates can restrict the choices reaching a
                    // shared suffix without moving the current vertex.
                    flow.gates |= predicate.reaches_error
                        && step.reads_attribute(Attribute::reads_error_class);
                    flow.reaches_error |= predicate.reaches_error;
                }
                Step::Local(steps) => {
                    let local = Self::of(steps);
                    flow.gates |= local.gates;
                    flow.reaches_error |= local.reaches_error;
                }
                Step::Root(_, arg, _) => {
                    // A root resets the vertex, but reaching it may still
                    // depend on the error value tested by its prefix.
                    let root = arg.error_flow();
                    flow.branches = root.branches;
                    flow.gates |= root.gates;
                    flow.reaches_error |= root.reaches_error;
                }
                Step::Union(args) => {
                    let arms = Self::union(args);
                    flow.branches = flow.reaches_error || arms.branches;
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
        state: ErrorState,
        gates: &mut Vec<Option<bool>>,
        preserve_input: bool,
    ) -> bool {
        for (index, step) in self.steps.iter().enumerate() {
            match step {
                Step::Root(..) => return !preserve_input,
                Step::Type(_) | Step::Attribute(_) | Step::Local(_) => {
                    if step.has_guarded_filter() {
                        return false;
                    }
                    gates.push(graph.error_filter(state, step));
                }
                Step::Test(args) => {
                    if !args
                        .iter()
                        .all(|arg| arg.selector.presence_gates(graph, state, gates, false))
                    {
                        return false;
                    }
                }
                Step::Not(arg) | Step::In(arg) => {
                    if !arg.selector.presence_gates(
                        graph,
                        state,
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
                        .all(|arm| arm.presence_gates(graph, state, gates, local))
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

// Negation needs a definite miss. If no guaranteed witness exists,
// try the same paths allowing unknown filters and either fresh value.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
enum Evidence {
    // Layering an ordinary selector changes how choices converge, not how
    // predicates on resolved shapes interpret a missing witness.
    Ordinary,
    Definite,
    Possible,
}

impl Evidence {
    fn opposite(self) -> Self {
        match self {
            Self::Ordinary => Self::Ordinary,
            Self::Definite => Self::Possible,
            Self::Possible => Self::Definite,
        }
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

// Local recursive filters preserve the assumed value. Give each assumption
// its own range above the ordinary vertices in the shared frontier algorithm.
fn frontier_index(vertices: usize, (i, value): ErrorState) -> usize {
    i + vertices * value as usize
}

// Build the reachable states forward, then feed final outputs back through
// the same branches. Union arms share both their input and their suffix.
enum Layer {
    Paths(Vec<(ErrorState, Vec<ErrorState>)>),
    Predicates(BTreeMap<ErrorState, Vec<GuardedExit>>, Evidence, usize),
    Choices(States, Evidence, usize),
    Union(Vec<Vec<Self>>),
    Root(Seed, States, States),
    Recursive(Rc<Recursion>, OnceCell<States>),
}

enum GuardedExit {
    Path(ErrorState, Guard),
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
        vertices: usize,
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
                        .release_choice(state, vertices)
                        .gated(&Guard::positive(witness.clone()), evidence)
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
struct Continuation {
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
        loop {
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
                return reached;
            }
        }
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
                Self::Predicates(filters, evidence, vertices) => filters
                    .iter()
                    .map(|(state, paths)| {
                        let output =
                            Output::union(paths.iter().map(|exit| {
                                exit.resolve(outputs, goal, cache, *evidence, *vertices)
                            }));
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
                Self::Choices(states, evidence, vertices) => states
                    .iter()
                    .map(|&state| {
                        if let Some(output) = outputs.get(&state) {
                            return (state, output.clone());
                        }
                        let branch = |value| {
                            let choice = (state.0, value);
                            outputs[&choice].clone().release_choice(choice, *vertices)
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
                            Output::choose(state.0, [client, server], goal, cache, *evidence)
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
    Gates(Vec<Option<bool>>),
}

// Nested predicates can revisit the same vertex along many paths. Cache
// only the answer per assumption; root continuations are shared by all.
struct Predicate<'a> {
    selector: Selector<'a>,
    results: RefCell<BTreeMap<ErrorState, Option<bool>>>,
    // Keep only the latest binding generation for each input.
    binding_results: RefCell<BTreeMap<usize, (usize, bool)>>,
    ordinary: RefCell<BTreeMap<usize, bool>>,
    witnesses: RefCell<BTreeMap<(Projection, Evidence), Witness>>,
    definite_continuations: RefCell<ErrorCache>,
    possible_continuations: RefCell<ErrorCache>,
}

impl<'a> Predicate<'a> {
    fn new(selector: Selector<'a>) -> Self {
        Self {
            selector,
            results: RefCell::default(),
            binding_results: RefCell::default(),
            ordinary: RefCell::default(),
            witnesses: RefCell::default(),
            definite_continuations: RefCell::default(),
            possible_continuations: RefCell::default(),
        }
    }

    fn positive_witness(
        &self,
        graph: &Graph<'_>,
        state: ErrorState,
        goal: Goal,
        mode: Evidence,
    ) -> Witness {
        let mode = if mode == Evidence::Ordinary && self.selector.has_branching_error_values() {
            Evidence::Definite
        } else {
            mode
        };
        self.witness(graph, state, goal, mode)
    }

    fn test(&self, graph: &Graph<'_>, i: usize, membership: bool) -> bool {
        let goal = Goal::predicate(i, membership);
        *self.ordinary.borrow_mut().entry(i).or_insert_with(|| {
            if graph.has_missing_errors && self.selector.has_branching_error_values() {
                return matches!(
                    self.witness(graph, (i, ErrorValue::Unassigned), goal, Evidence::Definite),
                    Witness::Pass
                );
            }
            goal.satisfied(&graph.evaluate(&self.selector, Rc::new(Matches::from([i])), goal))
        })
    }

    fn resolve(
        &self,
        graph: &Graph<'_>,
        state: ErrorState,
        goal: Goal,
        evidence: Evidence,
    ) -> Output {
        let cache = match evidence {
            Evidence::Ordinary => &self.selector.error_continuations,
            Evidence::Definite => &self.definite_continuations,
            Evidence::Possible => &self.possible_continuations,
        };
        graph.resolve_errors(
            States::from([state]),
            &self.selector.steps,
            goal,
            evidence,
            Some(cache),
        )
    }

    fn witness(
        &self,
        graph: &Graph<'_>,
        state: ErrorState,
        goal: Goal,
        evidence: Evidence,
    ) -> Witness {
        let mut gates = Vec::new();
        let key = if matches!(goal, Goal::Exists)
            && (state.0 < graph.root_count
                || matches!(self.selector.steps.first(), Some(Step::Root(..))))
            && self
                .selector
                .presence_gates(graph, state, &mut gates, false)
        {
            Projection::Gates(gates)
        } else {
            Projection::Input(state)
        };
        self.witnesses
            .borrow_mut()
            .entry((key, evidence))
            .or_insert_with(|| {
                let output = self.resolve(graph, state, goal, evidence);
                output.witness(goal, evidence)
            })
            .clone()
            .under(state, evidence)
    }

    fn check(&self, graph: &Graph<'_>, state: ErrorState, goal: Goal) -> Option<bool> {
        *self.results.borrow_mut().entry(state).or_insert_with(|| {
            if let [step] = self.selector.steps.as_slice()
                && step.is_single_filter()
            {
                return graph.error_filter(state, step);
            }
            Witness::check(|evidence| self.witness(graph, state, goal, evidence))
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
        "collection" | "set" => kind == "list",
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
        self.nodes.len() > self.root_count
    }

    fn select(&self, selector: &Selector<'_>, mut current: Rc<Matches>) -> Rc<Matches> {
        let (stream, tail) = selector.steps.split_at(selector.stream_len);
        if !stream.is_empty() {
            // Complementary emissions can converge in the read-only suffix.
            let can_read_uncertain = (self.has_missing_errors
                && selector.attribute_reads != AttributeReads::None)
                || (self.has_partial_vertices()
                    && selector.attribute_reads == AttributeReads::Error);
            if can_read_uncertain && stream.iter().any(Step::is_conditional_producer) {
                return variables::guaranteed_outputs(self, &selector.steps, &current);
            }
            current = Rc::new(variables::evaluate(self, stream, &current, None));
        }
        self.apply_steps(tail, current)
    }

    // Steps distribute over unions. Run the local part through every stage,
    // and finish each reached root's continuation once, even across arms.
    fn evaluate(&self, selector: &Selector<'_>, current: Rc<Matches>, goal: Goal) -> Output {
        self.evaluate_steps(
            &selector.steps[selector.stream_len..],
            current,
            goal,
            Some(selector),
        )
    }

    fn evaluate_steps(
        &self,
        steps: &[Step<'_>],
        mut current: Rc<Matches>,
        goal: Goal,
        selector: Option<&Selector<'_>>,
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
                let output = self.error_suffix(&current, suffix, goal, selector);
                current = output.local;
                fixed.extend(output.fixed);
                break;
            }
            let union = matches!(step, Step::Union(_));
            let optional = OnceCell::new();
            let choices: Matches = current
                .range(self.root_count..)
                .filter(|&&i| {
                    union && self.nodes[i].required_trait.is_some()
                        || self.has_unassigned_optional_error((i, ErrorValue::Unassigned))
                            && *optional.get_or_init(|| Step::input_reads(suffix, 0) > 1)
                })
                .copied()
                .collect();
            if !choices.is_empty() {
                for i in &choices {
                    let _ = Rc::make_mut(&mut current).remove(i);
                }
                let output = self.error_suffix(&choices, suffix, goal, selector);
                recovered = Output::union([recovered, output].into_iter());
                if goal.satisfied(&recovered) || current.is_empty() {
                    break;
                }
            }
            if tail.is_empty() {
                let output = self.advance_graph(step, current, goal);
                current = output.local;
                fixed.extend(output.fixed);
                break;
            }
            let output = self.advance_graph(step, current, Goal::Set);
            let Some(selector) = selector else {
                current = output.collect();
                continue;
            };
            current = output.local;
            for (root, seed) in output.fixed {
                let mut cache = selector.continuations.borrow_mut();
                let result = cache.entry(root).or_insert_with(|| {
                    // Existence allows different witnesses. Membership needs
                    // the full set because the requested vertex can vary.
                    if matches!(goal, Goal::Exists) {
                        self.evaluate_steps(tail, seed, goal, None).collect()
                    } else {
                        self.apply_steps(tail, seed)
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

    fn targets(&self, selector: &Selector<'_>, applications: &[(&str, &str)]) -> Rc<Matches> {
        // Filters preserve their inputs. Traversals can select a target from
        // an unrelated starting shape and must start with the whole graph.
        if selector.steps.iter().all(Step::is_filter) {
            let candidates = applications
                .iter()
                .filter_map(|&(target, _)| self.ids.get(target).copied())
                .collect();
            self.select(selector, Rc::new(candidates))
        } else {
            self.all(selector)
        }
    }

    fn possible_targets(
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
                graph.nodes[i].kind = STRING_TARGET_KINDS[1];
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
        let partial = self.targets(steps, applications);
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
        let kinds: BTreeSet<_> = crate::prelude::SHAPES
            .iter()
            .map(|shape| shape.kind)
            .chain(["list", "map", "structure", "union", "enum", "intEnum"])
            .filter(|kind| is_kind(kind, "dataType"))
            .collect();
        let mut graph = self.clone();
        let mut rescued = Matches::new();
        // A partial match must also survive with a concrete data kind.
        // Otherwise negation could succeed only on the dataType placeholder.
        // As before, an unresolved member application can match directly
        // through its possible target kind. Probe one kind at a time, not
        // every combination across missing vertices.
        for kind in kinds {
            if pending.is_empty() {
                break;
            }
            for &i in &targets {
                graph.nodes[i].kind = kind;
            }
            let Ok(steps) = parser::parse(selector) else {
                break;
            };
            let selected = graph.targets(&steps, applications);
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

    fn apply_steps(&self, steps: &[Step<'_>], current: Rc<Matches>) -> Rc<Matches> {
        self.evaluate_steps(steps, current, Goal::Set, None)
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
    ) -> Output {
        let states = starts
            .iter()
            .map(|&i| (i, ErrorValue::Unassigned))
            .collect();
        self.resolve_errors(
            states,
            steps,
            goal,
            Evidence::Ordinary,
            selector.map(|s| &s.error_continuations),
        )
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
        let continuation = Continuation { goal, reads: 0 };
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
        // A shared suffix can be proven by different paths. Keep the
        // individual guards until earlier exclusions have been applied.
        cache.defer_completion =
            evidence == Evidence::Ordinary && steps.iter().any(Step::carries_exclusions);
        let output = Self::union_states(states, &layers, goal, cache, |state| state.0);
        if std::mem::take(&mut cache.defer_completion) {
            output.finish_exclusions().complete(goal, cache)
        } else {
            output
        }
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
        value == ErrorValue::Unassigned && self.nodes[i].required_trait.is_some()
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
            layers.push(Layer::Choices(inputs, evidence, self.nodes.len()));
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
            arg.error_continuations.borrow().position,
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
                Continuation {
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
        continuation: Continuation,
        plans: &mut Plans,
    ) -> Vec<Layer> {
        let mut layers = Vec::new();
        for (index, step) in steps.iter().enumerate() {
            if states.is_empty() {
                break;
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
            let following = || Continuation {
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
                states.extend((0..self.root_count).map(|i| (i, ErrorValue::Unassigned)));
            } else {
                let seeds = self.root_seeds(arg, cache, evidence);
                states.extend(seeds.iter().map(|&i| (i, ErrorValue::Unassigned)));
            }
        }
        Layer::Root(root, inputs, states.clone())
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
            return Layer::Predicates(filters, evidence, self.nodes.len());
        }
        let mut paths = Vec::new();
        let mut roots = BTreeMap::new();
        for state in inputs {
            let path: Vec<_> = if step.is_single_filter() {
                let matched = if evidence == Evidence::Ordinary && state.1 == ErrorValue::Unassigned
                {
                    self.matches_filter(step, state.0)
                } else {
                    self.error_filter(state, step)
                        .unwrap_or(evidence == Evidence::Possible)
                };
                matched.then_some(state).into_iter().collect()
            } else {
                // Traversal starts a fresh choice. Group recursive fixed
                // outputs by seed so each suffix runs once, not per input.
                let output = if let Step::Recursive(arg, cache) = step {
                    self.error_frontier(arg, cache, state, evidence)
                } else {
                    self.advance_graph(step, Rc::new(Matches::from([state.0])), Goal::Set)
                };
                for (root, seed) in output.fixed {
                    let (sources, _) = roots.entry(root).or_insert_with(|| (States::new(), seed));
                    let _ = sources.insert(state);
                }
                output
                    .local
                    .iter()
                    .map(|&j| self.frontier_state(j))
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
                seeds.extend(seed.iter().map(|&i| self.frontier_state(i)));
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
        let mode = if evidence == Evidence::Ordinary
            && (state.1 != ErrorValue::Unassigned
                || matches!(step, Step::Not(_)) && self.has_unassigned_optional_error(state))
        {
            Evidence::Definite
        } else {
            evidence
        };
        let guard = match step {
            Step::TopDown(args) => {
                let evidence = if mode == Evidence::Ordinary
                    && self.has_missing_errors
                    && step.reads_attribute(Attribute::reads_error_class)
                {
                    Evidence::Definite
                } else {
                    mode
                };
                return self.guarded_top_down(args, state, evidence, split_children);
            }
            Step::Test(args) => Guard::positive(Witness::union(
                args.iter()
                    .map(|arg| arg.positive_witness(self, state, Goal::Exists, mode)),
                mode,
            )),
            Step::In(arg) => {
                Guard::positive(arg.positive_witness(self, state, Goal::Contains(state.0), mode))
            }
            Step::Not(arg) if mode == Evidence::Ordinary => {
                let possible = self.predicate_witness(arg, state, Evidence::Possible, true);
                let definite = self.predicate_witness(arg, state, Evidence::Definite, true);
                Guard::exclusion(possible, definite)
            }
            Step::Not(arg) => Guard::positive(self.predicate_witness(arg, state, mode, true)),
            _ => Guard::positive(Witness::Fail),
        };
        if guard.unrestricted() == Some(&Witness::Fail) {
            Vec::new()
        } else {
            vec![GuardedExit::Path(state, guard)]
        }
    }

    fn frontier_state(&self, index: usize) -> ErrorState {
        let count = self.nodes.len();
        (index % count, ErrorValue::FRONTIER[index / count])
    }

    fn error_frontier(
        &self,
        arg: &Selector<'_>,
        cache: &RecursiveCache,
        start: ErrorState,
        evidence: Evidence,
    ) -> Output {
        let (frontier, steps) = match evidence {
            Evidence::Ordinary => (&cache.layered, &arg.error_continuations),
            Evidence::Definite => (&cache.definite, &cache.definite_steps),
            Evidence::Possible => (&cache.possible, &cache.possible_steps),
        };
        let advance = |current: Rc<Matches>, goal| {
            let mut states = current.iter().map(|&i| self.frontier_state(i)).collect();
            let mut steps = steps.borrow_mut();
            let layers = self.error_layers(
                &mut states,
                &arg.steps,
                evidence,
                &steps.roots,
                Continuation { goal, reads: 0 },
                &mut Plans::new(),
            );
            Self::union_states(states, &layers, goal, &mut steps, |state| {
                frontier_index(self.nodes.len(), state)
            })
        };
        frontier.search(
            Rc::new(Matches::from([frontier_index(self.nodes.len(), start)])),
            Goal::Set,
            self.nodes.len(),
            advance,
        )
    }

    fn has_unassigned_optional_error(&self, (i, value): ErrorState) -> bool {
        let node = &self.nodes[i];
        value == ErrorValue::Unassigned && node.traits.is_none() && node.required_trait.is_none()
    }

    // Resolve grouped filters without turning their endpoint guards into
    // booleans. An optional input choice is scoped to the group.
    fn local_witness(&self, steps: &[Step<'_>], state: ErrorState, mode: Evidence) -> Witness {
        let evaluate = |value| {
            self.resolve_errors(
                States::from([(state.0, value)]),
                steps,
                Goal::Exists,
                mode,
                None,
            )
            .witness(Goal::Exists, mode)
        };
        if !self.has_unassigned_optional_error(state) {
            return evaluate(state.1);
        }
        let branches = ErrorValue::OPTIONAL.into_iter().map(evaluate);
        if mode == Evidence::Possible {
            Witness::union(branches, mode)
        } else {
            branches.fold(Witness::Pass, |shared, branch| shared.and(&branch, mode))
        }
    }

    fn error_filter(&self, state: ErrorState, step: &Step<'_>) -> Option<bool> {
        let node = &self.nodes[state.0];
        match step {
            Step::Local(steps) if step.has_guarded_filter() => {
                Witness::check(|mode| self.local_witness(steps, state, mode))
            }
            Step::Attribute(_) | Step::Local(_)
                if self.has_unassigned_optional_error(state)
                    && (matches!(step, Step::Local(_))
                        || matches!(step, Step::Attribute(attr) if attr.reads_error_value())) =>
            {
                optional_error_result(|value| self.error_filter((state.0, value), step))
            }
            Step::Type(name) => Some(is_kind(node.kind, name)),
            Step::Attribute(attr) => attr.matches_graph(node, state.1),
            Step::Local(steps) => self.local_sequence(state, steps),
            Step::Union(arms) => local_result(
                arms.iter()
                    .map(|arm| self.local_sequence(state, &arm.steps)),
                true,
            ),
            Step::Test(args) => local_result(
                args.iter().map(|arg| arg.check(self, state, Goal::Exists)),
                true,
            ),
            Step::Not(arg) => arg.check(self, state, Goal::Exists).map(|value| !value),
            Step::In(arg) => arg.check(self, state, Goal::Contains(state.0)),
            _ => None,
        }
    }

    fn local_sequence(&self, state: ErrorState, steps: &[Step<'_>]) -> Option<bool> {
        local_result(
            steps.iter().map(|step| self.error_filter(state, step)),
            false,
        )
    }

    fn matches_filter(&self, step: &Step<'_>, i: usize) -> bool {
        if self.nodes[i].required_trait.is_some() {
            return ErrorValue::PRESENT
                .into_iter()
                .all(|value| self.error_filter((i, value), step) == Some(true));
        }
        let state = (i, ErrorValue::Unassigned);
        if self.nodes[i].traits.is_none() {
            // Negating an unknown predicate cannot prove a placeholder matches.
            return self.error_filter(state, step) == Some(true);
        }
        match step {
            Step::Local(steps) if step.has_guarded_filter() => {
                self.local_witness(steps, state, Evidence::Ordinary) == Witness::Pass
            }
            Step::Local(steps) => steps.iter().all(|step| self.matches_filter(step, i)),
            Step::Union(arms) => arms
                .iter()
                .any(|arm| arm.steps.iter().all(|step| self.matches_filter(step, i))),
            Step::Test(args) => args.iter().any(|arg| arg.test(self, i, false)),
            Step::Not(arg) => !arg.test(self, i, false),
            Step::In(arg) => arg.test(self, i, true),
            _ => self.error_filter(state, step) == Some(true),
        }
    }

    fn has_neighbor(
        &self,
        starts: &Matches,
        reverse: bool,
        labels: &[&str],
        target: usize,
    ) -> bool {
        // Stop estimating as soon as probing from the target is cheaper.
        let mut budget = self.nodes[target].edges(!reverse).len();
        for &i in starts {
            let Some(left) = budget.checked_sub(self.nodes[i].edges(reverse).len() + 1) else {
                return self.nodes[target]
                    .neighbors(!reverse, labels)
                    .any(|i| starts.contains(&i));
            };
            budget = left;
        }
        starts.iter().any(|&i| {
            self.nodes[i]
                .neighbors(reverse, labels)
                .any(|j| j == target)
        })
    }

    fn advance_graph(&self, step: &Step<'_>, mut current: Rc<Matches>, goal: Goal) -> Output {
        let mut fixed = Fixed::new();
        match step {
            Step::Type(name) => {
                Rc::make_mut(&mut current).retain(|&i| is_kind(self.nodes[i].kind, name));
            }
            Step::Attribute(_) | Step::Local(_) | Step::Test(_) | Step::Not(_) | Step::In(_) => {
                Rc::make_mut(&mut current).retain(|&i| self.matches_filter(step, i));
            }
            Step::Store(..) | Step::Get(_) => unreachable!("evaluated per path"),
            Step::Neighbor(reverse, labels) => {
                let neighbors = current
                    .iter()
                    .flat_map(|&i| self.nodes[i].neighbors(*reverse, labels));
                current = Rc::new(match goal {
                    Goal::Contains(i) => self
                        .has_neighbor(&current, *reverse, labels, i)
                        .then_some(i)
                        .into_iter()
                        .collect(),
                    Goal::Exists => neighbors.take(1).collect(),
                    _ => neighbors.collect(),
                });
            }
            Step::Closure => {
                current = Rc::new(self.closure(&current));
            }
            Step::Union(args) => {
                let mut local = Vec::new();
                for arg in args {
                    let output = self.evaluate(arg, Rc::clone(&current), goal);
                    if goal.satisfied(&output) {
                        return output;
                    }
                    fixed.extend(output.fixed);
                    local.push(output.local);
                }
                current = union_outputs(local.into_iter());
            }
            Step::Root(root, arg, cache) => {
                let seed = self.root_seeds(arg, cache, Evidence::Ordinary);
                if !seed.is_empty() {
                    drop(fixed.insert(Seed::Root(*root), Rc::clone(seed)));
                }
                current = Rc::default();
            }
            Step::Recursive(arg, cache) => {
                return cache
                    .ordinary
                    .search(current, goal, self.nodes.len(), |starts, goal| {
                        self.evaluate(arg, starts, goal)
                    });
            }
            Step::TopDown(args) => {
                current = Rc::new(self.top_down(args, &current));
            }
        }
        Output {
            local: current,
            fixed,
            pending: None,
        }
    }

    fn root_seeds<'a>(
        &self,
        arg: &Selector<'_>,
        cache: &'a RootCache,
        evidence: Evidence,
    ) -> &'a Rc<Matches> {
        let seeds = match evidence {
            Evidence::Ordinary => return cache.seeds.get_or_init(|| self.all(arg)),
            Evidence::Definite => &cache.definite,
            Evidence::Possible => &cache.possible,
        };
        seeds.get_or_init(|| {
            let starts = 0..self.root_count;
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

    fn all(&self, selector: &Selector<'_>) -> Rc<Matches> {
        self.select(selector, Rc::new((0..self.root_count).collect()))
    }

    fn closure(&self, starts: &Matches) -> Matches {
        let mut pending: Vec<_> = starts.iter().map(|&i| (i, i)).collect();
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
            if i != origin {
                let _ = result.insert(i);
            }
            pending.extend(
                self.nodes[i]
                    .neighbors(false, &[])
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
        if mode == Evidence::Ordinary {
            return if arg.test(self, state.0, false) == exclude {
                Witness::Fail
            } else {
                Witness::Pass
            };
        }
        if exclude {
            arg.witness(self, state, Goal::Exists, mode.opposite())
                .negate(mode)
        } else {
            arg.witness(self, state, Goal::Exists, mode)
        }
    }

    fn top_down(&self, args: &[Predicate<'_>], current: &Matches) -> Matches {
        let mut output = Matches::new();
        let mut expanded = BTreeSet::new();
        let share = current.len() > 1;
        for &start in current {
            let mut walk = Walk::new(start);
            while let Some((i, ())) = walk.top_down(
                self,
                |i, inherited| {
                    let inherited = if inherited.is_some() {
                        Witness::Pass
                    } else {
                        Witness::Fail
                    };
                    (self.top_down_witness(
                        args,
                        (i, ErrorValue::Unassigned),
                        Evidence::Ordinary,
                        &inherited,
                    ) != Witness::Fail)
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

    fn guarded_top_down(
        &self,
        args: &[Predicate<'_>],
        start: ErrorState,
        evidence: Evidence,
        split_children: bool,
    ) -> Vec<GuardedExit> {
        let mut pending = vec![(start, Witness::Fail)];
        let mut incoming = BTreeMap::new();
        let mut result = BTreeMap::new();
        let mut optional = BTreeMap::new();
        while let Some((state, inherited)) = pending.pop() {
            let node = &self.nodes[state.0];
            if !is_kind(node.kind, "serviceType") {
                continue;
            }
            let inherited = match incoming.entry(state) {
                Entry::Vacant(entry) => entry.insert(inherited),
                Entry::Occupied(mut entry) => {
                    let combined = entry.get().clone().or(inherited, evidence);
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
                    node.neighbors(false, &["resource", "operation"])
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
                node.neighbors(false, &["resource", "operation"])
                    .map(|next| ((next, ErrorValue::Unassigned), matched.clone())),
            );
            drop(result.insert(state, matched));
        }
        result
            .into_iter()
            .filter_map(|(state, witness)| {
                (witness != Witness::Fail)
                    .then(|| GuardedExit::Path(state, Guard::positive(witness)))
            })
            .chain(
                optional
                    .into_iter()
                    .map(|(id, choices)| GuardedExit::OptionalChild(id, choices)),
            )
            .collect()
    }

    fn top_down_witness(
        &self,
        args: &[Predicate<'_>],
        state: ErrorState,
        evidence: Evidence,
        inherited: &Witness,
    ) -> Witness {
        let mode = if evidence == Evidence::Ordinary
            && (state.1 != ErrorValue::Unassigned || self.has_unassigned_optional_error(state))
        {
            Evidence::Definite
        } else {
            evidence
        };
        let mut matched = inherited.clone();
        if matched != Witness::Pass {
            matched = matched.or(self.predicate_witness(&args[0], state, mode, false), mode);
        }
        if matched != Witness::Fail
            && let Some(arg) = args.get(1)
        {
            matched = matched.and(&self.predicate_witness(arg, state, mode, true), mode);
        }
        matched
    }

    fn walk_closure(&self, start: usize) -> impl Iterator<Item = usize> + '_ {
        let mut walk = Walk::<()>::new(start);
        std::iter::from_fn(move || {
            let (i, _) = walk.next()?;
            // Walker visits siblings before their descendants.
            walk.pending
                .push_back((Box::new(self.nodes[i].neighbors(false, &[])), None));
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
        mut qualify: impl FnMut(usize, Option<T>) -> Option<T>,
        mut should_expand: impl FnMut(usize, bool) -> bool,
    ) -> Option<(usize, T)> {
        while let Some((i, inherited)) = self.next() {
            let node = &graph.nodes[i];
            if !is_kind(node.kind, "serviceType") {
                continue;
            }
            let matched = qualify(i, inherited);
            if !should_expand(i, matched.is_some()) {
                continue;
            }
            let resources = node.neighbors(false, &["resource"]);
            let operations = node.neighbors(false, &["operation"]);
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
    pub unavailable_mixins: &'a BTreeSet<&'a str>,
    pub missing_errors: &'a BTreeMap<String, BTreeSet<String>>,
    pub missing_members: &'a BTreeMap<String, String>,
}

/// Keep selector checks from repeating a more specific application error.
#[derive(Default)]
pub(super) struct Rejected(BTreeMap<String, BTreeSet<String>>);

impl Rejected {
    pub(super) fn record(&mut self, kind: &DiagnosticKind) {
        let (target, id) = match kind {
            DiagnosticKind::InvalidDefaultTarget(target) => (target, defaults::ID),
            DiagnosticKind::InvalidMixinTrait { target, .. } => (target, crate::mixins::MIXIN),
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
    /// Validate selector definitions and applications on a resolved model.
    ///
    /// # Errors
    /// Returns the first invalid selector or incompatible target.
    pub fn validate_trait_selectors(&self) -> Result<(), DiagnosticKind> {
        self.visit_selectors(None, |_, _, kind| Err(kind))
    }

    pub(super) fn check_selectors<E>(
        &self,
        sources: &ValidationSources,
        declarations: &Declarations<'_>,
        rejected: &Rejected,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let recovery = Recovery {
            missing_errors: &sources.io_uses.missing_errors,
            missing_members: &sources.missing_members,
            unavailable_mixins: &sources
                .defaults
                .incomplete_mixins
                .iter()
                .map(String::as_str)
                .collect(),
        };
        self.visit_selectors(Some(&recovery), |target, id, kind| {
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
                .map(|site| site.first.clone())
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
                        .map(|site| site.first.clone()),
                })?;
            }
            Ok(())
        })
    }

    fn visit_selectors<E>(
        &self,
        recovery: Option<&Recovery<'_>>,
        mut report: impl FnMut(&str, &str, DiagnosticKind) -> Result<(), E>,
    ) -> Result<(), E> {
        if self.traits.is_empty() {
            return Ok(());
        }
        let mut groups = BTreeMap::<&str, Group<'_>>::new();
        for (target, traits) in &self.traits {
            if let Some(selector) = constraint(traits) {
                groups.entry(selector).or_default().definitions.push(target);
            }
            for id in traits.keys() {
                if let Some(selector) = constraint(self.schema_traits(id)) {
                    groups
                        .entry(selector)
                        .or_default()
                        .applications
                        .push((target, id));
                }
            }
        }
        let graph = OnceCell::new();
        let incomplete = OnceCell::new();
        for (selector, group) in groups {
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
            let graph = graph.get_or_init(|| Graph::new(self, recovery));
            let matches = graph.possible_targets(selector, &steps, &applications);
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
                        Some(graph.possible_targets(selector, &steps, &applications))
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
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Graph, Model, constraint, parser};
    use std::collections::BTreeMap;

    #[test]
    fn generated_prelude_selectors_parse_and_evaluate() {
        let model = Model {
            shapes: BTreeMap::new(),
            traits: BTreeMap::new(),
            metadata: BTreeMap::new(),
        };
        let graph = Graph::new(&model, None);
        for node in &graph.nodes {
            if let Some(selector) = node.traits.as_deref().and_then(constraint) {
                let steps = parser::parse(selector)
                    .unwrap_or_else(|at| panic!("{:?}: {selector} at {at}", node.id));
                drop(graph.all(&steps));
            }
        }
    }
}
