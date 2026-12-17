use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_ast::Lifecycle;

use super::{Relationship, Report, ResolvedResource};
use crate::{DiagnosticKind, MetadataValue, Model, ResolvedShape, Traits, mixins::namespace};

const RESOURCE_IDENTIFIER: &str = "smithy.api#resourceIdentifier";

#[derive(Default)]
struct IdentifierBindings<'a> {
    members: BTreeMap<&'a str, &'a str>,
    invalid: bool,
}

struct PropertyChecks<'a, 'r> {
    unused: &'a mut BTreeSet<&'r str>,
    nested: BTreeSet<(&'r str, PropertySource)>,
    ambiguous: BTreeSet<&'r str>,
    errors: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PropertySource {
    Structure,
    Element,
    InferredElement,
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
        let mut unused = resource.properties.keys().map(String::as_str).collect();
        let mut operations = BTreeMap::<_, Vec<_>>::new();
        for edge in resource.bindings() {
            operations.entry(edge.target).or_default().push(edge);
        }
        for (target, edges) in operations {
            let Some(ResolvedShape::Operation(op)) = self.shapes.get(target) else {
                continue;
            };
            let mut checks = PropertyChecks {
                unused: &mut unused,
                nested: BTreeSet::new(),
                ambiguous: BTreeSet::new(),
                errors: Vec::new(),
            };
            let input = self.identifier_bindings(resource, &op.input, false, &mut checks.errors);
            let output = (op.output != op.input)
                .then(|| self.identifier_bindings(resource, &op.output, false, &mut checks.errors));
            let mut checked_bindings = BTreeSet::new();
            let mut checked_properties = BTreeSet::new();
            for edge in edges {
                let role = edge.role;
                let collection = matches!(role, "create" | "list" | "collectionOperations");
                let invalid_binding = checked_bindings.insert(collection)
                    && !input.invalid
                    && ((input.members.len() == resource.identifiers.len()) == collection
                        || (collection
                            && inherited.is_some_and(|names| {
                                names.iter().any(|name| !input.members.contains_key(name))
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
                // Create requires collection identifiers but carries instance properties.
                // Lifecycle edges precede ordinary edges, so list inference runs first.
                let elements = matches!(role, "list" | "collectionOperations");
                if checked_properties.insert(elements) {
                    let sides = std::iter::once((&op.input, &input))
                        .chain(output.as_ref().map(|bindings| (&op.output, bindings)));
                    for (io, bindings) in sides {
                        self.bind_properties(
                            resource,
                            io,
                            elements,
                            role == "list" && io == &op.output,
                            bindings,
                            &mut checks,
                        );
                    }
                }
                for name in checks.errors.drain(..) {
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
        errors: &mut Vec<String>,
    ) -> IdentifierBindings<'a> {
        let mut invalid = false;
        let mut selected = BTreeMap::new();
        let mut explicit = BTreeMap::new();
        let Some(shape @ ResolvedShape::Structure(_)) = self.shapes.get(structure) else {
            return IdentifierBindings::default();
        };
        for (member, traits) in self.members_with_traits(structure, shape) {
            let required = traits.is_some_and(|values| values.contains_key("smithy.api#required"));
            if let Some(value) = traits.and_then(|values| values.get(RESOURCE_IDENTIFIER)) {
                let name = match value {
                    MetadataValue::String(name) if !name.is_empty() => name,
                    _ => {
                        // Already reported by check_explicit_identifiers.
                        invalid = true;
                        continue;
                    }
                };
                if (!inferred && !resource.identifiers.contains_key(name))
                    || !required
                    || !self.is_string_target(namespace(structure), &member.target)
                {
                    invalid = true;
                    errors.push(name.clone());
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
        IdentifierBindings { members, invalid }
    }

    fn bind_properties<'a>(
        &'a self,
        resource: &ResolvedResource,
        io: &'a str,
        collection: bool,
        list_output: bool,
        bindings: &IdentifierBindings<'_>,
        checks: &mut PropertyChecks<'_, 'a>,
    ) {
        let Some(shape @ ResolvedShape::Structure(_)) = self.shapes.get(io) else {
            return;
        };
        // A second carrier mode cannot disambiguate the same IO structure.
        if checks.ambiguous.contains(io) {
            return;
        }
        let mut nested = None;
        let mut candidates = Vec::new();
        for (member, traits) in self.members_with_traits(io, shape) {
            let marked = traits.is_some_and(|t| t.contains_key("smithy.api#nestedProperties"));
            if !marked && !list_output {
                continue;
            }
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
            } else if matches!(
                self.shapes.get(&member.target),
                Some(ResolvedShape::List(_))
            ) {
                // Only a collection binding can supply properties from list elements.
                None
            } else {
                Some(&member.target)
            };
            if marked && nested.replace(target).is_some() {
                checks.errors.push(member.name.clone());
                let _ = checks.ambiguous.insert(io);
            }
        }
        if checks.ambiguous.contains(io) {
            return;
        }
        let (target, source) = match (nested, candidates.as_slice()) {
            (Some(Some(target)), _) if collection => (target, PropertySource::Element),
            (Some(Some(target)), _) => (target, PropertySource::Structure),
            (None | Some(None), _) if !collection => {
                return self.bind_fields(resource, io, checks, PropertySource::Structure, bindings);
            }
            // A collection marker without a list element suppresses inference.
            (None, [target]) if list_output => (*target, PropertySource::InferredElement),
            _ => return,
        };
        if !checks.nested.insert((target, source)) {
            return;
        }
        // A nested structure supplies properties, not another set of IO
        // identifiers. Collection elements can represent individual resources.
        let bindings = if collection {
            self.identifier_bindings(
                resource,
                target,
                source == PropertySource::InferredElement,
                &mut checks.errors,
            )
        } else {
            IdentifierBindings::default()
        };
        self.bind_fields(resource, target, checks, source, &bindings);
    }

    fn bind_fields(
        &self,
        resource: &ResolvedResource,
        id: &str,
        checks: &mut PropertyChecks<'_, '_>,
        source: PropertySource,
        bindings: &IdentifierBindings<'_>,
    ) {
        let Some(shape @ ResolvedShape::Structure(_)) = self.shapes.get(id) else {
            checks.errors.push(id.into());
            return;
        };
        let identifiers: BTreeSet<_> = bindings.members.values().copied().collect();
        let mut bound = BTreeMap::new();
        let implicit = source == PropertySource::InferredElement;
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
                        checks.errors.push(member.name.clone());
                        continue;
                    }
                },
                None => None,
                _ => {
                    checks.errors.push(member.name.clone());
                    continue;
                }
            };
            let name = alias.unwrap_or(&member.name);
            let target = resource.properties.get(name);
            // Element aliases explicitly select a property. On ordinary structures
            // an exclusion prevents usage, but the alias must still name a property.
            if traits.is_some_and(|values| self.is_excluded_property(values))
                && (source == PropertySource::Structure || alias.is_none())
            {
                if alias.is_some() && target.is_none() {
                    checks.errors.push(name.clone());
                }
                continue;
            }
            let _ = checks.unused.remove(name.as_str());
            if implicit {
                continue;
            }
            if property.is_some() || !resource.properties.is_empty() {
                if target != Some(&member.target) {
                    checks.errors.push(name.clone());
                }
                *bound.entry(name).or_insert(0usize) += 1;
            }
        }
        for (name, count) in bound {
            if count > 1 {
                checks.errors.push(name.clone());
            }
        }
    }

    fn is_excluded_property(&self, traits: &Traits) -> bool {
        traits.keys().any(|key| {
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
    }
}
