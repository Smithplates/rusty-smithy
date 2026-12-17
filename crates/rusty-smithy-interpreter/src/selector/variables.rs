//! Captures belong to one starting shape. Finish each path before visiting
//! its siblings: merging intermediate vertices would lose their bindings.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::rc::Rc;

use super::{Graph, Matches, Predicate, Selector, Shapes, Step, Walk, graph::Vertex, is_kind};

impl Step<'_> {
    pub(super) fn uses_variables(&self) -> bool {
        match self {
            Self::Store(..) | Self::Get(_) => true,
            Self::Union(args) => args.iter().flatten().any(Self::uses_variables),
            Self::Not(arg) | Self::In(arg) => arg.steps.iter().any(Self::uses_variables),
            Self::Test(args) | Self::TopDown(args) => args
                .iter()
                .any(|arg| arg.steps.iter().any(Self::uses_variables)),
            Self::Recursive(arg) => arg.iter().any(Self::uses_variables),
            // Roots evaluate in isolation. Attribute reads without a store
            // always see an empty variable map.
            _ => false,
        }
    }
}

pub(super) struct Context<'a> {
    graph: &'a Graph<'a>,
    bindings: BTreeMap<&'a str, Rc<Cow<'a, Matches>>>,
    writes: usize,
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
    writes: usize,
    seen: BTreeSet<(usize, usize)>,
}

enum Source<'a> {
    Shapes(Shapes<'a>),
    Union(usize, std::slice::Iter<'a, Selector<'a>>),
    Recursive(&'a [Step<'a>], VecDeque<usize>, Matches),
    TopDown(&'a [Predicate<'a>], Walk<'a>),
}

impl<'a> Frame<'a> {
    fn new(source: Source<'a>, tail: Path<'a>) -> Self {
        Self {
            source,
            tail,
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
            Source::Union(i, args) => {
                self.seen.clear();
                Some((
                    *i,
                    Path {
                        steps: args.next()?,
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
                    |arg, j| context.test(j, arg, false),
                    |_, _| true,
                )?;
                Some((i, self.tail))
            }
        }
    }

    fn receive(&mut self, i: usize) -> Option<Path<'a>> {
        if let Source::Recursive(_, queue, visited) = &mut self.source {
            if !visited.insert(i) {
                return None;
            }
            queue.push_back(i);
        }
        Some(self.tail)
    }
}

pub(super) fn evaluate(graph: &Graph<'_>, steps: &[Step<'_>], starts: &Matches) -> Matches {
    let mut context = Context {
        graph,
        bindings: BTreeMap::new(),
        writes: 0,
    };
    let mut result = Matches::new();
    for &start in starts {
        context.bindings.clear();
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

    fn capture(&mut self, i: usize, steps: &'a [Step<'a>]) -> Cow<'a, Matches> {
        if let [Step::Root(arg, results)] = steps {
            return Cow::Borrowed(self.graph.root(arg, results));
        }
        let mut output = Matches::new();
        self.collect(i, steps, &mut output);
        Cow::Owned(output)
    }

    fn collect(&mut self, i: usize, steps: &'a [Step<'a>], output: &mut Matches) {
        let _ = self.run(i, steps, &mut |j| {
            let _ = output.insert(j);
            false
        });
    }

    fn test(&mut self, i: usize, arg: &'a Predicate<'a>, membership: bool) -> bool {
        let values: &Matches = match arg.steps.as_slice() {
            [Step::Get(name)] => {
                let Some(values) = self.bindings.get(name) else {
                    return false;
                };
                values
            }
            [Step::Root(arg, results)] => self.graph.root(arg, results),
            _ => {
                let generation = self.writes;
                return arg.cached(i, generation, || {
                    let matched = self.run(i, &arg.steps, &mut |j| !membership || i == j);
                    (matched, self.writes == generation)
                });
            }
        };
        Predicate::accepts(values, i, membership)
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
                drop(pending.pop());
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
                        drop(self.bindings.insert(name, Rc::new(values)));
                        self.writes += 1;
                        true
                    }
                    Step::Type(name) => is_kind(graph.nodes[i].kind, name),
                    Step::Attribute(attr) => attr.matches(&graph.nodes[i], Some(self)),
                    Step::Test(args) => args.iter().any(|arg| self.test(i, arg, false)),
                    Step::Not(arg) => !self.test(i, arg, false),
                    Step::In(arg) => self.test(i, arg, true),
                    _ => {
                        let owner = &mut pending[path.receiver.unwrap_or(0)];
                        if owner.should_expand(self.writes, step, tail.len(), i)
                            && let Some(source) = self.source(i, step)
                        {
                            pending.push(Frame::new(source, path));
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

    fn source(&self, i: usize, step: &'a Step<'a>) -> Option<Source<'a>> {
        let graph = self.graph;
        Some(match step {
            Step::Get(name) => {
                // A later store may replace this binding during iteration.
                let values = Rc::clone(self.bindings.get(name)?);
                let mut start = 0;
                Source::Shapes(Box::new(std::iter::from_fn(move || {
                    let &next = values.range(start..).next()?;
                    start = next + 1;
                    Some(next)
                })))
            }
            Step::Union(args) => Source::Union(i, args.iter()),
            Step::Recursive(arg) => Source::Recursive(arg, VecDeque::from([i]), Matches::new()),
            Step::TopDown(args) => Source::TopDown(args, Walk::new(i)),
            Step::Neighbor(reverse, labels) => {
                Source::Shapes(Box::new(graph.nodes[i].neighbors(*reverse, labels)))
            }
            Step::Closure => Source::Shapes(Box::new(graph.closure(i))),
            Step::Root(arg, results) => {
                let values = graph.root(arg, results);
                Source::Shapes(Box::new(values.iter().copied()))
            }
            _ => unreachable!("filter evaluated inline"),
        })
    }
}
