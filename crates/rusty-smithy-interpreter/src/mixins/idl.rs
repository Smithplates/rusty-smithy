use std::{
    collections::{BTreeMap, HashMap, HashSet},
    convert::Infallible,
};

use rusty_smithy_ast::{Document, Shape, SpannedText, Target};

use super::{ParentError, Parents, SelectedParents, TraitOrigins, select_shape};
use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, Model, ResolvedMember, ResolvedShape,
    Scope, ShapeId, SourceRange, Traits, aggregate::dependency_components, namespace, shapes,
    target::Resolver,
};

type Imports<'a> = BTreeMap<&'a str, &'a SpannedText>;

#[derive(Default)]
pub(crate) struct IdlSelection<'a> {
    selected: Vec<SelectedParents<'a>>,
    diagnostics: Vec<Diagnostic>,
    // An unknown ancestor can contain the name a local elision is looking for.
    pub unknown_ancestors: HashSet<&'a str>,
}

struct Input<'a, 's> {
    source: &'a str,
    shape: &'a Shape,
    namespace: &'a str,
    imports: &'s Imports<'a>,
}

struct Preview<'a, 'd, 's, 'o> {
    resolver: Resolver<'d, 's>,
    direct: &'s BTreeMap<String, Traits>,
    origins: &'s mut TraitOrigins<'o>,
    inputs: HashMap<&'a str, Input<'d, 's>>,
    effective: HashMap<&'a str, Vec<ResolvedMember>>,
    results: HashMap<&'a str, (SelectedParents<'a>, Vec<Diagnostic>)>,
}

pub(crate) fn select_idl_parents<'a, 'd, E>(
    resolver: &mut Resolver<'d, '_>,
    ordered: &[&'a str],
    parents: &'a Parents,
    files: &[(&'d str, &'d Document)],
    bindings: &[Imports<'d>],
    origins: &mut TraitOrigins<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<IdlSelection<'a>, E> {
    if ordered.is_empty() {
        return Ok(IdlSelection::default());
    }

    let positions: HashMap<_, _> = ordered.iter().enumerate().map(|(i, &id)| (id, i)).collect();
    let inputs = preview_inputs(files, bindings, ordered, parents, resolver.declarations);
    let dependencies =
        inputs
            .iter()
            .map(|(&id, input)| {
                let mut dependencies = Vec::new();
                if let Some(parents) = parents.get(id) {
                    dependencies.extend(
                        parents
                            .iter()
                            .map(String::as_str)
                            .filter(|p| inputs.contains_key(p)),
                    );
                }
                dependencies.extend(input.marker_targets(resolver).iter().filter_map(|target| {
                    positions.get_key_value(target.as_str()).map(|(&id, _)| id)
                }));
                (id, dependencies)
            })
            .collect();

    // Keep previews, including generated shapes, separate from final resolution.
    let mut preview = Preview {
        resolver: Resolver::new(
            resolver.declarations,
            Model {
                shapes: resolver.model.shapes.clone(),
                metadata: BTreeMap::new(),
                traits: resolver.model.traits.clone(),
            },
        ),
        direct: &resolver.model.traits,
        inputs,
        origins,
        effective: HashMap::new(),
        results: HashMap::new(),
    };
    preview.resolve_components(&positions, &dependencies, parents, emit)?;

    let Preview {
        mut results,
        resolver:
            Resolver {
                model:
                    Model {
                        traits: mut effective_traits,
                        ..
                    },
                ..
            },
        ..
    } = preview;
    let mut result = IdlSelection::default();
    for &id in ordered {
        if let Some((selection, findings)) = results.remove(id) {
            if findings
                .iter()
                .any(|d| matches!(d.kind, Kind::UnknownTarget(_)))
                || selection
                    .parents
                    .iter()
                    .any(|parent| result.unknown_ancestors.contains(parent))
            {
                let _ = result.unknown_ancestors.insert(id);
            }
            result.selected.push(selection);
            result.diagnostics.extend(findings);
            if let Some(values) = effective_traits.remove(id) {
                drop(resolver.model.traits.insert(id.into(), values));
            }
        }
    }
    Ok(result)
}

impl IdlSelection<'_> {
    pub(crate) fn apply<E>(
        self,
        model: &mut Model,
        declarations: &mut Declarations<'_>,
        origins: &mut TraitOrigins<'_>,
        private_resource_elisions: &HashMap<String, HashMap<String, String>>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        for diagnostic in self.diagnostics {
            emit(diagnostic)?;
        }
        model.inherit_members(&self.selected, origins);
        super::index_selected_members(&self.selected, declarations);
        check_effective_target_visibility(
            model,
            declarations,
            &self.selected,
            private_resource_elisions,
            emit,
        )
    }
}

fn check_effective_target_visibility<E>(
    model: &Model,
    declarations: &Declarations<'_>,
    selected: &[SelectedParents<'_>],
    private_resource_elisions: &HashMap<String, HashMap<String, String>>,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    for selection in selected {
        let id = selection.id;
        let declaration = &declarations[id];
        let local = declaration.shape.kind.members();
        let rejected = private_resource_elisions.get(id);
        for field in model.shapes[id].members() {
            if rejected.and_then(|fields| fields.get(&field.name)) == Some(&field.target)
                || !model.is_private_target(&field.target, id)
            {
                continue;
            }
            let Some(&(source, member)) = declaration.inherited.get(field.name.as_str()) else {
                continue;
            };
            let local = local.iter().find(|local| local.name.value == field.name);
            let (source, span) = if let Some(local) = local {
                (
                    declaration.source,
                    local.target.span().unwrap_or(&local.name.span),
                )
            } else {
                let span = match &member.target {
                    Target::Elided(span) => span,
                    _ => &member.name.span,
                };
                (source, span)
            };
            let related = local
                .filter(|member| matches!(member.target, Target::Elided(_)))
                .and(declaration.shape.resource.as_ref())
                .map(|binding| SourceRange::new(source, &binding.target.span));
            emit(Diagnostic {
                kind: Kind::PrivateTarget(field.target.clone()),
                primary: SourceRange::new(source, span),
                related,
            })?;
        }
    }
    Ok(())
}

fn preview_inputs<'a, 'd, 's>(
    files: &[(&'d str, &'d Document)],
    bindings: &'s [Imports<'d>],
    ordered: &[&'a str],
    parents: &'a Parents,
    declarations: &Declarations<'_>,
) -> HashMap<&'a str, Input<'d, 's>> {
    let participants: HashSet<_> = ordered
        .iter()
        .copied()
        .chain(
            ordered
                .iter()
                .flat_map(|id| parents[*id].iter().map(String::as_str)),
        )
        .collect();
    let mut inputs = HashMap::new();
    for (&(source, document), imports) in files.iter().zip(bindings) {
        let namespace = namespace(document);
        for shape in shapes(document) {
            if let Some(&id) =
                participants.get(format!("{namespace}#{}", shape.name.value).as_str())
                && declarations
                    .get(id)
                    .is_some_and(|d| std::ptr::eq(d.shape, shape))
            {
                let _ = inputs.insert(
                    id,
                    Input {
                        source,
                        shape,
                        namespace,
                        imports,
                    },
                );
            }
        }
    }
    inputs
}

impl<'a> Preview<'a, '_, '_, '_> {
    fn resolve_components<E>(
        &mut self,
        positions: &HashMap<&'a str, usize>,
        dependencies: &HashMap<&'a str, Vec<&'a str>>,
        parents: &'a Parents,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        for mut component in dependency_components(dependencies) {
            // Always evaluate `with` parents first, even inside a marker cycle.
            component.sort_unstable_by_key(|id| (positions.get(id), *id));
            let cyclic = component.len() > 1 || dependencies[component[0]].contains(&component[0]);
            let mut stabilized = false;
            // Only marker presence is read out of `with` order. Valid bindings
            // accept every parent and stabilize once all root traits are inherited.
            // Invalid bindings can oscillate; bound retries to this component.
            for _ in 0..=component.len() {
                let mut changed = false;
                for &id in &component {
                    changed |= self.resolve(id, parents.get(id).map(Vec::as_slice));
                }
                if !cyclic || !changed {
                    stabilized = true;
                    break;
                }
            }
            if !stabilized {
                let id = component[0];
                let declaration = &self.resolver.declarations[id];
                emit(Diagnostic {
                    kind: Kind::UnstableMixinTargets(id.into()),
                    primary: SourceRange::new(declaration.source, &declaration.shape.name.span),
                    related: None,
                })?;
                // Recover with direct declarations, as for an invalid `with` cycle.
                for &id in &component {
                    self.reset_traits(id);
                    drop(self.results.remove(id));
                }
                for id in component {
                    let _ = self.resolve(id, None);
                }
            }
        }
        Ok(())
    }

    fn resolve(&mut self, id: &'a str, parents: Option<&'a [String]>) -> bool {
        let input = &self.inputs[id];
        let Ok(local) = self.resolver.resolve_members(
            input.source,
            input.namespace,
            input.imports,
            input.shape,
            id,
            &mut |_| Ok::<_, Infallible>(()),
        );
        let Some(parents) = parents else {
            drop(self.effective.insert(id, local));
            return false;
        };
        let mut diagnostics = Vec::new();
        let Ok((selected, fields, overlay)) = select_shape(
            id,
            parents,
            (input.shape.kind.keyword(), &local),
            str::is_empty,
            |parent| {
                let input = self.inputs.get(parent)?;
                let fields = &self.effective[parent];
                Some((
                    (input.shape.kind.keyword(), fields.as_slice()),
                    self.resolver.model.traits.get(parent),
                ))
            },
            self.origins,
            |position, error| {
                let diagnostic = parent_diagnostic(
                    id,
                    &parents[position],
                    position,
                    error,
                    self.resolver.declarations,
                );
                let elision = match &diagnostic.kind {
                    Kind::ConflictingElision { member, .. } => Some(member.clone()),
                    _ => None,
                };
                diagnostics.push(diagnostic);
                Ok::<_, Infallible>(elision)
            },
        );
        let previous = markers(self.resolver.model.traits.get(id));
        self.reset_traits(id);
        overlay.apply(id.into(), &mut self.resolver.model.traits, self.origins);
        drop(self.effective.insert(id, fields));
        drop(self.results.insert(id, (selected, diagnostics)));
        previous != markers(self.resolver.model.traits.get(id))
    }

    fn reset_traits(&mut self, id: &str) {
        drop(self.origins.inherited.remove(id));
        if let Some(direct) = self.direct.get(id) {
            drop(self.resolver.model.traits.insert(id.into(), direct.clone()));
        } else {
            drop(self.resolver.model.traits.remove(id));
        }
    }
}

fn markers(traits: Option<&Traits>) -> [bool; 4] {
    [
        "smithy.api#private",
        "smithy.api#trait",
        "smithy.api#input",
        "smithy.api#output",
    ]
    .map(|marker| traits.is_some_and(|values| values.contains_key(marker)))
}

impl Input<'_, '_> {
    // These are the extra roots read during local member resolution.
    fn marker_targets(&self, resolver: &Resolver<'_, '_>) -> Vec<String> {
        let scope = Scope::File {
            namespace: self.namespace,
            imports: self.imports,
        };
        let resolve = |text: &SpannedText| {
            ShapeId::split(&text.value)
                .resolve(scope, resolver.declarations)
                .0
        };
        let resource = self
            .shape
            .resource
            .as_ref()
            .map(|binding| resolve(&binding.target));
        let mut roots = Vec::new();
        roots.extend(resource.iter().cloned());
        for member in self.shape.kind.members() {
            let mut pending = vec![&member.target];
            while let Some(target) = pending.pop() {
                match target {
                    Target::Absolute(text) | Target::Relative(text) => roots.push(resolve(text)),
                    Target::List { member, .. } => pending.push(member),
                    Target::Map { key, value, .. } => {
                        pending.extend([key.as_ref(), value.as_ref()]);
                    }
                    Target::Elided(_) => {
                        if let Some(ResolvedShape::Resource(fields)) = resource
                            .as_ref()
                            .and_then(|id| resolver.model.shapes.get(id))
                        {
                            let name = &member.name.value;
                            roots.extend(
                                fields
                                    .identifiers
                                    .get(name)
                                    .into_iter()
                                    .chain(fields.properties.get(name))
                                    .cloned(),
                            );
                        }
                    }
                    Target::EnumValue(_) => {}
                }
            }
        }
        roots
    }
}

fn parent_diagnostic(
    id: &str,
    parent: &str,
    position: usize,
    error: ParentError<'_>,
    declarations: &Declarations<'_>,
) -> Diagnostic {
    let declaration = &declarations[id];
    let parent_span = &declaration.shape.mixins[position].span;
    let (kind, span) = match error {
        ParentError::Target(kind) => (kind, parent_span),
        ParentError::Member(first, second) => {
            let name = &first.name;
            let elision = declaration
                .shape
                .kind
                .members()
                .iter()
                .find(|m| m.name.value == *name)
                .map(|m| &m.target);
            match elision {
                Some(Target::Elided(span)) => (
                    Kind::ConflictingElision {
                        member: name.clone(),
                        first: first.target.clone(),
                        second: second.target.clone(),
                    },
                    span,
                ),
                _ => (Kind::MixinConflict(format!("{id}${name}")), parent_span),
            }
        }
    };
    Diagnostic {
        kind,
        primary: SourceRange::new(declaration.source, span),
        related: declarations
            .get(parent)
            .map(|d| SourceRange::new(d.source, &d.shape.name.span)),
    }
}
