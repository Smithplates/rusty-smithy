//! Trait targets are the *outputs* of selectors over the complete model.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, VecDeque, btree_map::Entry};
use std::rc::Rc;

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue, Model, Traits, defaults,
    indexes, traits,
};
use graph::Graph;

mod attribute;
mod graph;
mod parser;
mod variables;

const TRAIT: &str = "smithy.api#trait";
type Matches = BTreeSet<usize>;

struct Selector<'a> {
    steps: Vec<Step<'a>>,
    uses_variables: bool,
    cached_suffix: Option<(usize, OnceCell<Rc<Matches>>)>,
}

impl<'a> Selector<'a> {
    fn new(steps: Vec<Step<'a>>) -> Self {
        // No binding read or write may be hidden inside the cached suffix.
        let last_variable = steps.iter().rposition(Step::uses_variables);
        let cached_suffix = steps
            .iter()
            .enumerate()
            .skip(last_variable.map_or(0, |i| i + 1))
            .find(|(_, step)| step.is_input_independent())
            .map(|(start, _)| (start, OnceCell::new()));
        Self {
            uses_variables: last_variable.is_some(),
            steps,
            cached_suffix,
        }
    }

    fn is_input_independent(&self) -> bool {
        matches!(self.cached_suffix, Some((0, _)))
    }

    fn prefix(&self) -> &[Step<'a>] {
        self.cached_suffix
            .as_ref()
            .map_or(&self.steps, |(start, _)| &self.steps[..*start])
    }

    // Called only after a nonempty prefix result. One input is sufficient
    // because the first suffix step is independent of the starting shape.
    fn fixed_output(&self, graph: &Graph<'_>, input: usize) -> Option<&Rc<Matches>> {
        let (start, results) = self.cached_suffix.as_ref()?;
        Some(results.get_or_init(|| {
            graph.apply_steps(&self.steps[*start..], Rc::new(Matches::from([input])))
        }))
    }
}

#[derive(Default)]
struct Group<'a> {
    definitions: Vec<&'a str>,
    applications: Vec<(&'a str, &'a str)>,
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
    Root(Selector<'a>, OnceCell<Rc<Matches>>),
    Recursive(Selector<'a>),
    TopDown(Vec<Predicate<'a>>),
}

impl Step<'_> {
    fn is_filter(&self) -> bool {
        match self {
            Self::Union(args) => args.iter().all(|arg| arg.steps.iter().all(Self::is_filter)),
            Self::Recursive(arg) => arg.steps.iter().all(Self::is_filter),
            Self::Type(_)
            | Self::Attribute(_)
            | Self::Store(..)
            | Self::Test(_)
            | Self::Not(_)
            | Self::In(_) => true,
            _ => false,
        }
    }

    // These steps yield a fixed set when reached with any nonempty input.
    fn is_input_independent(&self) -> bool {
        match self {
            Self::Root(..) => true,
            Self::Union(args) => args.iter().all(Selector::is_input_independent),
            Self::Recursive(arg) => arg.is_input_independent(),
            _ => false,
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
            (
                graph.test(&self.selector, Rc::new(Matches::from([i])), i, membership),
                true,
            )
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

    fn accepts(output: &Matches, i: usize, membership: bool) -> bool {
        if membership {
            output.contains(&i)
        } else {
            !output.is_empty()
        }
    }
}

fn is_kind(kind: &str, selector: &str) -> bool {
    let aggregate = matches!(kind, "list" | "map" | "structure" | "union");
    let service = matches!(kind, "operation" | "service" | "resource");
    match selector {
        "*" => true,
        "simpleType" => !aggregate && !service && !matches!(kind, "member" | ""),
        "aggregateType" => aggregate,
        "serviceType" => service,
        "dataType" => !service && !matches!(kind, "member" | ""),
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
        "string" => matches!(kind, "string" | "enum"),
        "integer" => matches!(kind, "integer" | "intEnum"),
        _ => kind == selector,
    }
}

impl Graph<'_> {
    fn test(
        &self,
        selector: &Selector<'_>,
        current: Rc<Matches>,
        i: usize,
        membership: bool,
    ) -> bool {
        // A terminal union needs only one matching arm. Keep cached suffixes
        // and unions that feed later steps on the set-producing path.
        if selector.cached_suffix.is_none()
            && let Some((Step::Union(args), prefix)) = selector.steps.split_last()
        {
            let current = self.apply_steps(prefix, current);
            return !current.is_empty()
                && args
                    .iter()
                    .any(|arg| self.test(arg, Rc::clone(&current), i, membership));
        }
        Predicate::accepts(&self.select(selector, current), i, membership)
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

    fn select(&self, selector: &Selector<'_>, current: Rc<Matches>) -> Rc<Matches> {
        let current = if selector.uses_variables {
            Rc::new(variables::evaluate(self, selector.prefix(), &current))
        } else {
            self.apply_steps(selector.prefix(), current)
        };
        current
            .first()
            .and_then(|&i| selector.fixed_output(self, i))
            .cloned()
            .unwrap_or(current)
    }

    fn apply_steps(&self, steps: &[Step<'_>], mut current: Rc<Matches>) -> Rc<Matches> {
        for step in steps {
            if current.is_empty() {
                break;
            }
            match step {
                Step::Type(name) => {
                    Rc::make_mut(&mut current).retain(|&i| is_kind(self.nodes[i].kind, name));
                }
                Step::Attribute(attr) => {
                    Rc::make_mut(&mut current).retain(|&i| attr.matches(&self.nodes[i], None));
                }
                Step::Store(..) | Step::Get(_) => unreachable!("evaluated per path"),
                Step::Neighbor(reverse, labels) => {
                    current = Rc::new(
                        current
                            .iter()
                            .flat_map(|&i| self.nodes[i].neighbors(*reverse, labels))
                            .collect(),
                    );
                }
                Step::Closure => {
                    current = Rc::new(self.closure(&current));
                }
                Step::Union(args) => {
                    current = if let [arg] = args.as_slice() {
                        self.select(arg, current)
                    } else {
                        let mut union = Matches::new();
                        for arg in args {
                            union.extend(self.select(arg, Rc::clone(&current)).iter().copied());
                        }
                        Rc::new(union)
                    };
                }
                Step::Test(args) => {
                    Rc::make_mut(&mut current)
                        .retain(|&i| args.iter().any(|arg| arg.test(self, i, false)));
                }
                Step::Not(arg) => Rc::make_mut(&mut current).retain(|&i| !arg.test(self, i, false)),
                Step::In(arg) => Rc::make_mut(&mut current).retain(|&i| arg.test(self, i, true)),
                Step::Root(arg, _) => current = self.all(arg),
                Step::Recursive(arg) if arg.cached_suffix.is_some() => {
                    // Further iterations could only yield the same set or nothing.
                    current = self.select(arg, current);
                }
                Step::Recursive(arg) => {
                    let mut visited = Matches::new();
                    while !current.is_empty() {
                        current = self.select(arg, current);
                        Rc::make_mut(&mut current).retain(|&i| visited.insert(i));
                    }
                    current = Rc::new(visited);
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
        }
        current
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

/// Keep selector checks from repeating a more specific application error.
#[derive(Default)]
pub(super) struct Rejected(BTreeMap<String, BTreeSet<String>>);

impl Rejected {
    pub(super) fn record(&mut self, kind: &DiagnosticKind) {
        let (target, id) = match kind {
            DiagnosticKind::InvalidDefaultTarget(target) => (target, defaults::ID),
            DiagnosticKind::IndexTarget(target) => (target, indexes::IDX),
            DiagnosticKind::IndexedTarget(target) => (target, indexes::INDEXED),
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
        origins: &traits::Origins,
        declarations: &Declarations<'_>,
        invalid_io: &BTreeSet<String>,
        rejected: &Rejected,
        unavailable: &BTreeSet<&str>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        self.visit_selectors(Some(unavailable), |target, id, kind| {
            // Dedicated checks already report these invalid targets.
            if rejected.0.get(target).is_some_and(|ids| ids.contains(id))
                || (matches!(
                    id,
                    "smithy.api#input" | "smithy.api#output" | "smithy.api#error"
                ) && invalid_io.contains(target))
            {
                return Ok(());
            }
            let primary = traits::location(origins, target, id)
                .or_else(|| traits::declaration_location(declarations, target));
            if let Some(primary) = primary {
                emit(Diagnostic {
                    kind,
                    primary,
                    related: None,
                })?;
            }
            Ok(())
        })
    }

    fn visit_selectors<E>(
        &self,
        unavailable: Option<&BTreeSet<&str>>,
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
            let graph = graph.get_or_init(|| Graph::new(self));
            let matches = graph.targets(&steps, &applications);
            let recovered = OnceCell::new();
            for &(target, id) in &applications {
                let Some(&index) = graph.ids.get(target) else {
                    continue;
                };
                if graph.nodes[index].unresolved_member {
                    continue; // Unresolved target already diagnosed.
                }
                if !matches.contains(&index) {
                    // Only defer a failure if it matches when the missing
                    // relationships are present. Each graph needs its own caches.
                    let rescued = recovered.get_or_init(|| {
                        let graph = incomplete
                            .get_or_init(|| graph.with_missing_edges(unavailable?))
                            .as_ref()?;
                        let steps = parser::parse(selector).ok()?;
                        Some(graph.targets(&steps, &applications))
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
        let graph = Graph::new(&model);
        for node in &graph.nodes {
            if let Some(selector) = constraint(node.traits) {
                let steps = parser::parse(selector)
                    .unwrap_or_else(|at| panic!("{}: {selector} at {at}", node.id));
                drop(graph.all(&steps));
            }
        }
    }
}
