use rusty_smithy_interpreter::Model;
use rusty_smithy_serialization::ModelSnapshot;
use serde_json::Value;

use super::{Ids, Object, drop_field, filter_object, has_effective_tag, has_trait, visit};

const SINGLE: &[&str] = &[
    "input", "output", "create", "put", "read", "update", "delete", "list",
];
const MANY: &[&str] = &[
    "operations",
    "collectionOperations",
    "resources",
    "errors",
    "mixins",
];
const COLLECTION: &[&str] = &["member", "key", "value"];
const NAMED: &[&str] = &["members", "identifiers", "properties"];

fn is_removed(reference: &Value, removed: &Ids) -> bool {
    reference["target"]
        .as_str()
        .is_some_and(|id| removed.contains(id))
}

pub(super) fn filter(shapes: &mut Object, keep: impl Fn(&str, &Value) -> bool) {
    let mut removed = Ids::new();
    for (id, s) in shapes.iter() {
        if !id.starts_with("smithy.api#") && !keep(id, s) {
            let _ = removed.insert(id.clone());
        }
    }
    remove_incomplete_collections(shapes, &mut removed);
    shapes.retain(|id, s| {
        if removed.contains(id)
            || id
                .split_once('$')
                .is_some_and(|(root, _)| removed.contains(root))
        {
            return false;
        }
        if id.starts_with("smithy.api#") {
            return true;
        }
        if let Some(members) = s.get_mut("members").and_then(Value::as_object_mut) {
            members.retain(|name, m| !is_removed(m, &removed) && keep(&format!("{id}${name}"), m));
        }
        if !removed.is_empty() {
            clean_edges(s, &removed);
        }
        true
    });
    // An apply can outlive its owner but lose its member when a mixin is removed.
    let orphaned_applies: Ids = shapes
        .iter()
        .filter(|(_, shape)| shape["type"] == "apply")
        .filter_map(|(id, _)| {
            let (owner, member) = id.split_once('$')?;
            (!has_member(shapes, owner, member)).then(|| id.clone())
        })
        .collect();
    if !orphaned_applies.is_empty() {
        shapes.retain(|id, _| !orphaned_applies.contains(id));
    }
    if !removed.is_empty() {
        visit(shapes, |s| {
            filter_object(s, "traits", |id, _| !removed.contains(id));
        });
    }
}

fn collection_slots(shape: &Value) -> &[&str] {
    match shape["type"].as_str() {
        Some("list") => &["member"],
        Some("map") => &["key", "value"],
        _ => &[],
    }
}

fn mixin_targets(shape: &Value) -> impl Iterator<Item = &str> {
    shape["mixins"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|mixin| mixin["target"].as_str())
}

fn remove_incomplete_collections(shapes: &Object, removed: &mut Ids) {
    let mut dependents = std::collections::BTreeMap::<&str, Vec<&str>>::new();
    for (id, shape) in shapes {
        let slots = collection_slots(shape);
        for key in slots {
            if let Some(target) = shape[key]["target"].as_str() {
                dependents.entry(target).or_default().push(id);
            }
        }
        if slots.iter().any(|key| shape.get(key).is_none()) {
            for target in mixin_targets(shape) {
                dependents.entry(target).or_default().push(id);
            }
        }
    }
    let mut pending: Vec<_> = removed.iter().cloned().collect();
    while let Some(id) = pending.pop() {
        for dependent in dependents.remove(id.as_str()).into_iter().flatten() {
            let shape = &shapes[dependent];
            // Each surviving collection mixin supplies all required slots.
            let missing_mixin = mixin_targets(shape).all(|target| removed.contains(target));
            let incomplete = collection_slots(shape).iter().any(|key| {
                is_removed(&shape[key], removed) || missing_mixin && shape.get(key).is_none()
            });
            if incomplete && removed.insert(dependent.to_owned()) {
                pending.push(dependent.to_owned());
            }
        }
    }
}

fn has_member(shapes: &Object, owner: &str, member: &str) -> bool {
    let mut pending = vec![owner];
    let mut seen = std::collections::BTreeSet::new();
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        let Some(shape) = shapes.get(id) else {
            continue;
        };
        if shape["members"].get(member).is_some()
            || COLLECTION.contains(&member) && shape.get(member).is_some()
        {
            return true;
        }
        pending.extend(mixin_targets(shape));
    }
    false
}

fn clean_edges(s: &mut Value, removed: &Ids) {
    for key in SINGLE {
        if is_removed(&s[key], removed) {
            drop_field(s, key);
        }
    }
    for key in MANY {
        if let Some(entries) = s.get_mut(key).and_then(Value::as_array_mut) {
            entries.retain(|r| !is_removed(r, removed));
            if entries.is_empty() {
                drop_field(s, key);
            }
        }
    }
    for key in ["identifiers", "properties"] {
        filter_object(s, key, |_, r| !is_removed(r, removed));
    }
    filter_object(s, "rename", |id, _| !removed.contains(id));
    for id in ["smithy.api#protocolDefinition", "smithy.api#authDefinition"] {
        if let Some(definition) = s.get_mut("traits").and_then(|traits| traits.get_mut(id))
            && let Some(entries) = definition.get_mut("traits").and_then(Value::as_array_mut)
            && !entries.is_empty()
        {
            entries.retain(|entry| !entry.as_str().is_some_and(|id| removed.contains(id)));
            if entries.is_empty() {
                drop_field(definition, "traits");
            }
        }
    }
}

pub(super) fn reachable(shapes: &Object, roots: Ids, traits: bool) -> Ids {
    walk(shapes, roots, traits, |_, _| {})
}

mod id_refs;

fn walk(
    shapes: &Object,
    roots: Ids,
    traits: bool,
    mut add_extra_edges: impl FnMut(&str, &mut Vec<String>),
) -> Ids {
    let mut applies = std::collections::BTreeMap::<&str, Vec<&Value>>::new();
    if traits {
        for (id, shape) in shapes {
            if let Some((root, _)) = id.split_once('$') {
                applies.entry(root).or_default().push(shape);
            }
        }
    }
    let mut pending: Vec<_> = roots.into_iter().collect();
    let mut reached = Ids::new();
    while let Some(id) = pending.pop() {
        let Some(s) = shapes.get(&id) else { continue };
        if reached.contains(&id) {
            continue;
        }
        add_extra_edges(&id, &mut pending);
        let overrides = applies.remove(id.as_str());
        let _ = reached.insert(id);
        let mut add = |r: &Value| {
            if let Some(target) = r["target"].as_str() {
                pending.push(target.to_owned());
            }
            if traits && let Some(map) = r["traits"].as_object() {
                pending.extend(map.keys().cloned());
            }
        };
        add(s);
        if let Some(members) = overrides {
            members.into_iter().for_each(&mut add);
        }
        references(s).for_each(add);
    }
    reached
}

fn references(shape: &Value) -> impl Iterator<Item = &Value> {
    SINGLE
        .iter()
        .chain(COLLECTION)
        .filter_map(|key| shape.get(key))
        .chain(
            MANY.iter()
                .filter_map(|key| shape[key].as_array())
                .flatten(),
        )
        .chain(
            NAMED
                .iter()
                .filter_map(|key| shape[key].as_object())
                .flat_map(Object::values),
        )
}

pub(super) fn prune(shapes: &mut Object, tags: &Ids, removed_traits: &Ids) -> Result<(), String> {
    // Inspect effective members and traits even if the projection is temporarily invalid.
    let json = serde_json::to_string(shapes).map_err(|error| error.to_string())?;
    let snapshot = ModelSnapshot::inspect_with_removed_trait_definitions(
        &format!(r#"{{"smithy":"2.0","shapes":{json}}}"#),
        removed_traits,
    )?;
    let model = snapshot.model();
    let roots = shapes
        .iter()
        .filter(|(id, s)| {
            s["type"] == "service"
                || has_trait(s, "smithy.api#metadata")
                || has_effective_tag(Some(model), id, s, tags)
        })
        .map(|(id, _)| id.clone())
        .collect();
    let mut id_refs = id_refs::collect(model)?;
    let reached = walk(shapes, roots, true, |id, pending| {
        if let Some(targets) = id_refs.remove(id) {
            pending.extend(targets);
        }
    });
    retain(shapes, &reached);
    Ok(())
}

pub(super) fn scrub_trait_definitions(
    shapes: &mut Object,
    tags: &Ids,
    effective: Option<&Model>,
    removed_traits: &mut Ids,
) {
    use super::TRAIT;

    let mut pending: Vec<_> = shapes
        .iter()
        .filter(|(id, shape)| {
            has_trait(shape, TRAIT) && !has_effective_tag(effective, id, shape, tags)
        })
        .map(|(id, _)| id.as_str())
        .collect();
    if pending.is_empty() {
        return;
    }
    // A dependency is scrubbed once all of its structural referrers are gone.
    // A shape with no incoming edges is unrelated unless it was marked above.
    let mut referrers = std::collections::HashMap::<&str, usize>::new();
    for (id, shape) in &*shapes {
        if shape["type"] != "apply" {
            for target in structural_targets(shapes, id) {
                *referrers.entry(target).or_default() += 1;
            }
        }
    }
    let mut removed: Ids = pending.iter().map(|id| (*id).to_owned()).collect();
    while let Some(id) = pending.pop() {
        if has_trait(&shapes[id], TRAIT) {
            let _ = removed_traits.insert(id.to_owned());
        }
        for target in structural_targets(shapes, id) {
            if let Some(count) = referrers.get_mut(target) {
                *count -= 1;
                if *count == 0
                    && !rusty_smithy_interpreter::prelude::lookup(target)
                        .is_some_and(|shape| shape.is_public && !shape.is_trait)
                    && removed.insert(target.to_owned())
                {
                    pending.push(target);
                }
            }
        }
    }
    // Keep surviving shapes as written, including applications of scrubbed traits.
    shapes.retain(|id, _| {
        !removed.contains(id.split_once('$').map_or(id.as_str(), |(root, _)| root))
    });
}

fn structural_targets<'a>(shapes: &'a Object, id: &'a str) -> impl Iterator<Item = &'a str> {
    references(&shapes[id])
        .filter_map(|reference| reference["target"].as_str())
        .filter(move |target| *target != id && shapes.contains_key(*target))
}

pub(super) fn retain(shapes: &mut Object, reached: &Ids) {
    filter(shapes, |id, _| {
        reached.contains(id.split_once('$').map_or(id, |(root, _)| root))
    });
}

#[cfg(test)]
mod tests;
