//! Smithy JSON AST interchange for the supported model subset.

use std::collections::{BTreeSet, HashSet};
use std::sync::OnceLock;
use std::{fmt, io};

use rusty_smithy_interpreter::{AssembledModel, Model};
use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use serde_json::value::RawValue;

mod decode;
mod encode;
use decode::JsonModelReport;
pub use decode::json_ast_to_idl;
pub(crate) use encode::{JsonNode, sort_metadata_keys};

const VERSION: &str = "2.0";

/// Immutable model with validation evidence from assembly or JSON inspection.
#[derive(Debug)]
pub struct ModelSnapshot {
    source: Source,
    checked: OnceLock<Result<(), String>>,
}

#[derive(Debug)]
enum Source {
    Assembly(AssembledModel),
    Inspected(JsonModelReport),
}

impl From<AssembledModel> for ModelSnapshot {
    fn from(model: AssembledModel) -> Self {
        Self::new(Source::Assembly(model))
    }
}

impl ModelSnapshot {
    fn new(source: Source) -> Self {
        Self {
            source,
            checked: OnceLock::new(),
        }
    }

    /// Inspect projected JSON, retaining semantic failures for diagnostics.
    ///
    /// # Errors
    /// Fails when decoding or composition cannot produce an inspectable model.
    pub fn inspect(json: &str) -> Result<Self, String> {
        Self::inspect_with_removed_trait_definitions(json, &BTreeSet::new())
    }

    /// Inspect a projection that intentionally removed the given trait definitions
    /// while retaining their applications. All other model checks still apply.
    ///
    /// # Errors
    /// Returns the same decoding and composition failures as [`Self::inspect`].
    pub fn inspect_with_removed_trait_definitions(
        json: &str,
        removed_traits: &BTreeSet<String>,
    ) -> Result<Self, String> {
        decode::inspect(json, removed_traits).map(|report| Self::new(Source::Inspected(report)))
    }

    /// First semantic failure reported by JSON inspection, if any.
    #[must_use]
    pub fn error(&self) -> Option<&str> {
        match &self.source {
            Source::Assembly(_) => None,
            Source::Inspected(report) => report.error.as_deref(),
        }
    }

    /// Whether JSON inspection found a failure that blocks downstream validators.
    /// Noncritical errors still block serialization and generation.
    #[must_use]
    pub fn has_critical_error(&self) -> bool {
        matches!(&self.source, Source::Inspected(report) if report.critical)
    }

    /// Borrow the effective model, including invalid projections.
    #[must_use]
    pub fn model(&self) -> &Model {
        match &self.source {
            Source::Assembly(assembled) => assembled.model(),
            Source::Inspected(report) => &report.model,
        }
    }

    /// Discard validation evidence and take the mutable model.
    #[must_use]
    pub fn into_model(self) -> Model {
        match self.source {
            Source::Assembly(assembled) => assembled.into_model(),
            Source::Inspected(report) => report.model,
        }
    }

    /// Write the same compact AST as [`to_json_ast`].
    ///
    /// # Errors
    /// Reports invalid models and encoding failures.
    pub fn to_json_ast(&self) -> Result<String, String> {
        encode_validated(self.checked_model()?)
    }

    /// Build an ordered Smithy AST directly from the validated model.
    /// Numbers follow the same normalization as [`parse_json_value`].
    ///
    /// # Errors
    /// Reports invalid models and encoding failures.
    pub fn to_json_value(&self) -> Result<Value, String> {
        serde_json::to_value(encode::prepare(self.checked_model()?)?)
            .map_err(|error| error.to_string())
    }

    /// Write the same AST with two-space indentation and no trailing newline.
    ///
    /// # Errors
    /// Reports invalid models and encoding failures.
    pub fn to_pretty_json_ast(&self) -> Result<String, String> {
        serde_json::to_string_pretty(&encode::prepare(self.checked_model()?)?)
            .map_err(|error| error.to_string())
    }

    fn checked_model(&self) -> Result<&Model, String> {
        self.checked.get_or_init(|| self.validate()).clone()?;
        Ok(self.model())
    }

    fn validate(&self) -> Result<(), String> {
        let model = self.model();
        model.validate_mixins().map_err(|error| error.to_string())?;
        match &self.source {
            Source::Assembly(assembled) => crate::validate_model(
                crate::ValidationInput::Assembled(assembled),
                &[],
                &BTreeSet::new(),
                Err,
            ),
            // Decoding already ran validate_model with the additional empty
            // apply targets. Only successful inspection proves the writer subset.
            Source::Inspected(report) => report.error.clone().map_or(Ok(()), Err),
        }
    }
}

fn check_key(key: &str) -> Result<(), String> {
    if key == "$serde_json::private::RawValue" {
        return Err(format!("reserved JSON key {key:?}"));
    }
    Ok(())
}

/// Write a model as a compact Smithy 2.0 JSON AST.
///
/// Shapes and traits are ordered by ID, node object keys are sorted as in Java,
/// and member and array order are preserved.
/// With string enum mixins, inferred local values are omitted to preserve
/// mixin replay. Otherwise, string enum values are written explicitly.
///
/// # Errors
///
/// Returns an error if the model is invalid or cannot be serialized.
/// The raw JSON codec reserves the key `$serde_json::private::RawValue`.
pub fn to_json_ast(model: &Model) -> Result<String, String> {
    to_projected_json_ast(model, &BTreeSet::new())
}

/// Write a projection whose given trait definitions were intentionally removed.
///
/// # Errors
/// Returns the same failures as [`to_json_ast`], except that applications of
/// the given traits are allowed when their definition shapes are absent.
pub fn to_projected_json_ast(
    model: &Model,
    removed_traits: &BTreeSet<String>,
) -> Result<String, String> {
    crate::validate_projection_for_write(model, removed_traits)?;
    encode_validated(model)
}

fn encode_validated(model: &Model) -> Result<String, String> {
    serde_json::to_string(&encode::prepare(model)?).map_err(|error| error.to_string())
}

/// Write the compact JSON AST from [`to_json_ast`] directly to a writer.
///
/// # Errors
///
/// Preserves write errors and reports invalid models as [`io::ErrorKind::InvalidData`].
pub fn to_json_writer(writer: impl io::Write, model: &Model) -> io::Result<()> {
    crate::validate_for_write(model).map_err(invalid_data)?;
    serde_json::to_writer(writer, &encode::prepare(model).map_err(invalid_data)?)
        .map_err(Into::into)
}

fn invalid_data(message: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

/// Read a Smithy 2.x JSON AST into the resolved model.
///
/// Accepts versions `"2"`, `"2.0"` and `"2.1"` and preserves member order, array
/// order and node number spellings. Empty trait sets are omitted.
/// Expands ordered mixins and member `apply` entries into effective shapes
/// and traits. Writers retain direct mixins and member overrides.
///
/// # Errors
///
/// Returns an error for invalid JSON, duplicate keys, unsupported model
/// syntax, invalid shape IDs or targets, or the raw JSON codec's reserved key.
pub fn from_json_ast(json: &str) -> Result<Model, String> {
    from_projected_json_ast(json, &BTreeSet::new())
}

/// Read a projection whose given trait definitions were intentionally removed.
///
/// # Errors
/// Returns the same failures as [`from_json_ast`], except that applications of
/// the given traits are allowed when their definition shapes are absent.
pub fn from_projected_json_ast(
    json: &str,
    removed_traits: &BTreeSet<String>,
) -> Result<Model, String> {
    let report = decode::inspect(json, removed_traits)?;
    report.error.map_or(Ok(report.model), Err)
}

/// Read a complete UTF-8 JSON AST into memory and decode it with [`from_json_ast`].
///
/// # Errors
///
/// Preserves read errors and reports invalid input as [`io::ErrorKind::InvalidData`].
pub fn from_json_reader(reader: impl io::Read) -> io::Result<Model> {
    from_json_ast(&io::read_to_string(reader)?).map_err(invalid_data)
}

// Match the default serde_json limit, including the enclosing AST objects.
const MAX_JSON_DEPTH: usize = 127;

/// Parse JSON into a mutable value, preserving literal keys such as
/// `$serde_json::private::Number`, object order and arbitrary-precision numbers.
///
/// # Errors
/// Returns an error for malformed or excessively nested JSON. When decoding
/// possible private markers, the Smithy object reader also checks duplicate
/// keys and rejects the key `$serde_json::private::RawValue`.
pub fn parse_json_value(json: &str) -> Result<Value, String> {
    // Java and other JSON writers can spell any character in a key as \uXXXX.
    if json.contains("$serde_json::private::") || json.contains("\\u") {
        read_literal_value(json.trim_start_matches([' ', '\n', '\r', '\t']), 0)
    } else {
        parse(json)
    }
}

fn read_literal_value(json: &str, depth: usize) -> Result<Value, String> {
    match json.as_bytes().first() {
        Some(b'[' | b'{') if depth >= MAX_JSON_DEPTH => {
            Err(format!("JSON nesting exceeds {MAX_JSON_DEPTH} containers"))
        }
        Some(b'[') => parse::<Vec<&RawValue>>(json)?
            .into_iter()
            .map(|value| read_literal_value(value.get(), depth + 1))
            .collect::<Result<Vec<_>, _>>()
            .map(Value::Array),
        Some(b'{') => parse::<InputObject<'_>>(json)?
            .0
            .into_iter()
            .map(|(key, value)| Ok((key, read_literal_value(value.get(), depth + 1)?)))
            .collect::<Result<_, String>>()
            .map(Value::Object),
        _ => parse(json),
    }
}

fn parse<'a, T: Deserialize<'a>>(json: &'a str) -> Result<T, String> {
    serde_json::from_str(json).map_err(|error| error.to_string())
}

struct Object<K, V>(Vec<(K, V)>);

impl<K: Serialize, V: Serialize> Serialize for Object<K, V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_map(self.0.iter().map(|(key, value)| (key, value)))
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
    use std::collections::BTreeSet;
    use std::io::{self, ErrorKind};

    use super::{
        ModelSnapshot, from_json_ast, from_json_reader, json_ast_to_idl, parse_json_value,
        to_json_ast, to_json_writer,
    };
    use rusty_smithy_interpreter::MetadataValue;
    use test_case::test_case;

    #[test_case(r#" {"$serde_json::private::Number":"123"}"#; "literal key")]
    #[test_case(r#" {"\u0024serde_json::private::Nu\u006dber":"123"}"#; "escaped key")]
    fn preserves_literal_number_keys(input: &str) {
        assert_eq!(
            parse_json_value(input).unwrap()["$serde_json::private::Number"],
            "123"
        );
    }

    #[test_case(126, true; "at the JSON nesting limit")]
    #[test_case(127, false; "above the JSON nesting limit")]
    fn bounds_literal_value_nesting(arrays: usize, valid: bool) {
        let json = format!(
            r#"{}{{"$serde_json::private::Number":"123"}}{}"#,
            "[".repeat(arrays),
            "]".repeat(arrays)
        );
        assert_eq!(parse_json_value(&json).is_ok(), valid);
    }

    #[test]
    fn defers_external_targets_traits_and_mixin_overrides_to_assembly() {
        let json = r#"{"smithy":"2","shapes":{
            "ns#Child$x":{"type":"apply","traits":{"smithy.api#documentation":"override"}},
            "ns#Child":{"type":"structure","mixins":[{"target":"dep#Base"}],
                "traits":{"dep#note":"text"},"members":{"item":{"target":"dep#Item"}}}
        }}"#;
        assert!(from_json_ast(json).is_err());
        let files = json_ast_to_idl(json).unwrap();
        let child = rusty_smithy_parser::parse_document(&files["ns.smithy"]).unwrap();
        let imports = rusty_smithy_parser::parse_document(
            r#"$version: "2"
namespace dep
@trait
string note
string Item
@mixin
structure Base { x: String }
"#,
        )
        .unwrap();
        let model = rusty_smithy_interpreter::assemble(&[("child", &child), ("imports", &imports)])
            .unwrap();
        assert_eq!(model.mixins["ns#Child"], ["dep#Base"]);
        assert_eq!(
            model.traits["ns#Child"]["dep#note"],
            MetadataValue::String("text".into())
        );
        assert_eq!(
            model.traits["ns#Child$x"]["smithy.api#documentation"],
            MetadataValue::String("override".into())
        );
        assert!(
            model.shapes["ns#Child"]
                .members()
                .iter()
                .any(|m| m.target == "dep#Item")
        );
    }

    #[test_case(r#""ns#A\nstring B":{"type":"string"}"#, "invalid user shape ID"; "shape")]
    #[test_case(r#""ns#A":{"type":"structure","members":{"x: String\ny":{"target":"dep#Item"}}}"#, "invalid member"; "member")]
    #[test_case(r#""ns#A":{"type":"string","traits":{"dep#note\nstring B":{}}}"#, "invalid trait ID"; "trait")]
    #[test_case(r#""ns#A":{"type":"string","mixins":[{"target":"dep#M]\nstring B"}]}"#, "absolute root shape ID"; "mixin")]
    #[test_case(r#""ns#A":{"type":"operation","input":{"target":"dep#X}\nstring B"}}"#, "absolute root shape ID"; "operation")]
    #[test_case(r#""ns#A":{"type":"resource","properties":{"x: String\ny":{"target":"dep#Item"}}}"#, "invalid resource field"; "resource property")]
    #[test_case(r#""ns#A$x @required\nstring B":{"type":"apply","traits":{"dep#note":{}}}"#, "invalid apply target"; "apply")]
    #[test_case(r#""ns#A$x":{"type":"apply"}"#, "empty apply"; "empty apply")]
    #[test_case(r#""ns#A":{"type":"enum","members":{"X":{"target":"dep#Item"}}}"#, "expected smithy.api#Unit"; "discarded enum target")]
    fn rejects_unsafe_declarations(entry: &str, reason: &str) {
        let json = format!(r#"{{"smithy":"2","shapes":{{{entry}}}}}"#);
        let error = json_ast_to_idl(&json).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }

    #[test_case(r#"{"smithy.api#required":{},"smithy.api#\u0072equired":{}}"#, "duplicate key"; "duplicate trait")]
    #[test_case(r#"{"smithy.api#length":{"min":1,"min":2}}"#, "duplicate key"; "duplicate node key")]
    #[test_case(r#"{"smithy.api#length":{"$serde_json::private::RawValue":1}}"#, "RawValue"; "reserved node key")]
    #[test_case(r#"{"required":{}}"#, "invalid trait ID"; "relative trait")]
    #[test_case(r#"{"ns#Missing":{}}"#, "invalid trait ID"; "unknown trait")]
    #[test_case(r#"{"ns#S":{}}"#, "invalid trait ID"; "custom data shape")]
    #[test_case(r#"{"smithy.api#String":{}}"#, "invalid trait ID"; "prelude data shape")]
    #[test_case("null", "a JSON object"; "null traits")]
    #[test_case(&format!(r#"{{"smithy.api#tags":{}null{}}}"#, "[".repeat(65), "]".repeat(65)), "nesting"; "excessive trait depth")]
    #[test_case("[]", "a JSON object"; "array traits")]
    fn rejects_invalid_traits(traits: &str, reason: &str) {
        let json = format!(
            r#"{{"smithy":"2","shapes":{{"ns#S":{{"type":"string","traits":{traits}}}}}}}"#
        );
        let error = from_json_ast(&json).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }

    #[test]
    fn projected_validation_rejects_traits_not_removed_by_the_transform() {
        let json = r#"{"smithy":"2","shapes":{"ns#S":{"type":"string",
            "traits":{"ns#Marker":{},"ns#Missing":{}}}}}"#;
        let projected = ModelSnapshot::inspect_with_removed_trait_definitions(
            json,
            &BTreeSet::from(["ns#Marker".into()]),
        )
        .unwrap();
        assert_eq!(
            projected.error(),
            Some("invalid trait ID ns#Missing on ns#S")
        );
    }

    #[test]
    fn omits_empty_trait_sets_but_preserves_empty_trait_values() {
        let json = r#"{"smithy":"2.0","shapes":{"ns#S":{"type":"structure","members":{"a":{"target":"ns#S","traits":{}},"b":{"target":"smithy.api#String","traits":{"smithy.api#required":{}}}},"traits":{}}}}"#;
        let model = from_json_ast(json).unwrap();
        assert_eq!(model.traits.len(), 1);
        assert_eq!(
            to_json_ast(&model).unwrap(),
            json.replace(r#","traits":{}"#, "")
        );
    }

    #[test_case("trait"; "custom trait")]
    #[test_case("mixin"; "mixin")]
    fn rejects_non_data_member_target(marker: &str) {
        let json = r#"{"smithy":"2","shapes":{
            "ns#S":{"type":"structure","members":{"a":{"target":"ns#T"}}},
            "ns#T":{"type":"string","traits":{"smithy.api#MARKER":{}}}
        }}"#
        .replace("MARKER", marker);
        assert!(
            from_json_ast(&json)
                .unwrap_err()
                .contains(&format!("{marker} ns#T cannot be a data target"))
        );
    }

    #[test_case("structure"; "structure member")]
    #[test_case("union"; "union member")]
    fn expands_forward_member_apply(kind: &str) {
        let json = r#"{"smithy":"2","shapes":{
            "ns#Child$x":{"type":"apply","traits":{"smithy.api#documentation":"override"}},
            "ns#Child":{"type":"KIND","mixins":[{"target":"ns#Base"}]},
            "ns#Base":{"type":"KIND","traits":{"smithy.api#mixin":{}},
                "members":{"x":{"target":"smithy.api#String","traits":{"smithy.api#documentation":"base"}}}}
        }}"#.replace("KIND", kind);
        let model = from_json_ast(&json).unwrap();
        assert_eq!(model.shapes["ns#Child"], model.shapes["ns#Base"]);
        assert_eq!(
            model.traits["ns#Child$x"]["smithy.api#documentation"],
            MetadataValue::String("override".into())
        );
        let encoded = to_json_ast(&model).unwrap();
        assert!(encoded.contains(r#""mixins":[{"target":"ns#Base"}]"#));
        assert_eq!(from_json_ast(&encoded).unwrap(), model);
    }

    #[test_case("null", "sequence"; "null mixins")]
    #[test_case(r#"["ns#Base"]"#, "a JSON object"; "bare ID")]
    #[test_case("[{}]", "missing field"; "missing target")]
    #[test_case(r#"[{"target":42}]"#, "string"; "numeric target")]
    #[test_case(r#"[{"target":"ns#Base","traits":{}}]"#, "unknown field"; "reference traits")]
    #[test_case(r#"[{"target":"ns#Base","target":"ns#Base"}]"#, "duplicate key"; "duplicate key")]
    #[test_case(r#"[{"target":"ns#Child"}]"#, "cyclic mixin"; "self cycle")]
    #[test_case(r#"[{"target":"ns#Other"}]"#, "not a mixin"; "unmarked shape")]
    #[test_case(r#"[{"target":"ns#Missing"}]"#, "ns#Missing"; "missing parent")]
    fn rejects_invalid_mixins(mixins: &str, reason: &str) {
        let json = r#"{"smithy":"2","shapes":{
            "ns#Other":{"type":"string"},
            "ns#Child":{"type":"string","mixins":MIXINS}
        }}"#
        .replace("MIXINS", mixins);
        let error = from_json_ast(&json).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }

    #[test_case(r#""ns#S":{"type":"apply","traits":{"smithy.api#required":{}}}"#, "member ID"; "shape apply")]
    #[test_case(r#""ns#S$x":{"type":"apply","target":"ns#S"}"#, "unknown field"; "extra target")]
    #[test_case(r#""ns#S$x":{"type":"apply","traits":{"smithy.api#required":{}}}"#, "unknown trait target"; "missing member")]
    fn rejects_invalid_apply(entries: &str, reason: &str) {
        let json = format!(r#"{{"smithy":"2","shapes":{{{entries}}}}}"#);
        let error = from_json_ast(&json).unwrap_err();
        assert!(error.contains(reason), "{error}");
    }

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
            (r#"{"smithy":"2.2"}"#, "unsupported Smithy version"),
            (
                r#"{"smithy":"2.0","imports":[]}"#,
                "unknown field \"imports\"",
            ),
            (
                r#"{"smithy":"2.0","shapes":{"ns#S":{"type":"string","members":{}}}}"#,
                "unknown field \"members\"",
            ),
            (
                r#"{"smithy":"2.0","shapes":{"ns#S":{"type":"set"}}}"#,
                "unsupported shape type \"set\"",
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
        assert_eq!(
            from_json_reader(json.as_bytes()).unwrap_err().kind(),
            ErrorKind::InvalidData
        );

        let mut model = from_json_ast(r#"{"smithy":"2.0"}"#).unwrap();
        drop(
            model
                .metadata
                .insert("bad number".into(), MetadataValue::Number("null".into())),
        );
        assert!(to_json_ast(&model).is_err());
        assert_eq!(
            to_json_writer(io::sink(), &model).unwrap_err().kind(),
            ErrorKind::InvalidData
        );
    }

    #[test]
    fn preserves_io_errors() {
        struct Broken;

        impl io::Read for Broken {
            fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
                Err(io::Error::new(ErrorKind::PermissionDenied, "read denied"))
            }
        }

        impl io::Write for Broken {
            fn write(&mut self, _: &[u8]) -> io::Result<usize> {
                Err(io::Error::new(ErrorKind::BrokenPipe, "pipe closed"))
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let error = from_json_reader(Broken).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::PermissionDenied);
        assert_eq!(error.to_string(), "read denied");
        let model = from_json_ast(r#"{"smithy":"2"}"#).unwrap();
        let error = to_json_writer(Broken, &model).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::BrokenPipe);
        assert_eq!(error.to_string(), "pipe closed");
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
        let mut bytes = Vec::new();
        to_json_writer(&mut bytes, &model).unwrap();
        assert_eq!(bytes, output.as_bytes());
        assert_eq!(from_json_reader(bytes.as_slice()).unwrap(), model);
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
        let snapshot = ModelSnapshot::inspect(json).unwrap();
        assert_eq!(
            snapshot.to_json_value().unwrap().to_string(),
            parse_json_value(&output).unwrap().to_string()
        );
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
