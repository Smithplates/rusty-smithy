//! Captures belong to one starting shape. Finish each path before visiting
//! its siblings: merging intermediate vertices would lose their bindings.

use std::borrow::Cow;
use std::collections::BTreeMap;

use super::{Graph, Matches, Step, graph::Vertex, is_kind};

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
    bindings: BTreeMap<&'a str, Cow<'a, Matches>>,
}

pub(super) fn evaluate(graph: &Graph<'_>, steps: &[Step<'_>], starts: &Matches) -> Matches {
    let mut context = Context {
        graph,
        bindings: BTreeMap::new(),
    };
    let mut result = Matches::new();
    for &start in starts {
        context.bindings.clear();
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
            return Cow::Borrowed(results.get_or_init(|| self.graph.all(arg).into_owned()));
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

    fn test(&mut self, i: usize, steps: &'a [Step<'a>], membership: bool) -> bool {
        if let [Step::Get(name)] = steps {
            return self.bindings.get(name).is_some_and(|values| {
                if membership {
                    values.contains(&i)
                } else {
                    !values.is_empty()
                }
            });
        }
        self.run(i, steps, &mut |j| !membership || i == j)
    }

    // Only syntactically nested evaluations recurse. A long sequence or
    // repeated fan-out uses an explicit stack of pending continuations.
    fn run(
        &mut self,
        start: usize,
        steps: &'a [Step<'a>],
        should_stop: &mut dyn FnMut(usize) -> bool,
    ) -> bool {
        let mut pending = vec![(start, vec![steps])];
        while let Some((i, mut path)) = pending.pop() {
            let Some(sequence) = path.pop() else {
                if should_stop(i) {
                    return true;
                }
                continue;
            };
            let Some((step, tail)) = sequence.split_first() else {
                continue;
            };
            if !tail.is_empty() {
                path.push(tail);
            }
            let graph = self.graph;
            let keep = match step {
                Step::Store(name, arg) => {
                    let values = self.capture(i, arg);
                    drop(self.bindings.insert(name, values));
                    true
                }
                Step::Get(name) => {
                    if let Some(values) = self.bindings.get(name) {
                        pending.extend(values.iter().rev().map(|&j| (j, path.clone())));
                    }
                    false
                }
                Step::Type(name) => is_kind(graph.nodes[i].kind, name),
                Step::Attribute(attr) => attr.matches(&graph.nodes[i], Some(self)),
                Step::Test(args) => args.iter().any(|arg| self.test(i, &arg.steps, false)),
                Step::Not(arg) => !self.test(i, &arg.steps, false),
                Step::In(arg) => self.test(i, &arg.steps, true),
                Step::Union(args) => {
                    for arg in args.iter().rev() {
                        let mut branch = path.clone();
                        branch.push(arg);
                        pending.push((i, branch));
                    }
                    false
                }
                Step::Recursive(arg) => {
                    let mut visited = Matches::new();
                    let mut work = vec![i];
                    while let Some(current) = work.pop() {
                        let _ = self.run(current, arg, &mut |next| {
                            if visited.insert(next) {
                                work.push(next);
                            }
                            false
                        });
                    }
                    pending.extend(visited.into_iter().rev().map(|j| (j, path.clone())));
                    false
                }
                Step::TopDown(args) => {
                    let output = graph.top_down(args, &Matches::from([i]), |arg, j| {
                        self.test(j, &arg.steps, false)
                    });
                    pending.extend(output.into_iter().rev().map(|j| (j, path.clone())));
                    false
                }
                Step::Neighbor(..) | Step::Closure | Step::Root(..) => {
                    let next = graph.select(&sequence[..1], Cow::Owned(Matches::from([i])));
                    pending.extend(next.iter().rev().map(|&j| (j, path.clone())));
                    false
                }
            };
            if keep {
                pending.push((i, path));
            }
        }
        false
    }
}
