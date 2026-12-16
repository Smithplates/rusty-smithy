use rusty_smithy_ast::SimpleType;
use rusty_smithy_interpreter::{MetadataValue, Model, ModelVisitor, ResolvedMember};
use serde::{Serialize, Serializer, ser};
use serde_json::value::RawValue;

use super::{Object, VERSION};

pub(super) fn prepare(model: &Model) -> Result<impl Serialize + '_, String> {
    crate::validate_model(model)?;
    let mut output = JsonModel {
        smithy: VERSION,
        metadata: Object(Vec::new()),
        shapes: Object(Vec::new()),
    };
    model.visit(&mut output)?;
    sort_metadata_keys(&mut output.metadata.0);
    Ok(output)
}

#[derive(Serialize)]
struct JsonModel<'a> {
    smithy: &'static str,
    #[serde(skip_serializing_if = "is_empty")]
    metadata: Object<&'a str, JsonMetadata<'a, true>>,
    shapes: Object<&'a str, JsonShape<'a>>,
}

fn is_empty<K, V>(object: &Object<K, V>) -> bool {
    object.0.is_empty()
}

#[derive(Serialize)]
struct JsonShape<'a> {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    members: Option<Members<'a>>,
}

struct Members<'a>(&'a [ResolvedMember]);

impl Serialize for Members<'_> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(
            self.0
                .iter()
                .map(|ResolvedMember { name, target }| (name, JsonMember { target })),
        )
    }
}

#[derive(Serialize)]
struct JsonMember<'a> {
    target: &'a str,
}

impl<'a> ModelVisitor<'a> for JsonModel<'a> {
    type Error = String;

    fn visit_metadata(
        &mut self,
        key: &'a str,
        value: &'a MetadataValue,
    ) -> Result<(), Self::Error> {
        super::check_key(key)?;
        self.metadata.0.push((key, JsonMetadata(value)));
        Ok(())
    }

    fn visit_simple(&mut self, id: &'a str, kind: SimpleType) -> Result<(), Self::Error> {
        self.shapes.0.push((
            id,
            JsonShape {
                kind: kind.keyword(),
                members: None,
            },
        ));
        Ok(())
    }

    fn visit_structure(
        &mut self,
        id: &'a str,
        members: &'a [ResolvedMember],
    ) -> Result<(), Self::Error> {
        self.shapes.0.push((
            id,
            JsonShape {
                kind: "structure",
                members: Some(Members(members)),
            },
        ));
        Ok(())
    }
}

// Only JSON input uses the raw decoder; IDL has no reserved object keys.
pub(crate) struct JsonMetadata<'a, const CHECK_KEYS: bool>(pub(crate) &'a MetadataValue);

impl<const CHECK_KEYS: bool> Serialize for JsonMetadata<'_, CHECK_KEYS> {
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
