//! Smithy JSON AST interchange for the supported model subset.

use std::collections::HashSet;
use std::fmt;

use rusty_smithy_interpreter::Model;
use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

mod decode;
mod encode;
pub(crate) use encode::{JsonMetadata, sort_metadata_keys};

const VERSION: &str = "2.0";

fn check_key(key: &str) -> Result<(), String> {
    if key == "$serde_json::private::RawValue" {
        return Err(format!("reserved JSON key {key:?}"));
    }
    Ok(())
}

/// Write a model as a compact Smithy 2.0 JSON AST.
///
/// Shapes are ordered by ID, metadata object keys are sorted as in Java,
/// and member and array order are preserved.
///
/// # Errors
///
/// Returns an error if the model is invalid or cannot be serialized.
/// The raw JSON codec reserves the key `$serde_json::private::RawValue`.
pub fn to_json_ast(model: &Model) -> Result<String, String> {
    crate::validate_model(model)?;
    encode::write(model)
}

/// Read a Smithy 2.0 JSON AST into the resolved model.
///
/// Accepts versions `"2"` and `"2.0"` and preserves member order, array
/// order and metadata number spellings.
///
/// # Errors
///
/// Returns an error for invalid JSON, duplicate keys, unsupported model
/// syntax, invalid shape IDs or targets, or the raw JSON codec's reserved key.
pub fn from_json_ast(json: &str) -> Result<Model, String> {
    let model = decode::read(json)?;
    crate::validate_model(&model)?;
    Ok(model)
}

struct Object<K, V>(Vec<(K, V)>);

impl<K: Serialize, V: Serialize> Serialize for Object<K, V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in &self.0 {
            map.serialize_entry(key, value)?;
        }
        map.end()
    }
}

type InputObject<'a> = Object<String, &'a RawValue>;

impl<'de> Deserialize<'de> for InputObject<'de> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor;

        impl<'de> Visitor<'de> for ObjectVisitor {
            type Value = InputObject<'de>;

            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a JSON object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry::<String, &RawValue>()? {
                    entries.push(entry);
                }
                let mut keys = HashSet::with_capacity(entries.len());
                for (key, _) in &entries {
                    check_key(key).map_err(de::Error::custom)?;
                    if !keys.insert(key) {
                        return Err(de::Error::custom(format!("duplicate key {key:?}")));
                    }
                }
                Ok(Object(entries))
            }
        }

        deserializer.deserialize_map(ObjectVisitor)
    }
}

#[cfg(test)]
mod tests {
    use super::{from_json_ast, to_json_ast};
    use rusty_smithy_interpreter::MetadataValue;

    #[test]
    fn rejects_duplicate_decoded_keys_at_every_level() {
        for (json, key) in [
            (r#"{"smithy":"2.0","\u0073mithy":"2.0"}"#, "smithy"),
            (
                r#"{"smithy":"2.0","shapes":{"ns#S":{"type":"string"},"ns#\u0053":{"type":"string"}}}"#,
                "ns#S",
            ),
            (
                r#"{"smithy":"2.0","shapes":{"ns#S":{"type":"string","type":"blob"}}}"#,
                "type",
            ),
            (
                r#"{"smithy":"2.0","shapes":{"ns#S":{"type":"structure","members":{"a":{"target":"ns#S"},"\u0061":{"target":"ns#S"}}}}}"#,
                "a",
            ),
            (
                r#"{"smithy":"2.0","shapes":{"ns#S":{"type":"structure","members":{"a":{"target":"ns#S","target":"ns#S"}}}}}"#,
                "target",
            ),
            (r#"{"smithy":"2.0","metadata":{"a":null,"a":true}}"#, "a"),
            (r#"{"smithy":"2.0","metadata":{"a":[{"":"x","":"y"}]}}"#, ""),
        ] {
            let error = from_json_ast(json).unwrap_err();
            assert!(error.contains(&format!("duplicate key {key:?}")), "{error}");
        }
    }

    #[test]
    fn rejects_unsupported_syntax_and_incorrect_field_types() {
        for (json, reason) in [
            (r#"{"smithy":"2.1"}"#, "unsupported Smithy version"),
            (
                r#"{"smithy":"2.0","imports":[]}"#,
                "unknown field \"imports\"",
            ),
            (
                r#"{"smithy":"2.0","shapes":{"ns#S":{"type":"string","traits":{}}}}"#,
                "unknown field \"traits\"",
            ),
            (
                r#"{"smithy":"2.0","shapes":{"ns#S":{"type":"string","members":{}}}}"#,
                "unknown field \"members\"",
            ),
            (
                r#"{"smithy":"2.0","shapes":{"ns#S":{"type":"list"}}}"#,
                "unsupported shape type \"list\"",
            ),
            (
                r#"{"smithy":"2.0","shapes":{"ns#S":{"type":"structure","members":{"a":{"target":"ns#S","traits":{}}}}}}"#,
                "unknown field \"traits\"",
            ),
            (r#"{"smithy":"2.0","metadata":null}"#, "a JSON object"),
            (
                r#"{"smithy":"2.0","shapes":{"ns#S":["string"]}}"#,
                "a JSON object",
            ),
            (
                r#"{"smithy":"2.0","metadata":{"bad":01}}"#,
                "invalid number",
            ),
            (r#"{"smithy":"2.0"} []"#, "trailing characters"),
        ] {
            let error = from_json_ast(json).unwrap_err();
            assert!(error.contains(reason), "{json}: {error}");
        }
    }

    #[test]
    fn rejects_invalid_model_in_both_directions() {
        let json = r#"{"smithy":"2.0","shapes":{"ns#S":{"type":"structure","members":{"a":{"target":"ns#Missing"}}}}}"#;
        assert!(from_json_ast(json).unwrap_err().contains("ns#Missing"));

        let mut model = from_json_ast(r#"{"smithy":"2.0"}"#).unwrap();
        drop(
            model
                .metadata
                .insert("bad number".into(), MetadataValue::Number("null".into())),
        );
        assert!(to_json_ast(&model).is_err());
    }

    #[test]
    fn rejects_excessive_metadata_depth() {
        let json = format!(
            r#"{{"smithy":"2.0","metadata":{{"nested":{}null{}}}}}"#,
            "[".repeat(65),
            "]".repeat(65)
        );
        assert!(from_json_ast(&json).unwrap_err().contains("nesting"));
    }

    #[test]
    fn writes_canonical_objects_without_changing_array_order_or_numbers() {
        let json = r#"{
            "shapes": {
                "ns#Z": {"members":{"z":{"target":"ns#A"},"a":{"target":"ns#Z"}},"type":"structure"},
                "ns#B":{"type":"structure"},
                "ns#A":{"type":"bigDecimal"}
            },
            "metadata": {
                "\uE000":false,
                "\ud83d\ude00":[-0,20.00E+0001,3e-99999999999999999999999,{"z":"","":null}],
                "$serde_json::private::Number":{"key":"x"}
            },
            "smithy": "2"
        }"#;
        let model = from_json_ast(json).unwrap();
        let output = to_json_ast(&model).unwrap();
        assert_eq!(
            output,
            concat!(
                r#"{"smithy":"2.0","metadata":{"$serde_json::private::Number":{"key":"x"},"😀":"#,
                r#"[-0,20.00E+0001,3e-99999999999999999999999,{"":null,"z":""}],"#,
                "\"\u{e000}\":false},",
                r#""shapes":{"ns#A":{"type":"bigDecimal"},"ns#B":{"type":"structure","members":{}},"#,
                r#""ns#Z":{"type":"structure","members":{"z":{"target":"ns#A"},"a":{"target":"ns#Z"}}}}}"#,
            )
        );
        assert_eq!(from_json_ast(&output).unwrap(), model);
    }

    #[test]
    fn rejects_reserved_raw_keys_even_after_canonical_sorting() {
        let reserved = "$serde_json::private::RawValue";
        for input in [
            format!(r#"{{"smithy":"2","metadata":{{"z":1,"{reserved}":2}}}}"#),
            format!(r#"{{"smithy":"2","metadata":{{"a":[{{"z":1,"{reserved}":2}}]}}}}"#),
        ] {
            assert!(from_json_ast(&input).is_err());
        }
        let mut model = from_json_ast(r#"{"smithy":"2"}"#).unwrap();
        drop(model.metadata.insert(reserved.into(), MetadataValue::Null));
        assert!(to_json_ast(&model).is_err());
    }
}
