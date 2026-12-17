use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_ast::Lifecycle;

use super::{Relationship, Report, ResolvedResource, ResourceBindingReport};
use crate::{DiagnosticKind, MetadataValue, Model, ResolvedShape, Traits, mixins::namespace};

const RESOURCE_IDENTIFIER: &str = "smithy.api#resourceIdentifier";

#[derive(Default)]
struct IdentifierBindings<'a> {
    members: BTreeMap<&'a str, &'a str>,
    invalid: bool,
}

impl IdentifierBindings<'_> {
    fn violates_binding(
        &self,
        resource: &ResolvedResource,
        inherited: Option<&BTreeSet<&str>>,
        collection: bool,
        partial: bool,
    ) -> bool {
        if self.invalid {
            return false;
        }
        // Missing members may supply identifiers, but a collection operation
        // that already binds every identifier is invalid even in a partial pass.
        if self.members.len() == resource.identifiers.len() {
            return collection;
        }
        !partial
            && (!collection
                || inherited
                    .is_some_and(|names| names.iter().any(|name| !self.members.contains_key(name))))
    }
}

struct PropertyChecks<'a, 'r> {
    unused: &'a mut BTreeSet<&'r str>,
    errors: Vec<String>,
    is_partial: &'a dyn Fn(&str) -> bool,
}

// Prefer the relationship that checks field targets over one that only checks
// names or infers usage when choosing a shared diagnostic's location.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum PropertySource {
    Nested,
    Direct,
    Element,
    Envelope,
    InferredElement,
}

type Sources<'a> = BTreeMap<PropertySource, Relationship<'a>>;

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
        incomplete: Option<&BTreeSet<String>>,
        report: &mut ResourceBindingReport<'_, '_, E>,
    ) -> Result<(), E> {
        let identifiers: BTreeSet<_> = resource
            .identifiers
            .keys()
            .map(|name| name.to_ascii_lowercase())
            .collect();
        for (name, target) in &resource.properties {
            if identifiers.contains(&name.to_ascii_lowercase()) {
                report.reject(
                    id,
                    Relationship {
                        role: "properties",
                        key: name,
                        target,
                    },
                    || DiagnosticKind::InvalidResourceField(name.clone()),
                )?;
            }
        }
        for child in &resource.resources {
            if let Some(ResolvedShape::Resource(nested)) = self.shapes.get(child) {
                for (name, target) in &resource.identifiers {
                    if nested.identifiers.get(name) != Some(target) {
                        report.reject(id, Relationship::new("resources", child), || {
                            DiagnosticKind::InvalidResourceField(name.clone())
                        })?;
                    }
                }
            }
        }
        self.check_operation_bindings(id, resource, inherited, incomplete, report)
    }

    fn check_operation_bindings<E>(
        &self,
        id: &str,
        resource: &ResolvedResource,
        inherited: Option<&BTreeSet<&str>>,
        incomplete: Option<&BTreeSet<String>>,
        report: &mut ResourceBindingReport<'_, '_, E>,
    ) -> Result<(), E> {
        let mut unused: BTreeSet<_> = resource.properties.keys().map(String::as_str).collect();
        let is_partial = |id: &str| incomplete.is_some_and(|ids| ids.contains(id));
        let mut operations = BTreeMap::<_, Vec<_>>::new();
        let per_role = matches!(report, ResourceBindingReport::Evidence(_));
        for edge in resource.bindings() {
            // Diagnostics can share checks and locations across roles.
            operations
                .entry((edge.target, per_role.then_some(edge.role)))
                .or_default()
                .push(edge);
        }
        for ((target, _), edges) in operations {
            let Some(ResolvedShape::Operation(op)) = self.shapes.get(target) else {
                if is_partial(target) {
                    unused.clear();
                }
                continue;
            };
            let partial_operation = is_partial(target);
            let partial_input = is_partial(&op.input) || partial_operation;
            if partial_input || is_partial(&op.output) {
                unused.clear();
            }
            let mut checks = PropertyChecks {
                unused: &mut unused,
                errors: Vec::new(),
                is_partial: &is_partial,
            };
            let input = if is_partial(&op.input) {
                IdentifierBindings::default()
            } else {
                self.identifier_bindings(resource, &op.input, false, &mut checks.errors)
            };
            // Create carries instance properties. Lifecycle edges precede ordinary
            // edges, so list inference takes precedence over collectionOperations.
            let mode = |elements| {
                edges
                    .iter()
                    .copied()
                    .find(|edge| matches!(edge.role, "list" | "collectionOperations") == elements)
            };
            let mut carriers = BTreeMap::new();
            for io in
                std::iter::once(&op.input).chain((op.output != op.input).then_some(&op.output))
            {
                self.property_sources(
                    io,
                    mode(false),
                    mode(true),
                    io == &op.output,
                    &mut carriers,
                    &mut checks,
                );
            }
            let mut checked_bindings = BTreeSet::new();
            for edge in edges {
                let role = edge.role;
                let collection = matches!(role, "create" | "list" | "collectionOperations");
                let invalid_binding = !(partial_input && op.input == crate::UNIT)
                    && checked_bindings.insert(collection)
                    && input.violates_binding(resource, inherited, collection, partial_input);
                if invalid_binding
                    || (!partial_operation && !self.has_lifecycle_traits(role, target))
                {
                    report.reject(id, edge, || DiagnosticKind::InvalidRelationship {
                        property: role,
                        target: target.into(),
                    })?;
                }
                if input.invalid
                    && let ResourceBindingReport::Evidence(exclude) = report
                {
                    exclude(id, edge);
                }
                report.reject_fields(id, edge, &mut checks.errors)?;
            }
            for (io, sources) in carriers {
                let Some(&edge) = sources.values().next() else {
                    continue;
                };
                self.bind_fields(
                    resource,
                    io,
                    &mut checks,
                    &sources,
                    (io == op.input).then_some(&input),
                );
                report.reject_fields(id, edge, &mut checks.errors)?;
            }
        }
        // Remaining bindings cannot prove a property is unused after an omission.
        for name in unused.into_iter().filter(|_| !is_partial(id)) {
            report.reject(
                id,
                Relationship {
                    role: "properties",
                    key: name,
                    target: &resource.properties[name],
                },
                || DiagnosticKind::InvalidResourceField(name.into()),
            )?;
        }
        Ok(())
    }

    fn has_lifecycle_traits(&self, role: &str, target: &str) -> bool {
        let Some(role) = Lifecycle::from_keyword(role) else {
            return true;
        };
        let has = |key| crate::has_trait(&self.traits, target, key);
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

    fn property_sources<'a>(
        &'a self,
        io: &'a str,
        instance: Option<Relationship<'a>>,
        elements: Option<Relationship<'a>>,
        output: bool,
        carriers: &mut BTreeMap<&'a str, Sources<'a>>,
        checks: &mut PropertyChecks<'_, '_>,
    ) {
        if (checks.is_partial)(io) {
            return;
        }
        let Some(shape @ ResolvedShape::Structure(_)) = self.shapes.get(io) else {
            return;
        };
        let list_output = output && elements.is_some_and(|edge| edge.role == "list");
        let mut nested = None;
        let mut ambiguous = false;
        let mut partial_elements = false;
        let mut candidates = Vec::new();
        for (member, traits) in self.members_with_traits(io, shape) {
            let marked = traits.is_some_and(|t| t.contains_key("smithy.api#nestedProperties"));
            if marked && nested.replace(member.target.as_str()).is_some() {
                checks.errors.push(member.name.clone());
                ambiguous = true;
            }
            if (marked || list_output)
                && let Some(ResolvedShape::List(items)) = self.shapes.get(&member.target)
            {
                partial_elements |= (checks.is_partial)(&member.target);
                if let Some(item) = items.first()
                    && matches!(
                        self.shapes.get(&item.target),
                        Some(ResolvedShape::Structure(_))
                    )
                {
                    candidates.push((marked, item.target.as_str()));
                }
            }
        }
        let mut add = |target: &'a str, source, edge| {
            let _ = carriers.entry(target).or_default().insert(source, edge);
        };
        if let Some(edge) = instance.or(elements) {
            add(io, PropertySource::Envelope, edge);
        }
        if ambiguous {
            return;
        }
        if let Some(edge) = instance {
            let (target, source) = match nested {
                Some(target)
                    if !matches!(self.shapes.get(target), Some(ResolvedShape::List(_))) =>
                {
                    (target, PropertySource::Nested)
                }
                _ => (io, PropertySource::Direct),
            };
            add(target, source, edge);
        }
        if let Some(edge) = elements {
            if partial_elements {
                // A lost list item can change which structure supplies properties.
                checks.unused.clear();
            } else if let Some((_, target)) = candidates.iter().find(|(marked, _)| *marked) {
                add(target, PropertySource::Element, edge);
            } else if nested.is_none()
                && let [(_, target)] = candidates.as_slice()
            {
                add(target, PropertySource::InferredElement, edge);
            }
        }
    }

    fn bind_fields(
        &self,
        resource: &ResolvedResource,
        id: &str,
        checks: &mut PropertyChecks<'_, '_>,
        sources: &Sources<'_>,
        input: Option<&IdentifierBindings<'_>>,
    ) {
        if (checks.is_partial)(id) {
            checks.unused.clear();
            return;
        }
        let Some(shape @ ResolvedShape::Structure(_)) = self.shapes.get(id) else {
            checks.errors.push(id.into());
            return;
        };
        let nested = sources.contains_key(&PropertySource::Nested);
        let structure = nested || sources.contains_key(&PropertySource::Direct);
        let explicit = sources.contains_key(&PropertySource::Element);
        let inferred = sources.contains_key(&PropertySource::InferredElement);
        let envelope = sources.contains_key(&PropertySource::Envelope);
        let other = (input.is_none() && (envelope || explicit || inferred)).then(|| {
            self.identifier_bindings(resource, id, !envelope && !explicit, &mut checks.errors)
        });
        let identifiers: BTreeSet<_> = input
            .or(other.as_ref())
            .into_iter()
            .flat_map(|bindings| bindings.members.values().copied())
            .collect();
        let mut bound = BTreeMap::new();
        for (member, traits) in self.members_with_traits(id, shape) {
            let identifier = identifiers.contains(member.name.as_str());
            if identifier && !nested {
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
            let excluded = traits.is_some_and(|values| self.is_excluded_property(values));
            let element = !identifier && (!excluded || alias.is_some());
            let as_structure = structure && !excluded;
            let as_element = explicit && element;
            let strict = as_structure || as_element;
            if strict || (inferred && element) {
                let _ = checks.unused.remove(name.as_str());
            }
            if !strict {
                if alias.is_some() && target.is_none() && (structure || envelope) {
                    checks.errors.push(name.clone());
                }
                continue;
            }
            if property.is_some() || !resource.properties.is_empty() {
                if target != Some(&member.target) {
                    checks.errors.push(name.clone());
                }
                // Only members eligible in the same role can conflict.
                let (structures, elements) = bound.entry(name).or_insert((0, 0));
                *structures += usize::from(as_structure);
                *elements += usize::from(as_element);
            }
        }
        for (name, (structures, elements)) in bound {
            if structures > 1 || elements > 1 {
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
            ) || crate::has_trait(&self.traits, key, "smithy.api#notProperty")
        })
    }
}
