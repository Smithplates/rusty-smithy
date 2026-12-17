//! Trait targets are the *outputs* of selectors over the complete model.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};
use std::rc::Rc;

use crate::aggregate::STRING_TARGET_KINDS;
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

fn union_outputs(outputs: impl Iterator<Item = Rc<Matches>>) -> Rc<Matches> {
    let mut outputs = outputs.filter(|set| !set.is_empty());
    let mut combined = outputs.next().unwrap_or_default();
    for output in outputs {
        Rc::make_mut(&mut combined).extend(output.iter().copied());
    }
    combined
}

struct Selector<'a> {
    steps: Vec<Step<'a>>,
    cached_suffix: Option<(usize, OnceCell<Rc<Matches>>)>,
    mixed_step: Option<(usize, OnceCell<Rc<Matches>>)>,
    predicate_step: Option<(usize, OnceCell<Rc<Matches>>)>,
    predicate_output: OnceCell<Rc<Matches>>,
}

struct Suffix<'a, 's> {
    steps: &'s [Step<'a>],
    next: Option<&'s Self>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OutputDependence {
    Fixed,
    Mixed,
    Varying,
}

impl<'a> Selector<'a> {
    fn new(steps: Vec<Step<'a>>) -> Self {
        let cached_suffix = steps
            .iter()
            .position(|step| step.output_dependence() == OutputDependence::Fixed)
            .map(|start| (start, OnceCell::new()));
        let prefix = &steps[..cached_suffix
            .as_ref()
            .map_or(steps.len(), |(start, _)| *start)];
        let mixed_step = prefix
            .iter()
            .position(|step| step.output_dependence() == OutputDependence::Mixed)
            .map(|start| (start, OnceCell::new()));
        let predicate_step = prefix
            .iter()
            .position(Step::has_cached_predicate_output)
            .map(|start| (start, OnceCell::new()));
        Self {
            steps,
            cached_suffix,
            mixed_step,
            predicate_step,
            predicate_output: OnceCell::new(),
        }
    }

    fn is_input_independent(&self) -> bool {
        matches!(self.cached_suffix, Some((0, _)))
    }

    fn leading_mixed_output(&self) -> Option<&OnceCell<Rc<Matches>>> {
        match (&self.cached_suffix, &self.mixed_step) {
            (None, Some((0, cache))) => Some(cache),
            _ => None,
        }
    }

    fn output_dependence(&self) -> OutputDependence {
        if self.is_input_independent() {
            OutputDependence::Fixed
        } else if self.leading_mixed_output().is_some() {
            OutputDependence::Mixed
        } else {
            OutputDependence::Varying
        }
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
    Recursive(Selector<'a>, OnceCell<Rc<Matches>>),
    TopDown(Vec<Predicate<'a>>),
}

impl Step<'_> {
    fn has_cached_predicate_output(&self) -> bool {
        match self {
            Self::Union(args) => args
                .iter()
                .any(|arg| arg.cached_suffix.is_some() || arg.predicate_step.is_some()),
            Self::Recursive(arg, _) => {
                arg.cached_suffix.is_some() || arg.leading_mixed_output().is_some()
            }
            _ => false,
        }
    }

    // Fixed output is guaranteed only when reached with nonempty input.
    fn output_dependence(&self) -> OutputDependence {
        use OutputDependence::{Fixed, Mixed, Varying};
        match self {
            Self::Root(_) => Fixed,
            Self::Union(args) => args
                .iter()
                .map(Selector::output_dependence)
                .reduce(|first, next| if first == next { first } else { Mixed })
                .unwrap_or(Fixed),
            Self::Recursive(arg, _) => arg.output_dependence(),
            _ => Varying,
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
        *self.results.borrow_mut().entry(i).or_insert_with(|| {
            graph.test(&self.steps, Rc::new(Matches::from([i])), None, &|output| {
                if membership {
                    output.contains(&i)
                } else {
                    !output.is_empty()
                }
            })
        })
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
    fn test(
        &self,
        selector: &Selector<'_>,
        current: Rc<Matches>,
        suffix: Option<&Suffix<'_, '_>>,
        accepts: &dyn Fn(&Matches) -> bool,
    ) -> bool {
        if let Some((start, cache)) = &selector.cached_suffix {
            let (prefix, fixed) = selector.steps.split_at(*start);
            // A fixed suffix needs only a nonempty prefix. Membership still
            // refers to the original predicate input, captured by `accepts`.
            return self.test_steps(
                prefix,
                selector.predicate_step.as_ref(),
                Rc::clone(&current),
                None,
                &|set| !set.is_empty(),
            ) && accepts(selector.predicate_output.get_or_init(|| {
                let output = cache.get_or_init(|| self.apply_steps(fixed, current));
                self.apply_suffix(suffix, Rc::clone(output))
            }));
        }
        self.test_steps(
            &selector.steps,
            selector.predicate_step.as_ref(),
            current,
            suffix,
            accepts,
        )
    }

    fn test_steps(
        &self,
        steps: &[Step<'_>],
        cached_step: Option<&(usize, OnceCell<Rc<Matches>>)>,
        current: Rc<Matches>,
        suffix: Option<&Suffix<'_, '_>>,
        accepts: &dyn Fn(&Matches) -> bool,
    ) -> bool {
        if current.is_empty() {
            return false;
        }
        let index = cached_step.map_or(steps.len().saturating_sub(1), |(index, _)| *index);
        let Some(step) = steps.get(index) else {
            return accepts(&self.apply_suffix(suffix, current));
        };
        // Every predicate continuation is fixed by the arm's position in the
        // selector. Share its suffix and cache its effect on fixed outputs.
        let tail = Suffix {
            steps: &steps[index + 1..],
            next: suffix,
        };
        let rest = if tail.steps.is_empty() {
            suffix
        } else {
            Some(&tail)
        };
        match step {
            Step::Union(args) => {
                let current = self.apply_steps(&steps[..index], current);
                args.iter()
                    .any(|arg| self.test(arg, Rc::clone(&current), rest, accepts))
            }
            Step::Recursive(arg, cache) => {
                let current = self.apply_steps(&steps[..index], current);
                if current.is_empty() || arg.cached_suffix.is_some() {
                    return self.test(arg, current, rest, accepts);
                }
                let baseline = self.recursive_baseline(arg, cache, &current);
                if let Some((_, output)) = cached_step
                    && accepts(output.get_or_init(|| self.apply_suffix(rest, Rc::clone(&baseline))))
                {
                    return true;
                }
                let reached = self.recursive_frontier(arg, current, &baseline, |output| {
                    rest.is_none() && accepts(output)
                });
                accepts(&self.apply_suffix(rest, Rc::new(reached)))
            }
            _ => accepts(&self.apply_suffix(suffix, self.apply_steps(steps, current))),
        }
    }

    fn apply_suffix(
        &self,
        mut suffix: Option<&Suffix<'_, '_>>,
        mut current: Rc<Matches>,
    ) -> Rc<Matches> {
        while let Some(tail) = suffix {
            current = self.apply_steps(tail.steps, current);
            suffix = tail.next;
        }
        current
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

    fn recover_targets(
        &self,
        selector: &str,
        applications: &[(&str, &str)],
        matched: &Matches,
    ) -> Matches {
        let mut recovered = self.recover_data_targets(selector, applications, matched);
        if !self.string_targets.is_empty() {
            // Probe the other legal string-target kind independently of
            // generic data targets. Named compatible edges share a vertex.
            let mut graph = self.clone();
            for &i in &self.string_targets {
                graph.nodes[i].kind = STRING_TARGET_KINDS[1];
            }
            recovered.extend(graph.recover_data_targets(selector, applications, matched));
        }
        recovered
    }

    fn recover_data_targets(
        &self,
        selector: &str,
        applications: &[(&str, &str)],
        matched: &Matches,
    ) -> Matches {
        let Ok(steps) = parser::parse(selector) else {
            return Matches::new();
        };
        let partial = self.targets(&steps, applications);
        let targets: Vec<_> = (self.root_count..self.nodes.len())
            .filter(|&i| self.nodes[i].kind == "dataType")
            .collect();
        if targets.is_empty() {
            return partial.as_ref().clone();
        }
        let mut pending: Matches = applications
            .iter()
            .filter_map(|&(target, _)| self.ids.get(target).copied())
            .filter(|&i| {
                !matched.contains(&i) && (partial.contains(&i) || self.nodes[i].unresolved_member)
            })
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
        rescued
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

    fn fixed(&self, selector: &Selector<'_>, current: &Rc<Matches>) -> Rc<Matches> {
        if selector.is_input_independent() {
            return self.select(selector, Rc::clone(current));
        }
        selector
            .leading_mixed_output()
            .map_or_else(Rc::default, |cache| {
                self.fixed_tail(&selector.steps, cache, current)
            })
    }

    // Once reached, a mixed step yields a fixed part and a varying part.
    // Later steps distribute over these parts.
    fn fixed_tail(
        &self,
        tail: &[Step<'_>],
        cache: &OnceCell<Rc<Matches>>,
        current: &Rc<Matches>,
    ) -> Rc<Matches> {
        Rc::clone(cache.get_or_init(|| {
            let fixed = match &tail[0] {
                Step::Union(args) => union_outputs(args.iter().map(|arg| self.fixed(arg, current))),
                Step::Recursive(arg, baseline) => self.recursive_baseline(arg, baseline, current),
                _ => unreachable!("only a union or recursion has mixed output"),
            };
            self.apply_steps(&tail[1..], fixed)
        }))
    }

    fn varying(&self, selector: &Selector<'_>, current: Rc<Matches>) -> Rc<Matches> {
        if selector.is_input_independent() {
            return Rc::default();
        }
        if selector.leading_mixed_output().is_some() {
            return self.varying_tail(&selector.steps, current);
        }
        self.select(selector, current)
    }

    fn varying_tail(&self, tail: &[Step<'_>], current: Rc<Matches>) -> Rc<Matches> {
        let varying = match &tail[0] {
            Step::Union(args) => union_outputs(
                args.iter()
                    .map(|arg| self.varying(arg, Rc::clone(&current))),
            ),
            Step::Recursive(arg, baseline) => {
                let baseline = self.recursive_baseline(arg, baseline, &current);
                Rc::new(self.recursive_frontier(arg, current, &baseline, |_| false))
            }
            _ => unreachable!("only a union or recursion has mixed output"),
        };
        self.apply_steps(&tail[1..], varying)
    }

    fn recursive_baseline(
        &self,
        arg: &Selector<'_>,
        cache: &OnceCell<Rc<Matches>>,
        current: &Rc<Matches>,
    ) -> Rc<Matches> {
        if arg.output_dependence() == OutputDependence::Varying {
            return Rc::default();
        }
        Rc::clone(cache.get_or_init(|| {
            let fixed = self.fixed(arg, current);
            let reached = self.recursive_frontier(arg, Rc::clone(&fixed), &fixed, |_| false);
            union_outputs([fixed, Rc::new(reached)].into_iter())
        }))
    }

    fn recursive(
        &self,
        arg: &Selector<'_>,
        cache: &OnceCell<Rc<Matches>>,
        current: Rc<Matches>,
    ) -> Rc<Matches> {
        if current.is_empty() || arg.cached_suffix.is_some() {
            // Further iterations could only yield the same set or nothing.
            return self.select(arg, current);
        }
        let baseline = self.recursive_baseline(arg, cache, &current);
        let reached = self.recursive_frontier(arg, current, &baseline, |_| false);
        union_outputs([baseline, Rc::new(reached)].into_iter())
    }

    fn recursive_frontier(
        &self,
        arg: &Selector<'_>,
        mut current: Rc<Matches>,
        baseline: &Matches,
        stop: impl Fn(&Matches) -> bool,
    ) -> Matches {
        let mut visited = Matches::new();
        while !current.is_empty() {
            current = self.varying(arg, current);
            Rc::make_mut(&mut current).retain(|&i| !baseline.contains(&i) && visited.insert(i));
            if stop(&current) {
                break;
            }
        }
        visited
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
                    current =
                        union_outputs(args.iter().map(|arg| self.select(arg, Rc::clone(&current))));
                }
                Step::Test(args) => {
                    Rc::make_mut(&mut current)
                        .retain(|&i| args.iter().any(|arg| arg.test(self, i, false)));
                }
                Step::Not(arg) => Rc::make_mut(&mut current).retain(|&i| !arg.test(self, i, false)),
                Step::In(arg) => Rc::make_mut(&mut current).retain(|&i| arg.test(self, i, true)),
                Step::Root(arg) => current = self.all(arg),
                Step::Recursive(arg, cache) => {
                    current = self.recursive(arg, cache, current);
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

pub(super) struct Recovery<'a> {
    pub unavailable_mixins: &'a BTreeSet<&'a str>,
    pub missing_members: &'a BTreeMap<String, String>,
    pub service: bool,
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
        recovery: &Recovery<'_>,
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
            return self.visit_selectors(Some(recovery), report);
        }

        let mut original = Vec::new();
        let mut failed = BTreeSet::new();
        self.visit_selectors(Some(recovery), |target, id, kind| {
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
            let incomplete = || {
                incomplete
                    .get_or_init(|| graph.with_missing_edges(recovery?))
                    .as_ref()
            };
            let recovered = OnceCell::new();
            for &(target, id) in &applications {
                let Some(&index) = graph.ids.get(target) else {
                    continue;
                };
                if !matches.contains(&index) {
                    // Only defer a failure if it matches when the missing
                    // relationships are present. Each graph needs its own caches.
                    let rescued = recovered.get_or_init(|| {
                        incomplete()
                            .map(|graph| graph.recover_targets(selector, &applications, &matches))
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
                    .unwrap_or_else(|at| panic!("{:?}: {selector} at {at}", node.id));
                drop(graph.all(&steps));
            }
        }
    }
}
