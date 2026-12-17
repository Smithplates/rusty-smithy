use std::{
    collections::{BTreeMap, HashMap, HashSet},
    convert::Infallible,
};

use rusty_smithy_ast::{Document, Shape, SpannedText, Target};

use super::{ParentError, Parents, SelectedParents, TraitOrigins, select_shape};
use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, Model, ResolvedMember, ResolvedShape,
    Scope, ShapeId, SourceRange, Traits,
    aggregate::dependency_components,
    namespace,
    reconcile::Candidate,
    shapes,
    target::{Resolver, private_target_diagnostic},
};

type Imports<'a> = BTreeMap<&'a str, &'a SpannedText>;

#[derive(Default)]
pub(crate) struct IdlSelection<'a> {
    selected: Vec<SelectedParents<'a>>,
    diagnostics: Vec<Failure>,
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
    results: HashMap<&'a str, (SelectedParents<'a>, Vec<Failure>)>,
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
                traits: resolver.model.traits.clone(),
                ..Model::default()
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
                .any(|d| matches!(d.diagnostic.kind, Kind::UnknownTarget(_)))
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
                resolver.model.record_inherited(id, values.keys());
                drop(resolver.model.traits.insert(id.into(), values));
            }
        }
    }
    Ok(result)
}

#[derive(PartialEq, Eq)]
struct FailureKey {
    parent: String,
    kind: Kind,
    conflict: Option<(Option<String>, String, String)>,
}

struct Failure {
    id: String,
    key: FailureKey,
    diagnostic: Diagnostic,
}

#[derive(Default)]
pub(crate) struct Expansion<'a> {
    pub available: HashSet<&'a str>,
    pub conflicts: HashSet<&'a str>,
    failures: HashMap<String, Vec<FailureKey>>,
}

impl Expansion<'_> {
    fn report<E>(&mut self, failure: Failure, emit: &mut Emit<'_, E>) -> Result<(), E> {
        let seen = self.failures.entry(failure.id).or_default();
        if !seen.contains(&failure.key) {
            seen.push(failure.key);
            emit(failure.diagnostic)?;
        }
        Ok(())
    }

    pub(crate) fn compose_candidate<E>(
        &mut self,
        candidate: &mut Candidate<'_>,
        model: &Model,
        declarations: &Declarations<'_>,
        emit: &mut Emit<'_, E>,
    ) -> Result<bool, E> {
        let Candidate {
            id,
            source,
            shape,
            parents,
            definition,
            ..
        } = candidate;
        let mut valid = true;
        let (selected, fields, _) = select_shape(
            id,
            parents,
            (definition.keyword(), definition.members()),
            str::is_empty,
            |parent| {
                let base = model.shapes.get(parent)?;
                Some(((base.keyword(), base.members()), model.traits.get(parent)))
            },
            None,
            |position, error| {
                valid = false;
                self.report(
                    parent_diagnostic(id, parents, position, error, (source, shape), declarations),
                    emit,
                )?;
                Ok(None)
            },
        )?;
        if valid {
            model.compose(definition, &selected, fields);
        }
        Ok(valid)
    }
}

impl<'a> IdlSelection<'a> {
    pub(crate) fn apply<E>(
        self,
        model: &mut Model,
        declarations: &mut Declarations<'_>,
        origins: &mut TraitOrigins<'_>,
        missing_members: &mut BTreeMap<String, String>,
        emit: &mut Emit<'_, E>,
    ) -> Result<Expansion<'a>, E> {
        let mut expansion = Expansion::default();
        for diagnostic in self.diagnostics {
            expansion.report(diagnostic, emit)?;
        }
        for selection in &self.selected {
            if let Some(errors) = expansion.failures.get(selection.id) {
                if errors.iter().any(|e| e.conflict.is_some()) {
                    let _ = expansion.conflicts.insert(selection.id);
                }
            } else if selection.parents.iter().all(|parent| {
                declarations[*parent].shape.mixins.is_empty()
                    || expansion.available.contains(parent)
            }) {
                let _ = expansion.available.insert(selection.id);
            }
        }
        model.inherit_members(
            &self.selected,
            origins,
            Some(super::MemberIndex {
                declarations,
                missing_members,
            }),
        );
        for selection in self.selected {
            let id = selection.id;
            let declaration = &declarations[id];
            model.check_effective_target_visibility(
                id,
                (declaration.source, declaration.shape),
                model.shapes[id].members().iter(),
                (&declaration.inherited, &declaration.failed_member_targets),
                declarations,
                emit,
            )?;
        }
        Ok(expansion)
    }
}

impl Model {
    pub(crate) fn check_effective_target_visibility<'a, E>(
        &self,
        id: &str,
        (file, shape): (&str, &Shape),
        fields: impl Iterator<Item = &'a ResolvedMember>,
        (inherited, failed): (&super::MemberOrigins<'_>, &HashMap<&str, Option<String>>),
        declarations: &Declarations<'_>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let local = shape.kind.members();
        for field in fields {
            if failed.get(field.name.as_str()).and_then(Option::as_ref) == Some(&field.target)
                || !self.is_private_target(&field.target, id)
            {
                continue;
            }
            let Some(&(source, member)) = inherited.get(field.name.as_str()) else {
                continue;
            };
            let local = local.iter().find(|local| local.name.value == field.name);
            let (source, span) = if let Some(local) = local {
                (file, local.target.span().unwrap_or(&local.name.span))
            } else {
                let span = match &member.target {
                    Target::Elided(span) => span,
                    _ => &member.name.span,
                };
                (source, span)
            };
            emit(private_target_diagnostic(
                declarations,
                &field.target,
                source,
                span,
            ))?;
        }
        Ok(())
    }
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
    for (file_index, (&(source, document), imports)) in files.iter().zip(bindings).enumerate() {
        let namespace = namespace(document);
        for (shape, _) in shapes(document) {
            if let Some(&id) =
                participants.get(format!("{namespace}#{}", shape.name.value).as_str())
                && declarations
                    .get(id)
                    .is_some_and(|d| d.is_occurrence(file_index, shape))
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
            (id, None),
            &mut |_| Ok::<_, Infallible>(()),
        );
        let Some(parents) = parents else {
            drop(self.effective.insert(id, local.fields));
            return false;
        };
        let mut diagnostics = Vec::new();
        let Ok((selected, fields, overlay)) = select_shape(
            id,
            parents,
            (input.shape.kind.keyword(), &local.fields),
            str::is_empty,
            |parent| {
                let input = self.inputs.get(parent)?;
                let fields = &self.effective[parent];
                Some((
                    (input.shape.kind.keyword(), fields.as_slice()),
                    self.resolver.model.traits.get(parent),
                ))
            },
            Some(self.origins),
            |position, error| {
                let diagnostic = parent_diagnostic(
                    id,
                    parents,
                    position,
                    error,
                    (input.source, input.shape),
                    self.resolver.declarations,
                );
                let elision = match &diagnostic.diagnostic.kind {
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
    parents: &[String],
    position: usize,
    error: ParentError<'_>,
    (source, shape): (&str, &Shape),
    declarations: &Declarations<'_>,
) -> Failure {
    let parent = &parents[position];
    let parent_span = &shape.mixins[position].span;
    let mut conflict = None;
    let (kind, span) = match error {
        ParentError::Target(kind) => (kind, parent_span),
        ParentError::Member(first, second, earlier) => {
            conflict = Some((
                earlier.map(|index| parents[index].clone()),
                first.target.clone(),
                second.target.clone(),
            ));
            let name = &first.name;
            let elision = shape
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
    Failure {
        id: id.into(),
        key: FailureKey {
            parent: parent.clone(),
            kind: kind.clone(),
            conflict,
        },
        diagnostic: Diagnostic {
            kind,
            primary: SourceRange::new(source, span),
            related: declarations
                .get(parent)
                .map(|d| SourceRange::new(d.source, &d.shape.name.span)),
        },
    }
}
