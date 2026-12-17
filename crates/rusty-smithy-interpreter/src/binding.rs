use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use rusty_smithy_ast::{Shape, ShapeKind};

use crate::{
    Diagnostic, DiagnosticKind as Kind, FileResolver, Model, ResolvedResource, ResolvedShape,
    SourceRange, TRAIT_ID, UNIT, mixins, operation, prelude, shape_id,
};

pub(super) enum Binding<'a> {
    Unbound,
    Unresolved,
    Rejected,
    Resource(String, &'a Range<usize>, Option<usize>),
}

pub(super) enum Elision {
    Resolved(String),
    Inherited,
    Rejected,
    Ambiguous(Vec<String>),
    Failed(Vec<String>),
}

// A member can affect another member only through inheritance, or by
// blocking a particular parent whose marker governs target eligibility.
#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum Slot<'a> {
    Member(&'a str),
    Marker(&'static str),
    Parent(&'a str),
}

type Node<'a> = (&'a str, Slot<'a>);
type Consumers<'a> = HashMap<Node<'a>, Vec<Node<'a>>>;

#[derive(Clone, Eq, Hash, PartialEq)]
pub(super) enum Contribution<'a> {
    Target {
        owner: String,
        name: &'a str,
        target: &'a str,
        crosses_namespace: bool,
    },
    Inherited {
        owner: &'a str,
        name: String,
        parent: &'a str,
        target: String,
    },
    Conflict(&'a str, &'a str, &'a str),
    Marker(&'a str, &'a str, &'static str),
}

impl Contribution<'_> {
    fn connect<'a>(&'a self, consumers: &mut Consumers<'a>) {
        use Slot::{Marker, Member, Parent};
        let mut edge = |from, to| consumers.entry(from).or_default().push(to);
        match *self {
            Self::Target {
                ref owner,
                name,
                target,
                crosses_namespace,
            } => {
                for marker in operation::ELISION_MARKERS {
                    if marker != operation::PRIVATE || crosses_namespace {
                        edge((target, Marker(marker)), (owner, Member(name)));
                    }
                }
            }
            Self::Inherited {
                owner,
                ref name,
                parent,
                ref target,
            } => {
                let member = (owner, Member(name));
                edge((parent, Member(name)), member);
                for source in [parent, target.as_str()] {
                    if mixins::namespace(source) != mixins::namespace(owner) {
                        edge((source, Marker(operation::PRIVATE)), member);
                    }
                }
            }
            Self::Conflict(owner, name, parent) => {
                edge((owner, Member(name)), (owner, Parent(parent)));
            }
            Self::Marker(parent, owner, name) => {
                let marker = (owner, Marker(name));
                edge((owner, Parent(parent)), marker);
                edge((parent, Marker(name)), marker);
                if mixins::namespace(parent) != mixins::namespace(owner) {
                    edge((parent, Marker(operation::PRIVATE)), marker);
                }
            }
        }
    }
}

pub(super) type Contributions<'a> = HashSet<Contribution<'a>>;

#[derive(Default)]
pub(super) struct MarkerRounds<'a> {
    round: usize,
    checkpoint: HashSet<(&'a str, &'a str)>,
    varying: HashSet<(&'a str, &'a str)>,
    checkpoint_contributions: Contributions<'a>,
    varying_contributions: Contributions<'a>,
}

pub(super) enum MarkerStep {
    Settled,
    Retry,
    Unstable,
}

impl<'a> MarkerRounds<'a> {
    // Compare exact edge states at doubling intervals. Keep only one checkpoint
    // and the edges that varied since it, even for long propagation chains.
    pub(super) fn advance(
        &mut self,
        parents: &mut mixins::Parents<'a>,
        expansion: &mixins::Expansion<'a>,
        model: &Model,
        declarations: &crate::Declarations<'a>,
        mut contributions: Contributions<'a>,
        marker_edges: mixins::MarkerEdges<'a>,
    ) -> MarkerStep {
        let mut changed = false;
        for (&id, edges) in &mut *parents {
            for edge in edges {
                let blocked = expansion.conflicts.contains(&(id, edge.id));
                if edge.blocks_markers != blocked {
                    edge.blocks_markers = blocked;
                    if model.traits.get(edge.id).is_some_and(|values| {
                        values
                            .keys()
                            .any(|name| operation::is_relationship_trait(name))
                    }) {
                        changed = true;
                        let _ = self.varying.insert((id, edge.id));
                    }
                }
            }
        }
        if !changed {
            return MarkerStep::Settled;
        }
        self.round += 1;
        // Independent cycles need not synchronize within a practical period.
        // Allow a full dependency chain to settle before the fallback window.
        let unstable = self.checkpoint == expansion.conflicts
            || (self.round.is_power_of_two() && self.round / 2 > parents.len());
        expansion.record_contributions(model, declarations, &mut contributions);
        contributions.extend(
            marker_edges
                .into_iter()
                .map(|(parent, id, name)| Contribution::Marker(parent, id, name)),
        );
        if !unstable && self.round.is_power_of_two() {
            self.checkpoint.clone_from(&expansion.conflicts);
            self.varying.clear();
            self.checkpoint_contributions = contributions;
            self.varying_contributions.clear();
        } else {
            // Include disappearing contributions, but never a stable target
            // that merely agrees with one side of a changing conflict.
            self.varying_contributions.extend(
                self.checkpoint_contributions
                    .symmetric_difference(&contributions)
                    .cloned(),
            );
        }
        if unstable {
            // Suppress every oscillating contribution for the diagnostic pass,
            // regardless of which phase repeated.
            for (&id, edges) in parents {
                for edge in edges {
                    edge.blocks_markers |= self.varying.contains(&(id, edge.id));
                }
            }
            return MarkerStep::Unstable;
        }
        MarkerStep::Retry
    }

    pub(super) fn unstable_root(&self) -> &str {
        let changed: BTreeSet<_> = self.varying.iter().map(|&(id, _)| id).collect();
        let mut consumers = Consumers::new();
        for contribution in &self.varying_contributions {
            contribution.connect(&mut consumers);
        }
        let mut downstream = HashSet::new();
        let mut origins = BTreeSet::new();
        crate::graph::visit_components(&consumers, |component, cyclic| {
            if !component.iter().any(|id| downstream.contains(id)) {
                if !cyclic || !component.iter().any(|(id, _)| changed.contains(id)) {
                    return;
                }
                origins.extend(
                    component
                        .iter()
                        .map(|&(id, _)| id)
                        .filter(|id| changed.contains(id)),
                );
            }
            for id in component {
                downstream.extend(consumers.get(id).into_iter().flatten().copied());
            }
        });
        origins
            .into_iter()
            .next()
            .unwrap_or_else(|| *changed.first().expect("changed parent"))
    }
}

impl FileResolver<'_, '_> {
    pub(super) fn binding<'a>(
        &self,
        shape: &'a Shape,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Binding<'a> {
        let Some(binding) = &shape.resource else {
            return Binding::Unbound;
        };
        let text = &binding.target;
        let (id, exists, import) =
            shape_id::resolve(&text.value, self.state.scope(), self.declarations);
        let definition = self.declarations.get(&id);
        let kind = if self.has_trait(&id, mixins::MIXIN) {
            Kind::MixinTarget(id)
        } else if let Some(resource) = definition
            .filter(|d| matches!(d.shape_for(self.local_file).kind, ShapeKind::Resource(_)))
        {
            if !self.is_private_from(&id, self.state.namespace) {
                let resource_file = self.local_file.map(|file| {
                    if resource.in_file(file).is_some() {
                        file
                    } else {
                        resource.file_index
                    }
                });
                return Binding::Resource(id, &text.span, resource_file);
            }
            Kind::PrivateResource(id)
        } else if exists {
            Kind::InvalidRelationship {
                property: "for",
                target: id,
            }
        } else {
            Kind::UnknownTarget(id)
        };
        let binding = if matches!(kind, Kind::UnknownTarget(_)) {
            Binding::Unresolved
        } else {
            Binding::Rejected
        };
        diagnostics.push(Diagnostic {
            kind,
            primary: SourceRange::new(self.source, &text.span),
            related: definition
                .map(|d| d.name_range_from(self.local_file.map(|file| (file, self.source))))
                .or_else(|| import.map(|i| SourceRange::new(self.source, &i.span))),
        });
        binding
    }

    fn is_private_from(&self, target: &str, namespace: &str) -> bool {
        mixins::namespace(target) != namespace && self.has_trait(target, "smithy.api#private")
    }

    // Resource fields may refer forward. Check their declared kinds and effective
    // relationship traits without requiring the target's members to be resolved.
    fn eligible_field(
        &self,
        owner: &str,
        target: &str,
        file: Option<usize>,
        identifier: bool,
    ) -> bool {
        let kind = self
            .declarations
            .get(target)
            .map(|d| d.shape_for(file).kind.keyword())
            .or_else(|| {
                prelude::lookup(target)
                    .filter(|s| s.is_public && !s.is_trait)
                    .map(|s| s.kind)
            });
        kind.is_some_and(|kind| {
            (if identifier {
                crate::aggregate::is_string_kind(kind)
            } else {
                target != UNIT && !matches!(kind, "operation" | "service" | "resource")
            }) && !self.has_trait(target, mixins::MIXIN)
                && !self.has_trait(target, TRAIT_ID)
                && !operation::is_io(|id| self.has_trait(target, id))
                && !self.is_private_from(target, mixins::namespace(owner))
        })
    }

    pub(super) fn elide<'a>(
        &self,
        binding: &Binding<'_>,
        resource: impl FnOnce(&str) -> Option<&'a ResolvedShape>,
        (name, span): (&str, &Range<usize>),
        inherited: bool,
        mut participate: impl FnMut(&str, bool),
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Elision {
        let mut related = None;
        let mut report = |kind, related| {
            diagnostics.push(Diagnostic {
                kind,
                primary: SourceRange::new(self.source, span),
                related,
            });
        };
        match binding {
            Binding::Rejected if !inherited => return Elision::Rejected,
            // Leave the member open when the resource or an inherited supplier is unresolved.
            Binding::Unresolved | Binding::Rejected => return Elision::Failed(Vec::new()),
            Binding::Unbound => {}
            Binding::Resource(id, reference, file) => {
                let Some(ResolvedShape::Resource(ResolvedResource {
                    identifiers,
                    properties,
                    ..
                })) = resource(id)
                else {
                    return Elision::Failed(Vec::new());
                };
                related = Some(SourceRange::new(self.source, reference));
                let identifier = identifiers.get(name);
                let property = properties.get(name);
                let key = identifier.filter(|t| self.eligible_field(id, t, *file, true));
                let value = property
                    .filter(|t| Some(*t) != key && self.eligible_field(id, t, *file, false));
                let mut visible = key.into_iter().chain(value).filter(|target| {
                    if self.is_private_from(target, self.state.namespace) {
                        report(Kind::PrivateTarget((*target).clone()), related.clone());
                        return false;
                    }
                    participate(target, mixins::namespace(target) != mixins::namespace(id));
                    true
                });
                match (visible.next(), visible.next()) {
                    (Some(a), Some(b)) => {
                        report(
                            Kind::ConflictingElision {
                                member: name.into(),
                                first: a.clone(),
                                second: b.clone(),
                            },
                            related,
                        );
                        return Elision::Ambiguous(vec![a.clone(), b.clone()]);
                    }
                    (Some(target), _) | (_, Some(target)) => {
                        return Elision::Resolved(target.clone());
                    }
                    // Invalid fields are diagnosed at the resource declaration.
                    (None, None) if identifier.is_some() || property.is_some() => {
                        return Elision::Failed(
                            identifier.into_iter().chain(property).cloned().collect(),
                        );
                    }
                    (None, None) => {}
                }
            }
        }
        if inherited {
            Elision::Inherited
        } else {
            report(Kind::MissingElision(name.into()), related);
            Elision::Rejected
        }
    }
}
