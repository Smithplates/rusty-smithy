use std::collections::BTreeMap;

use rusty_smithy_ast::SimpleType;
use rusty_smithy_interpreter::{
    EntityRef, MemberIter, MetadataValue, Model, ModelVisitor, ResolvedOperation, Traits,
};
use serde::{Serialize, Serializer, ser, ser::SerializeMap};
use serde_json::value::RawValue;

use super::{Object, VERSION};
use crate::{Field, Fields};

pub(super) fn prepare(model: &Model) -> Result<impl Serialize + '_, String> {
    crate::validate_model(model, &[])?;
    let mut output = JsonModel {
        smithy: VERSION,
        metadata: Object(Vec::new()),
        shapes: Object(Vec::new()),
        traits: &model.traits,
    };
    model.visit(&mut output)?;
    sort_metadata_keys(&mut output.metadata.0);
    Ok(output)
}

#[derive(Serialize)]
struct JsonModel<'a> {
    smithy: &'static str,
    #[serde(skip_serializing_if = "is_empty")]
    metadata: Object<&'a str, JsonNode<'a, true>>,
    shapes: Object<&'a str, JsonShape<'a>>,
    #[serde(skip)]
    traits: &'a BTreeMap<String, Traits>,
}

fn is_empty<K, V>(object: &Object<K, V>) -> bool {
    object.0.is_empty()
}

struct JsonShape<'a> {
    kind: &'static str,
    members: Option<Members<'a>>,
    fields: Fields<'a>,
    traits: Option<JsonTraits<'a>>,
}

impl Serialize for JsonShape<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut shape = serializer.serialize_map(None)?;
        shape.serialize_entry("type", self.kind)?;
        for (name, field) in &self.fields {
            let reference = |target| JsonMember {
                target,
                traits: None,
            };
            match field {
                Field::Version(value) => shape.serialize_entry(name, value)?,
                Field::Rename(entries) => shape.serialize_entry(name, entries)?,
                Field::Named(entries) => {
                    let map = Object(entries.iter().map(|(k, v)| (k, reference(v))).collect());
                    shape.serialize_entry(name, &map)?;
                }
                Field::Target(id) => shape.serialize_entry(name, &reference(id))?,
                Field::Targets(ids) => shape.serialize_entry(
                    name,
                    &ids.iter().copied().map(reference).collect::<Vec<_>>(),
                )?,
            }
        }
        if let Some(members) = &self.members {
            if matches!(self.kind, "list" | "map") {
                for (name, member) in members.iter() {
                    shape.serialize_entry(name, &member)?;
                }
            } else {
                shape.serialize_entry("members", members)?;
            }
        }
        if let Some(traits) = &self.traits {
            shape.serialize_entry("traits", traits)?;
        }
        shape.end()
    }
}

struct JsonTraits<'a>(&'a Traits);

impl Serialize for JsonTraits<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(
            self.0
                .iter()
                .map(|(id, value)| (id, JsonNode::<true>(value))),
        )
    }
}

struct Members<'a>(MemberIter<'a>);

impl Members<'_> {
    fn iter(&self) -> impl Iterator<Item = (&str, JsonMember<'_>)> {
        self.0.clone().map(|(member, traits)| {
            (
                member.name.as_str(),
                JsonMember {
                    target: &member.target,
                    traits: traits.map(JsonTraits),
                },
            )
        })
    }
}

impl Serialize for Members<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.iter())
    }
}

#[derive(Serialize)]
struct JsonMember<'a> {
    target: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    traits: Option<JsonTraits<'a>>,
}

impl<'a> ModelVisitor<'a> for JsonModel<'a> {
    type Error = String;

    fn visit_metadata(
        &mut self,
        key: &'a str,
        value: &'a MetadataValue,
    ) -> Result<(), Self::Error> {
        super::check_key(key)?;
        self.metadata.0.push((key, JsonNode(value)));
        Ok(())
    }

    fn visit_simple(&mut self, id: &'a str, kind: SimpleType) -> Result<(), Self::Error> {
        self.shapes.0.push((
            id,
            JsonShape {
                kind: kind.keyword(),
                members: None,
                fields: Vec::new(),
                traits: self.traits.get(id).map(JsonTraits),
            },
        ));
        Ok(())
    }

    fn visit_operation(
        &mut self,
        id: &'a str,
        operation: &'a ResolvedOperation,
    ) -> Result<(), Self::Error> {
        self.shapes.0.push((
            id,
            JsonShape {
                kind: "operation",
                members: None,
                fields: crate::operation_fields(operation),
                traits: self.traits.get(id).map(JsonTraits),
            },
        ));
        Ok(())
    }

    fn visit_entity(&mut self, id: &'a str, entity: EntityRef<'a>) -> Result<(), Self::Error> {
        self.shapes.0.push((
            id,
            JsonShape {
                kind: entity.keyword(),
                members: None,
                fields: crate::entity_fields(entity),
                traits: self.traits.get(id).map(JsonTraits),
            },
        ));
        Ok(())
    }

    fn visit_aggregate(
        &mut self,
        id: &'a str,
        keyword: &'static str,
        members: MemberIter<'a>,
    ) -> Result<(), Self::Error> {
        self.shapes.0.push((
            id,
            JsonShape {
                kind: keyword,
                members: Some(Members(members)),
                fields: Vec::new(),
                traits: self.traits.get(id).map(JsonTraits),
            },
        ));
        Ok(())
    }
}

// Only JSON input uses the raw decoder; IDL has no reserved object keys.
pub(crate) struct JsonNode<'a, const CHECK_KEYS: bool>(pub(crate) &'a MetadataValue);

impl<const CHECK_KEYS: bool> Serialize for JsonNode<'_, CHECK_KEYS> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self.0 {
            MetadataValue::String(value) => serializer.serialize_str(value),
            MetadataValue::Number(value) => {
                let raw: &RawValue = serde_json::from_str(value).map_err(ser::Error::custom)?;
                raw.serialize(serializer)
            }
            MetadataValue::Boolean(value) => serializer.serialize_bool(*value),
            MetadataValue::Null => serializer.serialize_unit(),
            MetadataValue::Array(values) => serializer.collect_seq(values.iter().map(Self)),
            MetadataValue::Object(entries) => {
                if CHECK_KEYS {
                    for key in entries.keys() {
                        super::check_key(key).map_err(ser::Error::custom)?;
                    }
                }
                let mut entries: Vec<_> = entries
                    .iter()
                    .map(|(key, value)| (key.as_str(), Self(value)))
                    .collect();
                sort_metadata_keys(&mut entries);
                Object(entries).serialize(serializer)
            }
        }
    }
}

pub(crate) fn sort_metadata_keys<K: AsRef<str>, V>(entries: &mut [(K, V)]) {
    // Java String.compareTo compares UTF-16 code units.
    entries.sort_unstable_by(|(left, _), (right, _)| {
        left.as_ref()
            .encode_utf16()
            .cmp(right.as_ref().encode_utf16())
    });
}
