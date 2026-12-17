use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_ast::{
    EntityProperty, EntityPropertyKind as Property, Lifecycle, ShapeKind, SpannedText,
};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, Model, ResolvedShape, Scope, ShapeId,
    SourceRange, UNIT, mixins::is_private_from, operation, prelude,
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

impl<'a> EntityRef<'a> {
    /// Smithy shape keyword.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Service(_) => "service",
            Self::Resource(_) => "resource",
        }
    }

    fn relationships(self) -> Vec<(&'static str, &'a str)> {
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
pub(super) struct Locations(BTreeMap<String, BTreeMap<(&'static str, String), SourceRange>>);

impl Locations {
    // Resolve forward bindings with the resource file's own imports.
    pub(super) fn collect_resources(
        &mut self,
        document: &rusty_smithy_ast::Document,
        source: &str,
        imports: &BTreeMap<&str, crate::ImportBinding<'_>>,
        declarations: &Declarations<'_>,
        resources: &mut BTreeMap<String, ResolvedShape>,
    ) {
        let namespace = crate::namespace(document);
        let scope = Scope::File { namespace, imports };
        for shape in crate::shapes(document) {
            if let ShapeKind::Resource(properties) = &shape.kind {
                let id = format!("{namespace}#{}", shape.name.value);
                if declarations
                    .get(&id)
                    .is_some_and(|d| std::ptr::eq(d.shape, shape))
                {
                    let resource =
                        self.resolve(&id, source, scope, declarations, properties, false);
                    drop(resources.insert(id, resource));
                }
            }
        }
    }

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
        let mut resolve = |role, text: &SpannedText| {
            let (target, _) = ShapeId::split(&text.value).resolve(scope, declarations);
            let _ = locations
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
        &self,
        declarations: &Declarations<'_>,
        validate: impl FnOnce(&mut Report<'_, E>) -> Result<(), E>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        validate(&mut |id, role, target, kind| {
            let declaration = &declarations[id];
            let primary = self.0[id]
                .get(&(role, target.to_owned()))
                .cloned()
                .unwrap_or_else(|| {
                    SourceRange::new(declaration.source, &declaration.shape.name.span)
                });
            let related = declarations
                .get(target)
                .map(|d| SourceRange::new(d.source, &d.shape.name.span));
            emit(Diagnostic {
                kind,
                primary,
                related,
            })
        })
    }
}

type Report<'a, E> = dyn FnMut(&str, &'static str, &str, DiagnosticKind) -> Result<(), E> + 'a;

impl Model {
    /// Validate service and resource targets, bindings, cycles and contextual names.
    ///
    /// # Errors
    /// Returns the first invalid relationship or closure.
    pub fn validate_entities(&self) -> Result<(), DiagnosticKind> {
        let report: &mut Report<'_, _> = &mut |_, _, _, kind| Err(kind);
        self.check_entity_graph(
            |target| self.shapes.get(target).map(ResolvedShape::keyword),
            report,
        )?;
        self.check_resource_bindings(report)
    }

    pub(super) fn check_entity_graph<E>(
        &self,
        keyword: impl Fn(&str) -> Option<&'static str>,
        report: &mut Report<'_, E>,
    ) -> Result<(), E> {
        for (id, shape) in &self.shapes {
            if let Some(entity) = shape.entity() {
                let relationships = entity.relationships();
                if matches!(entity, EntityRef::Resource(_))
                    && self.is_mixin(id)
                    && let Some(&(role, target)) = relationships.first()
                {
                    report(id, role, target, DiagnosticKind::MixinResource(id.clone()))?;
                    continue;
                }
                for (role, target) in relationships {
                    if let Err(kind) = self.check_relationship(id, role, target, keyword(target)) {
                        report(id, role, target, kind)?;
                    }
                }
            }
        }
        self.check_containment(report)?;
        for (id, shape) in &self.shapes {
            if let ResolvedShape::Service(service) = shape {
                self.check_service(id, service, report)?;
            }
        }
        Ok(())
    }

    pub(super) fn check_resource_bindings<E>(&self, report: &mut Report<'_, E>) -> Result<(), E> {
        for (id, shape) in &self.shapes {
            if let ResolvedShape::Resource(resource) = shape
                && !self.is_mixin(id)
            {
                self.check_resource(id, resource, report)?;
            }
        }
        Ok(())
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
