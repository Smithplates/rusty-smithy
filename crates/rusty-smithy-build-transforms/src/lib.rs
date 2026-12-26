//! Native Smithy build projection transforms.
mod graph;
mod rewrite;
mod suppressions;

use std::collections::BTreeSet;

use rusty_smithy_ast::is_valid_absolute_root_id;
use rusty_smithy_interpreter::{MetadataValue, Model};
use rusty_smithy_serialization::{
    ModelSnapshot, from_projected_json_ast, parse_json_value, to_projected_json_ast,
};
use semver::Version;
use serde_json::{Map, Value, json};

type Object = Map<String, Value>;
type Ids = BTreeSet<String>;
const TRAIT: &str = "smithy.api#trait";
const TAGS: &str = "smithy.api#tags";

/// Apply a named projection to a Smithy JSON AST.
///
/// # Errors
/// Returns an error for invalid arguments, failed model conversion or unsupported transforms.
pub fn transform(name: &str, args: &Value, model: &mut Value) -> Result<(), String> {
    transform_recording_removed_traits(name, args, model, &mut Ids::new())
}

/// Apply a projection transform and record trait definitions intentionally removed
/// while retaining their applications. Reuse the set for subsequent transforms.
///
/// # Errors
/// Returns the same failures as [`transform`].
pub fn transform_recording_removed_traits(
    name: &str,
    args: &Value,
    model: &mut Value,
    removed_traits: &mut BTreeSet<String>,
) -> Result<(), String> {
    project(name, args, model, removed_traits).map_err(|error| format!("{name}: {error}"))?;
    if let Some(all) = model.get_mut("shapes").and_then(Value::as_object_mut) {
        all.retain(|_, shape| shape["type"] != "apply" || shape.get("traits").is_some());
    }
    Ok(())
}

/// Project the implicit prelude separately from the user model. The JSON AST
/// decoder reserves these IDs, so they cannot be part of the reassembly input.
///
/// # Errors
/// Returns the same argument errors as the corresponding trait transform.
pub fn transform_prelude(name: &str, args: &Value, prelude: &mut Value) -> Result<(), String> {
    let shapes = prelude
        .as_object_mut()
        .ok_or("expected prelude shape map")?;
    match name {
        "includeTraits" | "excludeTraits" => {
            filter_traits(shapes, args, name == "includeTraits")?;
        }
        "includeTraitsByTag" | "excludeTraitsByTag" => {
            let tags = strings(args, "tags")?;
            let include = name == "includeTraitsByTag";
            let removed: Ids = shapes
                .iter()
                .filter(|(_, s)| has_trait(s, TRAIT) && has_tag(s, &tags) != include)
                .map(|(id, _)| id.clone())
                .collect();
            shapes.retain(|id, _| !removed.contains(id));
            visit(shapes, |s| {
                filter_object(s, "traits", |id, _| !removed.contains(id));
            });
        }
        "removeTraitDefinitions" => shapes.retain(|id, _| {
            rusty_smithy_interpreter::prelude::lookup(id)
                .is_some_and(|s| s.is_public && !s.is_trait)
        }),
        _ => {}
    }
    Ok(())
}

fn project(
    name: &str,
    args: &Value,
    model: &mut Value,
    removed_traits: &mut Ids,
) -> Result<(), String> {
    let include = name.starts_with("include");
    match name {
        "filterSuppressions" => suppressions::filter(model, args)?,
        "includeMetadata" | "excludeMetadata" => {
            let keys = strings(args, "keys")?;
            filter_object(model, "metadata", |key, _| keys.contains(key) == include);
        }
        "flattenAndRemoveMixins" => {
            check(args, &[])?;
            let mut resolved = from_projected_json_ast(&model.to_string(), removed_traits)?;
            resolved.mixins.clear();
            resolved.inherited.clear();
            resolved.introduced_bindings.clear();
            resolved.overlapping_declarations.clear();
            resolved.resource_elisions.clear();
            let mut expanded =
                parse_json_value(&to_projected_json_ast(&resolved, removed_traits)?)?;
            shapes(&mut expanded)?.retain(|_, shape| !has_trait(shape, "smithy.api#mixin"));
            *model = expanded;
        }
        "includeShapesBySelector" | "excludeShapesBySelector" => {
            check(args, &["selector"])?;
            let selector = text(args, "selector")?;
            let snapshot = inspect_projection(model, removed_traits)?;
            let ids = snapshot.model().select(selector)?;
            graph::filter(shapes(model)?, |id, _| ids.contains(id) == include);
        }
        "includeNamespaces" => {
            let namespaces = strings(args, "namespaces")?;
            graph::filter(shapes(model)?, |id, _| {
                id.split_once('#')
                    .is_some_and(|(ns, _)| namespaces.contains(ns))
            });
        }
        "includeServices" => {
            let services = strings(args, "services")?;
            for service in &services {
                validate_id(service)?;
            }
            graph::filter(shapes(model)?, |id, s| {
                s["type"] != "service" || services.contains(id)
            });
        }
        "includeTags" | "excludeTags" => {
            let tags = strings(args, "tags")?;
            filter_tags(shapes(model)?, &tags, include);
        }
        "includeShapesByTag" | "excludeShapesByTag" | "includeTraitsByTag"
        | "excludeTraitsByTag" => {
            filter_shapes_by_tag(name, args, model, removed_traits)?;
        }
        "excludeShapesByTrait" => exclude_shapes_by_trait(args, model, removed_traits)?,
        "includeTraits" | "excludeTraits" => {
            filter_traits(shapes(model)?, args, include)?;
        }
        "removeTraitDefinitions" | "removeUnusedShapes" => {
            let tags = strings(args, "exportTagged")?;
            if name == "removeUnusedShapes" {
                return graph::prune(shapes(model)?, &tags, removed_traits);
            }
            let effective = if tags.is_empty() {
                None
            } else {
                inspect_mixins(model, removed_traits)?
            };
            graph::scrub_trait_definitions(
                shapes(model)?,
                &tags,
                effective.as_ref().map(ModelSnapshot::model),
                removed_traits,
            );
            // Java rebuilds this projection from surviving shapes alone.
            drop_field(model, "metadata");
        }
        "removeDeprecatedShapes" => remove_deprecated(args, model, removed_traits)?,
        "makeIdempotencyTokensClientOptional" => {
            check(args, &[])?;
            visit(shapes(model)?, |s| {
                if has_trait(s, "smithy.api#required")
                    && has_trait(s, "smithy.api#idempotencyToken")
                {
                    s["traits"]["smithy.api#clientOptional"] = json!({});
                }
            });
        }
        "renameShapes" | "flattenNamespaces" | "flattenClosureNamespaces" | "includeClosures" => {
            rewrite::rename(name, args, model, removed_traits)?;
        }
        "changeTypes" | "changeStringEnumsToEnumShapes" => {
            rewrite::change_types(name, args, shapes(model)?)?;
        }
        _ => return Err("unsupported projection transform".into()),
    }
    Ok(())
}

fn shapes(model: &mut Value) -> Result<&mut Object, String> {
    model
        .get_mut("shapes")
        .and_then(Value::as_object_mut)
        .ok_or_else(|| "expected shapes object".into())
}

fn check(args: &Value, allowed: &[&str]) -> Result<(), String> {
    let object = args.as_object().ok_or("expected an argument object")?;
    if let Some(key) = object.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!("unsupported argument: {key}"));
    }
    Ok(())
}

fn text<'a>(args: &'a Value, key: &str) -> Result<&'a str, String> {
    args[key]
        .as_str()
        .ok_or_else(|| format!("expected string for {key}"))
}

fn strings(args: &Value, key: &str) -> Result<Ids, String> {
    let list = if args.is_array() {
        args
    } else {
        check(args, &[key, "__args"])?;
        let Some(list) = args.get(key).or_else(|| args.get("__args")) else {
            return Ok(Ids::new());
        };
        list
    };
    string_set(list, key)
}

fn string_set(list: &Value, key: &str) -> Result<Ids, String> {
    list.as_array()
        .ok_or_else(|| format!("expected array for {key}"))?
        .iter()
        .map(|v| {
            v.as_str()
                .map(str::to_owned)
                .ok_or_else(|| format!("expected strings in {key}"))
        })
        .collect()
}

fn validate_id(id: &str) -> Result<(), String> {
    if is_valid_absolute_root_id(id) {
        Ok(())
    } else {
        Err(format!("expected absolute shape ID: {id}"))
    }
}

fn has_trait(shape: &Value, id: &str) -> bool {
    shape["traits"].get(id).is_some()
}

fn has_tag(shape: &Value, tags: &Ids) -> bool {
    shape["traits"][TAGS].as_array().is_some_and(|values| {
        values
            .iter()
            .any(|v| v.as_str().is_some_and(|tag| tags.contains(tag)))
    })
}

fn has_effective_tag(model: Option<&Model>, id: &str, shape: &Value, tags: &Ids) -> bool {
    let Some(model) = model else {
        return has_tag(shape, tags);
    };
    matches!(
        model.traits.get(id).and_then(|traits| traits.get(TAGS)),
        Some(MetadataValue::Array(values)) if values.iter().any(|value| {
            matches!(value, MetadataValue::String(tag) if tags.contains(tag))
        })
    )
}

fn visit(shapes: &mut Object, mut f: impl FnMut(&mut Value)) {
    for shape in shapes.values_mut() {
        f(shape);
        if let Some(members) = shape.get_mut("members").and_then(Value::as_object_mut) {
            members.values_mut().for_each(&mut f);
        }
        for key in ["member", "key", "value"] {
            if let Some(member) = shape.get_mut(key) {
                f(member);
            }
        }
    }
}

fn filter_object(shape: &mut Value, key: &str, mut keep: impl FnMut(&str, &mut Value) -> bool) {
    if let Some(map) = shape.get_mut(key).and_then(Value::as_object_mut) {
        map.retain(|k, v| keep(k, v));
        if map.is_empty() {
            drop_field(shape, key);
        }
    }
}

fn drop_field(value: &mut Value, key: &str) {
    if let Some(map) = value.as_object_mut() {
        drop(map.shift_remove(key));
    }
}

fn inspect_projection(model: &Value, removed_traits: &Ids) -> Result<ModelSnapshot, String> {
    // Later transforms can repair semantic errors before final projection validation.
    ModelSnapshot::inspect_with_removed_trait_definitions(&model.to_string(), removed_traits)
}

fn inspect_mixins(model: &Value, removed_traits: &Ids) -> Result<Option<ModelSnapshot>, String> {
    // Read effective traits without replacing local declarations in the sparse AST.
    model["shapes"]
        .as_object()
        .is_some_and(|shapes| shapes.values().any(|shape| shape.get("mixins").is_some()))
        .then(|| inspect_projection(model, removed_traits))
        .transpose()
}

fn filter_tags(shapes: &mut Object, tags: &Ids, include: bool) {
    visit(shapes, |s| {
        if has_trait(s, TAGS)
            && let Some(values) = s["traits"][TAGS].as_array_mut()
        {
            let mut seen = Ids::new();
            values.retain(|v| {
                v.as_str()
                    .is_some_and(|tag| tags.contains(tag) == include && seen.insert(tag.to_owned()))
            });
        }
    });
}

fn filter_shapes_by_tag(
    name: &str,
    args: &Value,
    model: &mut Value,
    removed_traits: &Ids,
) -> Result<(), String> {
    let tags = strings(args, "tags")?;
    let effective = inspect_mixins(model, removed_traits)?;
    let effective = effective.as_ref().map(ModelSnapshot::model);
    let definitions = name.ends_with("TraitsByTag");
    let include = name.starts_with("include");
    graph::filter(shapes(model)?, |id, shape| {
        let is_definition = || {
            effective.map_or_else(
                || has_trait(shape, TRAIT),
                |model| {
                    model
                        .traits
                        .get(id)
                        .is_some_and(|traits| traits.contains_key(TRAIT))
                },
            )
        };
        definitions && !is_definition() || has_effective_tag(effective, id, shape, &tags) == include
    });
    Ok(())
}

fn exclude_shapes_by_trait(
    args: &Value,
    model: &mut Value,
    removed_traits: &Ids,
) -> Result<(), String> {
    let (ids, _) = trait_filters(args, false)?;
    let effective = inspect_mixins(model, removed_traits)?;
    graph::filter(shapes(model)?, |id, shape| {
        if let Some(snapshot) = &effective {
            !snapshot
                .model()
                .traits
                .get(id)
                .is_some_and(|traits| ids.iter().any(|trait_id| traits.contains_key(trait_id)))
        } else {
            !ids.iter().any(|trait_id| has_trait(shape, trait_id))
        }
    });
    Ok(())
}

fn trait_filters(args: &Value, allow_namespaces: bool) -> Result<(Ids, Ids), String> {
    let mut ids = Ids::new();
    let mut namespaces = Ids::new();
    for item in strings(args, "traits")? {
        if let Some(ns) = item.strip_suffix('#')
            && allow_namespaces
        {
            let _ = namespaces.insert(ns.to_owned());
        } else {
            let id = if item.contains('#') {
                item
            } else {
                format!("smithy.api#{item}")
            };
            validate_id(&id)?;
            let _ = ids.insert(id);
        }
    }
    Ok((ids, namespaces))
}

fn filter_traits(shapes: &mut Object, args: &Value, include: bool) -> Result<(), String> {
    let (ids, namespaces) = trait_filters(args, true)?;
    let keep = |id: &str| {
        (ids.contains(id)
            || id
                .split_once('#')
                .is_some_and(|(ns, _)| namespaces.contains(ns)))
            == include
            || include && id == TRAIT
    };
    graph::filter(shapes, |id, s| !has_trait(s, TRAIT) || keep(id));
    shapes.retain(|id, s| !id.starts_with("smithy.api#") || !has_trait(s, TRAIT) || keep(id));
    visit(shapes, |s| {
        filter_object(s, "traits", |id, _| {
            keep(id) || id == "smithy.api#enumValue"
        });
    });
    Ok(())
}

fn is_date(s: &str) -> bool {
    s.len() == 10
        && s.parse::<chrono::NaiveDate>()
            .is_ok_and(|date| date.to_string() == s)
}

fn remove_deprecated(args: &Value, model: &mut Value, removed_traits: &Ids) -> Result<(), String> {
    const DEPRECATED: &str = "smithy.api#deprecated";
    check(args, &["relativeDate", "relativeVersion"])?;
    let date = args
        .get("relativeDate")
        .map(|_| text(args, "relativeDate"))
        .transpose()?;
    if date.is_some_and(|d| !is_date(d)) {
        return Err("invalid relativeDate".into());
    }
    let version = args
        .get("relativeVersion")
        .map(|_| {
            Version::parse(text(args, "relativeVersion")?)
                .map_err(|e| format!("invalid relativeVersion: {e}"))
        })
        .transpose()?;
    let effective = inspect_mixins(model, removed_traits)?;
    graph::filter(shapes(model)?, |id, shape| {
        let since = if let Some(snapshot) = &effective {
            match snapshot
                .model()
                .traits
                .get(id)
                .and_then(|traits| traits.get(DEPRECATED))
            {
                Some(MetadataValue::Object(fields)) => match fields.get("since") {
                    Some(MetadataValue::String(since)) => Some(since.as_str()),
                    _ => None,
                },
                _ => None,
            }
        } else {
            shape["traits"][DEPRECATED]["since"].as_str()
        };
        let Some(since) = since else {
            return true;
        };
        !date.is_some_and(|d| is_date(since) && since < d)
            && !version.as_ref().is_some_and(|v| {
                Version::parse(since).is_ok_and(|old| old.cmp_precedence(v).is_lt())
            })
    });
    Ok(())
}

#[cfg(test)]
mod tests;
