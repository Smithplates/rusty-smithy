mod nullability;
mod run;

use std::borrow::Cow;
use std::collections::BTreeSet;
use std::sync::OnceLock;

use serde::{Serialize, Serializer, ser::SerializeMap};
use serde_json::{Map, Value, json};

use crate::{PluginContext, SmithyBuildPlugin, registry::Registry};

struct Builtin(
    &'static str,
    fn(&mut PluginContext<'_>) -> Result<(), String>,
);

impl SmithyBuildPlugin for Builtin {
    fn name(&self) -> &str {
        self.0
    }
    fn requires_valid_model(&self) -> bool {
        self.0 != "build-info"
    }
    fn requires_prelude(&self, settings: &Value) -> bool {
        match self.0 {
            "model" => settings["includePreludeShapes"] == true,
            "run" => settings["sendPrelude"] == true,
            "sources" | "nullabilityReport" => false,
            _ => true,
        }
    }
    fn execute(&self, ctx: &mut PluginContext<'_>) -> Result<(), String> {
        (self.1)(ctx)
    }
}

const STANDARD: [Builtin; 5] = [
    Builtin("model", model),
    Builtin("sources", sources),
    Builtin("build-info", info),
    Builtin("nullabilityReport", nullability_report),
    Builtin("run", run::execute),
];

/// Whether the stock build engine provides this plugin name.
#[must_use]
pub fn is_builtin_plugin(name: &str) -> bool {
    STANDARD.iter().any(|plugin| plugin.name() == name)
}

pub(super) fn standard() -> Registry {
    let mut registry = Registry::default();
    for plugin in STANDARD {
        registry.replace("built-in", plugin);
    }
    registry
}

// Overlay the projected prelude without copying either tree. Replacing a
// shape keeps its original slot; new prelude IDs follow in catalog order.
fn with_prelude<'a>(
    model: &'a Map<String, Value>,
    prelude: &'a Map<String, Value>,
) -> impl Iterator<Item = (&'a String, &'a Value)> {
    model
        .iter()
        .map(|(id, shape)| (id, prelude.get(id).unwrap_or(shape)))
        .chain(prelude.iter().filter(|(id, _)| !model.contains_key(*id)))
}

struct Fields<'a>(Vec<(&'a String, &'a Value)>);

impl Serialize for Fields<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().copied())
    }
}

struct ModelView<'a> {
    document: &'a Map<String, Value>,
    shapes: Fields<'a>,
    metadata: Option<Fields<'a>>,
}

impl Serialize for ModelView<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        for (key, value) in self.document {
            if key == "shapes" {
                map.serialize_entry(key, &self.shapes)?;
            } else if key == "metadata"
                && let Some(metadata) = &self.metadata
            {
                if !metadata.0.is_empty() {
                    map.serialize_entry(key, metadata)?;
                }
            } else {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

fn render(value: &impl Serialize, pretty: bool) -> Result<String, String> {
    if pretty {
        let mut text = serde_json::to_string_pretty(value).map_err(|e| e.to_string())?;
        text.push('\n');
        Ok(text)
    } else {
        serde_json::to_string(value).map_err(|e| e.to_string())
    }
}

// Only session inputs persist. Transforms get a new snapshot, including when
// they change only the prelude.
#[derive(Debug, Default)]
pub(super) struct Formats {
    borrow_compact: OnceLock<bool>,
    compact: [OnceLock<Result<String, String>>; 2],
    pretty: [OnceLock<Result<String, String>>; 2],
    info: OnceLock<Result<Value, String>>,
}

// The validated writer limits node nesting to 64 and emits unique keys in
// output order. Value can still normalize exponents or signed zero; the
// round trip also uses explicit container parsing around private markers.
fn needs_value_round_trip(text: &str) -> bool {
    text.contains("$serde_json::private::")
        || text.as_bytes().windows(3).any(|bytes| {
            matches!(
                bytes,
                [b'0'..=b'9', b'e' | b'E', _] | [b'-', b'0', b',' | b']' | b'}' | b'\n']
            )
        })
}

fn formatted<'a>(
    ctx: &PluginContext<'a>,
    include: bool,
    pretty: bool,
) -> Result<Cow<'a, str>, String> {
    if !include && !pretty {
        let compact = ctx.projected_json()?;
        let can_borrow = || !needs_value_round_trip(compact);
        if ctx
            .projected
            .formats
            .as_ref()
            .map_or_else(can_borrow, |formats| {
                *formats.borrow_compact.get_or_init(can_borrow)
            })
        {
            return Ok(Cow::Borrowed(compact));
        }
    }
    let encode = || {
        if pretty && !include && ctx.document.get().is_none() && ctx.invalid.is_none() {
            let mut text = ctx.projected.input.to_pretty_json_ast()?;
            if !needs_value_round_trip(&text) {
                text.push('\n');
                return Ok(text);
            }
        }
        let ast = ctx.projected_document()?;
        if include && let Some(prelude) = ctx.prelude.as_object() {
            let shapes = ast["shapes"].as_object().ok_or("missing shapes")?;
            let full = ModelView {
                document: ast.as_object().ok_or("missing document")?,
                shapes: Fields(with_prelude(shapes, prelude).collect()),
                metadata: None,
            };
            return render(&full, pretty);
        }
        render(ast, pretty)
    };
    let Some(formats) = &ctx.projected.formats else {
        return encode().map(Cow::Owned);
    };
    let variants = if pretty {
        &formats.pretty
    } else {
        &formats.compact
    };
    variants[usize::from(include)]
        .get_or_init(encode)
        .as_deref()
        .map(Cow::Borrowed)
        .map_err(Clone::clone)
}

fn model(ctx: &mut PluginContext<'_>) -> Result<(), String> {
    let include = match ctx.settings.get("includePreludeShapes") {
        None => false,
        Some(Value::Bool(flag)) => *flag,
        _ => return Err("includePreludeShapes must be boolean".into()),
    };
    let text = formatted(ctx, include, true)?;
    ctx.manifest.write("model.json", text.as_bytes())
}

fn sources(ctx: &mut PluginContext<'_>) -> Result<(), String> {
    let mut names = Vec::new();
    if ctx.projection_name == "source" {
        for (path, contents) in ctx.sources {
            ctx.manifest.write(path, contents)?;
            names.push(path.to_string_lossy().replace('\\', "/"));
        }
    } else {
        let ast = ctx.projected_document()?;
        let shapes = ast["shapes"].as_object().ok_or("missing shapes")?;
        let view = ModelView {
            document: ast.as_object().ok_or("missing document")?,
            shapes: Fields(
                shapes
                    .iter()
                    .filter(|(id, _)| ctx.is_source_shape(id))
                    .collect(),
            ),
            metadata: ast["metadata"].as_object().map(|values| {
                Fields(
                    values
                        .iter()
                        .filter(|(key, _)| {
                            ctx.source_metadata.contains(*key)
                                || !ctx.original_model.metadata.contains_key(*key)
                        })
                        .collect(),
                )
            }),
        };
        ctx.manifest.write("model.json", render(&view, true)?)?;
        names.push("model.json".into());
    }
    ctx.manifest
        .write("manifest", format!("{}\n", names.join("\n")))
}

fn nullability_report(ctx: &mut PluginContext<'_>) -> Result<(), String> {
    let report = nullability::report(ctx.model, |id| ctx.is_source_shape(id));
    ctx.manifest
        .write("nullability-report.json", render(&report, true)?)
}

// ShapeId.compareTo sorts ignoring ASCII case, then by exact spelling.
fn sorted_ids<'a>(ids: impl Iterator<Item = &'a String>) -> Vec<&'a String> {
    let mut ids: Vec<_> = ids.collect();
    ids.sort_by_cached_key(|id| (id.to_ascii_lowercase(), id.as_str()));
    ids
}

fn info(ctx: &mut PluginContext<'_>) -> Result<(), String> {
    let mut report = if let Some(formats) = &ctx.projected.formats {
        formats.info.get_or_init(|| model_info(ctx)).clone()?
    } else {
        model_info(ctx)?
    };
    report["projectionName"] = json!(ctx.projection_name);
    report["projection"] = json!(ctx.projection);
    if let Some(events) = report["validationEvents"].as_array_mut() {
        events.extend_from_slice(ctx.validation_events);
    }
    ctx.manifest
        .write("smithy-build-info.json", render(&report, true)?)
}

fn model_info(ctx: &PluginContext<'_>) -> Result<Value, String> {
    let empty = Map::new();
    let prelude = ctx.prelude.as_object().unwrap_or(&empty);
    let mut services = Vec::new();
    let mut resources = Vec::new();
    let mut operations = Vec::new();
    let mut defs = BTreeSet::new();
    let mut applied: BTreeSet<_> = ctx.model.traits.values().flat_map(|t| t.keys()).collect();
    let mut classify = |id, kind: Option<&str>, definition| {
        match kind {
            Some("service") => services.push(id),
            Some("resource") => resources.push(id),
            Some("operation") => operations.push(id),
            _ => {}
        }
        if definition {
            let _ = defs.insert(id);
        }
        // Java omits synthetic @box applications from the JSON AST.
        if id == "smithy.api#box" {
            let _ = applied.insert(id);
        }
    };
    // The effective trait table already includes applications on members and
    // mixins. Only introduced @trait definitions appear in the JSON AST.
    // Keep the checked writer and use the JSON view for metadata and errors.
    let ast = if ctx.invalid.is_none()
        && ctx.document.get().is_none()
        && ctx.model.metadata.is_empty()
        && !ctx.projected_json()?.contains("$serde_json::private::")
    {
        for (id, shape) in &ctx.model.shapes {
            if !prelude.contains_key(id) {
                let definition = ctx
                    .model
                    .introduced_traits(id)
                    .any(|(key, _)| key == "smithy.api#trait");
                classify(id, Some(shape.keyword()), definition);
            }
        }
        &Value::Null
    } else {
        ctx.invalid
            .map_or_else(|| ctx.projected_document(), |(_, ast)| Ok(ast))?
    };
    let shapes = ast["shapes"].as_object().unwrap_or(&empty);
    let mut stack = Vec::with_capacity(shapes.len() + prelude.len());
    for (id, shape) in with_prelude(shapes, prelude) {
        classify(
            id,
            shape["type"].as_str(),
            shape["traits"].get("smithy.api#trait").is_some(),
        );
        stack.push(shape);
    }
    while let Some(shape) = stack.pop() {
        if let Some(traits) = shape["traits"].as_object() {
            applied.extend(traits.keys());
        }
        if let Some(members) = shape["members"].as_object() {
            stack.extend(members.values());
        }
        stack.extend(
            ["key", "value", "member"]
                .into_iter()
                .filter_map(|k| shape.get(k)),
        );
    }
    let mut events: Vec<_> = ctx
        .warnings
        .iter()
        .enumerate()
        .filter(|(i, _)| !ctx.response_warnings.contains_key(i))
        .map(|(_, message)| json!({"severity":"WARNING","message":message}))
        .collect();
    if let Some((message, _)) = ctx.invalid {
        events.push(json!({"severity":"ERROR","message":message}));
    }
    // Reserve these positions to preserve key order when projections share a model.
    Ok(json!({
        "version":"1.0", "projectionName":null,"projection":null,
        "metadata":ast.get("metadata").unwrap_or(&json!({})),
        "validationEvents":events, "traitDefNames":sorted_ids(defs.iter().copied()),
        "traitNames":sorted_ids(applied.intersection(&defs).copied()),
        "serviceShapeIds":sorted_ids(services.into_iter()),
        "resourceShapeIds":sorted_ids(resources.into_iter()),
        "operationShapeIds":sorted_ids(operations.into_iter())
    }))
}

#[cfg(test)]
mod tests {
    use super::{Fields, ModelView, json, render, with_prelude};

    #[test]
    fn prelude_replaces_in_place_and_appends_without_mutating_the_projection() {
        let ast = json!({"smithy":"2.0","shapes":{"z":0,"a":1}});
        let prelude = json!({"b":2,"z":3});
        let shapes = ast["shapes"].as_object().unwrap();
        let view = ModelView {
            document: ast.as_object().unwrap(),
            shapes: Fields(with_prelude(shapes, prelude.as_object().unwrap()).collect()),
            metadata: None,
        };
        assert_eq!(
            render(&view, false).unwrap(),
            r#"{"smithy":"2.0","shapes":{"z":3,"a":1,"b":2}}"#
        );
        assert_eq!(
            ast.to_string(),
            r#"{"smithy":"2.0","shapes":{"z":0,"a":1}}"#
        );
    }
}
