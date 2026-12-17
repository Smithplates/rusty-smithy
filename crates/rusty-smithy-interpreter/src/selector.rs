//! Trait targets are the *outputs* of selectors over the complete model.

use std::borrow::Cow;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use rusty_smithy_ast::Lifecycle;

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
type Selector<'a> = Vec<Step<'a>>;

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
    Root {
        argument: Selector<'a>,
        suffix: Selector<'a>,
        results: OnceCell<Matches>,
    },
    Recursive(Selector<'a>),
    TopDown(Vec<Predicate<'a>>),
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
            let output = graph.select(&self.steps, Cow::Owned(Matches::from([i])));
            if membership {
                output.contains(&i)
            } else {
                !output.is_empty()
            }
        })
    }
}

fn is_kind(kind: &str, selector: &str) -> bool {
    let aggregate = matches!(kind, "list" | "map" | "structure" | "union");
    let service = matches!(kind, "operation" | "service" | "resource");
    match selector {
        "*" => true,
        "simpleType" => !aggregate && !service && kind != "member",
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
        "string" => matches!(kind, "string" | "enum"),
        "integer" => matches!(kind, "integer" | "intEnum"),
        _ => kind == selector,
    }
}

impl Graph<'_> {
    fn targets<'s>(
        &self,
        steps: &'s [Step<'_>],
        applications: &[(&str, &str)],
    ) -> Cow<'s, Matches> {
        // Filters preserve their inputs. Traversals can select a target from
        // an unrelated starting shape and must start with the whole graph.
        if steps.iter().all(|step| {
            matches!(
                step,
                Step::Type(_) | Step::Attribute(_) | Step::Test(_) | Step::Not(_) | Step::In(_)
            )
        }) {
            let candidates = applications
                .iter()
                .filter_map(|&(target, _)| self.ids.get(target).copied())
                .collect();
            self.select(steps, Cow::Owned(candidates))
        } else {
            self.all(steps)
        }
    }

    fn select<'s>(
        &self,
        selector: &'s [Step<'_>],
        mut current: Cow<'s, Matches>,
    ) -> Cow<'s, Matches> {
        for step in selector {
            if current.is_empty() {
                break;
            }
            match step {
                Step::Type(name) => current
                    .to_mut()
                    .retain(|&i| is_kind(self.nodes[i].kind, name)),
                Step::Attribute(attr) => current.to_mut().retain(|&i| attr.matches(&self.nodes[i])),
                Step::Neighbor(reverse, labels) => {
                    current = Cow::Owned(
                        current
                            .iter()
                            .flat_map(|&i| self.nodes[i].neighbors(*reverse, labels))
                            .collect(),
                    );
                }
                Step::Closure => {
                    current = Cow::Owned(self.closure(&current));
                }
                Step::Union(args) => {
                    let mut union = Matches::new();
                    for arg in args {
                        union.extend(self.select(arg, current.clone()).iter().copied());
                    }
                    current = Cow::Owned(union);
                }
                Step::Test(args) => {
                    current
                        .to_mut()
                        .retain(|&i| args.iter().any(|arg| arg.test(self, i, false)));
                }
                Step::Not(arg) => current.to_mut().retain(|&i| !arg.test(self, i, false)),
                Step::In(arg) => current.to_mut().retain(|&i| arg.test(self, i, true)),
                Step::Root {
                    argument,
                    suffix,
                    results,
                } => {
                    current = Cow::Borrowed(
                        results
                            .get_or_init(|| self.select(suffix, self.all(argument)).into_owned()),
                    );
                }
                Step::Recursive(arg) => {
                    let mut visited = Matches::new();
                    while !current.is_empty() {
                        current = self.select(arg, current);
                        current.to_mut().retain(|&i| visited.insert(i));
                    }
                    current = Cow::Owned(visited);
                }
                Step::TopDown(args) => current = Cow::Owned(self.top_down(args, &current)),
            }
        }
        current
    }

    fn all<'s>(&self, steps: &'s [Step<'_>]) -> Cow<'s, Matches> {
        self.select(steps, Cow::Owned((0..self.nodes.len()).collect()))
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

    pub(super) fn record_relationship(&mut self, owner: &str, role: &str, kind: &DiagnosticKind) {
        if role == Lifecycle::Put.keyword() && matches!(kind, DiagnosticKind::UnknownTarget(_)) {
            let _ = self
                .0
                .entry(owner.into())
                .or_default()
                .insert("smithy.api#noReplace".into());
        }
    }
}

impl Model {
    /// Validate selector definitions and applications on a resolved model.
    ///
    /// # Errors
    /// Returns the first invalid selector or incompatible target.
    pub fn validate_trait_selectors(&self) -> Result<(), DiagnosticKind> {
        self.visit_selectors(|_, _, kind| Err(kind))
    }

    pub(super) fn check_selectors<E>(
        &self,
        origins: &traits::Origins,
        declarations: &Declarations<'_>,
        invalid_io: &BTreeSet<String>,
        rejected: &Rejected,
        recover_service: bool,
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
        if !recover_service {
            return self.visit_selectors(report);
        }

        let mut original = Vec::new();
        let mut failed = BTreeSet::new();
        self.visit_selectors(|target, id, kind| {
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
            let checked = corrected.visit_selectors(|target, id, kind| {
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
            for (target, id) in applications {
                let Some(&index) = graph.ids.get(target) else {
                    continue;
                };
                if graph.nodes[index].unresolved_member {
                    continue; // Unresolved target already diagnosed.
                }
                if !matches.contains(&index) {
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
