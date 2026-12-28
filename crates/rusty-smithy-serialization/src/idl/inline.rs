//! Decide once per shape: every reference must agree on the same declaration.

use std::collections::{BTreeMap, HashSet};

use rusty_smithy_ast::MAX_INLINE_DEPTH;
use rusty_smithy_interpreter::{MetadataValue, Model, ResolvedShape, inline_collection_id};

#[derive(PartialEq, Eq)]
pub(super) struct Collection {
    pub syntax: String,
    rust: String,
    java: String,
    depth: usize,
}

pub(super) fn collections(model: &Model) -> BTreeMap<&str, Collection> {
    if has_java_validation_rules(model) {
        return BTreeMap::new();
    }
    let plan = plan_collections(model);
    // Java's selector graph includes traits Rust omits (e.g. @box on Integer).
    // Even a direct name filter can change a match only Java sees.
    if !plan.is_empty()
        && model.has_only_name_independent_trait_selectors()
        && can_reload(model, &plan, |c| &c.rust)
        && can_reload(model, &plan, |c| &c.java)
    {
        plan
    } else {
        // Nested syntax already embeds other entries. Keep the whole graph explicit.
        BTreeMap::new()
    }
}

// Java can promote name warnings to DANGER and run selectors from applied
// traits, typed metadata and examples. Rust checks only some of these uses
// of @idRef, so keep IDs even when the selector refers to another shape.
fn has_java_validation_rules(model: &Model) -> bool {
    ["shapeClosures", "validators", "severityOverrides"].iter().any(|&key| {
        matches!(model.metadata.get(key), Some(MetadataValue::Array(rules)) if !rules.is_empty())
    }) || model.traits.values().any(|traits| {
        traits.contains_key("smithy.api#metadata")
            || traits.contains_key("smithy.api#idRef")
            || traits.contains_key("smithy.api#traitValidators")
    })
}

// A new ID can collide in a service closure or become a literal reference.
// Check the complete set of substitutions together, including shared targets.
fn can_reload(
    model: &Model,
    plan: &BTreeMap<&str, Collection>,
    generated: fn(&Collection) -> &str,
) -> bool {
    if plan.iter().all(|(&id, c)| id == generated(c)) {
        return true;
    }
    let mut predicted = model.clone();
    for (&id, collection) in plan {
        let new = generated(collection);
        if new != id {
            let Some(shape) = predicted.shapes.remove(id) else {
                return false;
            };
            let Some(traits) = predicted.traits.remove(id) else {
                return false;
            };
            drop(predicted.shapes.insert(new.into(), shape));
            drop(predicted.traits.insert(new.into(), traits));
        }
    }
    // Mixin replay uses saved local declarations as well as effective members.
    let effective_members = predicted
        .shapes
        .values_mut()
        .filter_map(|shape| match shape {
            ResolvedShape::Structure(members)
            | ResolvedShape::Union(members)
            | ResolvedShape::Map(members)
            | ResolvedShape::List(members) => Some(members),
            _ => None,
        });
    for members in effective_members.chain(predicted.overlapping_declarations.values_mut()) {
        for member in members {
            if let Some(target) = plan.get(member.target.as_str()) {
                member.target = generated(target).into();
            }
        }
    }
    if crate::validate_for_write(&predicted).is_err() {
        return false;
    }
    // A new spelling can itself be referenced. Require stable output on reload.
    let next = plan_collections(&predicted);
    next.len() == plan.len() && plan.values().all(|c| next.get(generated(c)) == Some(c))
}

fn plan_collections(model: &Model) -> BTreeMap<&str, Collection> {
    let mut candidates = model
        .traits
        .iter()
        .filter_map(|(id, traits)| {
            (traits.len() == 1
                && matches!(traits.get("smithy.api#synthetic"), Some(MetadataValue::Object(o)) if o.is_empty())
                && id.contains("#_Synthetic")
                && !model.mixins.contains_key(id))
            .then_some(id.as_str())
        })
        .collect::<HashSet<_>>();
    if candidates.is_empty() {
        return BTreeMap::new();
    }
    let mut used = HashSet::new();
    let mut reserved = HashSet::new();
    let mut has_service = false;
    for (owner, shape) in &model.shapes {
        match shape {
            ResolvedShape::Resource(resource) => {
                for target in resource
                    .properties
                    .values()
                    .chain(resource.identifiers.values())
                {
                    let _ = candidates.remove(target.as_str());
                }
            }
            ResolvedShape::Service(service) => {
                has_service = true;
                if let Some(version) = &service.version {
                    preserve_id(version, &mut candidates);
                }
                for (target, name) in &service.rename {
                    let _ = candidates.remove(target.as_str());
                    let _ = reserved.insert(name.to_ascii_lowercase());
                }
            }
            _ => {
                // Inherited targets are written in their declaring mixins.
                for (member, _) in model.member_declarations(owner) {
                    let target = member.target.as_str();
                    if candidates.contains(target) {
                        if target.split_once('#').map(|p| p.0) == owner.split_once('#').map(|p| p.0)
                        {
                            let _ = used.insert(target);
                        } else {
                            let _ = candidates.remove(target);
                        }
                    }
                }
            }
        }
    }
    for entries in std::iter::once(&model.metadata).chain(model.traits.values()) {
        preserve_entries(entries, &mut candidates);
    }

    // Java follows mixin edges and can reject lists Rust considers compatible.
    // In service models, reserve simple names across all namespaces.
    let name_key = |id: &str| {
        if has_service && let Some((_, name)) = id.split_once('#') {
            name.to_ascii_lowercase()
        } else {
            id.to_ascii_lowercase()
        }
    };
    reserved.extend(model.shapes.keys().map(|id| name_key(id)));

    // Both loaders embed nested target names in the parent's longer ID.
    let mut ids: Vec<_> = candidates.intersection(&used).copied().collect();
    ids.sort_unstable_by_key(|&id| (id.len(), id));
    let mut plan = BTreeMap::new();
    for id in ids {
        let Some(collection) = render(model, id, &plan) else {
            continue;
        };
        // Only replace a known generated ID. Reserve the other loader's
        // spelling too: Java flattens dots and underscores to the same token.
        let other = if id == collection.rust {
            &collection.java
        } else if id == collection.java {
            &collection.rust
        } else {
            continue;
        };
        if collection.depth > MAX_INLINE_DEPTH {
            continue;
        }
        if !reserved.insert(name_key(other)) {
            // An earlier entry may already use the same generated name.
            return BTreeMap::new();
        }
        drop(plan.insert(id, collection));
    }
    plan
}

// renameShapes rewrites matching strings (including service versions) and
// object keys. A member ID also depends on its enclosing shape's name.
fn preserve_id(text: &str, candidates: &mut HashSet<&str>) {
    let _ = candidates.remove(text.split_once('$').map_or(text, |p| p.0));
}

fn preserve_entries(entries: &BTreeMap<String, MetadataValue>, candidates: &mut HashSet<&str>) {
    for (key, value) in entries {
        preserve_id(key, candidates);
        preserve_references(value, candidates);
    }
}

fn preserve_references(node: &MetadataValue, candidates: &mut HashSet<&str>) {
    match node {
        MetadataValue::String(s) => preserve_id(s, candidates),
        MetadataValue::Array(values) => {
            for value in values {
                preserve_references(value, candidates);
            }
        }
        MetadataValue::Object(entries) => preserve_entries(entries, candidates),
        _ => {}
    }
}

fn render(model: &Model, id: &str, plan: &BTreeMap<&str, Collection>) -> Option<Collection> {
    let (namespace, _) = id.split_once('#')?;
    let shape = model.shapes.get(id)?;
    let members = shape.members();
    if members
        .iter()
        .any(|m| model.traits.contains_key(&format!("{id}${}", m.name)))
    {
        return None;
    }
    // A map key is always a named string or enum. Only the last target
    // (list element or map value) can itself be an inline collection.
    let (key, target) = match members {
        [member] if matches!(shape, ResolvedShape::List(_)) => (None, &member.target),
        [key, value] if matches!(shape, ResolvedShape::Map(_)) && key.name == "key" => {
            (Some(key.target.as_str()), &value.target)
        }
        _ => return None,
    };
    let nested = plan.get(target.as_str());
    let text = nested.map_or(target, |c| &c.syntax);
    let rust = nested.map_or(target, |c| &c.rust);
    let java = java_token(namespace, nested.map_or(target, |c| &c.java))?;
    let (syntax, rust, java) = if let Some(key) = key {
        let token = java_token(namespace, key)?;
        (
            format!("{{{key}: {text}}}"),
            inline_collection_id(namespace, key, Some(rust)),
            format!("{namespace}#_SyntheticMapOf{token}_To_{java}"),
        )
    } else {
        (
            format!("[{text}]"),
            inline_collection_id(namespace, rust, None),
            format!("{namespace}#_SyntheticListOf{java}"),
        )
    };
    Some(Collection {
        syntax,
        rust,
        java,
        depth: nested.map_or(1, |c| c.depth + 1),
    })
}

// Smithy Java 4a9450b, LoaderUtils.syntheticToken.
fn java_token(namespace: &str, target: &str) -> Option<String> {
    let (owner, name) = target.split_once('#')?;
    Some(if owner == "smithy.api" && !name.starts_with('_') {
        format!("__{name}")
    } else if owner == namespace && (!name.starts_with('_') || name.starts_with("_Synthetic")) {
        format!("_{name}")
    } else {
        format!("_{}_{name}", owner.replace('.', "_"))
    })
}
