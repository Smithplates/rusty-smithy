use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_ast::{EntityProperty, EntityPropertyKind as Property, Lifecycle, SpannedText};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, Model, ResolvedShape, Scope, SourceRange, UNIT,
    has_trait_definition, prelude, shape_id,
};

mod closure;
mod resource;

/// Service relationships use absolute IDs. Renames affect only contextual names.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedService {
    /// Optional opaque service version.
    pub version: Option<String>,
    /// Direct operation bindings.
    pub operations: BTreeSet<String>,
    /// Top-level resources.
    pub resources: BTreeSet<String>,
    /// Errors shared by all operations in the closure.
    pub errors: BTreeSet<String>,
    /// Absolute ID to contextual name.
    pub rename: BTreeMap<String, String>,
}

impl ResolvedService {
    // Apply parents in declaration order, then the consumer.
    pub(super) fn overlay(&mut self, later: &Self) {
        if later.version.is_some() {
            self.version.clone_from(&later.version);
        }
        self.operations.extend(later.operations.iter().cloned());
        self.resources.extend(later.resources.iter().cloned());
        self.errors.extend(later.errors.iter().cloned());
        self.rename.extend(later.rename.clone());
    }
}

/// Resource state and absolute relationship targets.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedResource {
    /// Identifier names and string targets.
    pub identifiers: BTreeMap<String, String>,
    /// State property names and data targets.
    pub properties: BTreeMap<String, String>,
    /// Operation by lifecycle role.
    pub lifecycle: BTreeMap<Lifecycle, String>,
    /// Instance operations outside the lifecycle.
    pub operations: BTreeSet<String>,
    /// Collection operations outside the lifecycle.
    pub collection_operations: BTreeSet<String>,
    /// Child resources.
    pub resources: BTreeSet<String>,
}

/// Borrowed entity passed to model visitors.
#[derive(Clone, Copy, Debug)]
pub enum EntityRef<'a> {
    /// Service definition.
    Service(&'a ResolvedService),
    /// Resource definition.
    Resource(&'a ResolvedResource),
}

impl ResolvedShape {
    pub(super) fn entity(&self) -> Option<EntityRef<'_>> {
        match self {
            Self::Service(service) => Some(EntityRef::Service(service)),
            Self::Resource(resource) => Some(EntityRef::Resource(resource)),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Relationship<'a> {
    pub(super) role: &'static str,
    pub(super) target: &'a str,
    // Resource fields can share a target. Locate them by name instead.
    pub(super) key: &'a str,
}

impl<'a> Relationship<'a> {
    fn new(role: &'static str, target: &'a str) -> Self {
        Self {
            role,
            target,
            key: target,
        }
    }
}

impl<'a> EntityRef<'a> {
    /// Smithy shape keyword.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Service(_) => "service",
            Self::Resource(_) => "resource",
        }
    }

    pub(super) fn relationships(self) -> Vec<Relationship<'a>> {
        let mut edges = Vec::new();
        let resources = match self {
            Self::Service(s) => {
                edges.extend(s.errors.iter().map(|id| Relationship::new("errors", id)));
                edges.extend(
                    s.operations
                        .iter()
                        .map(|id| Relationship::new("operations", id)),
                );
                &s.resources
            }
            Self::Resource(r) => {
                for (role, fields) in [
                    ("identifiers", &r.identifiers),
                    ("properties", &r.properties),
                ] {
                    edges.extend(fields.iter().map(|(key, target)| Relationship {
                        role,
                        target,
                        key,
                    }));
                }
                edges.extend(r.bindings());
                &r.resources
            }
        };
        edges.extend(
            resources
                .iter()
                .map(|id| Relationship::new("resources", id)),
        );
        edges
    }
}

#[derive(Default)]
pub(super) struct Locations(BTreeMap<String, BTreeMap<(&'static str, String), SourceRange>>);

impl Locations {
    pub(super) fn resolve(
        &mut self,
        id: &str,
        source: &str,
        scope: Scope<'_>,
        declarations: &Declarations<'_>,
        properties: &[EntityProperty],
        is_service: bool,
    ) -> ResolvedShape {
        let locations = self.0.entry(id.into()).or_default();
        let mut resolve_target = |role, text: &SpannedText, field: Option<&str>| {
            let (target, _, _) = shape_id::resolve(&text.value, scope, declarations);
            let _ = locations
                .entry((role, field.unwrap_or(&target).to_owned()))
                .or_insert_with(|| SourceRange::new(source, &text.span));
            target
        };
        let mut service = ResolvedService::default();
        let mut resource = ResolvedResource::default();
        let (operations, resources) = if is_service {
            (&mut service.operations, &mut service.resources)
        } else {
            (&mut resource.operations, &mut resource.resources)
        };
        for property in properties {
            let mut resolve = |role, text: &SpannedText| resolve_target(role, text, None);
            match &property.kind {
                Property::Version(text) => service.version = Some(text.value.clone()),
                Property::Operations(ids) => {
                    operations.extend(ids.iter().map(|t| resolve("operations", t)));
                }
                Property::Resources(ids) => {
                    resources.extend(ids.iter().map(|t| resolve("resources", t)));
                }
                Property::Errors(ids) => service
                    .errors
                    .extend(ids.iter().map(|t| resolve("errors", t))),
                Property::Rename(entries) => service.rename.extend(
                    entries
                        .iter()
                        .map(|(k, v)| (resolve("rename", k), v.value.clone())),
                ),
                Property::Identifiers(entries) | Property::Properties(entries) => {
                    let (role, fields) = if matches!(property.kind, Property::Identifiers(_)) {
                        ("identifiers", &mut resource.identifiers)
                    } else {
                        ("properties", &mut resource.properties)
                    };
                    fields.extend(
                        entries.iter().map(|(k, v)| {
                            (k.value.clone(), resolve_target(role, v, Some(&k.value)))
                        }),
                    );
                }
                Property::Lifecycle(role, t) => {
                    drop(resource.lifecycle.insert(*role, resolve(role.keyword(), t)));
                }
                Property::CollectionOperations(ids) => resource
                    .collection_operations
                    .extend(ids.iter().map(|t| resolve("collectionOperations", t))),
            }
        }
        if is_service {
            ResolvedShape::Service(service)
        } else {
            ResolvedShape::Resource(resource)
        }
    }

    pub(super) fn has_local_service_operation(
        &self,
        model: &Model,
        parents: &crate::mixins::Parents<'_>,
        id: &str,
        edge: Relationship<'_>,
    ) -> bool {
        if edge.role != "operations"
            || !matches!(model.shapes.get(id), Some(ResolvedShape::Service(_)))
            || !self
                .0
                .get(id)
                .is_some_and(|locations| locations.contains_key(&(edge.role, edge.key.to_owned())))
        {
            return false;
        }
        // Overlay unions bindings. A local edit cannot remove a parent's copy.
        !parents.get(id).into_iter().flatten().any(|parent| {
            matches!(model.shapes.get(parent.id), Some(ResolvedShape::Service(base))
                if base.operations.contains(edge.target))
        })
    }

    pub(super) fn check<E>(
        &self,
        declarations: &Declarations<'_>,
        local_file: impl Fn(&str) -> Option<usize>,
        validate: impl FnOnce(&mut Report<'_, E>) -> Result<(), E>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        validate(&mut |id, edge, kind| {
            let declaration = &declarations[id];
            let primary = self
                .0
                .get(id)
                .map_or_else(
                    || {
                        declaration
                            .members
                            .get(edge.key)
                            .map(|span| SourceRange::new(declaration.source, span))
                    },
                    |locations| locations.get(&(edge.role, edge.key.to_owned())).cloned(),
                )
                .unwrap_or_else(|| declaration.name_range());
            let related = declarations.get(edge.target).map(|d| {
                d.name_range_from(local_file(id).map(|file| (file, primary.source.as_str())))
            });
            emit(Diagnostic {
                kind,
                primary,
                related,
            })
        })
    }
}

type Report<'a, E> = dyn FnMut(&str, Relationship<'_>, DiagnosticKind) -> Result<(), E> + 'a;

pub(super) enum ResourceBindingReport<'a, 'report, 'model, E> {
    Diagnostics(&'a mut Report<'report, E>),
    Evidence {
        exclude: &'a mut dyn FnMut(&'model str, Relationship<'model>),
        invalid_identifiers: BTreeSet<&'model str>,
    },
}

impl<'model, E> ResourceBindingReport<'_, '_, 'model, E> {
    fn reject(
        &mut self,
        owner: &'model str,
        edge: Relationship<'model>,
        diagnostic: impl FnOnce() -> DiagnosticKind,
    ) -> Result<(), E> {
        match self {
            Self::Diagnostics(report) => report(owner, edge, diagnostic()),
            Self::Evidence { exclude, .. } => {
                exclude(owner, edge);
                Ok(())
            }
        }
    }

    fn reject_fields(
        &mut self,
        owner: &'model str,
        edge: Relationship<'model>,
        errors: &mut Vec<String>,
    ) -> Result<(), E> {
        errors.drain(..).try_for_each(|name| {
            self.reject(owner, edge, || DiagnosticKind::InvalidResourceField(name))
        })
    }

    fn exclude_invalid_identifiers(
        &mut self,
        owner: &'model str,
        edges: &[Relationship<'model>],
        invalid_input: bool,
        mut carriers: impl Iterator<Item = &'model str>,
    ) {
        if let Self::Evidence {
            exclude,
            invalid_identifiers,
        } = self
            && (invalid_input || carriers.any(|io| invalid_identifiers.contains(io)))
        {
            for &edge in edges {
                exclude(owner, edge);
            }
        }
    }
}

impl Model {
    pub(super) fn forbids_entity_relationships(&self, id: &str, entity: EntityRef<'_>) -> bool {
        matches!(entity, EntityRef::Resource(_)) && self.is_mixin(id)
    }

    /// Validate service and resource targets, bindings, cycles and contextual names.
    ///
    /// # Errors
    /// Returns the first invalid trait definition, relationship or closure.
    pub fn validate_entities(&self) -> Result<(), DiagnosticKind> {
        self.check_entities(&mut |_, _, kind| Err(kind))
    }

    /// Validate operation, service and resource relationships in a decoded model.
    /// The callback can defer noncritical errors for diagnostic plugins.
    ///
    /// # Errors
    /// Returns invalid operation targets and the first error returned by `report`.
    pub fn validate_relationships(
        &self,
        mut report: impl FnMut(DiagnosticKind) -> Result<(), DiagnosticKind>,
    ) -> Result<(), DiagnosticKind> {
        self.check_operation_targets(&mut report)?;
        self.check_entities(&mut |_, _, kind| {
            if kind.is_noncritical_validation_error(Some(self)) {
                report(kind)
            } else {
                Err(kind)
            }
        })
    }

    fn check_entities<E>(&self, report: &mut Report<'_, E>) -> Result<(), E> {
        self.check_entity_targets(None, report)?;
        self.check_entity_graph(None, report)?;
        self.check_resource_bindings(None, ResourceBindingReport::Diagnostics(report))
    }

    pub(super) fn check_entity_targets<E>(
        &self,
        source: Option<(&Declarations<'_>, bool)>,
        report: &mut Report<'_, E>,
    ) -> Result<(), E> {
        for (id, shape) in &self.shapes {
            if let Some(entity) = shape.entity() {
                if has_trait_definition(&self.traits, id) {
                    report(
                        id,
                        Relationship::new("trait", ""),
                        DiagnosticKind::InvalidEntityTraitDefinition {
                            shape_kind: entity.keyword(),
                            id: id.clone(),
                        },
                    )?;
                }
                let relationships = entity.relationships();
                if self.forbids_entity_relationships(id, entity)
                    && let Some(&edge) = relationships.first()
                {
                    report(id, edge, DiagnosticKind::MixinResource(id.clone()))?;
                    continue;
                }
                let declarations = source.map(|(declarations, _)| declarations);
                let file = source
                    .and_then(|(declarations, local)| local.then(|| declarations[id].file_index));
                self.check_edges(id, relationships, (declarations, file), report)?;
            }
        }
        Ok(())
    }

    pub(super) fn check_candidate<E>(
        &self,
        id: &str,
        definition: &ResolvedShape,
        (declarations, file): (&Declarations<'_>, Option<usize>),
        report: &mut Report<'_, E>,
    ) -> Result<(), E> {
        let Some(entity) = definition.entity() else {
            return Ok(());
        };
        let canonical: BTreeSet<_> = self.shapes[id]
            .entity()
            .into_iter()
            .flat_map(EntityRef::relationships)
            .collect();
        let edges = entity.relationships();
        if self.forbids_entity_relationships(id, entity) {
            if canonical.is_empty()
                && let Some(&edge) = edges.first()
            {
                report(id, edge, DiagnosticKind::MixinResource(id.into()))?;
            }
            return Ok(());
        }
        let canonical_file = file.map(|_| declarations[id].file_index);
        let kind = |target: &str, file| {
            declarations
                .get(target)
                .map(|d| d.shape_for(file).kind.keyword())
        };
        self.check_edges(
            id,
            edges.into_iter().filter(|edge| {
                !canonical.contains(edge)
                    || kind(edge.target, file) != kind(edge.target, canonical_file)
            }),
            (Some(declarations), file),
            report,
        )
    }

    fn check_edges<'a, E>(
        &self,
        id: &str,
        relationships: impl IntoIterator<Item = Relationship<'a>>,
        (declarations, file): (Option<&Declarations<'_>>, Option<usize>),
        report: &mut Report<'_, E>,
    ) -> Result<(), E> {
        for edge in relationships {
            let declaration = declarations.and_then(|index| index.get(edge.target));
            if self.shapes.contains_key(edge.target)
                && declarations.is_some()
                && declaration.is_none()
            {
                report(id, edge, DiagnosticKind::UnknownTarget(edge.target.into()))?;
                continue;
            }
            let local_kind = file
                .and_then(|file| declaration?.in_file(file))
                .map(|shape| shape.kind.keyword());
            if let Err(kind) = self.check_relationship(id, edge.role, edge.target, local_kind) {
                report(id, edge, kind)?;
            }
        }
        Ok(())
    }

    pub(super) fn check_entity_graph<E>(
        &self,
        incomplete: Option<&BTreeSet<String>>,
        report: &mut Report<'_, E>,
    ) -> Result<(), E> {
        drop(self.check_containment(report)?);
        let mut reported = BTreeSet::new();
        for (id, shape) in &self.shapes {
            if let ResolvedShape::Service(service) = shape {
                self.check_service(id, service, incomplete, &mut reported, report)?;
            }
        }
        Ok(())
    }

    pub(super) fn check_resource_bindings<'model, E>(
        &'model self,
        incomplete: Option<&BTreeSet<String>>,
        mut report: ResourceBindingReport<'_, '_, 'model, E>,
    ) -> Result<(), E> {
        let explicit_errors = self.explicit_identifier_errors();
        match &mut report {
            ResourceBindingReport::Diagnostics(report) => {
                for (structure, member, invalid) in explicit_errors {
                    report(
                        structure,
                        Relationship::new(resource::RESOURCE_IDENTIFIER, member),
                        DiagnosticKind::InvalidResourceField(invalid.into()),
                    )?;
                }
            }
            ResourceBindingReport::Evidence {
                invalid_identifiers,
                ..
            } => {
                invalid_identifiers.extend(explicit_errors.map(|(structure, _, _)| structure));
            }
        }
        let inherited = self.parent_identifiers();
        for (id, shape) in &self.shapes {
            if let ResolvedShape::Resource(resource) = shape
                && !self.is_mixin(id)
            {
                self.check_resource(
                    id,
                    resource,
                    inherited.get(id.as_str()),
                    incomplete,
                    &mut report,
                )?;
            }
        }
        Ok(())
    }

    /// Test a single unambiguous replacement without changing the assembled model.
    pub(super) fn repair_service_operation(&self, id: &str) -> Option<Self> {
        let ResolvedShape::Service(service) = self.shapes.get(id)? else {
            return None;
        };
        if service.operations.len() != 1 {
            return None;
        }
        let mut candidates = self.shapes.iter().filter(|(target, shape)| {
            matches!(shape, ResolvedShape::Operation(_))
                && self
                    .check_relationship(id, "operations", target, None)
                    .is_ok()
        });
        let (operation, _) = candidates.next()?;
        if candidates.next().is_some() {
            return None;
        }
        let mut corrected = self.clone();
        let Some(ResolvedShape::Service(service)) = corrected.shapes.get_mut(id) else {
            return None;
        };
        service.operations = [operation.clone()].into();
        corrected.validate_operation_targets().ok()?;
        corrected.validate_entities().ok()?;
        corrected.validate_indexes().ok()?;
        corrected.validate_defaults().ok()?;
        corrected.validate_trait_values().ok()?;
        Some(corrected)
    }

    pub(super) fn check_relationship(
        &self,
        owner: &str,
        property: &'static str,
        target: &str,
        local_kind: Option<&str>,
    ) -> Result<(), DiagnosticKind> {
        let kind = local_kind.or_else(|| self.shapes.get(target).map(ResolvedShape::keyword));
        if self.is_mixin(target) {
            return Err(DiagnosticKind::MixinTarget(target.into()));
        }
        let catalog = prelude::lookup(target);
        if kind.is_none() && catalog.is_none() {
            return Err(DiagnosticKind::UnknownTarget(target.into()));
        }
        let namespace = crate::mixins::namespace(owner);
        let valid = match property {
            "resources" => kind == Some("resource"),
            "errors" => {
                match self.check_operation_target(namespace, property, target, false, local_kind) {
                    Err((kind @ DiagnosticKind::PrivateTarget(_), _)) => return Err(kind),
                    result => result.is_ok(),
                }
            }
            "identifiers" => local_kind.map_or_else(
                || self.is_string_target("smithy.api", target),
                |kind| {
                    crate::aggregate::is_string_kind(kind) && !self.has_dedicated_io_marker(target)
                },
            ),
            "properties" => {
                target != UNIT
                    && !self.has_dedicated_io_marker(target)
                    && !matches!(kind, Some("operation" | "service" | "resource"))
            }
            _ => kind == Some("operation"),
        };
        if !valid || self.is_trait(target) {
            Err(DiagnosticKind::InvalidRelationship {
                property,
                target: target.into(),
            })
        } else if catalog.is_some_and(|s| !s.is_public) {
            Err(DiagnosticKind::UnknownTarget(target.into()))
        } else if self.is_target_private_from(target, namespace) {
            Err(DiagnosticKind::PrivateTarget(target.into()))
        } else {
            Ok(())
        }
    }
}
