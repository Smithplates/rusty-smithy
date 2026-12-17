//! Trait targets are the *outputs* of selectors over the complete model.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::rc::Rc;

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue, Model, Traits, defaults,
    indexes, traits,
};
use graph::Graph;

mod attribute;
mod graph;
mod parser;

const TRAIT: &str = "smithy.api#trait";
type Matches = BTreeSet<usize>;

struct Selector<'a> {
    steps: Vec<Step<'a>>,
    cached_suffix: Option<(usize, OnceCell<Rc<Matches>>)>,
}

impl<'a> Selector<'a> {
    fn new(steps: Vec<Step<'a>>) -> Self {
        let cached_suffix = steps
            .iter()
            .position(Step::is_input_independent)
            .map(|start| (start, OnceCell::new()));
        Self {
            steps,
            cached_suffix,
        }
    }

    fn is_input_independent(&self) -> bool {
        matches!(self.cached_suffix, Some((0, _)))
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
    Neighbor(bool, Vec<&'a str>),
    Closure,
    Union(Vec<Selector<'a>>),
    Test(Vec<Predicate<'a>>),
    Not(Predicate<'a>),
    In(Predicate<'a>),
    Root(Selector<'a>),
    Recursive(Selector<'a>),
    TopDown(Vec<Predicate<'a>>),
}

impl Step<'_> {
    // These steps yield a fixed set when reached with any nonempty input.
    fn is_input_independent(&self) -> bool {
        match self {
            Self::Root(_) => true,
            Self::Union(args) => args.iter().all(Selector::is_input_independent),
            Self::Recursive(arg) => arg.is_input_independent(),
            _ => false,
        }
    }
}

// Nested predicates can revisit the same vertex along many paths.
struct Predicate<'a> {
    steps: Selector<'a>,
    results: RefCell<BTreeMap<usize, bool>>,
}

impl<'a> Predicate<'a> {
    fn new(steps: Selector<'a>) -> Self {
        Self {
            steps,
            results: RefCell::default(),
        }
    }

    fn test(&self, graph: &Graph<'_>, i: usize, membership: bool) -> bool {
        *self
            .results
            .borrow_mut()
            .entry(i)
            .or_insert_with(|| graph.test(&self.steps, Rc::new(Matches::from([i])), i, membership))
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
        let output = self.select(selector, current);
        if membership {
            output.contains(&i)
        } else {
            !output.is_empty()
        }
    }

    fn targets(&self, selector: &Selector<'_>, applications: &[(&str, &str)]) -> Rc<Matches> {
        // Filters preserve their inputs. Traversals can select a target from
        // an unrelated starting shape and must start with the whole graph.
        if selector.steps.iter().all(|step| {
            matches!(
                step,
                Step::Type(_) | Step::Attribute(_) | Step::Test(_) | Step::Not(_) | Step::In(_)
            )
        }) {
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
        let Some((start, results)) = &selector.cached_suffix else {
            return self.apply_steps(&selector.steps, current);
        };
        let (prefix, suffix) = selector.steps.split_at(*start);
        let current = self.apply_steps(prefix, current);
        if current.is_empty() {
            current
        } else {
            Rc::clone(results.get_or_init(|| self.apply_steps(suffix, current)))
        }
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
                    Rc::make_mut(&mut current).retain(|&i| attr.matches(&self.nodes[i]));
                }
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
                Step::Root(arg) => current = self.all(arg),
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
                Step::TopDown(args) => current = Rc::new(self.top_down(args, &current)),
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

    fn top_down(&self, args: &[Predicate<'_>], current: &Matches) -> Matches {
        let mut pending: Vec<_> = current.iter().map(|&i| (i, false)).collect();
        let mut visited = BTreeSet::new();
        let mut result = Matches::new();
        while let Some((i, inherited)) = pending.pop() {
            let node = &self.nodes[i];
            if !is_kind(node.kind, "serviceType") || !visited.insert((i, inherited)) {
                continue;
            }
            let matched = (inherited || args[0].test(self, i, false))
                && !args.get(1).is_some_and(|arg| arg.test(self, i, false));
            if matched {
                let _ = result.insert(i);
            }
            pending.extend(
                node.neighbors(false, &["resource", "operation"])
                    .map(|next| (next, matched)),
            );
        }
        result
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

#[derive(Clone, Copy)]
pub(super) struct Recovery<'a> {
    pub unavailable: &'a BTreeSet<&'a str>,
    pub service: bool,
}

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
        recovery: Recovery<'_>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let mut report = |target: &str, id: &str, kind| {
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
        };
        if !recovery.service {
            return self.visit_selectors(Some(recovery.unavailable), report);
        }

        let mut original = Vec::new();
        let mut failed = BTreeSet::new();
        self.visit_selectors(Some(recovery.unavailable), |target, id, kind| {
            if matches!(kind, DiagnosticKind::InvalidTraitTarget { .. }) {
                let _ = failed.insert((target, id));
            }
            original.push((target, id, kind));
            Ok::<(), E>(())
        })?;

        if !failed.is_empty()
            && let Some(corrected) = self.repair_service_operation()
        {
            let mut remaining = BTreeSet::new();
            // A separate visit keeps predicate and :root caches local to the graph.
            let checked = corrected.visit_selectors(None, |target, id, kind| {
                if matches!(kind, DiagnosticKind::InvalidTraitTarget { .. }) {
                    if !failed.contains(&(target, id)) {
                        return Err(());
                    }
                    let _ = remaining.insert((target, id));
                }
                Ok(())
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
        unavailable: Option<&BTreeSet<&str>>,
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
