use std::collections::{BTreeMap, btree_map::Entry};

use rusty_smithy_ast::{EnumKind, SimpleType};
use rusty_smithy_interpreter::{
    ENUM_VALUE, MetadataValue, Model, ResolvedMember, ResolvedOperation, ResolvedShape, Traits,
};
use serde::Deserialize;
use serde_json::value::RawValue;

use super::{InputObject, Object, VERSION};

pub(super) fn read(json: &str) -> Result<Model, String> {
    let root: InputObject<'_> = parse(json)?;
    root.check_fields(&["smithy", "metadata", "shapes"])?;
    let version: String = root.require("smithy")?;
    if !matches!(version.as_str(), "2" | VERSION) {
        return Err(format!("unsupported Smithy version {version:?}"));
    }

    let metadata = root.read_nodes("metadata")?;
    let mut model = Model {
        shapes: BTreeMap::new(),
        metadata,
        traits: BTreeMap::new(),
    };
    let mut applications = Vec::new();
    for (id, raw) in root.object_or_empty("shapes")?.0 {
        let result = (|| {
            let shape: InputObject<'_> = parse(raw.get())?;
            let kind: String = shape.require("type")?;
            if kind == "apply" {
                shape.check_fields(&["type", "traits"])?;
                applications.push((id.clone(), shape.read_nodes("traits")?));
                Ok(None)
            } else {
                read_shape(shape, &kind, &id, &mut model.traits).map(Some)
            }
        })();
        if let Some(shape) = result.map_err(|error: String| format!("shape {id:?}: {error}"))? {
            drop(model.shapes.insert(id, shape));
        }
    }
    for (target, traits) in applications {
        apply_traits(&mut model, target, traits)?;
    }
    for (id, shape) in &model.shapes {
        let ResolvedShape::Enum(EnumKind::String, members) = shape else {
            continue;
        };
        for member in members {
            let _ = model
                .traits
                .entry(format!("{id}${}", member.name))
                .or_default()
                .entry(ENUM_VALUE.into())
                .or_insert_with(|| MetadataValue::String(member.name.clone()));
        }
    }
    crate::validate_model(&model, true)?;
    model.traits.retain(|_, values| !values.is_empty());
    Ok(model)
}

fn apply_traits(model: &mut Model, target: String, traits: Traits) -> Result<(), String> {
    for (id, value) in traits {
        let kind = model
            .trait_kind(&id)
            .ok_or_else(|| format!("invalid trait ID {id} on {target}"))?;
        match model.traits.entry(target.clone()).or_default().entry(id) {
            Entry::Vacant(entry) => {
                let _ = entry.insert(value);
            }
            Entry::Occupied(mut entry) => {
                if !entry.get_mut().merge_trait(value, kind) {
                    return Err(format!("conflicting trait {} on {target}", entry.key()));
                }
            }
        }
    }
    // Even an empty apply must identify an existing target.
    let _ = model.traits.entry(target).or_default();
    Ok(())
}

fn read_shape(
    shape: InputObject<'_>,
    kind: &str,
    id: &str,
    traits: &mut BTreeMap<String, Traits>,
) -> Result<ResolvedShape, String> {
    shape.read_traits(id, traits)?;
    let fields = match kind {
        "operation" => {
            shape.check_fields(&["type", "input", "output", "errors", "traits"])?;
            let mut operation = ResolvedOperation::default();
            if let Some(input) = shape.field::<InputObject<'_>>("input")? {
                operation.input = input.reference()?;
            }
            if let Some(output) = shape.field::<InputObject<'_>>("output")? {
                operation.output = output.reference()?;
            }
            if let Some(errors) = shape.field::<Vec<InputObject<'_>>>("errors")? {
                operation.errors = errors
                    .iter()
                    .map(InputObject::reference)
                    .collect::<Result<_, _>>()?;
            }
            return Ok(ResolvedShape::Operation(operation));
        }
        "structure" | "union" | "enum" | "intEnum" => {
            shape.check_fields(&["type", "members", "traits"])?;
            shape.object_or_empty("members")?.0
        }
        "list" | "map" => {
            let allowed: &[&str] = if kind == "list" {
                &["type", "traits", "member"]
            } else {
                &["type", "traits", "key", "value"]
            };
            shape.check_fields(allowed)?;
            let mut fields = shape.0;
            fields.retain(|(name, _)| !matches!(name.as_str(), "type" | "traits"));
            fields
        }
        _ => {
            let kind = SimpleType::from_keyword(kind)
                .ok_or_else(|| format!("unsupported shape type {kind:?}"))?;
            shape.check_fields(&["type", "traits"])?;
            return Ok(ResolvedShape::Simple(kind));
        }
    };
    let members = fields
        .into_iter()
        .map(|(name, raw)| {
            let member_id = format!("{id}${name}");
            let target = read_target(raw.get(), &member_id, traits)
                .map_err(|error| format!("member {name:?}: {error}"))?;
            Ok(ResolvedMember { name, target })
        })
        .collect::<Result<_, String>>()?;
    Ok(match kind {
        "list" => ResolvedShape::List(members),
        "map" => ResolvedShape::Map(members),
        "union" => ResolvedShape::Union(members),
        "enum" => ResolvedShape::Enum(EnumKind::String, members),
        "intEnum" => ResolvedShape::Enum(EnumKind::Integer, members),
        _ => ResolvedShape::Structure(members),
    })
}

fn read_target(
    json: &str,
    id: &str,
    traits: &mut BTreeMap<String, Traits>,
) -> Result<String, String> {
    let member: InputObject<'_> = parse(json)?;
    member.check_fields(&["target", "traits"])?;
    member.read_traits(id, traits)?;
    member.require("target")
}

fn read_node(json: &str, depth: usize) -> Result<MetadataValue, String> {
    // RawValue has already checked the JSON grammar. Parsing numbers into
    // any numeric type here could change their spelling.
    Ok(match json.as_bytes().first() {
        Some(b'[' | b'{') if depth >= rusty_smithy_ast::MAX_NODE_DEPTH => {
            return Err("node nesting exceeds 64 containers".into());
        }
        Some(b'[') => MetadataValue::Array(
            parse::<Vec<&RawValue>>(json)?
                .into_iter()
                .map(|value| read_node(value.get(), depth + 1))
                .collect::<Result<_, _>>()?,
        ),
        Some(b'{') => MetadataValue::Object(
            parse::<InputObject<'_>>(json)?
                .0
                .into_iter()
                .map(|(key, value)| Ok((key, read_node(value.get(), depth + 1)?)))
                .collect::<Result<_, String>>()?,
        ),
        Some(b'"') => MetadataValue::String(parse(json)?),
        Some(b't') => MetadataValue::Boolean(true),
        Some(b'f') => MetadataValue::Boolean(false),
        Some(b'n') => MetadataValue::Null,
        Some(b'-' | b'0'..=b'9') => MetadataValue::Number(json.to_owned()),
        _ => return Err("invalid node value".into()),
    })
}

fn parse<'a, T: Deserialize<'a>>(json: &'a str) -> Result<T, String> {
    serde_json::from_str(json).map_err(|error| error.to_string())
}

impl<'a> InputObject<'a> {
    fn reference(&self) -> Result<String, String> {
        self.check_fields(&["target"])?;
        self.require("target")
    }

    fn read_nodes(&self, field: &str) -> Result<BTreeMap<String, MetadataValue>, String> {
        self.object_or_empty(field)?
            .0
            .into_iter()
            .map(|(key, raw)| {
                let value =
                    read_node(raw.get(), 0).map_err(|error| format!("{field} {key:?}: {error}"))?;
                Ok((key, value))
            })
            .collect()
    }

    fn read_traits(
        &self,
        target: &str,
        traits: &mut BTreeMap<String, Traits>,
    ) -> Result<(), String> {
        let values = self.read_nodes("traits")?;
        if !values.is_empty() {
            drop(traits.insert(target.to_owned(), values));
        }
        Ok(())
    }

    fn check_fields(&self, allowed: &[&str]) -> Result<(), String> {
        for (key, _) in &self.0 {
            if !allowed.contains(&key.as_str()) {
                return Err(format!("unknown field {key:?}"));
            }
        }
        Ok(())
    }

    fn require<T: Deserialize<'a>>(&self, name: &str) -> Result<T, String> {
        self.field(name)?
            .ok_or_else(|| format!("missing field {name:?}"))
    }

    fn object_or_empty(&self, name: &str) -> Result<Self, String> {
        Ok(self.field(name)?.unwrap_or_else(|| Object(Vec::new())))
    }

    fn field<T: Deserialize<'a>>(&self, name: &str) -> Result<Option<T>, String> {
        self.0
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| {
                parse(value.get()).map_err(|error| format!("field {name:?}: {error}"))
            })
            .transpose()
    }
}
