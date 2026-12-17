use std::collections::{BTreeSet, HashMap, HashSet};
use std::ops::Range;

use rusty_smithy_ast::{Shape, ShapeKind};

use crate::{
    Diagnostic, DiagnosticKind as Kind, FileResolver, Model, ResolvedResource, ResolvedShape,
    SourceRange, TRAIT_ID, UNIT, mixins, operation, prelude, shape_id,
};

pub(super) enum Binding<'a> {
    Unbound,
    Invalid,
    Resource(String, &'a Range<usize>, Option<usize>),
}

pub(super) enum Elision {
    Resolved(String),
    Inherited,
    Ambiguous(Vec<String>),
    Failed(Vec<String>),
}

pub(super) type Candidates<'a> = HashSet<(String, &'a str, &'a str)>;

#[derive(Default)]
pub(super) struct MarkerRounds<'a> {
    round: usize,
    checkpoint: HashSet<(&'a str, &'a str)>,
    varying: HashSet<(&'a str, &'a str)>,
    checkpoint_elisions: HashSet<(&'a str, &'a str)>,
    varying_elisions: HashSet<(&'a str, &'a str)>,
    checkpoint_candidates: Candidates<'a>,
    varying_candidates: Candidates<'a>,
    checkpoint_markers: mixins::MarkerEdges<'a>,
    varying_markers: mixins::MarkerEdges<'a>,
    contributions: HashMap<(&'a str, &'a str), HashSet<&'a str>>,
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
        candidates: Candidates<'a>,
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
        // Persistent mixin disagreements do not depend on resource markers.
        self.varying_elisions.extend(
            self.checkpoint_elisions
                .symmetric_difference(&expansion.conflicting_elisions),
        );
        self.round += 1;
        // Independent cycles need not synchronize within a practical period.
        // Allow a full dependency chain to settle before the fallback window.
        let unstable = self.checkpoint == expansion.conflicts
            || (self.round.is_power_of_two() && self.round / 2 > parents.len());
        if !unstable && self.round.is_power_of_two() {
            self.checkpoint.clone_from(&expansion.conflicts);
            self.varying.clear();
            self.checkpoint_elisions
                .clone_from(&expansion.conflicting_elisions);
            self.varying_elisions.clear();
            self.checkpoint_candidates = candidates;
            self.varying_candidates.clear();
            self.checkpoint_markers = marker_edges;
            self.varying_markers.clear();
            self.contributions.clear();
        } else {
            self.varying_markers
                .extend(self.checkpoint_markers.symmetric_difference(&marker_edges));
            self.varying_candidates.extend(
                self.checkpoint_candidates
                    .symmetric_difference(&candidates)
                    .cloned(),
            );
        }
        // An eligible provider can be absent in the repeating phase. Keep
        // only edges that actually supplied this member during the window.
        expansion.record_contributions(model, declarations, &mut self.contributions);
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

    // Trace the same member back through the providers of changing conflicts.
    fn elision_providers(
        &self,
        consumers: &mut HashMap<&'a str, Vec<&'a str>>,
    ) -> HashSet<(&'a str, &'a str)> {
        let mut providers = self.varying_elisions.clone();
        let mut pending: Vec<_> = providers.iter().copied().collect();
        while let Some((id, name)) = pending.pop() {
            for &parent in self.contributions.get(&(id, name)).into_iter().flatten() {
                consumers.entry(parent).or_default().push(id);
                if providers.insert((parent, name)) {
                    pending.push((parent, name));
                }
            }
        }
        providers
    }

    // Follow providers to consumers. Ordinary member references do not decide
    // whether a resource field can supply an elided target.
    pub(super) fn unstable_root(&self) -> &str {
        let changed: BTreeSet<_> = self.varying.iter().map(|&(id, _)| id).collect();
        let mut consumers = HashMap::<_, Vec<_>>::new();
        for &(parent, child, _) in &self.varying_markers {
            consumers.entry(parent).or_default().push(child);
        }
        let providers = self.elision_providers(&mut consumers);
        for (id, name, target) in &self.varying_candidates {
            if providers.contains(&(id.as_str(), name)) {
                consumers.entry(target).or_default().push(id);
            }
        }
        let mut downstream = HashSet::new();
        let mut origins = BTreeSet::new();
        crate::graph::visit_components(&consumers, |component, cyclic| {
            if !component.iter().any(|id| downstream.contains(id)) {
                if !cyclic || !component.iter().any(|id| changed.contains(id)) {
                    return;
                }
                origins.extend(component.iter().copied().filter(|id| changed.contains(id)));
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
        diagnostics.push(Diagnostic {
            kind,
            primary: SourceRange::new(self.source, &text.span),
            related: definition
                .map(|d| d.name_range_from(self.local_file.map(|file| (file, self.source))))
                .or_else(|| import.map(|i| SourceRange::new(self.source, &i.span))),
        });
        Binding::Invalid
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
        mut participate: impl FnMut(&str),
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
            Binding::Invalid => return Elision::Failed(Vec::new()),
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
                    participate(target);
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
            Elision::Failed(Vec::new())
        }
    }
}
