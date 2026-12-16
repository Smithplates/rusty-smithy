use rusty_smithy_ast::SimpleType;
use rusty_smithy_interpreter::{MetadataValue, Model, ResolvedMember, ResolvedShape};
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

    let metadata = root
        .object_or_empty("metadata")?
        .0
        .into_iter()
        .map(|(key, raw)| {
            let value = read_metadata(raw.get(), 0)
                .map_err(|error| format!("metadata {key:?}: {error}"))?;
            Ok((key, value))
        })
        .collect::<Result<_, String>>()?;
    let shapes = root
        .object_or_empty("shapes")?
        .0
        .into_iter()
        .map(|(id, raw)| {
            let shape = read_shape(raw.get()).map_err(|error| format!("shape {id:?}: {error}"))?;
            Ok((id, shape))
        })
        .collect::<Result<_, String>>()?;

    Ok(Model { shapes, metadata })
}

fn read_shape(json: &str) -> Result<ResolvedShape, String> {
    let shape: InputObject<'_> = parse(json)?;
    let kind: String = shape.require("type")?;
    if kind == "structure" {
        shape.check_fields(&["type", "members"])?;
        let members = shape
            .object_or_empty("members")?
            .0
            .into_iter()
            .map(|(name, raw)| {
                let target =
                    read_target(raw.get()).map_err(|error| format!("member {name:?}: {error}"))?;
                Ok(ResolvedMember { name, target })
            })
            .collect::<Result<_, String>>()?;
        return Ok(ResolvedShape::Structure(members));
    }

    let kind = SimpleType::from_keyword(&kind)
        .ok_or_else(|| format!("unsupported shape type {kind:?}"))?;
    shape.check_fields(&["type"])?;
    Ok(ResolvedShape::Simple(kind))
}

fn read_target(json: &str) -> Result<String, String> {
    let member: InputObject<'_> = parse(json)?;
    member.check_fields(&["target"])?;
    member.require("target")
}

fn read_metadata(json: &str, depth: usize) -> Result<MetadataValue, String> {
    // RawValue has already checked the JSON grammar. Parsing numbers into
    // any numeric type here could change their spelling.
    Ok(match json.as_bytes().first() {
        Some(b'[' | b'{') if depth >= rusty_smithy_ast::MAX_NODE_DEPTH => {
            return Err("metadata nesting exceeds 64 containers".into());
        }
        Some(b'[') => MetadataValue::Array(
            parse::<Vec<&RawValue>>(json)?
                .into_iter()
                .map(|value| read_metadata(value.get(), depth + 1))
                .collect::<Result<_, _>>()?,
        ),
        Some(b'{') => MetadataValue::Object(
            parse::<InputObject<'_>>(json)?
                .0
                .into_iter()
                .map(|(key, value)| Ok((key, read_metadata(value.get(), depth + 1)?)))
                .collect::<Result<_, String>>()?,
        ),
        Some(b'"') => MetadataValue::String(parse(json)?),
        Some(b't') => MetadataValue::Boolean(true),
        Some(b'f') => MetadataValue::Boolean(false),
        Some(b'n') => MetadataValue::Null,
        Some(b'-' | b'0'..=b'9') => MetadataValue::Number(json.to_owned()),
        _ => return Err("invalid metadata value".into()),
    })
}

fn parse<'a, T: Deserialize<'a>>(json: &'a str) -> Result<T, String> {
    serde_json::from_str(json).map_err(|error| error.to_string())
}

impl<'a> InputObject<'a> {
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
