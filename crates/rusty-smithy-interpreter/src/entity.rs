use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_ast::{EntityProperty, EntityPropertyKind as Property, Lifecycle, SpannedText};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, Model, ResolvedShape, Scope, ShapeId,
    SourceRange, UNIT, mixins::is_private_from, operation, prelude, reconcile::Candidate,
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

    pub(super) fn changes_entity_graph(&self, original: &Self) -> bool {
        match (self, original) {
            (Self::Service(a), Self::Service(b)) => {
                a.operations != b.operations
                    || a.resources != b.resources
                    || a.errors != b.errors
                    || a.rename != b.rename
            }
            (Self::Resource(a), Self::Resource(b)) => a != b,
            (Self::Service(_) | Self::Resource(_), _) => true,
            _ => false,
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

    pub(super) fn relationships(self) -> Vec<(&'static str, &'a str)> {
        let mut edges = Vec::new();
        let resources = match self {
            Self::Service(s) => {
                edges.extend(s.errors.iter().map(|id| ("errors", id.as_str())));
                edges.extend(s.operations.iter().map(|id| ("operations", id.as_str())));
                &s.resources
            }
            Self::Resource(r) => {
                edges.extend(
                    r.identifiers
                        .values()
                        .map(|id| ("identifiers", id.as_str())),
                );
                edges.extend(r.properties.values().map(|id| ("properties", id.as_str())));
                edges.extend(r.bindings());
                &r.resources
            }
        };
        edges.extend(resources.iter().map(|id| ("resources", id.as_str())));
        edges
    }
}

#[derive(Default)]
pub(super) struct Locations(BTreeMap<(&'static str, String), SourceRange>);

impl Locations {
    pub(super) fn resolve(
        &mut self,
        source: &str,
        scope: Scope<'_>,
        declarations: &Declarations<'_>,
        properties: &[EntityProperty],
        is_service: bool,
    ) -> ResolvedShape {
        let mut resolve = |role, text: &SpannedText| {
            let (target, _) = ShapeId::split(&text.value).resolve(scope, declarations);
            let _ = self
                .0
                .entry((role, target.clone()))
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
            match &property.kind {
                Property::Version(text) => {
                    service.version = Some(text.value.clone());
                }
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
                Property::Identifiers(entries) => resource.identifiers.extend(
                    entries
                        .iter()
                        .map(|(k, v)| (k.value.clone(), resolve("identifiers", v))),
                ),
                Property::Properties(entries) => resource.properties.extend(
                    entries
                        .iter()
                        .map(|(k, v)| (k.value.clone(), resolve("properties", v))),
                ),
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

    pub(super) fn check<E>(
        locations: &BTreeMap<String, Self>,
        model: &mut Model,
        declarations: &Declarations<'_>,
        phase: CheckPhase,
        candidates: Vec<Candidate<'_>>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let mut reported = BTreeMap::<_, Vec<_>>::new();
        let diagnostic = |id: &str, role, target: &str, kind, candidate: Option<&Candidate<'_>>| {
            let (locations, source, shape) = if let Some(c) = candidate.filter(|c| c.id == id) {
                (&c.entity_locations, c.source, c.shape)
            } else {
                let declaration = &declarations[id];
                (&locations[id], declaration.source, declaration.shape)
            };
            locations.diagnostic(
                role,
                target,
                kind,
                || SourceRange::new(source, &shape.name.span),
                declarations,
            )
        };
        let mut report = |id: &str, role, target: &str, kind: DiagnosticKind| {
            if !candidates.is_empty() {
                reported
                    .entry((id.to_owned(), role, target.to_owned()))
                    .or_default()
                    .push(kind.clone());
            }
            emit(diagnostic(id, role, target, kind, None))
        };
        model.check_relationships(
            |id| declarations.get(id).map(|d| d.shape.kind.keyword()),
            |role| is_resource_field(role) == matches!(phase, CheckPhase::ResourceFields),
            &mut report,
        )?;
        if matches!(phase, CheckPhase::ResourceFields) {
            return Ok(());
        }
        model.check_entity_graph(&mut report)?;
        for mut candidate in candidates {
            let id = &candidate.id;
            // Substitute one effective definition and restore it even if emission stops early.
            std::mem::swap(model.shapes.get_mut(id).unwrap(), &mut candidate.definition);
            let mut report = |owner: &str, role, target: &str, kind: DiagnosticKind| {
                let failures = reported
                    .entry((owner.to_owned(), role, target.to_owned()))
                    .or_default();
                if !failures.contains(&kind) {
                    failures.push(kind.clone());
                    emit(diagnostic(owner, role, target, kind, Some(&candidate)))?;
                }
                Ok(())
            };
            let result = match &model.shapes[id] {
                ResolvedShape::Service(service) => model.check_service(id, service, &mut report),
                ResolvedShape::Resource(resource) => {
                    model.check_containment(&mut report).and_then(|()| {
                        if model.is_mixin(id) {
                            report_mixin_resource(
                                id,
                                &EntityRef::Resource(resource).relationships(),
                                |_| true,
                                &mut report,
                            )
                        } else {
                            model.check_resource(id, resource, &mut report)
                        }
                    })
                }
                _ => Ok(()),
            };
            std::mem::swap(model.shapes.get_mut(id).unwrap(), &mut candidate.definition);
            result?;
        }
        Ok(())
    }

    pub(super) fn check_candidate<E>(
        &self,
        candidate: &Candidate<'_>,
        model: &Model,
        declarations: &Declarations<'_>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let Some(entity) = candidate.definition.entity() else {
            return Ok(());
        };
        if matches!(entity, EntityRef::Resource(_)) && model.is_mixin(&candidate.id) {
            return Ok(());
        }
        let canonical: BTreeSet<_> = model.shapes[&candidate.id]
            .entity()
            .into_iter()
            .flat_map(EntityRef::relationships)
            .collect();
        // Shared edges are checked on the assembled graph at their canonical location.
        for (role, target) in entity.relationships().into_iter().collect::<BTreeSet<_>>() {
            if !canonical.contains(&(role, target))
                && let Err(kind) = model.check_relationship(
                    &candidate.id,
                    role,
                    target,
                    declarations.get(target).map(|d| d.shape.kind.keyword()),
                )
            {
                emit(self.diagnostic(
                    role,
                    target,
                    kind,
                    || SourceRange::new(candidate.source, &candidate.shape.name.span),
                    declarations,
                ))?;
            }
        }
        Ok(())
    }

    fn diagnostic(
        &self,
        role: &'static str,
        target: &str,
        kind: DiagnosticKind,
        fallback: impl FnOnce() -> SourceRange,
        declarations: &Declarations<'_>,
    ) -> Diagnostic {
        Diagnostic {
            kind,
            primary: self
                .0
                .get(&(role, target.to_owned()))
                .cloned()
                .unwrap_or_else(fallback),
            related: declarations
                .get(target)
                .map(|d| SourceRange::new(d.source, &d.shape.name.span)),
        }
    }
}

type Report<'a, E> = dyn FnMut(&str, &'static str, &str, DiagnosticKind) -> Result<(), E> + 'a;

#[derive(Clone, Copy)]
pub(super) enum CheckPhase {
    ResourceFields,
    Remaining,
}

fn is_resource_field(role: &str) -> bool {
    matches!(role, "identifiers" | "properties")
}

fn report_mixin_resource<E>(
    id: &str,
    relationships: &[(&'static str, &str)],
    should_check: impl Fn(&'static str) -> bool,
    report: &mut Report<'_, E>,
) -> Result<(), E> {
    if let Some(&(role, target)) = relationships.first()
        && should_check(role)
    {
        report(id, role, target, DiagnosticKind::MixinResource(id.into()))?;
    }
    Ok(())
}

impl Model {
    /// Validate service and resource targets, bindings, cycles and contextual names.
    ///
    /// # Errors
    /// Returns the first invalid relationship or closure.
    pub fn validate_entities(&self) -> Result<(), DiagnosticKind> {
        let mut report = |_: &str, _, _: &str, kind| Err(kind);
        self.check_relationships(
            |id| self.shapes.get(id).map(ResolvedShape::keyword),
            |_| true,
            &mut report,
        )?;
        self.check_entity_graph(&mut report)
    }

    fn check_relationships<E>(
        &self,
        keyword: impl Fn(&str) -> Option<&'static str>,
        should_check: impl Fn(&'static str) -> bool,
        report: &mut Report<'_, E>,
    ) -> Result<(), E> {
        for (id, shape) in &self.shapes {
            if let Some(entity) = shape.entity() {
                let relationships = entity.relationships();
                if matches!(entity, EntityRef::Resource(_)) && self.is_mixin(id) {
                    report_mixin_resource(id, &relationships, &should_check, report)?;
                    continue;
                }
                for (role, target) in relationships {
                    if should_check(role)
                        && let Err(kind) =
                            self.check_relationship(id, role, target, keyword(target))
                    {
                        report(id, role, target, kind)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn check_entity_graph<E>(&self, report: &mut Report<'_, E>) -> Result<(), E> {
        self.check_containment(report)?;
        for (id, shape) in &self.shapes {
            match shape {
                ResolvedShape::Service(service) => self.check_service(id, service, report)?,
                ResolvedShape::Resource(resource) if !self.is_mixin(id) => {
                    self.check_resource(id, resource, report)?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// A model with one repaired service binding, for selector diagnostics only.
    pub(super) fn repair_service_operation(&self) -> Option<Self> {
        let mut broken = None;
        for (id, shape) in &self.shapes {
            let ResolvedShape::Service(service) = shape else {
                continue;
            };
            for target in &service.operations {
                let kind = self.shapes.get(target).map(ResolvedShape::keyword);
                if self
                    .check_relationship(id, "operations", target, kind)
                    .is_err()
                {
                    if broken.is_some() || service.operations.len() != 1 {
                        return None;
                    }
                    broken = Some(id);
                }
            }
        }
        let id = broken?;
        let mut candidates = self.shapes.iter().filter(|(target, shape)| {
            matches!(shape, ResolvedShape::Operation(_))
                && self
                    .check_relationship(id, "operations", target, Some("operation"))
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
        service.operations = [operation.to_owned()].into();
        corrected.validate_operation_targets().ok()?;
        corrected.validate_entities().ok()?;
        corrected.validate_indexes().ok()?;
        Some(corrected)
    }

    // During elision the declaration supplies the kind; resolved members are not needed.
    pub(super) fn check_relationship(
        &self,
        owner: &str,
        property: &'static str,
        target: &str,
        declared_kind: Option<&str>,
    ) -> Result<(), DiagnosticKind> {
        if self.is_mixin(target) {
            return Err(DiagnosticKind::MixinTarget(target.into()));
        }
        let Some(kind) = declared_kind.or_else(|| {
            prelude::lookup(target)
                .filter(|s| s.is_public)
                .map(|s| s.kind)
        }) else {
            return Err(DiagnosticKind::UnknownTarget(target.into()));
        };
        let traits = self.traits.get(target);
        if traits.is_some_and(|traits| is_private_from(traits, target, owner)) {
            return Err(DiagnosticKind::PrivateTarget(target.into()));
        }
        let valid = match property {
            "resources" => declared_kind == Some("resource"),
            "errors" => operation::validate_target(
                property,
                target,
                declared_kind.map(|kind| kind == "structure"),
                traits,
            )
            .is_ok(),
            "identifiers" => matches!(kind, "string" | "enum") && !operation::is_io(traits),
            "properties" => {
                target != UNIT
                    && !matches!(kind, "operation" | "service" | "resource")
                    && !operation::is_io(traits)
            }
            _ => declared_kind == Some("operation"),
        };
        if valid && !self.is_trait_with_declaration(target, declared_kind.is_some()) {
            Ok(())
        } else {
            Err(DiagnosticKind::InvalidRelationship {
                property,
                target: target.into(),
            })
        }
    }
}
