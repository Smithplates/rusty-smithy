use std::collections::{BTreeSet, HashMap};
use std::ops::Range;

use rusty_smithy_ast::{Shape, Target};

use crate::{
    Diagnostic, DiagnosticKind as Kind, FileResolver, Model, ResolvedResource, ResolvedShape,
    SourceRange, TRAIT_ID, UNIT, mixins, operation, prelude, shape_id,
};

pub(super) enum Binding<'a> {
    Unbound,
    Invalid,
    Resource(String, &'a Range<usize>),
}

pub(super) enum Elision {
    Resolved(String),
    Inherited,
    Failed(Vec<String>),
}

// Only an elision conflict can change the marker inputs after expansion.
// Explicit overrides keep the independent shape traits of their parents.
pub(super) fn update_markers<'a>(
    parents: &mut mixins::Parents<'a>,
    expansion: &mixins::Expansion<'_>,
    model: &Model,
) -> BTreeSet<&'a str> {
    let mut changed = BTreeSet::new();
    for (&id, edges) in parents {
        for edge in edges {
            let blocks_markers = expansion.conflicts.contains(&(id, edge.id));
            if edge.blocks_markers != blocks_markers {
                if model.traits.get(edge.id).is_some_and(|values| {
                    values
                        .keys()
                        .any(|name| operation::is_relationship_trait(name))
                }) {
                    let _ = changed.insert(id);
                }
                edge.blocks_markers = blocks_markers;
            }
        }
    }
    changed
}

// A dependency chain can propagate one marker change per round. If it
// outlasts every mixed root, locate the cycle rather than blaming a consumer.
pub(super) fn unstable_root<'a>(
    parents: &mixins::Parents<'a>,
    declarations: &crate::Declarations<'_>,
    states: &[crate::FileState<'_>],
    model: &Model,
    changed: &BTreeSet<&'a str>,
) -> &'a str {
    let mut edges = HashMap::new();
    for (&id, bases) in parents {
        let declaration = &declarations[id];
        let scope = states[declaration.file_index].scope();
        let mut dependencies: Vec<_> = bases.iter().map(|base| base.id).collect();
        let mut add = |target: &str| {
            if let Some((&target, _)) = parents.get_key_value(target) {
                dependencies.push(target);
            }
        };
        let resource = declaration.shape.resource.as_ref().and_then(|binding| {
            let resource = shape_id::resolve(&binding.target.value, scope, declarations).0;
            add(&resource);
            model.shapes.get(&resource)
        });
        for field in declaration.shape.kind.members() {
            if let Target::Relative(text) | Target::Absolute(text) = &field.target {
                add(&shape_id::resolve(&text.value, scope, declarations).0);
            } else if matches!(field.target, Target::Elided(_))
                && let Some(ResolvedShape::Resource(resource)) = resource
            {
                let name = &field.name.value;
                for target in resource
                    .identifiers
                    .get(name)
                    .into_iter()
                    .chain(resource.properties.get(name))
                {
                    add(target);
                }
            }
        }
        drop(edges.insert(id, dependencies));
    }
    let mut cyclic = BTreeSet::new();
    crate::graph::add_cycles(&edges, &mut cyclic, |id| changed.contains(id));
    cyclic
        .into_iter()
        .next()
        .unwrap_or_else(|| *changed.first().expect("changed parent"))
}

impl FileResolver<'_, '_> {
    pub(super) fn binding<'a>(
        &self,
        shape: &'a Shape,
        model: &Model,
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
        } else if matches!(model.shapes.get(&id), Some(ResolvedShape::Resource(_))) {
            if !self.is_private_from(&id, self.state.namespace) {
                return Binding::Resource(id, &text.span);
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
                .map(crate::Declaration::name_range)
                .or_else(|| import.map(|i| SourceRange::new(self.source, &i.span))),
        });
        Binding::Invalid
    }

    fn is_private_from(&self, target: &str, namespace: &str) -> bool {
        mixins::namespace(target) != namespace && self.has_trait(target, "smithy.api#private")
    }

    // Resource fields may refer forward. Check their declared kinds and effective
    // relationship traits without requiring the target's members to be resolved.
    fn eligible_field(&self, owner: &str, target: &str, identifier: bool) -> bool {
        let kind = self
            .declarations
            .get(target)
            .map(|d| d.shape.kind.keyword())
            .or_else(|| {
                prelude::lookup(target)
                    .filter(|s| s.is_public && !s.is_trait)
                    .map(|s| s.kind)
            });
        kind.is_some_and(|kind| {
            (if identifier {
                matches!(kind, "string" | "enum")
            } else {
                target != UNIT && !matches!(kind, "operation" | "service" | "resource")
            }) && !self.has_trait(target, mixins::MIXIN)
                && !self.has_trait(target, TRAIT_ID)
                && !operation::is_io(|id| self.has_trait(target, id))
                && !self.is_private_from(target, mixins::namespace(owner))
        })
    }

    pub(super) fn elide(
        &self,
        binding: &Binding<'_>,
        model: &Model,
        name: &str,
        span: &Range<usize>,
        inherited: bool,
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
            Binding::Resource(id, reference) => {
                let ResolvedShape::Resource(ResolvedResource {
                    identifiers,
                    properties,
                    ..
                }) = &model.shapes[id]
                else {
                    return Elision::Failed(Vec::new());
                };
                related = Some(SourceRange::new(self.source, reference));
                let identifier = identifiers.get(name);
                let property = properties.get(name);
                match (
                    identifier.filter(|t| self.eligible_field(id, t, true)),
                    property.filter(|t| self.eligible_field(id, t, false)),
                ) {
                    (Some(a), Some(b)) if a != b => {
                        report(
                            Kind::ConflictingElision {
                                member: name.into(),
                                first: a.clone(),
                                second: b.clone(),
                            },
                            related,
                        );
                        return Elision::Failed(vec![a.clone(), b.clone()]);
                    }
                    (Some(target), _) | (_, Some(target)) => {
                        if self.is_private_from(target, self.state.namespace) {
                            report(Kind::PrivateTarget(target.clone()), related);
                            return Elision::Failed(vec![target.clone()]);
                        }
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
