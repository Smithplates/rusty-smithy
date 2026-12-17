//! Trait targets are the *outputs* of selectors over the complete model.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque, btree_map::Entry};
use std::rc::Rc;

use crate::aggregate::STRING_TARGET_KINDS;
use crate::mixins::MIXIN;
use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue, Model, Traits,
    ValidationSources, defaults, indexes,
};
use graph::{Graph, Vertex, VertexLayout};

mod attribute;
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

#[derive(Clone, Default, PartialEq, Eq)]
struct Output {
    local: Rc<Matches>,
    fixed: Fixed,
    // Single-pin witnesses can complete a sibling traversal of the same
    // vertex. Never promote a witness that still needs another assumption.
    pending: Option<Rc<BTreeMap<usize, [Self; 2]>>>,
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
                    for (&id, pair) in paths.iter() {
                        let entry: &mut [Self; 2] = combined.entry(id).or_default();
                        for (old, new) in entry.iter_mut().zip(pair) {
                            *old = Self::union([std::mem::take(old), new.clone()].into_iter());
                        }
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
        let Some(paths) = &self.pending else {
            return self;
        };
        let shared = Self::union(
            paths
                .values()
                .map(|[client, server]| client.clone().common(server.clone(), goal, cache)),
        );
        Self::union([self, shared].into_iter())
    }

    // A traversal can revisit a pinned endpoint, including through a root.
    // Discharge that pin before dropping paths requiring another assumption.
    fn assuming(mut self, id: usize, value: usize, evidence: Evidence) -> Self {
        let Some(paths) = self.pending.take() else {
            return self;
        };
        if evidence.allows_unknown_errors() {
            // An independent endpoint can still supply either value. Its
            // paths cannot prove a match, but they prevent a definite miss.
            let alternatives = paths.iter().flat_map(|(&endpoint, pair)| {
                pair.iter()
                    .enumerate()
                    .filter(move |(index, _)| endpoint != id || *index == value)
                    .map(|(_, output)| output.clone())
            });
            return Self::union(std::iter::once(self).chain(alternatives));
        }
        if let Some(pair) = paths.get(&id) {
            return Self::union([self, pair[value].clone()].into_iter());
        }
        self
    }

    fn choose(
        id: usize,
        [client, server]: [Self; 2],
        goal: Goal,
        cache: &mut ErrorCache,
        evidence: Evidence,
    ) -> Self {
        let pair = [
            client.assuming(id, 0, evidence),
            server.assuming(id, 1, evidence),
        ];
        let [client, server] = &pair;
        let mut shared = client.clone().common(server.clone(), goal, cache);
        if client != server {
            shared.pending = Some(Rc::new(BTreeMap::from([(id, pair)])));
        }
        shared
    }

    // Factor out common roots before intersecting the remaining paths.
    // A local witness in one arm can also belong to a root in the other.
    fn common(mut self, mut other: Self, goal: Goal, cache: &mut ErrorCache) -> Self {
        if matches!(goal, Goal::Exists | Goal::ContainsShape(..)) {
            return if goal.satisfied(&other) {
                self
            } else {
                Self::default()
            };
        }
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
            && paths
                .values()
                .flatten()
                .any(|branch| !branch.fixed.is_empty())
        {
            for branch in Rc::make_mut(paths).values_mut().flatten() {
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
    Exists,
    Contains(usize),
    ContainsShape(usize, usize, usize),
    // A recursive miss must still emit the next frontier.
    Reach(usize),
}

impl Goal {
    fn accepts_index(self, index: usize) -> bool {
        match self {
            Self::Set => false,
            Self::Exists => true,
            Self::Contains(i) | Self::Reach(i) => index == i,
            Self::ContainsShape(i, start, end) => index == i || (start..end).contains(&index),
        }
    }

    fn accepts(self, set: &Matches) -> bool {
        match self {
            Self::Set => false,
            Self::Exists => !set.is_empty(),
            Self::Contains(i) | Self::Reach(i) => set.contains(&i),
            Self::ContainsShape(i, start, end) => {
                set.contains(&i) || set.range(start..end).next().is_some()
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
    Attribute(attribute::Attribute<'a>),
    Store(&'a str, Selector<'a>),
    Get(&'a str),
    Neighbor(bool, Vec<&'a str>),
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

impl Step<'_> {
    fn permits_kind(&self, kind: &str, input: bool, owner: bool) -> bool {
        match self {
            Self::Neighbor(false, labels) => graph::permits_destination(labels, kind, input, owner),
            Self::TopDown(_) => is_kind(kind, "serviceType"),
            step if step.is_filter() => input && step.kind_filter(kind) != Some(false),
            // Other traversals can reach the kind from a different input.
            _ => true,
        }
    }

    fn kind_filter(&self, kind: &str) -> Option<bool> {
        match self {
            Self::Type(name) => Some(is_kind(kind, name)),
            Self::Test(args) => {
                local_result(args.iter().map(|arg| arg.selector.kind_test(kind)), true)
            }
            Self::In(arg) => arg.selector.kind_test(kind),
            Self::Not(arg) => arg.selector.kind_test(kind).map(|matched| !matched),
            Self::Union(arms) => local_result(arms.iter().map(|arm| arm.kind_test(kind)), true),
            _ => None,
        }
    }

    fn preserves_input(&self) -> bool {
        match self {
            Self::Union(arms) => arms
                .iter()
                .all(|arm| arm.steps.iter().all(Self::preserves_input)),
            _ => {
                self.is_simple_filter()
                    || matches!(self, Self::Test(_) | Self::Not(_) | Self::In(_))
            }
        }
    }

    fn needs_error_layers(&self) -> bool {
        match self {
            Self::Union(args) => ErrorFlow::union(args).branches,
            Self::Root(_, arg, _) => arg.error_flow().branches,
            Self::Recursive(arg, _) => arg.needs_error_choices(false),
            Self::TopDown(args) => args
                .iter()
                .any(|arg| arg.selector.needs_error_choices(false)),
            _ => false,
        }
    }

    fn reads_error_value(&self) -> bool {
        use attribute::Attribute;

        match self {
            Self::Attribute(Attribute::Plain(path, _) | Attribute::Scoped(path, _)) => {
                // An empty scope can read traits through relative operands.
                matches!(path.first(), None | Some(attribute::Segment::Key("trait")))
            }
            Self::Test(args) | Self::TopDown(args) => {
                args.iter().any(|arg| arg.selector.reads_error_value())
            }
            Self::Not(arg) | Self::In(arg) => arg.selector.reads_error_value(),
            Self::Union(args) => args.iter().any(Selector::reads_error_value),
            Self::Root(_, arg, _) | Self::Recursive(arg, _) => arg.reads_error_value(),
            _ => false,
        }
    }

    fn is_simple_filter(&self) -> bool {
        matches!(self, Self::Type(_) | Self::Attribute(_))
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
            | Self::Store(..)
            | Self::Test(_)
            | Self::Not(_)
            | Self::In(_) => true,
            _ => false,
        }
    }
}

impl Selector<'_> {
    fn any_step(&self, test: fn(&Step<'_>) -> bool) -> bool {
        self.steps.iter().any(|step| {
            test(step)
                || match step {
                    Step::Union(args) => args.iter().any(|arg| arg.any_step(test)),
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

    fn reads_traits(&self) -> bool {
        self.any_step(|step| match step {
            Step::Neighbor(_, labels) => labels.contains(&"trait"),
            Step::Attribute(_) => step.reads_error_value(),
            _ => false,
        })
    }

    fn local_match(&self, node: &Vertex<'_>, error: attribute::Scope<'_>) -> Option<bool> {
        local_result(
            self.steps.iter().map(|step| step.local_match(node, error)),
            false,
        )
    }
}

// A nested union or recursion needs its enclosing suffix when a traversal
// can bring an unresolved error to it.
#[derive(Default)]
struct ErrorFlow {
    reaches_error: bool,
    branches: bool,
}

impl ErrorFlow {
    fn union(args: &[Selector<'_>]) -> Self {
        let mut flow = Self::default();
        let mut parallel = false;
        for arg in args {
            let arm = arg.error_flow();
            parallel |= flow.reaches_error && arm.reaches_error;
            flow.branches |= arm.branches;
            flow.reaches_error |= arm.reaches_error;
        }
        flow.branches |= parallel && args.iter().any(Selector::reads_error_value);
        flow
    }
}

// Only a forward member edge needs the kind of the previous vertex.
#[derive(Clone, Copy, Default)]
struct KindMatches {
    target: bool,
    owner: bool,
}

impl KindMatches {
    const ALL: Self = Self {
        target: true,
        owner: true,
    };
}

impl Selector<'_> {
    // Inspect only syntax: an optional trait's selector can read that trait.
    fn permits_output(&self, kind: &str, owner: Option<&str>) -> bool {
        self.output_kinds(kind, owner, KindMatches::ALL).target
    }

    fn output_kinds(&self, kind: &str, owner: Option<&str>, mut input: KindMatches) -> KindMatches {
        for step in &self.steps {
            input = match step {
                Step::Union(arms) => {
                    // Every arm inherits the same prefix, including nested unions.
                    let mut combined = KindMatches::default();
                    for arm in arms {
                        let output = arm.output_kinds(kind, owner, input);
                        combined.target |= output.target;
                        combined.owner |= output.owner;
                    }
                    combined
                }
                Step::Root(_, arg, _) => arg.output_kinds(kind, owner, KindMatches::ALL),
                _ => KindMatches {
                    target: step.permits_kind(kind, input.target, input.owner),
                    owner: owner.is_none_or(|parent| step.permits_kind(parent, input.owner, true)),
                },
            };
        }
        input
    }

    // A predicate tests its input, not the kind reached after a traversal.
    fn kind_test(&self, kind: &str) -> Option<bool> {
        if let [step] = self.steps.as_slice() {
            return step.kind_filter(kind);
        }
        let mut result = Some(true);
        for step in &self.steps {
            if !step.preserves_input() {
                return None;
            }
            match step.kind_filter(kind) {
                Some(false) => return Some(false),
                None => result = None,
                Some(true) => {}
            }
        }
        result
    }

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
                Step::Type(_) | Step::Attribute(_) => {
                    let Some(passed) = graph.error_filter((i, None), step, evidence) else {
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

    fn reads_error_value(&self) -> bool {
        self.steps.iter().any(Step::reads_error_value)
    }

    fn needs_error_choices(&self, starts_at_error: bool) -> bool {
        self.reads_error_value() && (starts_at_error || self.error_flow().reaches_error)
    }

    fn error_flow(&self) -> ErrorFlow {
        let mut flow = ErrorFlow::default();
        for step in &self.steps {
            match step {
                // A shared target can also be reached through a member or
                // property, or backwards from the required trait.
                Step::Recursive(arg, _) => {
                    flow.branches = arg.needs_error_choices(flow.reaches_error);
                    flow.reaches_error = true;
                }
                Step::Neighbor(..) | Step::Closure | Step::TopDown(_) => {
                    flow.reaches_error = true;
                }
                Step::Test(args) => {
                    flow.reaches_error |= args
                        .iter()
                        .any(|arg| arg.selector.error_flow().reaches_error);
                }
                Step::In(arg) | Step::Not(arg) => {
                    flow.reaches_error |= arg.selector.error_flow().reaches_error;
                }
                Step::Root(_, arg, _) => {
                    // A root resets the vertex, but reaching it may still
                    // depend on the error value tested by its prefix.
                    let root = arg.error_flow();
                    flow.branches = root.branches;
                    flow.reaches_error |= root.reaches_error;
                }
                Step::Union(args) => {
                    let arms = ErrorFlow::union(args);
                    flow.branches = flow.reaches_error || arms.branches;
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

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ErrorEvidence {
    Ordinary,
    // Probe optional traits on reached suppliers, retaining ordinary
    // client/server convergence on independent error paths.
    MixinPossible,
    Definite,
    Possible,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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

type ErrorState = (usize, Option<&'static str>);
type States = BTreeSet<ErrorState>;
type Results = BTreeMap<ErrorState, Output>;

// Local recursive filters preserve the assumed value. Give each assumption
// its own range above the ordinary vertices in the shared frontier algorithm.
fn frontier_index(vertices: usize, (i, value): ErrorState) -> usize {
    i + vertices
        * match value {
            Some("client") => 1,
            Some(_) => 2,
            None => 0,
        }
}

// Build the reachable states forward, then feed final outputs back through
// the same branches. Union arms share both their input and their suffix.
enum Layer {
    Paths(Vec<(ErrorState, Vec<ErrorState>)>),
    Predicates(BTreeMap<ErrorState, Vec<(ErrorState, Witness)>>, Evidence),
    Choices(States, Evidence, VertexLayout),
    Union(Vec<Vec<Self>>),
    Root(Seed, States, States),
    Recursive(Rc<Recursion>, OnceCell<States>),
}

// One forward construction per selector position and starting frontier.
// The table lives only while building the current layer graph.
type Plans = BTreeMap<(usize, Rc<States>), Rc<Recursion>>;

struct Recursion {
    inputs: Rc<States>,
    ends: States,
    rounds: Vec<Vec<Layer>>,
    has_choices: bool,
    recent: RefCell<Vec<(Results, Results)>>,
}

impl Recursion {
    fn resolve(&self, suffix: &Results, goal: Goal) -> Results {
        // Other union arms can add unrelated exits. Only this plan's exits
        // affect its answer. Keep the initial and updated continuations of
        // a cycle without retaining every intermediate fixed point.
        let exits: Results = self.ends.iter().map(|&s| (s, suffix[&s].clone())).collect();
        let mut recent = self.recent.borrow_mut();
        if let Some((_, result)) = recent.iter().find(|(key, _)| *key == exits) {
            return result.clone();
        }
        let result = self.closure(&exits, goal, &States::new());
        if recent.len() == 2 {
            drop(recent.remove(0));
        }
        recent.push((exits, result.clone()));
        result
    }

    fn aggregate(&self, suffix: &Results, goal: Goal) -> Output {
        if !self.has_choices {
            return Output::union(self.ends.iter().map(|state| suffix[state].clone()));
        }
        // Every unconditionally reached state can continue independently.
        // Collect its one-step answers directly instead of copying an entire
        // chain's suffix back to each predecessor.
        Output::union(self.closure(suffix, goal, &self.inputs).into_values())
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
    fn closure(&self, suffix: &Results, goal: Goal, independent: &States) -> Results {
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
                let paths = Layer::resolve(round, &exits, goal, &mut ErrorCache::default());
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
                        let next = Output::union([exit.clone(), previous.clone()].into_iter())
                            .complete(goal, &mut ErrorCache::default());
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
                Self::Predicates(filters, _) => filters
                    .iter()
                    .filter(|(state, _)| inputs.contains(state))
                    .flat_map(|(_, paths)| paths)
                    .filter_map(|(end, witness)| matches!(witness, Witness::Pass).then_some(*end))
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
                plan.aggregate(resolved.as_ref().unwrap_or(suffix), goal)
            }
            [Self::Union(arms), tail @ ..] => {
                let resolved = (!tail.is_empty()).then(|| Self::resolve(tail, suffix, goal, cache));
                let outputs = resolved.as_ref().unwrap_or(suffix);
                Output::union(
                    arms.iter()
                        .map(|arm| Self::aggregate(arm, outputs, goal, cache)),
                )
                .complete(goal, cache)
            }
            _ => Output::union(Self::resolve(layers, suffix, goal, cache).into_values()),
        };
        if let Some(root) = outer_root {
            cache.root(root, || output)
        } else {
            output
        }
    }

    fn has_choices(&self) -> bool {
        match self {
            Self::Choices(..) => true,
            Self::Predicates(filters, _) => filters
                .values()
                .flatten()
                .any(|(_, w)| matches!(w, Witness::Conditional(_))),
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
                    Some(starts) if !starts.is_empty() => plan.closure(outputs, goal, starts),
                    _ => plan.resolve(outputs, goal),
                },
                Self::Predicates(filters, evidence) => filters
                    .iter()
                    .map(|(state, paths)| {
                        let output = Output::union(
                            paths
                                .iter()
                                .map(|(end, witness)| witness.apply(&outputs[end], *evidence)),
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
                            let choice = (state.0, Some(value));
                            let mut output = outputs[&choice].clone();
                            // A local filter may split a fresh recursive exit.
                            // Release only this split so the suffix can test
                            // the endpoint under its enclosing assumption.
                            let assumed = frontier_index(layout.span(), choice);
                            if output.local.contains(&assumed) {
                                let local = Rc::make_mut(&mut output.local);
                                let _ = local.remove(&assumed);
                                let _ = local.insert(state.0);
                            }
                            output
                        };
                        let client = branch("client");
                        let server = branch("server");
                        let output = Output::choose(
                            layout.origin(state.0),
                            [client, server],
                            goal,
                            cache,
                            *evidence,
                        );
                        (state, output)
                    })
                    .collect(),
            });
        }
        resolved.unwrap_or_default()
    }
}

// A conditional match gates the suffix on one of its endpoint pins.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Witness {
    Pass,
    Fail,
    Conditional(Rc<Vec<(usize, usize)>>),
}

impl Witness {
    fn from_output(output: &Output, goal: Goal) -> Self {
        if goal.satisfied(output) {
            return Self::Pass;
        }
        let mut pins = Vec::new();
        if let Some(paths) = &output.pending {
            for (&id, pair) in paths.iter() {
                match pair.each_ref().map(|branch| goal.satisfied(branch)) {
                    [true, true] => return Self::Pass,
                    [true, false] => pins.push((id, 0)),
                    [false, true] => pins.push((id, 1)),
                    [false, false] => {}
                }
            }
        }
        if pins.is_empty() {
            Self::Fail
        } else {
            Self::Conditional(Rc::new(pins))
        }
    }

    fn under(self, (id, value): ErrorState) -> Self {
        if let (Some(value), Self::Conditional(pins)) = (value, &self)
            && let Ok(index) = pins.binary_search_by_key(&id, |pin| pin.0)
        {
            if pins[index].1 == usize::from(value == "server") {
                return Self::Pass;
            }
            if pins.len() == 1 {
                return Self::Fail;
            }
            let mut remaining = (**pins).clone();
            let _ = remaining.remove(index);
            return Self::Conditional(Rc::new(remaining));
        }
        self
    }

    fn negate(self, mode: Evidence) -> Self {
        match self {
            Self::Fail => Self::Pass,
            Self::Conditional(pins) if pins.len() == 1 => {
                let (id, value) = pins[0];
                Self::Conditional(Rc::new(vec![(id, 1 - value)]))
            }
            // Negating several alternatives needs a conjunction. It is
            // possible, but no single endpoint proves it.
            Self::Conditional(_) if mode.allows_unknown_errors() => Self::Pass,
            Self::Pass | Self::Conditional(_) => Self::Fail,
        }
    }

    fn and(self, other: Self, mode: Evidence) -> Self {
        match (self, other) {
            (Self::Fail, _) | (_, Self::Fail) => Self::Fail,
            (Self::Pass, value) | (value, Self::Pass) => value,
            (Self::Conditional(a), Self::Conditional(b)) => {
                let pins: Vec<_> = a
                    .iter()
                    .filter(|pin| b.binary_search(pin).is_ok())
                    .copied()
                    .collect();
                if !pins.is_empty() {
                    Self::Conditional(Rc::new(pins))
                } else if mode.allows_unknown_errors()
                    && (a.len() > 1 || b.len() > 1 || a[0].0 != b[0].0)
                {
                    Self::Pass
                } else {
                    Self::Fail
                }
            }
        }
    }

    fn apply(&self, output: &Output, evidence: Evidence) -> Output {
        match self {
            Self::Pass => output.clone(),
            Self::Fail => Output::default(),
            Self::Conditional(pins) => {
                let paths = pins
                    .iter()
                    .map(|&(id, value)| {
                        let mut pair = [Output::default(), Output::default()];
                        pair[value] = output.clone().assuming(id, value, evidence);
                        (id, pair)
                    })
                    .collect();
                Output {
                    pending: Some(Rc::new(paths)),
                    ..Output::default()
                }
            }
        }
    }
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Projection {
    Input(ErrorState),
    Membership(ErrorState, usize, Option<(usize, usize)>),
    Gates(Vec<bool>),
}

impl Projection {
    fn input(state: ErrorState, goal: Goal) -> Self {
        match goal {
            Goal::Contains(target) => Self::Membership(state, target, None),
            Goal::ContainsShape(target, start, end) => {
                Self::Membership(state, target, Some((start, end)))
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
            .entry((Projection::input((i, None), goal), evidence.index()))
            .or_insert_with(|| {
                if evidence.probes_mixins() {
                    return matches!(
                        self.witness(graph, (i, None), goal, evidence),
                        Witness::Pass
                    );
                }
                if graph.has_missing_errors
                    && self.selector.reads_error_value()
                    && self.selector.error_flow().branches
                {
                    let mode = Evidence {
                        errors: ErrorEvidence::Definite,
                        ..evidence
                    };
                    return matches!(self.witness(graph, (i, None), goal, mode), Witness::Pass);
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
            && self.selector.reads_traits();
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
                let definite = Evidence {
                    errors: ErrorEvidence::Definite,
                    ..evidence
                };
                let possible = Evidence {
                    errors: ErrorEvidence::Possible,
                    ..evidence
                };
                if matches!(self.witness(graph, state, goal, definite), Witness::Pass) {
                    Some(true)
                } else if !matches!(self.witness(graph, state, goal, possible), Witness::Fail) {
                    None
                } else {
                    Some(false)
                }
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
                .presence_gates(graph, state.0, evidence, &mut gates, false)
        {
            Projection::Gates(gates)
        } else {
            Projection::input(state, goal)
        };
        self.witnesses
            .borrow_mut()
            .entry((key, evidence.index()))
            .or_insert_with(|| {
                let output = self.resolve(graph, state, goal, evidence);
                Witness::from_output(&output, goal)
            })
            .clone()
            .under((graph.origin(state.0), state.1))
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
    fn select(
        &self,
        selector: &Selector<'_>,
        mut current: Rc<Matches>,
        evidence: Evidence,
    ) -> Rc<Matches> {
        let (stream, tail) = selector.steps.split_at(selector.stream_len);
        if !stream.is_empty() {
            // Complementary emissions can converge in the read-only suffix.
            if evidence == Evidence::ORDINARY
                && self.has_missing_errors
                && stream.iter().any(Step::is_conditional_producer)
            {
                return variables::guaranteed_outputs(self, &selector.steps, &current);
            }
            let probe = (evidence != Evidence::ORDINARY).then_some(evidence);
            current = Rc::new(variables::evaluate(self, stream, &current, probe));
        }
        self.apply_steps(tail, current, evidence)
    }

    fn predicate_goal(&self, index: usize, membership: bool) -> Goal {
        if !membership {
            return Goal::Exists;
        }
        let origin = self.origin(index);
        if self.has_scopes() && self.vertex(origin).kind != "service" {
            let views = self.scope_views(origin);
            Goal::ContainsShape(origin, views.start, views.end)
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
            let layered = self.has_missing_errors && step.needs_error_layers();
            if layered || (self.has_missing_errors && matches!(step, Step::Union(_))) {
                let recover = |starts: &Matches| {
                    self.error_suffix(starts, &steps[index..], goal, selector, evidence)
                };
                if layered {
                    let output = recover(&current);
                    current = output.local;
                    fixed.extend(output.fixed);
                    break;
                }
                let errors: Matches = current
                    .range(self.root_count..)
                    .filter(|&&i| self.vertex(i).requires_error())
                    .copied()
                    .collect();
                if !errors.is_empty() {
                    for i in &errors {
                        let _ = Rc::make_mut(&mut current).remove(i);
                    }
                    let output = recover(&errors);
                    recovered = Output::union([recovered, output].into_iter());
                    if goal.satisfied(&recovered) || current.is_empty() {
                        break;
                    }
                }
            }
            let tail = &steps[index + 1..];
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
                    if matches!(goal, Goal::Exists) {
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

    fn targets(&self, selector: &Selector<'_>, applications: &[(&str, &str)]) -> Rc<Matches> {
        // Filters preserve their inputs. Traversals can select a target from
        // an unrelated starting shape and must start with the whole graph.
        let targets = if selector.steps.iter().all(Step::is_filter) {
            let candidates = applications
                .iter()
                .filter_map(|&(target, _)| self.ids.get(target).copied())
                .collect();
            self.select(selector, Rc::new(candidates), Evidence::ORDINARY)
        } else {
            self.all(selector, Evidence::ORDINARY)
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
                graph.nodes_mut()[i].kind = kind;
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
        let states = starts.iter().map(|&i| (i, None)).collect();
        self.resolve_errors(
            states,
            steps,
            goal,
            evidence,
            selector
                .filter(|_| evidence.errors == ErrorEvidence::Ordinary)
                .map(|s| &s.error_continuations[evidence.edge_index()]),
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
        let layers =
            self.error_layers(&mut states, steps, evidence, &cache.roots, goal, &mut plans);
        // Track guaranteed inputs through the shared suffix once. A later
        // split or nested union must not turn them into per-choice queries.
        if !plans.is_empty() {
            drop(Layer::unconditional(&layers, &starts, Some(cache)));
        }
        Self::union_states(states, &layers, goal, cache, |state| state.0)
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
        value.is_none() && self.vertex(i).requires_error()
    }

    fn split_errors(&self, states: &mut States, evidence: Evidence, layers: &mut Vec<Layer>) {
        if states.iter().any(|&s| self.is_fresh_error(s)) {
            let inputs = std::mem::take(states);
            for &state in &inputs {
                if self.is_fresh_error(state) {
                    states.extend([(state.0, Some("client")), (state.0, Some("server"))]);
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
        plans: &mut Plans,
    ) -> Rc<Recursion> {
        let inputs = Rc::new(inputs);
        let key = (
            arg.error_continuations[evidence.edge_index()]
                .borrow()
                .position,
            Rc::clone(&inputs),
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
                Goal::Set,
                plans,
            );
            // Stopping here and continuing must use the same choice.
            self.split_errors(&mut pending, evidence, &mut round);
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
        final_goal: Goal,
        plans: &mut Plans,
    ) -> Vec<Layer> {
        let mut layers = Vec::new();
        for (index, step) in steps.iter().enumerate() {
            if states.is_empty() {
                break;
            }
            let goal = if index + 1 == steps.len() {
                final_goal
            } else {
                Goal::Set
            };
            // A positive closure has a witness iff its first step does.
            // Keep each choice's witness and shared roots in the same layers.
            if let Step::Recursive(arg, _) = step
                && arg.stream_len == 0
                && matches!(goal, Goal::Exists)
            {
                layers.extend(self.error_layers(states, &arg.steps, evidence, fixed, goal, plans));
                continue;
            }
            if let Step::Root(root, arg, cache) = step {
                let root = Seed::Root(*root);
                let inputs = std::mem::take(states);
                if fixed.contains_key(&root) {
                    layers.push(Layer::Root(root, inputs, States::new()));
                } else if arg.stream_len == 0 {
                    // Ordinary root seeds can negate an uncertain match.
                    // Share the entire continuation under this evidence instead.
                    states.extend(self.root_starts().map(|i| (i, None)));
                    layers.push(Layer::Root(root, inputs, states.clone()));
                    layers.extend(
                        self.error_layers(states, &arg.steps, evidence, fixed, goal, plans),
                    );
                } else {
                    let seeds = self.root_seeds(arg, cache, evidence);
                    states.extend(seeds.iter().map(|&i| (i, None)));
                    layers.push(Layer::Root(root, inputs, states.clone()));
                }
                continue;
            }
            self.split_errors(states, evidence, &mut layers);
            let inputs = std::mem::take(states);
            // Possible paths need the same pinned transitions and suffix
            // as definite ones. A vertex-only frontier loses their guards.
            if let Step::Recursive(arg, _) = step
                && arg.needs_error_choices(false)
            {
                let plan = self.recursive_plan(inputs, arg, evidence, plans);
                states.extend(plan.ends.iter().copied());
                layers.push(Layer::Recursive(plan, OnceCell::new()));
            } else if let Step::Union(args) = step
                && !args.is_empty()
            {
                let mut arms = Vec::new();
                for arg in args {
                    let mut arm = inputs.clone();
                    arms.push(
                        self.error_layers(&mut arm, &arg.steps, evidence, fixed, goal, plans),
                    );
                    states.append(&mut arm);
                }
                layers.push(Layer::Union(arms));
            } else {
                layers.push(self.error_paths(inputs, states, step, evidence, fixed));
            }
        }
        layers
    }

    fn error_paths(
        &self,
        inputs: States,
        states: &mut States,
        step: &Step<'_>,
        evidence: Evidence,
        fixed: &RootAnswers,
    ) -> Layer {
        let guarded = match step {
            Step::TopDown(_) => true,
            _ => step
                .graph_predicate()
                .is_some_and(|arg| arg.selector.needs_error_choices(false)),
        };
        if guarded {
            let filters = inputs
                .into_iter()
                .map(|state| {
                    let paths = self.guarded_paths(step, state, evidence);
                    states.extend(paths.iter().map(|&(end, _)| end));
                    (state, paths)
                })
                .collect();
            return Layer::Predicates(filters, evidence);
        }
        let mut paths = Vec::new();
        let mut roots = BTreeMap::new();
        for state in inputs {
            let path: Vec<_> = if step.is_single_filter() {
                let matched = if evidence.is_ordinary() && state.1.is_none() {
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
    ) -> Vec<(ErrorState, Witness)> {
        let mode = if evidence.is_ordinary() && !evidence.probes_mixins() && state.1.is_some() {
            Evidence {
                errors: ErrorEvidence::Definite,
                ..evidence
            }
        } else {
            evidence
        };
        let witness = match step {
            Step::TopDown(args) => {
                let evidence = if mode.is_ordinary()
                    && !mode.probes_mixins()
                    && args.iter().any(|arg| arg.selector.reads_error_value())
                {
                    Evidence {
                        errors: ErrorEvidence::Definite,
                        ..mode
                    }
                } else {
                    mode
                };
                return self.guarded_top_down(args, state.0, evidence);
            }
            Step::Test(args) => args[0].witness(self, state, Goal::Exists, mode),
            Step::In(arg) => arg.witness(self, state, self.predicate_goal(state.0, true), mode),
            Step::Not(arg) => self.predicate_witness(arg, state, mode, true),
            _ => Witness::Fail,
        };
        if matches!(witness, Witness::Fail) {
            Vec::new()
        } else {
            vec![(state, witness)]
        }
    }

    fn frontier_state(&self, index: usize) -> ErrorState {
        let count = self.vertex_layout().span();
        (
            index % count,
            [None, Some("client"), Some("server")][index / count],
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
            let mut states = current.iter().map(|&i| self.frontier_state(i)).collect();
            let mut steps = steps.borrow_mut();
            let layers = self.error_layers(
                &mut states,
                &arg.steps,
                evidence,
                &steps.roots,
                goal,
                &mut Plans::new(),
            );
            Self::union_states(states, &layers, goal, &mut steps, |state| {
                frontier_index(self.vertex_layout().span(), state)
            })
        };
        cache.layered[evidence.index()].search(
            Rc::new(Matches::from([frontier_index(
                self.vertex_layout().span(),
                start,
            )])),
            Goal::Set,
            self.nodes.len(),
            advance,
        )
    }

    fn error_filter(&self, state: ErrorState, step: &Step<'_>, evidence: Evidence) -> Option<bool> {
        let node = self.vertex(state.0);
        match step {
            Step::Type(name) => Some(is_kind(node.kind, name)),
            Step::Attribute(attr) => match state.1 {
                Some(value) => attr.matches_error(node, value),
                None => attribute::alternatives(None, |scope| attr.matches_shape(node, scope)),
            },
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
            let mut choices = ["client", "server"]
                .into_iter()
                .map(|value| self.error_filter((i, Some(value)), step, evidence));
            return if evidence.allows_unknown_errors() {
                choices.any(|choice| choice != Some(false))
            } else {
                choices.all(|choice| choice == Some(true))
            };
        }
        match step {
            Step::Type(name) => is_kind(node.kind, name),
            Step::Attribute(_) if node.eligible_traits.is_some() => self
                .error_filter((i, None), step, evidence)
                .unwrap_or(evidence.allows_inherited_traits()),
            Step::Attribute(attr) => attr.matches(node, None),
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
        let incoming = node.edges(!reverse);
        // `bound` always walks from resource to owner. Probe the owner's
        // outgoing resource edges even for a forward selector.
        let children = if labels.contains(&"bound") {
            node.edges(false)
        } else {
            &[]
        };
        let mut budget = incoming.len() + children.len();
        for &i in starts {
            let source = &self.nodes[i];
            let extra = if !reverse && labels.contains(&"bound") {
                source.edges(true).len()
            } else {
                0
            };
            let Some(left) = budget.checked_sub(source.edges(reverse).len() + extra + 1) else {
                return incoming.iter().any(|&(label, j)| {
                    starts.contains(&j)
                        && graph::is_selected_label(self.nodes[j].kind, label, labels)
                        && self.edge_is_evidence(j, label, target, reverse, evidence)
                }) || children.iter().any(|&(label, j)| {
                    label == "resource"
                        && self.nodes[j].kind == "resource"
                        && starts.contains(&j)
                        && self.edge_is_evidence(target, label, j, false, evidence)
                });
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
            Step::Attribute(_) | Step::Test(_) | Step::Not(_) | Step::In(_) => {
                Rc::make_mut(&mut current).retain(|&i| self.matches_filter(step, i, evidence));
            }
            Step::Store(..) | Step::Get(_) => unreachable!("evaluated per path"),
            Step::Neighbor(reverse, labels) => {
                let neighbors = current
                    .iter()
                    .flat_map(|&i| self.neighbors(i, *reverse, labels, evidence));
                current = Rc::new(match goal {
                    Goal::Contains(i) => self
                        .has_neighbor(&current, *reverse, labels, i, evidence)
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
            Step::Root(root, arg, cache) => {
                let seed = self.root_seeds(arg, cache, evidence);
                if !seed.is_empty() {
                    drop(fixed.insert(Seed::Root(*root), Rc::clone(seed)));
                }
                current = Rc::default();
            }
            Step::Recursive(arg, cache) => {
                return cache.ordinary[evidence.index()].search(
                    current,
                    goal,
                    self.nodes.len(),
                    |starts, goal| self.evaluate(arg, starts, goal, evidence),
                );
            }
            Step::TopDown(args) => {
                current = Rc::new(self.top_down(args, &current, evidence, |arg, i, exclude| {
                    if exclude {
                        !arg.excludes(self, i, evidence)
                    } else {
                        arg.test(self, i, false, evidence)
                    }
                }));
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
            let starts = self.root_starts();
            if arg.stream_len == 0 {
                self.resolve_errors(
                    starts.map(|i| (i, None)).collect(),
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
        self.select(selector, Rc::new(self.root_starts().collect()), evidence)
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
            arg.witness(self, state, Goal::Exists, bound).negate(mode)
        } else {
            arg.witness(self, state, Goal::Exists, bound)
        }
    }

    fn guarded_top_down(
        &self,
        args: &[Predicate<'_>],
        start: usize,
        evidence: Evidence,
    ) -> Vec<(ErrorState, Witness)> {
        let mut pending = vec![(start, Witness::Fail)];
        let mut visited = BTreeSet::new();
        let mut result = Vec::new();
        while let Some((i, inherited)) = pending.pop() {
            let node = self.vertex(i);
            if !is_kind(node.kind, "serviceType") || !visited.insert((i, inherited.clone())) {
                continue;
            }
            let mut matched = match inherited {
                Witness::Fail => self.predicate_witness(&args[0], (i, None), evidence, false),
                Witness::Conditional(_) => {
                    // A child can qualify independently of its inherited witness.
                    pending.push((i, Witness::Fail));
                    inherited
                }
                Witness::Pass => inherited,
            };
            if !matches!(matched, Witness::Fail)
                && let Some(arg) = args.get(1)
            {
                matched = matched.and(
                    self.predicate_witness(arg, (i, None), evidence, true),
                    evidence,
                );
            }
            if !matches!(matched, Witness::Fail) {
                result.push(((i, None), matched.clone()));
            }
            pending.extend(
                self.neighbors(i, false, &["resource", "operation"], evidence)
                    .map(|next| (next, matched.clone())),
            );
        }
        result
    }

    fn top_down(
        &self,
        args: &[Predicate<'_>],
        current: &Matches,
        evidence: Evidence,
        test: impl Fn(&Predicate<'_>, usize, bool) -> bool,
    ) -> Matches {
        let mut output = Matches::new();
        let mut expanded = BTreeSet::new();
        let share = !self.has_scopes() && current.len() > 1;
        for &start in current {
            let mut walk = Walk::new(start);
            while let Some((i, ())) = walk.top_down(
                self,
                evidence,
                |i, inherited| {
                    ((inherited.is_some() || test(&args[0], i, false))
                        && !args.get(1).is_some_and(|arg| test(arg, i, true)))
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
        service: Option<&str>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let recovery = Recovery {
            service,
            settled_traits: &sources.settled_traits,
            missing_errors: &sources.io_uses.missing_errors,
            member_target_failures: &sources.member_target_failures,
            unavailable_mixins: &sources
                .defaults
                .incomplete_mixins
                .iter()
                .map(String::as_str)
                .collect(),
        };
        self.check_recovered_selectors(&recovery, |target, id, kind| {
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
                && site.is_some_and(|origin| sources.defaults.checked_at(target, origin).is_some())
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

    fn check_recovered_selectors<E>(
        &self,
        recovery: &Recovery<'_>,
        mut report: impl FnMut(&str, &str, DiagnosticKind) -> Result<(), E>,
    ) -> Result<(), E> {
        let Some(service) = recovery.service else {
            return self.visit_selectors(Some(recovery), report);
        };
        let mut original = Vec::new();
        let mut failed = BTreeSet::new();
        let mut malformed = BTreeSet::new();
        self.visit_selectors(Some(recovery), |target, id, kind| {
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
        Ok(())
    }

    fn visit_selectors<'a, E>(
        &'a self,
        recovery: Option<&Recovery<'_>>,
        mut report: impl FnMut(&'a str, &'a str, DiagnosticKind) -> Result<(), E>,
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
        let stripped = OnceCell::new();
        let incomplete = OnceCell::new();
        let stripped_incomplete = OnceCell::new();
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
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{Evidence, Goal, Graph, Model, Predicate, References, Witness, constraint, parser};
    use crate::{ResolvedOperation, ResolvedShape};
    use std::collections::BTreeMap;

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
        let state = (owner, None);
        let predicate = Predicate::new(
            parser::parse(":root(operation -[error]-> [trait|error=client])").unwrap(),
        );

        assert!(
            matches!(predicate.witness(&graph, state, Goal::Exists, upper), Witness::Conditional(pins)
            if pins.as_slice() == [(error, 0)])
        );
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
}
