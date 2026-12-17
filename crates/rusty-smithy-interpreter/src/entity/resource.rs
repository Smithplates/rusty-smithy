use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_ast::Lifecycle;

use super::{Report, ResolvedResource};
use crate::{DiagnosticKind, MetadataValue, Model, ResolvedShape, mixins::namespace};

impl ResolvedResource {
    pub(super) fn bindings(&self) -> impl Iterator<Item = (&'static str, &str)> {
        self.lifecycle
            .iter()
            .map(|(role, id)| (role.keyword(), id.as_str()))
            .chain(self.operations.iter().map(|id| ("operations", id.as_str())))
            .chain(
                self.collection_operations
                    .iter()
                    .map(|id| ("collectionOperations", id.as_str())),
            )
    }
}

impl Model {
    pub(super) fn check_resource<E>(
        &self,
        id: &str,
        resource: &ResolvedResource,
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
                    "properties",
                    target,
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
                            "resources",
                            child,
                            DiagnosticKind::InvalidResourceField(name.clone()),
                        )?;
                    }
                }
                for (role, op) in nested.bindings() {
                    if let Some(ResolvedShape::Operation(operation)) = self.shapes.get(op)
                        && let Ok(bindings) =
                            self.identifier_bindings(nested, &operation.input, false)
                        && !resource
                            .identifiers
                            .keys()
                            .all(|name| bindings.contains_key(name.as_str()))
                    {
                        report(
                            child,
                            role,
                            op,
                            DiagnosticKind::InvalidRelationship {
                                property: role,
                                target: op.into(),
                            },
                        )?;
                    }
                }
            }
        }
        let mut unused: BTreeSet<_> = resource.properties.keys().map(String::as_str).collect();
        for (role, target) in resource.bindings() {
            let Some(ResolvedShape::Operation(op)) = self.shapes.get(target) else {
                continue;
            };
            let collection = matches!(role, "create" | "list" | "collectionOperations");
            let bindings = match self.identifier_bindings(resource, &op.input, false) {
                Ok(bindings) => bindings,
                Err(name) => {
                    report(id, role, target, DiagnosticKind::InvalidResourceField(name))?;
                    continue;
                }
            };
            if (bindings.len() == resource.identifiers.len()) == collection
                || !self.has_lifecycle_traits(role, target)
            {
                report(
                    id,
                    role,
                    target,
                    DiagnosticKind::InvalidRelationship {
                        property: role,
                        target: target.into(),
                    },
                )?;
            }
            for (io, output) in [(&op.input, false), (&op.output, true)] {
                let list_output = output && role == "list";
                if let Err(name) =
                    self.bind_properties(resource, io, role, list_output, &mut unused)
                {
                    report(id, role, target, DiagnosticKind::InvalidResourceField(name))?;
                }
            }
        }
        for name in unused {
            report(
                id,
                "properties",
                &resource.properties[name],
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
    ) -> Result<BTreeMap<&'a str, &'a str>, String> {
        let mut selected = BTreeMap::new();
        let mut explicit = BTreeMap::new();
        let Some(shape @ ResolvedShape::Structure(_)) = self.shapes.get(structure) else {
            return Ok(BTreeMap::new());
        };
        for (member, traits) in self.members_with_traits(structure, shape) {
            let required = traits.is_some_and(|values| values.contains_key("smithy.api#required"));
            if let Some(value) =
                traits.and_then(|values| values.get("smithy.api#resourceIdentifier"))
            {
                let MetadataValue::String(name) = value else {
                    return Err(member.name.clone());
                };
                let declared = resource.identifiers.contains_key(name);
                if inferred && !declared {
                    continue;
                }
                if !declared
                    || !required
                    || !self.is_string_target(namespace(structure), &member.target)
                    || explicit.insert(name.as_str(), (member, required)).is_some()
                {
                    return Err(name.clone());
                }
            } else {
                let _ = selected.insert(member.name.as_str(), (member, required));
            }
        }
        selected.extend(explicit);
        Ok(selected
            .into_iter()
            .filter(|(name, (member, required))| {
                *required && resource.identifiers.get(*name) == Some(&member.target)
            })
            .map(|(name, (member, _))| (name, member.name.as_str()))
            .collect())
    }

    fn bind_properties(
        &self,
        resource: &ResolvedResource,
        io: &str,
        role: &str,
        list_output: bool,
        unused: &mut BTreeSet<&str>,
    ) -> Result<(), String> {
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
                return Err(member.name.clone());
            }
        }
        if let Some(target) = nested {
            // A collection marker without a list element suppresses inference.
            return target.map_or(Ok(()), |target| {
                self.bind_fields(resource, target, unused, false)
            });
        }
        if !collection {
            return self.bind_fields(resource, io, unused, false);
        }
        if list_output && let [target] = candidates.as_slice() {
            return self.bind_fields(resource, target, unused, true);
        }
        Ok(())
    }

    fn bind_fields(
        &self,
        resource: &ResolvedResource,
        id: &str,
        unused: &mut BTreeSet<&str>,
        implicit: bool,
    ) -> Result<(), String> {
        let Some(shape @ ResolvedShape::Structure(_)) = self.shapes.get(id) else {
            return Err(id.into());
        };
        let identifiers: BTreeSet<_> = self
            .identifier_bindings(resource, id, implicit)?
            .into_values()
            .collect();
        let mut bound = BTreeSet::new();
        for (member, traits) in self.members_with_traits(id, shape) {
            let property = traits.and_then(|values| values.get("smithy.api#property"));
            let alias = match property {
                Some(MetadataValue::Object(args)) => match args.get("name") {
                    Some(MetadataValue::String(name)) => Some(name),
                    None => None,
                    _ => return Err(member.name.clone()),
                },
                None => None,
                _ => return Err(member.name.clone()),
            };
            if alias.is_none()
                && ((property.is_none() && identifiers.contains(member.name.as_str()))
                    || traits.is_some_and(|values| {
                        values.keys().any(|key| {
                            matches!(
                                key.as_str(),
                                "smithy.api#notProperty"
                                    | "smithy.api#idempotencyToken"
                                    | "smithy.api#nestedProperties"
                            ) || self
                                .traits
                                .get(key)
                                .is_some_and(|t| t.contains_key("smithy.api#notProperty"))
                        })
                    }))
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
                        return Err(name.clone());
                    }
                }
                None if !implicit && (property.is_some() || !resource.properties.is_empty()) => {
                    return Err(name.clone());
                }
                None => {}
            }
        }
        Ok(())
    }
}
