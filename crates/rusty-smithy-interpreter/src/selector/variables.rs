//! Captures belong to one starting shape. Finish each path before visiting
//! its siblings: merging intermediate vertices would lose their bindings.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use super::{
    ErrorCache, Evidence, Goal, Graph, Matches, Predicate, Selector, Shapes, Step, Walk,
    attribute::{Arm, Coverage, alternatives},
    graph::Vertex,
    is_kind,
};

impl Step<'_> {
    pub(super) fn uses_variables(&self) -> bool {
        match self {
            Self::Store(..) | Self::Get(_) => true,
            Self::Attribute(attr) => attr.uses_variables(),
            Self::Union(args) => args.iter().any(|arg| arg.stream_len != 0),
            Self::Not(arg) | Self::In(arg) => arg.selector.stream_len != 0,
            Self::Test(args) | Self::TopDown(args) => {
                args.iter().any(|arg| arg.selector.stream_len != 0)
            }
            Self::Recursive(arg, _) => arg.stream_len != 0,
            // Root arguments run in isolation.
            _ => false,
        }
    }
}

type Bindings<'a> = BTreeMap<&'a str, Rc<Matches>>;

// Bound remembered effects; an input can depend on many binding combinations.
const MAX_EFFECTS: usize = 64;

fn remember<T>(effects: &mut VecDeque<T>, effect: T) {
    if effects.len() == MAX_EFFECTS {
        drop(effects.pop_front());
    }
    effects.push_back(effect);
}

fn replay_recent<T>(effects: &mut VecDeque<T>, replay: impl FnMut(&T) -> bool) -> Option<&T> {
    let index = effects.iter().rposition(replay)?;
    let effect = effects.remove(index)?;
    effects.push_back(effect);
    effects.back()
}

#[derive(Clone, Copy)]
enum Check {
    Exists,
    Membership,
    Negated,
}

struct BindingEffect<'a> {
    before: Rc<Bindings<'a>>,
    after: Rc<Bindings<'a>>,
}

impl<'a> BindingEffect<'a> {
    fn replay(&self, bindings: &mut Rc<Bindings<'a>>, writes: &mut usize) -> bool {
        if *bindings != self.before {
            return false;
        }
        if *bindings != self.after {
            *bindings = Rc::clone(&self.after);
            *writes += 1;
        }
        true
    }
}

struct PredicateEffect<'a> {
    input: usize,
    bindings: BindingEffect<'a>,
    matched: bool,
}

pub(super) struct Context<'a> {
    graph: &'a Graph<'a>,
    bindings: Rc<Bindings<'a>>,
    writes: usize,
    // Predicate addresses are stable for the lifetime of the borrowed selector.
    predicates: BTreeMap<*const Predicate<'a>, VecDeque<PredicateEffect<'a>>>,
}

// A union branch or recursive argument returns to its suspended producer.
// Indices stay valid until all downstream work has finished.
#[derive(Clone, Copy)]
struct Path<'a> {
    steps: &'a [Step<'a>],
    receiver: Option<usize>,
}

struct Frame<'a> {
    source: Source<'a>,
    tail: Path<'a>,
    before_read: Option<(Rc<Bindings<'a>>, usize)>,
    reads: BTreeMap<usize, VecDeque<BindingEffect<'a>>>,
    received: usize,
    writes: usize,
    seen: BTreeSet<(usize, usize)>,
}

enum Source<'a> {
    Shapes(Shapes<'a>),
    Union(usize, std::slice::Iter<'a, Selector<'a>>, Coverage),
    ErrorUnion(Box<ErrorUnion<'a>>),
    Recursive(&'a [Step<'a>], VecDeque<usize>, Matches),
    TopDown(&'a [Predicate<'a>], Walk<'a>),
}

struct ErrorUnion<'a> {
    input: usize,
    args: std::slice::Iter<'a, Selector<'a>>,
    covered: [Matches; 2],
    pending: Matches,
    suffix: Vec<&'a [Step<'a>]>,
    after: Path<'a>,
}

impl<'a> ErrorUnion<'a> {
    // Union receivers forward each emission. A recursive receiver instead
    // observes discovery order and must run before the next continuation.
    fn new(
        input: usize,
        args: &'a [Selector<'a>],
        mut after: Path<'a>,
        frames: &[Frame<'a>],
    ) -> Self {
        let mut suffix = Vec::new();
        loop {
            let count = after
                .steps
                .iter()
                .take_while(|s| !s.uses_variables())
                .count();
            let (pure, rest) = after.steps.split_at(count);
            suffix.push(pure);
            after.steps = rest;
            let Some(index) = after.receiver else { break };
            let owner = &frames[index];
            if !rest.is_empty()
                || !matches!(owner.source, Source::Union(..) | Source::ErrorUnion(_))
            {
                break;
            }
            after = owner.tail;
        }
        Self {
            input,
            args: args.iter(),
            covered: Default::default(),
            pending: Matches::new(),
            suffix,
            after,
        }
    }

    // Check agreement up to the next binding access. Stream individually
    // guaranteed arms normally, including duplicates. Only synthesize an
    // emission when complementary paths first agree on an output.
    fn resume(&mut self, graph: &Graph<'_>, receiver: Option<usize>) -> Option<(usize, Path<'a>)> {
        loop {
            if let Some(i) = self.pending.pop_first() {
                return Some((i, self.after));
            }
            let arg = self.args.next()?;
            let i = self.input;
            let choices = [(i, Some("client")), (i, Some("server"))];
            let sections = std::iter::once(arg.steps.as_slice()).chain(self.suffix.iter().copied());
            let mut results = graph.error_results(
                choices.into(),
                sections,
                Goal::Set,
                Evidence::Definite,
                &mut ErrorCache::default(),
            );
            let [client, server] =
                choices.map(|state| results.remove(&state).unwrap_or_default().collect());
            let [left, right] = &mut self.covered;
            self.pending.extend(
                client
                    .difference(left)
                    .filter(|j| right.contains(j) && !server.contains(j)),
            );
            self.pending.extend(
                server
                    .difference(right)
                    .filter(|j| left.contains(j) && !client.contains(j)),
            );
            let individual = !client.is_disjoint(&server);
            left.extend(client.iter().copied());
            right.extend(server.iter().copied());
            if individual {
                return Some((
                    i,
                    Path {
                        steps: &arg.steps,
                        receiver,
                    },
                ));
            }
        }
    }
}

impl<'a> Frame<'a> {
    fn new(source: Source<'a>, tail: Path<'a>) -> Self {
        Self {
            source,
            tail,
            before_read: None,
            reads: BTreeMap::new(),
            received: 0,
            writes: 0,
            seen: BTreeSet::new(),
        }
    }

    // Each receiver owns one sequence at a time. Its remaining length
    // identifies a continuation. Reads and roots ignore their input shape.
    fn should_expand(
        &mut self,
        writes: usize,
        step: &Step<'_>,
        remaining: usize,
        i: usize,
    ) -> bool {
        if self.writes != writes {
            self.seen.clear();
            self.writes = writes;
        }
        let input = if matches!(step, Step::Get(_) | Step::Root(..)) {
            0
        } else {
            i
        };
        self.seen.insert((remaining, input))
    }

    fn resume(&mut self, context: &mut Context<'a>, index: usize) -> Option<(usize, Path<'a>)> {
        let receiver = Some(index);
        match &mut self.source {
            Source::Shapes(values) => Some((values.next()?, self.tail)),
            Source::ErrorUnion(union) => {
                self.seen.clear();
                self.reads.clear();
                union.resume(context.graph, receiver)
            }
            Source::Union(i, args, coverage) => {
                self.seen.clear();
                self.reads.clear();
                let node = &context.graph.nodes[*i];
                let arg = loop {
                    let arg = args.next()?;
                    if !context.graph.has_missing_errors || !arg.is_local() {
                        break arg;
                    }
                    match coverage.include(context, node, arg) {
                        Arm::Miss => {}
                        // Nested unions can emit multiple times before a write.
                        Arm::Individual
                            if arg.steps.iter().any(|step| matches!(step, Step::Union(_))) =>
                        {
                            break arg;
                        }
                        _ => return Some((*i, self.tail)),
                    }
                };
                Some((
                    *i,
                    Path {
                        steps: &arg.steps,
                        receiver,
                    },
                ))
            }
            Source::Recursive(steps, queue, _) => {
                Some((queue.pop_front()?, Path { steps, receiver }))
            }
            Source::TopDown(args, walk) => {
                let i = walk.top_down(
                    context.graph,
                    args,
                    |arg, j, _| context.test(j, arg, Check::Exists),
                    |_, _| true,
                )?;
                Some((i, self.tail))
            }
        }
    }

    fn receive(&mut self, i: usize) -> Option<Path<'a>> {
        self.received += 1;
        if let Source::Recursive(_, queue, visited) = &mut self.source {
            if !visited.insert(i) {
                return None;
            }
            queue.push_back(i);
        }
        Some(self.tail)
    }

    // Within a run, final emissions were already collected or failed to stop
    // the predicate. A nested read can only be reused if it never reached its
    // receiver: even a duplicate discovery can depend on recursive walk state.
    fn finish(self, pending: &mut [Self], bindings: &Rc<Bindings<'a>>) {
        let Some((before, received)) = self.before_read else {
            return;
        };
        let owner = &mut pending[self.tail.receiver.unwrap_or(0)];
        if owner.received == received {
            let effects = owner.reads.entry(self.tail.steps.len()).or_default();
            remember(
                effects,
                BindingEffect {
                    before,
                    after: Rc::clone(bindings),
                },
            );
        }
    }
}

pub(super) fn evaluate(graph: &Graph<'_>, steps: &[Step<'_>], starts: &Matches) -> Matches {
    let mut context = Context {
        graph,
        bindings: Rc::default(),
        writes: 0,
        predicates: BTreeMap::new(),
    };
    let mut result = Matches::new();
    for &start in starts {
        context.predicates.clear();
        Rc::make_mut(&mut context.bindings).clear();
        context.writes += 1;
        context.collect(start, steps, &mut result);
        if matches!(steps.first(), Some(Step::Root(..))) {
            break;
        }
    }
    result
}

impl<'a> Context<'a> {
    pub(super) fn shapes(&self, name: &str) -> impl Iterator<Item = &Vertex<'_>> {
        self.bindings
            .get(name)
            .into_iter()
            .flat_map(|values| values.iter().map(|&i| &self.graph.nodes[i]))
    }

    fn capture(&mut self, i: usize, selector: &'a Selector<'a>) -> Rc<Matches> {
        let starts = if selector.stream_len == 0 {
            Matches::from([i])
        } else {
            let mut output = Matches::new();
            self.collect(i, &selector.steps[..selector.stream_len], &mut output);
            output
        };
        self.graph
            .evaluate(selector, Rc::new(starts), Goal::Set)
            .collect()
    }

    fn collect(&mut self, i: usize, steps: &'a [Step<'a>], output: &mut Matches) {
        let _ = self.run(i, steps, &mut |j| {
            let _ = output.insert(j);
            false
        });
    }

    fn test(&mut self, i: usize, arg: &'a Predicate<'a>, check: Check) -> bool {
        let membership = matches!(check, Check::Membership);
        if arg.selector.stream_len == 0 {
            return arg.test(self.graph, i, membership);
        }
        let goal = Goal::predicate(i, membership);
        if let [Step::Get(name)] = arg.selector.steps.as_slice() {
            return self
                .bindings
                .get(name)
                .is_some_and(|values| goal.accepts(values));
        }
        let generation = self.writes;
        arg.cached_binding(i, generation, || {
            let key = std::ptr::from_ref(arg);
            if let Some(effects) = self.predicates.get_mut(&key)
                && let Some(effect) = replay_recent(effects, |effect| {
                    effect.input == i
                        && effect.bindings.replay(&mut self.bindings, &mut self.writes)
                })
            {
                return (effect.matched, self.writes == generation);
            }
            let before = Rc::clone(&self.bindings);
            let graph = self.graph;
            let selector = &arg.selector;
            // Keep the entire pure suffix together: a captured error must
            // satisfy every local filter under the same assumption.
            let negated = graph.has_missing_errors && matches!(check, Check::Negated);
            let mut end = selector.stream_len;
            if negated {
                while end > 0 && !selector.steps[end - 1].uses_variables() {
                    end -= 1;
                }
            }
            let (stream, tail) = selector.steps.split_at(end);
            let mut possible = false;
            let matched = self.run(i, stream, &mut |j| {
                if tail.is_empty() {
                    return !membership || i == j;
                }
                let starts = Rc::new(Matches::from([j]));
                if goal.satisfied(&graph.evaluate_steps(tail, starts, goal, Some(selector))) {
                    return true;
                }
                // A possible witness defeats negation but must not stop
                // later paths from performing their writes.
                if negated && !possible {
                    possible = goal.satisfied(&graph.resolve_errors(
                        [(j, None)].into(),
                        tail,
                        goal,
                        Evidence::Possible,
                        Some(&arg.possible_continuations),
                    ));
                }
                false
            });
            let matched = matched || possible;
            if self.writes != generation {
                let effects = self.predicates.entry(key).or_default();
                remember(
                    effects,
                    PredicateEffect {
                        input: i,
                        bindings: BindingEffect {
                            before,
                            after: Rc::clone(&self.bindings),
                        },
                        matched,
                    },
                );
            }
            (matched, self.writes == generation)
        })
    }

    // Only syntactically nested evaluations recurse. A long sequence or
    // repeated fan-out uses an explicit stack of pending continuations.
    fn run(
        &mut self,
        start: usize,
        steps: &'a [Step<'a>],
        should_stop: &mut dyn FnMut(usize) -> bool,
    ) -> bool {
        let mut pending = vec![Frame::new(
            Source::Shapes(Box::new(std::iter::once(start))),
            Path {
                steps,
                receiver: None,
            },
        )];
        while !pending.is_empty() {
            let index = pending.len() - 1;
            let Some((i, mut path)) = pending[index].resume(self, index) else {
                if let Some(frame) = pending.pop() {
                    frame.finish(&mut pending, &self.bindings);
                }
                continue;
            };
            loop {
                let Some((step, tail)) = path.steps.split_first() else {
                    if let Some(receiver) = path.receiver {
                        if let Some(next) = pending[receiver].receive(i) {
                            path = next;
                            continue;
                        }
                    } else if should_stop(i) {
                        return true;
                    }
                    break;
                };
                path.steps = tail;
                let graph = self.graph;
                let keep = match step {
                    Step::Store(name, arg) => {
                        let values = self.capture(i, arg);
                        // Nested captures may have changed the binding during evaluation.
                        if self.bindings.get(name) != Some(&values) {
                            drop(Rc::make_mut(&mut self.bindings).insert(name, values));
                            self.writes += 1;
                        }
                        true
                    }
                    Step::Type(name) => is_kind(graph.nodes[i].kind, name),
                    Step::Attribute(attr) => attr.matches(&graph.nodes[i], Some(self)),
                    Step::Test(_) | Step::Not(_) | Step::In(_)
                        if graph.nodes[i].required_trait.is_some() && !step.uses_variables() =>
                    {
                        graph.matches_filter(step, i)
                    }
                    Step::Test(args) => {
                        let mut coverage = Coverage::default();
                        args.iter().any(|arg| {
                            if graph.has_missing_errors && arg.selector.is_local() {
                                coverage.include(self, &graph.nodes[i], &arg.selector) != Arm::Miss
                            } else {
                                self.test(i, arg, Check::Exists)
                            }
                        })
                    }
                    Step::Not(arg) | Step::In(arg)
                        if graph.has_missing_errors && arg.selector.is_local() =>
                    {
                        alternatives(Some(self), |scope| step.local_match(&graph.nodes[i], scope))
                            == Some(true)
                    }
                    Step::Not(arg) => {
                        let possible = graph.has_missing_errors
                            && alternatives(Some(self), |scope| {
                                arg.selector.local_match(&graph.nodes[i], scope)
                            }) != Some(false);
                        !self.test(i, arg, Check::Negated) && !possible
                    }
                    Step::In(arg) => self.test(i, arg, Check::Membership),
                    _ => {
                        let owner = &mut pending[path.receiver.unwrap_or(0)];
                        let read = matches!(step, Step::Get(_));
                        if read
                            && owner.reads.get_mut(&tail.len()).is_some_and(|effects| {
                                replay_recent(effects, |effect| {
                                    effect.replay(&mut self.bindings, &mut self.writes)
                                })
                                .is_some()
                            })
                        {
                            break;
                        }
                        let received = owner.received;
                        if owner.should_expand(self.writes, step, tail.len(), i)
                            && let Some(source) = self.source(i, step, &mut path, &pending)
                        {
                            let mut frame = Frame::new(source, path);
                            frame.before_read = read.then(|| (Rc::clone(&self.bindings), received));
                            pending.push(frame);
                        }
                        break;
                    }
                };
                if !keep {
                    break;
                }
            }
        }
        false
    }

    fn source(
        &self,
        i: usize,
        step: &'a Step<'a>,
        path: &mut Path<'a>,
        frames: &[Frame<'a>],
    ) -> Option<Source<'a>> {
        let graph = self.graph;
        Some(match step {
            Step::Get(name) => {
                // A later store may replace this binding during iteration.
                let values = Rc::clone(self.bindings.get(name)?);
                Source::Shapes(Box::new(shared_shapes(values)))
            }
            Step::Union(args)
                if graph.nodes[i].required_trait.is_some()
                    && !step.uses_variables()
                    && !step.is_local() =>
            {
                Source::ErrorUnion(Box::new(ErrorUnion::new(i, args, *path, frames)))
            }
            Step::Union(args) => Source::Union(i, args.iter(), Coverage::default()),
            // A receiver or a downstream write can observe discovery order.
            // Only split the seed from the frontier for a read-only tail.
            Step::Recursive(arg, cache)
                if path.receiver.is_none()
                    && arg.stream_len == 0
                    && path.steps.iter().all(Step::is_simple_filter) =>
            {
                let start = Rc::new(Matches::from([i]));
                let output =
                    cache
                        .ordinary
                        .search(start, Goal::Set, graph.nodes.len(), |starts, goal| {
                            graph.evaluate(arg, starts, goal)
                        });
                // Independent filters commute with binding reads. Keep full
                // closures for cycle detection and recheck bindings on emission.
                let mut filtered = cache.filtered.borrow_mut();
                let mut sets = vec![output.local];
                for (root, closure) in output.fixed {
                    let values = filtered.entry(root).or_insert_with(|| {
                        path.steps
                            .iter()
                            .filter(|step| !step.uses_variables())
                            .fold(closure, |current, step| {
                                graph.apply_steps(std::slice::from_ref(step), current)
                            })
                    });
                    sets.push(Rc::clone(values));
                }
                Source::Shapes(Box::new(sets.into_iter().flat_map(shared_shapes)))
            }
            Step::Recursive(arg, _) => {
                Source::Recursive(&arg.steps, VecDeque::from([i]), Matches::new())
            }
            Step::TopDown(args) => Source::TopDown(args, Walk::new(i)),
            Step::Neighbor(reverse, labels) => {
                Source::Shapes(Box::new(graph.nodes[i].neighbors(*reverse, labels)))
            }
            Step::Closure => Source::Shapes(Box::new(graph.walk_closure(i))),
            Step::Root(_, arg, results) => {
                // Preserve order and repeated emissions before a write.
                let count = path
                    .steps
                    .iter()
                    .take_while(|step| step.is_single_filter())
                    .count();
                let (filters, tail) = path.steps.split_at(count);
                path.steps = tail;
                let values = results.filtered.get_or_init(|| {
                    let seeds = results.seeds.get_or_init(|| graph.all(arg));
                    graph.apply_steps(filters, Rc::clone(seeds))
                });
                Source::Shapes(Box::new(values.iter().copied()))
            }
            _ => unreachable!("filter evaluated inline"),
        })
    }
}

fn shared_shapes(values: Rc<Matches>) -> impl Iterator<Item = usize> {
    let mut start = 0;
    std::iter::from_fn(move || {
        let &next = values.range(start..).next()?;
        start = next + 1;
        Some(next)
    })
}
