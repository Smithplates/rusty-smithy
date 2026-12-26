use serde_json::Value;

use super::{Ids, Object, drop_field, filter_object, has_tag, visit};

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
    // Lists and maps cannot survive the loss of a required member target.
    let mut dependents = std::collections::BTreeMap::<&str, Vec<&str>>::new();
    for (id, s) in shapes.iter() {
        for key in COLLECTION {
            if let Some(target) = s[key]["target"].as_str() {
                dependents.entry(target).or_default().push(id);
            }
        }
    }
    let mut pending: Vec<_> = removed.iter().cloned().collect();
    while let Some(id) = pending.pop() {
        if let Some(parents) = dependents.remove(id.as_str()) {
            for parent in parents {
                if removed.insert(parent.to_owned()) {
                    pending.push(parent.to_owned());
                }
            }
        }
    }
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
        if let Some(mixins) = shape["mixins"].as_array() {
            pending.extend(mixins.iter().filter_map(|mixin| mixin["target"].as_str()));
        }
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
}

pub(super) fn reachable(shapes: &Object, roots: Ids, traits: bool) -> Ids {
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
        let overrides = applies.remove(id.as_str());
        if !reached.insert(id) {
            continue;
        }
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
        for key in SINGLE.iter().chain(COLLECTION) {
            add(&s[key]);
        }
        for key in MANY {
            if let Some(values) = s[key].as_array() {
                values.iter().for_each(&mut add);
            }
        }
        for key in NAMED {
            if let Some(values) = s[key].as_object() {
                values.values().for_each(&mut add);
            }
        }
    }
    reached
}

pub(super) fn prune(shapes: &mut Object, tags: &Ids) {
    let roots = shapes
        .iter()
        .filter(|(_, s)| s["type"] == "service" || has_tag(s, tags))
        .map(|(id, _)| id.clone())
        .collect();
    let reached = reachable(shapes, roots, true);
    retain(shapes, &reached);
}

pub(super) fn retain(shapes: &mut Object, reached: &Ids) {
    filter(shapes, |id, _| {
        reached.contains(id.split_once('$').map_or(id, |(root, _)| root))
    });
}
