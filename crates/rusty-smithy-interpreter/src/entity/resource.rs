use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_ast::Lifecycle;

use super::{Relationship, Report, ResolvedResource};
use crate::{DiagnosticKind, MetadataValue, Model, ResolvedShape, mixins::namespace};

const RESOURCE_IDENTIFIER: &str = "smithy.api#resourceIdentifier";

struct IdentifierBindings<'a> {
    members: BTreeMap<&'a str, &'a str>,
    // Keep valid bindings even when another member failed validation.
    status: Result<(), Option<String>>,
}

impl ResolvedResource {
    pub(super) fn bindings(&self) -> impl Iterator<Item = Relationship<'_>> {
        self.lifecycle
            .iter()
            .map(|(role, id)| Relationship::new(role.keyword(), id))
            .chain(
                self.operations
                    .iter()
                    .map(|id| Relationship::new("operations", id)),
            )
            .chain(
                self.collection_operations
                    .iter()
                    .map(|id| Relationship::new("collectionOperations", id)),
            )
    }
}

impl Model {
    // Validate explicit bindings even when no resource selects the structure.
    pub(super) fn check_explicit_identifiers<E>(
        &self,
        report: &mut Report<'_, E>,
    ) -> Result<(), E> {
        let mut seen = BTreeSet::new();
        for (id, traits) in &self.traits {
            if let Some(value) = traits.get(RESOURCE_IDENTIFIER)
                && let Some((structure, member)) = id.split_once('$')
                && matches!(
                    self.shapes.get(structure),
                    Some(ResolvedShape::Structure(_))
                )
            {
                let invalid = match value {
                    MetadataValue::String(name) if name.is_empty() => member.into(),
                    MetadataValue::String(name) if seen.insert((structure, name)) => continue,
                    MetadataValue::String(name) => name.clone(),
                    _ => member.into(),
                };
                report(
                    structure,
                    Relationship::new(RESOURCE_IDENTIFIER, member),
                    DiagnosticKind::InvalidResourceField(invalid),
                )?;
            }
        }
        Ok(())
    }

    // A shared child must bind every parent identifier, but each operation
    // needs only one check regardless of the number of parents.
    pub(super) fn parent_identifiers(&self) -> BTreeMap<&str, BTreeSet<&str>> {
        let mut inherited = BTreeMap::<_, BTreeSet<_>>::new();
        for (id, shape) in &self.shapes {
            if let ResolvedShape::Resource(parent) = shape
                && !self.is_mixin(id)
            {
                for child in &parent.resources {
                    inherited
                        .entry(child.as_str())
                        .or_default()
                        .extend(parent.identifiers.keys().map(String::as_str));
                }
            }
        }
        inherited
    }

    pub(super) fn check_resource<E>(
        &self,
        id: &str,
        resource: &ResolvedResource,
        inherited: Option<&BTreeSet<&str>>,
        report: &mut Report<'_, E>,
    ) -> Result<(), E> {
        let identifiers: BTreeSet<_> = resource
            .identifiers
            .keys()
            .map(|name| name.to_ascii_lowercase())
            .collect();
        for (name, target) in &resource.properties {
            if identifiers.contains(&name.to_ascii_lowercase()) {
                report(
                    id,
                    Relationship {
                        role: "properties",
                        key: name,
                        target,
                    },
                    DiagnosticKind::InvalidResourceField(name.clone()),
                )?;
            }
        }
        for child in &resource.resources {
            if let Some(ResolvedShape::Resource(nested)) = self.shapes.get(child) {
                for (name, target) in &resource.identifiers {
                    if nested.identifiers.get(name) != Some(target) {
                        report(
                            id,
                            Relationship::new("resources", child),
                            DiagnosticKind::InvalidResourceField(name.clone()),
                        )?;
                    }
                }
            }
        }
        self.check_operation_bindings(id, resource, inherited, report)
    }

    fn check_operation_bindings<E>(
        &self,
        id: &str,
        resource: &ResolvedResource,
        inherited: Option<&BTreeSet<&str>>,
        report: &mut Report<'_, E>,
    ) -> Result<(), E> {
        let mut unused: BTreeSet<_> = resource.properties.keys().map(String::as_str).collect();
        for edge in resource.bindings() {
            let Relationship { role, target, .. } = edge;
            let Some(ResolvedShape::Operation(op)) = self.shapes.get(target) else {
                continue;
            };
            let collection = matches!(role, "create" | "list" | "collectionOperations");
            let input = self.identifier_bindings(resource, &op.input, false);
            let bindings = &input.members;
            let invalid_binding = input.status.is_ok()
                && ((bindings.len() == resource.identifiers.len()) == collection
                    || (collection
                        && inherited.is_some_and(|names| {
                            names.iter().any(|name| !bindings.contains_key(name))
                        })));
            if invalid_binding || !self.has_lifecycle_traits(role, target) {
                report(
                    id,
                    edge,
                    DiagnosticKind::InvalidRelationship {
                        property: role,
                        target: target.into(),
                    },
                )?;
            }
            let output = self.identifier_bindings(resource, &op.output, false);
            for (io, identifiers, list_output) in [
                (&op.input, input, false),
                (&op.output, output, role == "list"),
            ] {
                let properties = self.bind_properties(
                    resource,
                    io,
                    role,
                    list_output,
                    identifiers.members,
                    &mut unused,
                );
                if let Err(Some(name)) = identifiers.status.and(properties) {
                    report(id, edge, DiagnosticKind::InvalidResourceField(name))?;
                }
            }
        }
        for name in unused {
            report(
                id,
                Relationship {
                    role: "properties",
                    key: name,
                    target: &resource.properties[name],
                },
                DiagnosticKind::InvalidResourceField(name.into()),
            )?;
        }
        Ok(())
    }

    fn has_lifecycle_traits(&self, role: &str, target: &str) -> bool {
        let Some(role) = Lifecycle::from_keyword(role) else {
            return true;
        };
        let has = |key: &str| self.traits.get(target).is_some_and(|t| t.contains_key(key));
        has("smithy.api#readonly") == matches!(role, Lifecycle::Read | Lifecycle::List)
            && (!matches!(role, Lifecycle::Put | Lifecycle::Delete) || has("smithy.api#idempotent"))
    }

    fn identifier_bindings<'a>(
        &'a self,
        resource: &ResolvedResource,
        structure: &'a str,
        inferred: bool,
    ) -> IdentifierBindings<'a> {
        let mut status = Ok(());
        let mut selected = BTreeMap::new();
        let mut explicit = BTreeMap::new();
        let Some(shape @ ResolvedShape::Structure(_)) = self.shapes.get(structure) else {
            return IdentifierBindings {
                members: BTreeMap::new(),
                status,
            };
        };
        for (member, traits) in self.members_with_traits(structure, shape) {
            let required = traits.is_some_and(|values| values.contains_key("smithy.api#required"));
            if let Some(value) = traits.and_then(|values| values.get(RESOURCE_IDENTIFIER)) {
                let name = match value {
                    MetadataValue::String(name) if !name.is_empty() => name,
                    _ => {
                        // Already reported by check_explicit_identifiers.
                        status = status.and(Err(None));
                        continue;
                    }
                };
                if (!inferred && !resource.identifiers.contains_key(name))
                    || !required
                    || !self.is_string_target(namespace(structure), &member.target)
                {
                    status = status.and(Err(Some(name.clone())));
                    continue;
                }
                let _ = explicit.insert(name.as_str(), (member, required));
            } else {
                let _ = selected.insert(member.name.as_str(), (member, required));
            }
        }
        selected.extend(explicit);
        let members = selected
            .into_iter()
            .filter(|(name, (member, required))| {
                *required && resource.identifiers.get(*name) == Some(&member.target)
            })
            .map(|(name, (member, _))| (name, member.name.as_str()))
            .collect();
        IdentifierBindings { members, status }
    }

    fn bind_properties(
        &self,
        resource: &ResolvedResource,
        io: &str,
        role: &str,
        list_output: bool,
        bindings: BTreeMap<&str, &str>,
        unused: &mut BTreeSet<&str>,
    ) -> Result<(), Option<String>> {
        let Some(shape @ ResolvedShape::Structure(_)) = self.shapes.get(io) else {
            return Ok(());
        };
        let collection = matches!(role, "list" | "collectionOperations");
        let mut nested = None;
        let mut candidates = Vec::new();
        for (member, traits) in self.members_with_traits(io, shape) {
            let target = if collection {
                if let Some(ResolvedShape::List(items)) = self.shapes.get(&member.target)
                    && let Some(item) = items.first()
                    && matches!(
                        self.shapes.get(&item.target),
                        Some(ResolvedShape::Structure(_))
                    )
                {
                    candidates.push(&item.target);
                    Some(&item.target)
                } else {
                    None
                }
            } else {
                Some(&member.target)
            };
            let marked = traits.is_some_and(|t| t.contains_key("smithy.api#nestedProperties"));
            if !marked {
                continue;
            }
            if nested.replace(target).is_some() {
                return Err(Some(member.name.clone()));
            }
        }
        let (target, implicit) = match (nested, candidates.as_slice()) {
            (Some(Some(target)), _) => (target, false),
            // A collection marker without a list element suppresses inference.
            (None, _) if !collection => {
                return self
                    .bind_fields(resource, io, unused, false, bindings)
                    .map_err(Some);
            }
            (None, [target]) if list_output => (*target, true),
            _ => return Ok(()),
        };
        // A nested structure supplies properties, not another set of IO
        // identifiers. Collection elements can represent individual resources.
        if !collection {
            return self
                .bind_fields(resource, target, unused, implicit, BTreeMap::new())
                .map_err(Some);
        }
        let bindings = self.identifier_bindings(resource, target, implicit);
        let fields = self.bind_fields(resource, target, unused, implicit, bindings.members);
        bindings.status.and(fields.map_err(Some))
    }

    fn bind_fields(
        &self,
        resource: &ResolvedResource,
        id: &str,
        unused: &mut BTreeSet<&str>,
        implicit: bool,
        bindings: BTreeMap<&str, &str>,
    ) -> Result<(), String> {
        let Some(shape @ ResolvedShape::Structure(_)) = self.shapes.get(id) else {
            return Err(id.into());
        };
        let identifiers: BTreeSet<_> = bindings.into_values().collect();
        let mut bound = BTreeSet::new();
        let mut error = None;
        for (member, traits) in self.members_with_traits(id, shape) {
            if identifiers.contains(member.name.as_str()) {
                continue;
            }
            let property = traits.and_then(|values| values.get("smithy.api#property"));
            let alias = match property {
                Some(MetadataValue::Object(args)) => match args.get("name") {
                    Some(MetadataValue::String(name)) => Some(name),
                    None => None,
                    _ => {
                        let _ = error.get_or_insert(&member.name);
                        continue;
                    }
                },
                None => None,
                _ => {
                    let _ = error.get_or_insert(&member.name);
                    continue;
                }
            };
            if alias.is_none()
                && traits.is_some_and(|values| {
                    values.keys().any(|key| {
                        matches!(
                            key.as_str(),
                            "smithy.api#notProperty"
                                | RESOURCE_IDENTIFIER
                                | "smithy.api#idempotencyToken"
                                | "smithy.api#nestedProperties"
                        ) || self
                            .traits
                            .get(key)
                            .is_some_and(|t| t.contains_key("smithy.api#notProperty"))
                    })
                })
            {
                continue;
            }
            let name = alias.unwrap_or(&member.name);
            match resource.properties.get(name) {
                Some(target) => {
                    // An inferred occurrence counts even if its target conflicts.
                    let _ = unused.remove(name.as_str());
                    let first = bound.insert(name);
                    if !implicit && (!first || target != &member.target) {
                        let _ = error.get_or_insert(name);
                    }
                }
                None if !implicit && (property.is_some() || !resource.properties.is_empty()) => {
                    let _ = error.get_or_insert(name);
                }
                None => {}
            }
        }
        error.map_or(Ok(()), |name| Err(name.clone()))
    }
}
