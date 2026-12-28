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
    // A rename can empty a capture. Java stops at an empty projection
    // before (first), so Rust validation alone cannot predict that match.
    if !plan.is_empty()
        && model.has_only_simple_trait_selectors()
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

// A new ID can collide in a service closure or change a selector match.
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
    // Only ordinary member targets can refer to an eligible collection.
    for shape in predicted.shapes.values_mut() {
        if let ResolvedShape::Structure(members)
        | ResolvedShape::Union(members)
        | ResolvedShape::Map(members)
        | ResolvedShape::List(members) = shape
        {
            for member in members {
                if let Some(target) = plan.get(member.target.as_str()) {
                    member.target = generated(target).into();
                }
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
    // Java service closures follow MIXIN edges. Rust checks effective shapes
    // only, so reserve mixin names and contextual aliases across namespaces.
    let mut java_names = HashSet::new();
    for (owner, shape) in &model.shapes {
        if model.is_mixin(owner)
            && let Some((_, name)) = owner.split_once('#')
        {
            let _ = java_names.insert(name.to_ascii_lowercase());
        }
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
                for (target, name) in &service.rename {
                    let _ = candidates.remove(target.as_str());
                    let _ = java_names.insert(name.to_ascii_lowercase());
                }
            }
            _ => {
                for member in shape.members() {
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
    for node in model
        .metadata
        .values()
        .chain(model.traits.values().flat_map(BTreeMap::values))
    {
        preserve_references(node, &mut candidates);
    }

    // Both loaders embed nested target names in the parent's longer ID.
    // Plan shorter IDs first and break ties deterministically for collisions.
    let mut ids: Vec<_> = candidates.intersection(&used).copied().collect();
    ids.sort_unstable_by_key(|&id| (id.len(), id));
    let mut reserved: HashSet<_> = model
        .shapes
        .keys()
        .map(|id| id.to_ascii_lowercase())
        .collect();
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
        if collection.depth <= MAX_INLINE_DEPTH
            && let Some((_, name)) = collection.java.split_once('#')
            && !java_names.contains(&name.to_ascii_lowercase())
            && reserved.insert(other.to_ascii_lowercase())
        {
            drop(plan.insert(id, collection));
        }
    }
    plan
}

// Resolved ID references and literal strings share a representation. Keep
// declarations for shape and member IDs found in either keys or values.
fn preserve_references(node: &MetadataValue, candidates: &mut HashSet<&str>) {
    let preserve = |text: &str, ids: &mut HashSet<&str>| {
        let _ = ids.remove(text.split_once('$').map_or(text, |p| p.0));
    };
    match node {
        MetadataValue::String(s) => preserve(s, candidates),
        MetadataValue::Array(values) => {
            for value in values {
                preserve_references(value, candidates);
            }
        }
        MetadataValue::Object(entries) => {
            for (key, value) in entries {
                preserve(key, candidates);
                preserve_references(value, candidates);
            }
        }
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
