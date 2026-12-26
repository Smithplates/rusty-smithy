use std::collections::BTreeMap;

use rusty_smithy_ast::{SimpleType, is_valid_identifier};
use rusty_smithy_serialization::from_projected_json_ast;
use serde_json::{Value, json};

use super::{
    Ids, Object, TAGS, check, drop_field, filter_object, graph, has_tag, has_trait, shapes,
    string_set, strings, text, validate_id,
};

type Renames = BTreeMap<String, String>;

fn mapping<'a>(args: &'a Value, key: &str) -> Result<&'a Object, String> {
    args[key]
        .as_object()
        .filter(|o| !o.is_empty())
        .ok_or_else(|| format!("expected non-empty {key} object"))
}

fn closure<'a>(
    model: &'a Value,
    id: &str,
    removed_traits: &Ids,
) -> Result<(Ids, &'a Value), String> {
    let config = model["metadata"]["shapeClosures"]
        .as_array()
        .and_then(|entries| entries.iter().find(|entry| entry["id"] == id))
        .ok_or_else(|| format!("unknown closure {id}"))?;
    check(
        config,
        &[
            "id",
            "includeNamespaces",
            "includeBySelector",
            "rename",
            "documentation",
        ],
    )?;
    let namespaces = config
        .get("includeNamespaces")
        .map(|v| string_set(v, "includeNamespaces"))
        .transpose()?
        .unwrap_or_default();
    let all = model["shapes"]
        .as_object()
        .ok_or("expected shapes object")?;
    let mut roots: Ids = all
        .keys()
        .filter(|id| {
            id.split_once('#')
                .is_some_and(|(ns, _)| namespaces.contains(ns))
        })
        .cloned()
        .collect();
    if config.get("includeBySelector").is_some() {
        let assembled = from_projected_json_ast(&model.to_string(), removed_traits)?;
        for selected in assembled.select(text(config, "includeBySelector")?)? {
            // A selected member reaches its target, not its containing structure.
            if let Some((root, member)) = selected.split_once('$') {
                if let Some(field) = assembled
                    .shapes
                    .get(root)
                    .and_then(|s| s.members().iter().find(|m| m.name == member))
                {
                    let _ = roots.insert(field.target.clone());
                }
            } else {
                let _ = roots.insert(selected);
            }
        }
    }
    Ok((graph::reachable(all, roots, false), &config["rename"]))
}

pub(super) fn rename(
    name: &str,
    args: &Value,
    model: &mut Value,
    removed_traits: &Ids,
) -> Result<(), String> {
    if name == "includeClosures" {
        let ids = strings(args, "closures")?;
        if ids.is_empty() {
            return Err("expected non-empty closures".into());
        }
        let mut reached = Ids::new();
        for id in ids {
            reached.extend(closure(model, &id, removed_traits)?.0);
        }
        graph::retain(shapes(model)?, &reached);
        return Ok(());
    }
    let names = if name == "renameShapes" {
        check(args, &["renamed"])?;
        let mut names = Renames::new();
        for (from, to) in mapping(args, "renamed")? {
            validate_id(from)?;
            if model["shapes"].get(from).is_none() {
                return Err(format!("shape {from} does not exist"));
            }
            let to = to.as_str().ok_or("expected string rename target")?;
            validate_id(to)?;
            drop(names.insert(from.clone(), to.to_owned()));
        }
        names
    } else {
        namespace_names(name, args, model, removed_traits)?
    };
    let mut output = model.clone();
    replace(&mut output, &names, 0)?;
    if name == "flattenNamespaces" {
        let service = text(args, "service")?;
        let updated = names.get(service).ok_or("missing service rename")?;
        drop_field(&mut output["shapes"][updated], "rename");
    }
    *model = output;
    Ok(())
}

fn namespace_names(
    name: &str,
    args: &Value,
    model: &Value,
    removed_traits: &Ids,
) -> Result<Renames, String> {
    let all = model["shapes"]
        .as_object()
        .ok_or("expected shapes object")?;
    let namespace = text(args, "namespace")?;
    validate_id(&format!("{namespace}#Shape"))?;
    let (ids, aliases) = if name == "flattenNamespaces" {
        check(args, &["namespace", "service", "includeTagged"])?;
        let service = text(args, "service")?;
        let shape = all
            .get(service)
            .filter(|s| s["type"] == "service")
            .ok_or_else(|| format!("service {service} not found"))?;
        (
            graph::reachable(all, Ids::from([service.to_owned()]), false),
            &shape["rename"],
        )
    } else {
        check(args, &["namespace", "closure"])?;
        closure(model, text(args, "closure")?, removed_traits)?
    };
    let tags = args
        .get("includeTagged")
        .map(|v| string_set(v, "includeTagged"))
        .transpose()?
        .unwrap_or_default();
    let mut names = Renames::new();
    let mut taken = Ids::new();
    for id in ids {
        if id.starts_with("smithy.api#") || id.contains('$') {
            continue;
        }
        let (_, local) = id.split_once('#').ok_or("invalid shape ID")?;
        let alias = aliases[&id].as_str().unwrap_or(local);
        let target = format!("{namespace}#{alias}");
        validate_id(&target)?;
        let _ = taken.insert(target.clone());
        drop(names.insert(id, target));
    }
    for (id, s) in all {
        if !names.contains_key(id)
            && has_tag(s, &tags)
            && let Some((_, local)) = id.split_once('#')
        {
            let target = format!("{namespace}#{local}");
            if taken.insert(target.clone()) {
                drop(names.insert(id.clone(), target));
            }
        }
    }
    Ok(names)
}

fn renamed(value: &str, names: &Renames) -> Option<String> {
    if let Some((root, member)) = value.split_once('$') {
        names.get(root).map(|new| format!("{new}${member}"))
    } else {
        names.get(value).cloned()
    }
}

// Java rewrites matching string nodes, including keys and metadata.
fn replace(value: &mut Value, names: &Renames, depth: u8) -> Result<(), String> {
    if depth > 128 {
        return Err("rename exceeds JSON nesting limit".into());
    }
    match value {
        Value::String(s) => {
            if let Some(new) = renamed(s, names) {
                *s = new;
            }
        }
        Value::Array(items) => {
            for item in items {
                replace(item, names, depth + 1)?;
            }
        }
        Value::Object(map) => {
            for (key, mut item) in std::mem::take(map) {
                replace(&mut item, names, depth + 1)?;
                let new = renamed(&key, names).unwrap_or(key);
                if map.contains_key(&new) {
                    return Err(format!("rename collision at {new}"));
                }
                drop(map.insert(new, item));
            }
        }
        _ => {}
    }
    Ok(())
}

pub(super) fn flag(args: &Value, key: &str) -> Result<bool, String> {
    args.get(key).map_or(Ok(false), |v| {
        v.as_bool()
            .ok_or_else(|| format!("expected boolean for {key}"))
    })
}

const ENUM: &str = "smithy.api#enum";

pub(super) fn change_types(name: &str, args: &Value, all: &mut Object) -> Result<(), String> {
    if name == "changeStringEnumsToEnumShapes" {
        check(args, &["synthesizeNames"])?;
        let synthesize = flag(args, "synthesizeNames")?;
        for shape in all.values_mut() {
            if shape["type"] == "string" && has_trait(shape, ENUM) {
                let _ = convert_enum(shape, synthesize);
            }
        }
        return Ok(());
    }
    check(args, &["shapeTypes", "synthesizeEnumNames"])?;
    let synthesize = flag(args, "synthesizeEnumNames")?;
    let mut changes = Object::new();
    for (id, target) in mapping(args, "shapeTypes")? {
        let mut shape = all
            .get(id)
            .ok_or_else(|| format!("shape {id} does not exist"))?
            .clone();
        let from = text(&shape, "type")?;
        let to = target.as_str().ok_or("expected shape type string")?;
        if from == "string" && to == "enum" {
            if !convert_enum(&mut shape, synthesize) {
                return Err(format!("cannot convert {id} to enum"));
            }
        } else if matches!((from, to), ("list" | "set", "set")) {
            // Smithy 2.0 serializes legacy sets as lists with unique items.
            shape["type"] = json!("list");
            shape["traits"]["smithy.api#uniqueItems"] = json!({});
        } else if from == to
            || SimpleType::from_keyword(from).is_some() && SimpleType::from_keyword(to).is_some()
            || matches!(
                (from, to),
                ("structure", "union") | ("union", "structure") | ("set", "list")
            )
        {
            shape["type"] = target.clone();
        } else {
            return Err(format!("unsupported change for {id}: {from} to {to}"));
        }
        drop(changes.insert(id.clone(), shape));
    }
    all.extend(changes);
    Ok(())
}

fn convert_enum(shape: &mut Value, synthesize: bool) -> bool {
    let Some(definitions) = shape["traits"][ENUM].as_array() else {
        return false;
    };
    let mut members = Object::new();
    for entry in definitions {
        let Some(value) = entry["value"].as_str() else {
            return false;
        };
        let name = match entry["name"].as_str() {
            Some(n) => n.to_owned(),
            None if synthesize => value.replace(|c: char| !c.is_ascii_alphanumeric(), "_"),
            None => return false,
        };
        if !is_valid_identifier(&name) || members.contains_key(&name) {
            return false;
        }
        let mut traits = json!({"smithy.api#enumValue":value});
        if entry["deprecated"] == true {
            traits["smithy.api#deprecated"] = json!({});
        }
        if let Some(doc) = entry.get("documentation") {
            traits["smithy.api#documentation"] = doc.clone();
        }
        if let Some(tags) = entry["tags"].as_array() {
            traits[TAGS] = entry["tags"].clone();
            if tags.iter().any(|t| t == "internal") {
                traits["smithy.api#internal"] = json!({});
            }
        }
        drop(members.insert(name, json!({"target":"smithy.api#Unit","traits":traits})));
    }
    shape["type"] = json!("enum");
    shape["members"] = Value::Object(members);
    filter_object(shape, "traits", |id, _| id != ENUM);
    true
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use test_case::test_case;

    use crate::{Ids, transform_recording_removed_traits};

    #[test_case("includeClosures", &json!({"closures":["marked"]}), "ns#Name"; "include")]
    #[test_case("flattenClosureNamespaces", &json!({"closure":"marked","namespace":"public"}), "public#Name"; "flatten")]
    fn closure_selects_by_retained_trait(name: &str, args: &Value, selected: &str) {
        let mut model = json!({
            "smithy":"2.0",
            "metadata":{"shapeClosures":[{"id":"marked","includeBySelector":"[trait|ns#Marker]"}]},
            "shapes":{"ns#Name":{"type":"string","traits":{"ns#Marker":{}}}}
        });
        let mut removed_traits = Ids::from(["ns#Marker".into()]);
        transform_recording_removed_traits(name, args, &mut model, &mut removed_traits).unwrap();
        assert_eq!(model["shapes"][selected]["traits"]["ns#Marker"], json!({}));
    }
}
