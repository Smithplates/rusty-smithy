//! Trait targets are the *outputs* of selectors over the complete model.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque, btree_map::Entry};
use std::rc::Rc;

use crate::aggregate::STRING_TARGET_KINDS;
use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue, Model, Traits,
    ValidationSources, defaults, indexes,
};
use graph::{Graph, Vertex};

mod attribute;
mod graph;
mod parser;
mod variables;

const TRAIT: &str = "smithy.api#trait";
type Matches = BTreeSet<usize>;

fn union_outputs(outputs: impl Iterator<Item = Rc<Matches>>) -> Rc<Matches> {
    let mut outputs = outputs.filter(|set| !set.is_empty());
    let mut combined = outputs.next().unwrap_or_default();
    for output in outputs {
        Rc::make_mut(&mut combined).extend(output.iter().copied());
    }
    combined
}

// Each :root has a unique source position and a single continuation in
// each enclosing selector. Caches belong to one parse on one graph.
type Fixed = BTreeMap<usize, Rc<Matches>>;
type Cache = RefCell<Fixed>;

struct Selector<'a> {
    steps: Vec<Step<'a>>,
    // Stream through the last binding access. Only the remaining steps
    // distribute over sets and can share rooted continuations.
    stream_len: usize,
    continuations: Cache,
    error_continuations: Cache,
    choices: RefCell<BTreeMap<(usize, &'static str), Choice>>,
}

#[derive(Clone, Default)]
struct Output {
    local: Rc<Matches>,
    fixed: Fixed,
}

impl Output {
    fn union(outputs: impl Iterator<Item = Self>) -> Self {
        let mut fixed = Fixed::new();
        let local = union_outputs(outputs.map(|output| {
            fixed.extend(output.fixed);
            output.local
        }));
        Self { local, fixed }
    }

    // Factor out common roots before intersecting the remaining paths.
    // A local witness in one arm can also belong to a root in the other.
    fn common(mut self, mut other: Self, goal: Goal) -> Self {
        if matches!(goal, Goal::Exists) {
            return if goal.satisfied(&other) {
                self
            } else {
                Self::default()
            };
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
        if !self.fixed.is_empty() && other.fixed.is_empty() {
            std::mem::swap(&mut self, &mut other);
        }
        let mut local = self.collect();
        Rc::make_mut(&mut local).retain(|&i| Goal::Contains(i).satisfied(&other));
        Self { local, fixed }
    }

    fn collect(self) -> Rc<Matches> {
        union_outputs(std::iter::once(self.local).chain(self.fixed.into_values()))
    }
}

#[derive(Default)]
struct RecursiveCache {
    closures: Cache,
    filtered: Cache,
    local: RefCell<Frontiers>,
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
    Not(Predicate<'a>),
    In(Predicate<'a>),
    Root(usize, Selector<'a>, RootCache),
    Recursive(Selector<'a>, RecursiveCache),
    TopDown(Vec<Predicate<'a>>),
}

// An unknown arm cannot prove a match or its negation. A true alternative
// decides a union; a false filter decides a sequence.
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
    fn needs_error_layers(&self) -> bool {
        match self {
            Self::Union(args) => args.iter().any(|arg| arg.error_flow().branches),
            Self::Root(_, arg, _) => arg.error_flow().branches,
            _ => false,
        }
    }

    fn is_simple_filter(&self) -> bool {
        matches!(self, Self::Type(_) | Self::Attribute(_))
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
            Self::Union(args) => args.iter().all(Selector::is_local),
            Self::Test(args) => args.iter().all(|arg| arg.selector.is_local()),
            Self::Not(arg) | Self::In(arg) => arg.selector.is_local(),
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
            Self::Not(arg) if arg.selector.is_local() => {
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
    fn is_local(&self) -> bool {
        self.steps.iter().all(Step::is_local)
    }

    fn local_match(&self, node: &Vertex<'_>, error: attribute::Scope<'_>) -> Option<bool> {
        local_result(
            self.steps.iter().map(|step| step.local_match(node, error)),
            false,
        )
    }
}

// Root starts on resolved vertices. A nested union only needs its enclosing
// suffix if a traversal can bring an unresolved error to that union.
#[derive(Default)]
struct ErrorFlow {
    reaches_error: bool,
    branches: bool,
}

impl Selector<'_> {
    fn error_flow(&self) -> ErrorFlow {
        let mut flow = ErrorFlow::default();
        for step in &self.steps {
            match step {
                Step::Neighbor(reverse, labels) => {
                    flow.reaches_error =
                        !reverse && (labels.is_empty() || labels.contains(&"error"));
                }
                Step::Closure | Step::Recursive(..) | Step::TopDown(_) => flow.reaches_error = true,
                Step::Root(_, arg, _) => flow = arg.error_flow(),
                Step::Union(args) => {
                    flow.branches = flow.reaches_error;
                    for arg in args {
                        let arm = arg.error_flow();
                        flow.branches |= arm.branches;
                        flow.reaches_error |= arm.reaches_error;
                    }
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

// Only paths that have not traversed an edge still use the assumed error
// value. A traversal through an unknown filter cannot prove either polarity.
#[derive(Clone)]
struct Choice {
    local: Option<bool>,
    reached: Matches,
    uncertain: Matches,
}

impl Choice {
    fn test(&self, goal: Goal) -> Option<bool> {
        if goal.accepts(&self.reached) || self.local == Some(true) {
            Some(true)
        } else if goal.accepts(&self.uncertain) {
            None
        } else {
            self.local
        }
    }
}

type ErrorState = (usize, Option<&'static str>);
type States = BTreeSet<ErrorState>;
type Results = BTreeMap<ErrorState, Output>;

// Build the reachable states forward, then feed final outputs back through
// the same branches. Union arms share both their input and their suffix.
enum Layer {
    Paths(Vec<(ErrorState, Vec<ErrorState>)>),
    Choices(States),
    Union(Vec<Vec<Self>>),
    Root(usize, States, States),
}

impl Layer {
    fn resolve(layers: &[Self], suffix: &Results, goal: Goal, cache: &mut Fixed) -> Results {
        let mut resolved = None;
        for layer in layers.iter().rev() {
            let outputs = resolved.as_ref().unwrap_or(suffix);
            resolved = Some(match layer {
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
                    let shared = cache.entry(*root).or_insert_with(|| {
                        Output::union(seeds.iter().map(|state| outputs[state].clone())).collect()
                    });
                    let fixed = Fixed::from([(*root, Rc::clone(shared))]);
                    inputs
                        .iter()
                        .map(|&state| {
                            (
                                state,
                                Output {
                                    local: Rc::default(),
                                    fixed: fixed.clone(),
                                },
                            )
                        })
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
                    combined
                }
                Self::Choices(states) => states
                    .iter()
                    .map(|&state| {
                        if let Some(output) = outputs.get(&state) {
                            return (state, output.clone());
                        }
                        let client = outputs[&(state.0, Some("client"))].clone();
                        let server = outputs[&(state.0, Some("server"))].clone();
                        (state, client.common(server, goal))
                    })
                    .collect(),
            });
        }
        resolved.unwrap_or_default()
    }
}

struct ErrorChoice<'a, 'm> {
    graph: &'a Graph<'m>,
    i: usize,
    value: &'static str,
}

impl ErrorChoice<'_, '_> {
    fn select(&self, selector: &Selector<'_>) -> Choice {
        selector
            .choices
            .borrow_mut()
            .entry((self.i, self.value))
            .or_insert_with(|| self.evaluate(&selector.steps))
            .clone()
    }

    fn evaluate(&self, steps: &[Step<'_>]) -> Choice {
        let mut result = Choice {
            local: Some(true),
            reached: Matches::new(),
            uncertain: Matches::new(),
        };
        for (index, step) in steps.iter().enumerate() {
            if result.local == Some(false) {
                break;
            }
            let mut reached = Matches::new();
            let mut uncertain = Matches::new();
            let local = self.advance(step, &mut reached, &mut uncertain);
            // Finish each traversed path on the ordinary graph, even if it
            // returns to this vertex. Other missing errors are independent.
            let tail = &steps[index + 1..];
            if result.local.is_none() {
                uncertain.append(&mut reached);
            }
            for (starts, output) in [
                (reached, &mut result.reached),
                (uncertain, &mut result.uncertain),
            ] {
                if !starts.is_empty() {
                    output.extend(
                        self.graph
                            .apply_steps(tail, Rc::new(starts))
                            .iter()
                            .copied(),
                    );
                }
            }
            result.local = local_result([result.local, local].into_iter(), false);
        }
        result
    }

    fn advance(
        &self,
        step: &Step<'_>,
        reached: &mut Matches,
        uncertain: &mut Matches,
    ) -> Option<bool> {
        let node = &self.graph.nodes[self.i];
        let test = |arg: &Predicate<'_>, goal| self.select(&arg.selector).test(goal);
        match step {
            Step::Type(name) => Some(is_kind(node.kind, name)),
            Step::Attribute(attr) => attr.matches_error(node, self.value),
            Step::Union(args) => {
                let mut local = Some(false);
                for arg in args {
                    let arm = self.select(arg);
                    reached.extend(arm.reached);
                    uncertain.extend(arm.uncertain);
                    local = local_result([local, arm.local].into_iter(), true);
                }
                local
            }
            Step::Test(args) => local_result(args.iter().map(|arg| test(arg, Goal::Exists)), true),
            Step::Not(arg) => test(arg, Goal::Exists).map(|value| !value),
            Step::In(arg) => test(arg, Goal::Contains(self.i)),
            _ => {
                let starts = Rc::new(Matches::from([self.i]));
                reached.extend(
                    self.graph
                        .advance_graph(step, starts, Goal::Set)
                        .collect()
                        .iter()
                        .copied(),
                );
                Some(false)
            }
        }
    }
}

// Nested predicates can revisit the same vertex along many paths.
struct Predicate<'a> {
    selector: Selector<'a>,
    // Keep only the latest binding generation for each input.
    results: RefCell<BTreeMap<usize, (usize, bool)>>,
}

impl<'a> Predicate<'a> {
    fn new(selector: Selector<'a>) -> Self {
        Self {
            selector,
            results: RefCell::default(),
        }
    }

    fn test(&self, graph: &Graph<'_>, i: usize, membership: bool) -> bool {
        self.cached(i, 0, || {
            let goal = Goal::predicate(i, membership);
            let output = graph.evaluate(&self.selector, Rc::new(Matches::from([i])), goal);
            (goal.satisfied(&output), true)
        })
    }

    fn cached(&self, i: usize, generation: usize, evaluate: impl FnOnce() -> (bool, bool)) -> bool {
        if let Some(&(previous, result)) = self.results.borrow().get(&i)
            && previous == generation
        {
            return result;
        }
        let (result, reusable) = evaluate();
        if reusable {
            let _ = self.results.borrow_mut().insert(i, (generation, result));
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
    fn select(&self, selector: &Selector<'_>, mut current: Rc<Matches>) -> Rc<Matches> {
        let (stream, tail) = selector.steps.split_at(selector.stream_len);
        if !stream.is_empty() {
            current = Rc::new(variables::evaluate(self, stream, &current));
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
            if self.has_missing_errors && matches!(step, Step::Union(_) | Step::Root(..)) {
                let recover =
                    |starts: &Matches| self.error_suffix(starts, &steps[index..], goal, selector);
                if step.needs_error_layers() {
                    let output = recover(&current);
                    current = output.local;
                    fixed.extend(output.fixed);
                    break;
                }
                let errors: Matches = current
                    .range(self.root_count..)
                    .filter(|&&i| self.nodes[i].required_trait.is_some())
                    .copied()
                    .collect();
                if matches!(step, Step::Union(_)) && !errors.is_empty() {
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
                let result = cache
                    .entry(root)
                    .or_insert_with(|| self.apply_steps(tail, seed));
                if !result.is_empty() {
                    drop(fixed.insert(root, Rc::clone(result)));
                    if goal.accepts(result) {
                        return Output {
                            local: Rc::default(),
                            fixed,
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
        &self,
        arg: &Selector<'_>,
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
            let output = self.evaluate(arg, current, goal);
            if goal.satisfied(&output) {
                return output;
            }
            current = output.local;
            for (root, seed) in output.fixed {
                if let Entry::Vacant(entry) = fixed.entry(root) {
                    if let Some(cache) = cache {
                        let mut closures = cache.borrow_mut();
                        let closure = closures.entry(root).or_insert_with(|| {
                            let reached = self.frontier(arg, Rc::clone(&seed), None, Goal::Set);
                            union_outputs([seed, reached.local].into_iter())
                        });
                        let _ = entry.insert(Rc::clone(closure));
                        if goal.accepts(closure) {
                            return Output {
                                local: current,
                                fixed,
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
        let states = starts.iter().map(|&i| (i, None)).collect();
        Output::union(
            self.error_results(states, [steps], goal, selector)
                .into_values(),
        )
    }

    fn error_results<'a>(
        &self,
        mut states: States,
        sections: impl IntoIterator<Item = &'a [Step<'a>]>,
        goal: Goal,
        selector: Option<&Selector<'_>>,
    ) -> Results {
        let mut cache = selector.map(|s| s.error_continuations.borrow_mut());
        let mut temporary = Fixed::new();
        let cache = cache.as_deref_mut().unwrap_or(&mut temporary);
        let mut layers = Vec::new();
        for steps in sections {
            layers.extend(self.error_layers(&mut states, steps, cache));
        }
        let outputs = states
            .into_iter()
            .map(|state| {
                (
                    state,
                    Output {
                        local: Rc::new(Matches::from([state.0])),
                        fixed: Fixed::new(),
                    },
                )
            })
            .collect();
        Layer::resolve(&layers, &outputs, goal, cache)
    }

    fn error_layers(&self, states: &mut States, steps: &[Step<'_>], fixed: &Fixed) -> Vec<Layer> {
        let mut layers = Vec::new();
        for step in steps {
            if states.is_empty() {
                break;
            }
            if let Step::Root(root, arg, cache) = step {
                let inputs = std::mem::take(states);
                if fixed.contains_key(root) {
                    layers.push(Layer::Root(*root, inputs, States::new()));
                } else if arg.stream_len == 0 && arg.error_flow().branches {
                    states.extend((0..self.root_count).map(|i| (i, None)));
                    layers.push(Layer::Root(*root, inputs, states.clone()));
                    layers.extend(self.error_layers(states, &arg.steps, fixed));
                } else {
                    let seeds = cache.seeds.get_or_init(|| self.all(arg));
                    states.extend(seeds.iter().map(|&i| (i, None)));
                    layers.push(Layer::Root(*root, inputs, states.clone()));
                }
                continue;
            }
            if states
                .iter()
                .any(|&(i, value)| value.is_none() && self.nodes[i].required_trait.is_some())
            {
                let inputs = std::mem::take(states);
                for &(i, value) in &inputs {
                    if value.is_none() && self.nodes[i].required_trait.is_some() {
                        states.extend([(i, Some("client")), (i, Some("server"))]);
                    } else {
                        let _ = states.insert((i, value));
                    }
                }
                layers.push(Layer::Choices(inputs));
            }
            let inputs = std::mem::take(states);
            if let Step::Union(args) = step
                && !args.is_empty()
            {
                let mut arms = Vec::new();
                for arg in args {
                    let mut arm = inputs.clone();
                    arms.push(self.error_layers(&mut arm, &arg.steps, fixed));
                    states.append(&mut arm);
                }
                layers.push(Layer::Union(arms));
            } else {
                let mut paths = Vec::new();
                for state in inputs {
                    let path = self.error_path(state, step);
                    states.extend(path.iter().copied());
                    paths.push((state, path));
                }
                layers.push(Layer::Paths(paths));
            }
        }
        layers
    }

    fn error_path(&self, (i, assumed): ErrorState, step: &Step<'_>) -> Vec<ErrorState> {
        let Some(value) = assumed else {
            let output = self.advance_graph(step, Rc::new(Matches::from([i])), Goal::Set);
            return output.collect().iter().map(|&j| (j, None)).collect();
        };
        let mut reached = Matches::new();
        let choice = ErrorChoice {
            graph: self,
            i,
            value,
        };
        let local = choice.advance(step, &mut reached, &mut Matches::new());
        reached
            .into_iter()
            .map(|j| (j, None))
            .chain((local == Some(true)).then_some((i, Some(value))))
            .collect()
    }

    fn matches_filter(&self, step: &Step<'_>, i: usize) -> bool {
        if self.nodes[i].required_trait.is_some() {
            return ["client", "server"].into_iter().all(|value| {
                let choice = ErrorChoice {
                    graph: self,
                    i,
                    value,
                };
                choice.advance(step, &mut Matches::new(), &mut Matches::new()) == Some(true)
            });
        }
        match step {
            Step::Attribute(attr) => attr.matches(&self.nodes[i], None),
            Step::Test(args) => args.iter().any(|arg| arg.test(self, i, false)),
            Step::Not(arg) => !arg.test(self, i, false),
            Step::In(arg) => arg.test(self, i, true),
            _ => false,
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
            Step::Attribute(_) | Step::Test(_) | Step::Not(_) | Step::In(_) => {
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
                let seed = cache.seeds.get_or_init(|| self.all(arg));
                if !seed.is_empty() {
                    drop(fixed.insert(*root, Rc::clone(seed)));
                }
                current = Rc::default();
            }
            Step::Recursive(arg, cache) => {
                if let Some(output) = cache.local.borrow().completed.get(&current) {
                    return output.clone();
                }
                let output = self.frontier(arg, Rc::clone(&current), Some(&cache.closures), goal);
                // Successful predicate searches can stop before the full closure.
                if !goal.satisfied(&output) {
                    cache
                        .local
                        .borrow_mut()
                        .remember(current, &output, self.nodes.len());
                }
                return output;
            }
            Step::TopDown(args) => {
                let mut output = Matches::new();
                let mut expanded = BTreeSet::new();
                let share = current.len() > 1;
                for &start in current.iter() {
                    let mut walk = Walk::new(start);
                    while let Some(i) = walk.top_down(
                        self,
                        args,
                        |arg, i| arg.test(self, i, false),
                        |i, matched| {
                            !share
                                || !self.independent_subtrees()[i]
                                || expanded.insert((i, matched))
                        },
                    ) {
                        let _ = output.insert(i);
                    }
                }
                current = Rc::new(output);
            }
        }
        Output {
            local: current,
            fixed,
        }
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

    fn walk_closure(&self, start: usize) -> impl Iterator<Item = usize> + '_ {
        let mut walk = Walk::new(start);
        std::iter::from_fn(move || {
            let (i, _) = walk.next()?;
            // Walker visits siblings before their descendants.
            walk.pending
                .push_back((Box::new(self.nodes[i].neighbors(false, &[])), false));
            Some(i)
        })
        .skip(1)
    }
}

type Shapes<'a> = Box<dyn Iterator<Item = usize> + 'a>;

// Keep one cursor per open neighbor list, not one entry per edge.
struct Walk<'a> {
    pending: VecDeque<(Shapes<'a>, bool)>,
    visited: Matches,
}

impl<'g> Walk<'g> {
    fn new(start: usize) -> Self {
        let first: Shapes<'g> = Box::new(std::iter::once(start));
        Self {
            pending: VecDeque::from([(first, false)]),
            visited: Matches::new(),
        }
    }

    fn descend(&mut self, children: impl Iterator<Item = usize> + 'g, matched: bool) {
        self.pending.push_front((Box::new(children), matched));
    }

    fn next(&mut self) -> Option<(usize, bool)> {
        while let Some((children, matched)) = self.pending.front_mut() {
            if let Some(i) = children.find(|&i| self.visited.insert(i)) {
                return Some((i, *matched));
            }
            drop(self.pending.pop_front());
        }
        None
    }

    fn top_down<'a>(
        &mut self,
        graph: &'g Graph<'_>,
        args: &'a [Predicate<'a>],
        mut test: impl FnMut(&'a Predicate<'a>, usize) -> bool,
        mut should_expand: impl FnMut(usize, bool) -> bool,
    ) -> Option<usize> {
        while let Some((i, inherited)) = self.next() {
            let node = &graph.nodes[i];
            if !is_kind(node.kind, "serviceType") {
                continue;
            }
            let matched =
                (inherited || test(&args[0], i)) && !args.get(1).is_some_and(|arg| test(arg, i));
            if !should_expand(i, matched) {
                continue;
            }
            let resources = node.neighbors(false, &["resource"]);
            let operations = node.neighbors(false, &["operation"]);
            if node.kind == "resource" {
                self.descend(resources.chain(operations), matched);
            } else {
                self.descend(operations.chain(resources), matched);
            }
            if matched {
                return Some(i);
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
