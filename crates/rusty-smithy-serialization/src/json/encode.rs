use rusty_smithy_ast::{EnumKind, SimpleType};
use rusty_smithy_interpreter::{
    ENUM_VALUE, EntityRef, MemberIter, MetadataValue, Model, ModelVisitor, ResolvedOperation,
    ResolvedShape, Traits,
};
use serde::{Serialize, Serializer, ser, ser::SerializeMap};
use serde_json::value::RawValue;

use super::{Object, VERSION};
use crate::{Field, Fields};

pub(super) fn prepare(model: &Model) -> Result<impl Serialize + '_, String> {
    crate::validate_for_write(model)?;
    let mut output = JsonModel {
        smithy: VERSION,
        metadata: Object(Vec::new()),
        shapes: Object(Vec::new()),
        model,
        sparse_enums: model.shapes.iter().any(|(id, shape)| {
            matches!(shape, ResolvedShape::Enum(EnumKind::String, _)) && model.is_mixin(id)
        }),
    };
    model.visit_introduced_bindings(&mut output)?;
    if !model.mixins.is_empty() {
        output.add_member_applies();
    }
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
    model: &'a Model,
    #[serde(skip)]
    sparse_enums: bool,
}

impl<'a> JsonModel<'a> {
    fn add_shape(
        &mut self,
        id: &'a str,
        kind: &'static str,
        members: Option<MemberIter<'a>>,
        mut fields: Fields<'a>,
    ) {
        let parents = self.model.mixins.get(id);
        if let Some(parents) = parents {
            fields.insert(
                0,
                (
                    "mixins",
                    Field::Targets(parents.iter().map(String::as_str).collect()),
                ),
            );
        }
        self.shapes.0.push((
            id,
            JsonShape {
                kind,
                members: members.map(|iter| Members {
                    iter,
                    model: self.model,
                    id,
                    has_mixins: parents.is_some(),
                    sparse_enum: self.sparse_enums && kind == "enum",
                }),
                fields,
                traits: JsonTraits::introduced(self.model, id),
            },
        ));
    }

    fn add_member_applies(&mut self) {
        let roots = self.shapes.0.len();
        for target in self.model.traits.keys() {
            let Some((id, name)) = target.split_once('$') else {
                continue;
            };
            if self.model.is_inherited_member(id, name)
                && let Some(traits) = JsonTraits::introduced(self.model, target)
            {
                self.shapes.0.push((
                    target,
                    JsonShape {
                        kind: "apply",
                        members: None,
                        fields: Vec::new(),
                        traits: Some(traits),
                    },
                ));
            }
        }
        if self.shapes.0.len() != roots {
            self.shapes.0.sort_unstable_by_key(|(id, _)| *id);
        }
    }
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

enum JsonTraits<'a> {
    Member(&'a Traits, bool),
    Introduced(&'a Model, &'a str),
}

impl<'a> JsonTraits<'a> {
    fn introduced(model: &'a Model, target: &'a str) -> Option<Self> {
        model
            .introduced_traits(target)
            .next()
            .map(|_| Self::Introduced(model, target))
    }
}

impl Serialize for JsonTraits<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let entry = |(id, value)| (id, JsonNode::<true>(value));
        match self {
            Self::Member(traits, inferred) => serializer.collect_map(
                traits
                    .iter()
                    .filter(|(id, _)| !inferred || *id != ENUM_VALUE)
                    .map(entry),
            ),
            Self::Introduced(model, target) => {
                serializer.collect_map(model.introduced_traits(target).map(entry))
            }
        }
    }
}

struct Members<'a> {
    iter: MemberIter<'a>,
    model: &'a Model,
    id: &'a str,
    has_mixins: bool,
    sparse_enum: bool,
}

impl Members<'_> {
    fn iter(&self) -> impl Iterator<Item = (&str, JsonMember<'_>)> {
        self.iter.clone().filter_map(|(member, traits)| {
            if self.has_mixins && self.model.is_inherited_member(self.id, &member.name) {
                return None;
            }
            let traits = traits.and_then(|traits| {
                let inferred = self.sparse_enum
                    && self
                        .model
                        .is_inferred_enum_value(&format!("{}${}", self.id, member.name));
                (!inferred || traits.len() > 1).then_some(JsonTraits::Member(traits, inferred))
            });
            Some((
                member.name.as_str(),
                JsonMember {
                    target: &member.target,
                    traits,
                },
            ))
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
        self.add_shape(id, kind.keyword(), None, Vec::new());
        Ok(())
    }

    fn visit_operation(
        &mut self,
        id: &'a str,
        operation: &'a ResolvedOperation,
    ) -> Result<(), Self::Error> {
        self.add_shape(id, "operation", None, crate::operation_fields(operation));
        Ok(())
    }

    fn visit_entity(&mut self, id: &'a str, entity: EntityRef<'a>) -> Result<(), Self::Error> {
        self.add_shape(id, entity.keyword(), None, crate::entity_fields(entity));
        Ok(())
    }

    fn visit_aggregate(
        &mut self,
        id: &'a str,
        keyword: &'static str,
        members: MemberIter<'a>,
    ) -> Result<(), Self::Error> {
        self.add_shape(id, keyword, Some(members), Vec::new());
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
