use std::collections::{BTreeMap, HashSet};

use rusty_smithy_ast::timestamp;
use rusty_smithy_parser::is_valid_number;

use crate::{
    CheckedEnums, Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, EnumValues,
    MetadataValue as Value, Model, ResolvedShape, SourceRange,
    aggregate::{Aggregate, Origin},
    metadata, prelude, schema,
};

pub(super) const ID: &str = "smithy.api#default";

enum DefaultFinding<'a> {
    Error(Kind),
    Warning(schema::ConstraintError<'a>),
}

#[derive(Default)]
pub(super) struct Sources {
    pub(super) locations: BTreeMap<String, SourceRange>,
    pub(super) unresolved: HashSet<String>,
    pub(super) failed_enum_values: HashSet<String>,
    pub(super) incomplete_mixins: HashSet<String>,
}

impl Sources {
    pub(super) fn record_failure(&mut self, id: &str, target: String) {
        let failed = match id {
            ID => &mut self.unresolved,
            ENUM_VALUE => &mut self.failed_enum_values,
            _ => return,
        };
        let _ = failed.insert(target);
    }

    fn is_default_known(&self, root: &str, id: &str) -> bool {
        // A successful local application takes precedence over provisional inheritance.
        self.locations.contains_key(id)
            || (!self.incomplete_mixins.contains(root) && !self.unresolved.contains(id))
    }
}

pub(super) fn check_number(id: &str, value: &Value) -> Option<Kind> {
    if let Value::Number(text) = value
        && !is_valid_number(text)
    {
        return Some(Kind::InvalidDefaultValue(id.to_owned()));
    }
    None
}

impl Model {
    /// Check enum wire values, defaults and inheritance after [`Self::validate_aggregates`].
    ///
    /// # Errors
    /// Returns the first enum wire value error, or the first forbidden, incompatible or missing default.
    pub fn validate_defaults(&self) -> Result<(), Kind> {
        self.validate_enum_values()?.validate_defaults()
    }

    pub(super) fn check_defaults<E>(
        &self,
        ordered: &[(&str, Aggregate<'_>)],
        defaults: &Sources,
        enum_values: &BTreeMap<&str, EnumValues<usize>>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let mut cache = schema::ValidationCache::default();
        for (source, aggregate) in ordered {
            let Some((root, Origin::Named(origin))) = &aggregate.definition else {
                continue;
            };
            self.visit_defaults(
                root,
                defaults,
                enum_values,
                &mut cache,
                |index, id, finding| {
                    let kind = match finding {
                        DefaultFinding::Error(kind) => kind,
                        DefaultFinding::Warning(schema::ConstraintError::InvalidBlobEncoding) => {
                            Kind::InvalidBlobEncoding(id.to_owned())
                        }
                        DefaultFinding::Warning(error) => {
                            Kind::ZeroDefaultOutOfRange(id.to_owned(), error.into_reason())
                        }
                    };
                    let primary = defaults.locations.get(id).cloned().unwrap_or_else(|| {
                        let span = origin.member_name_span(&self.shapes[root], index);
                        SourceRange::new(source, span)
                    });
                    let related = if matches!(kind, Kind::DefaultMismatch(_)) {
                        index.and_then(|i| {
                            defaults
                                .locations
                                .get(&self.shapes[root].members()[i].target)
                                .cloned()
                        })
                    } else {
                        None
                    };
                    emit(Diagnostic {
                        kind,
                        primary,
                        related,
                    })
                },
            )?;
        }
        Ok(())
    }

    fn visit_defaults<'a, E, T>(
        &'a self,
        root: &str,
        sources: &Sources,
        enum_values: &BTreeMap<&str, EnumValues<T>>,
        cache: &mut schema::ValidationCache<'a>,
        mut report: impl FnMut(Option<usize>, &str, DefaultFinding<'a>) -> Result<(), E>,
    ) -> Result<(), E> {
        let shape = &self.shapes[root];
        // Aggregate validation owns forbidden aggregate and member locations.
        if !matches!(shape, ResolvedShape::Structure(_) | ResolvedShape::Union(_))
            && let Some(value) = self.default_value(root)
            && sources.is_default_known(root, root)
            && let Some(kind) = self.default_finding(root, root, value, enum_values, cache)
        {
            report(None, root, kind)?;
        }
        let ResolvedShape::Structure(members) = shape else {
            return Ok(());
        };
        let namespace = root.split_once('#').map_or("", |(namespace, _)| namespace);
        let mut names = HashSet::new();
        for (i, member) in members.iter().enumerate() {
            if !names.insert(member.name.to_ascii_lowercase())
                || member.target.is_empty()
                || self.is_invalid_structure_default_target(namespace, &member.target)
            {
                continue;
            }
            let id = format!("{root}${}", member.name);
            if !sources.is_default_known(root, &id) {
                continue;
            }
            let value = self.default_value(&id);
            let finding = value.and_then(|value| {
                self.default_finding(&id, &member.target, value, enum_values, cache)
            });
            // Blob warnings precede a mismatch; zero warnings yield to it.
            let deferred = match finding {
                Some(
                    kind @ DefaultFinding::Warning(schema::ConstraintError::InvalidBlobEncoding),
                ) => {
                    report(Some(i), &id, kind)?;
                    None
                }
                Some(DefaultFinding::Warning(_)) | None => finding,
                Some(kind) => {
                    report(Some(i), &id, kind)?;
                    continue;
                }
            };
            let mismatch = sources
                .is_default_known(&member.target, &member.target)
                .then(|| self.member_default_mismatch(&id, &member.target, value))
                .flatten();
            if let Some(kind) = mismatch.map(DefaultFinding::Error).or(deferred) {
                report(Some(i), &id, kind)?;
            }
        }
        Ok(())
    }

    fn default_value(&self, id: &str) -> Option<&Value> {
        self.traits.get(id)?.get(ID)
    }

    fn member_default_mismatch(
        &self,
        id: &str,
        target: &str,
        value: Option<&Value>,
    ) -> Option<Kind> {
        if matches!(value, Some(Value::Null)) {
            return None;
        }
        let primitive = prelude::lookup(target).and_then(|shape| shape.primitive_default());
        if let Some(required) = self.default_value(target).or(primitive.as_ref())
            && !value.is_some_and(|v| metadata::are_equal(v, required))
        {
            return Some(Kind::DefaultMismatch(id.to_owned()));
        }
        None
    }

    fn default_finding<'a, T>(
        &'a self,
        id: &str,
        target: &str,
        value: &'a Value,
        enum_values: &BTreeMap<&str, EnumValues<T>>,
        cache: &mut schema::ValidationCache<'a>,
    ) -> Option<DefaultFinding<'a>> {
        let shape = self.shapes.get(target);
        let catalog = prelude::lookup(target);
        let keyword = shape
            .map(ResolvedShape::keyword)
            .or_else(|| catalog.map(|shape| shape.kind))?;
        if matches!(keyword, "operation" | "service" | "resource") {
            return Some(DefaultFinding::Error(Kind::InvalidDefaultTarget(
                id.to_owned(),
            )));
        }
        if let Some(kind) = check_number(id, value) {
            return Some(DefaultFinding::Error(kind));
        }
        let valid = match (value, shape) {
            (Value::Null, _) => id != target,
            (_, Some(ResolvedShape::Enum(..))) => enum_values
                .get(target)
                .is_some_and(|values| values.allows_value(id, value)),
            (Value::Array(items), _) => items.is_empty() && matches!(keyword, "list" | "document"),
            (Value::Object(items), _) => items.is_empty() && matches!(keyword, "map" | "document"),
            (Value::String(text), _) if keyword == "enum" => {
                // Pinned catalog enum members carry one unescaped string trait.
                catalog?.members.iter().any(|member| {
                    member
                        .traits
                        .strip_prefix(r#"{"smithy.api#enumValue":""#)
                        .and_then(|value| value.strip_suffix(r#""}"#))
                        == Some(text)
                })
            }
            _ => is_scalar_value(keyword, value),
        };
        if !valid {
            return Some(DefaultFinding::Error(Kind::InvalidDefaultValue(
                id.to_owned(),
            )));
        }
        let member = (id != target).then(|| self.schema_traits(id));
        let target = self.schema_traits(target);
        let error = schema::constraint_error(self, cache, keyword, value, |key| {
            member
                .and_then(|traits| traits.get(key))
                .or_else(|| target.get(key))
        })?;
        if matches!(error, schema::ConstraintError::InvalidBlobEncoding)
            || matches!(value, Value::Number(number) if metadata::compare_numbers(number, "0").is_eq())
        {
            Some(DefaultFinding::Warning(error))
        } else {
            Some(DefaultFinding::Error(Kind::DefaultConstraint(
                id.to_owned(),
                error.into_reason(),
            )))
        }
    }
}

impl CheckedEnums<'_> {
    /// Check defaults and inheritance using the collected enum wire values.
    ///
    /// # Errors
    /// Returns the first forbidden, incompatible or missing default.
    pub fn validate_defaults(&self) -> Result<(), Kind> {
        let sources = Sources::default();
        let mut cache = schema::ValidationCache::default();
        for root in self.model.shapes.keys() {
            self.model.visit_defaults(
                root,
                &sources,
                &self.values,
                &mut cache,
                |_, _, finding| match finding {
                    DefaultFinding::Warning(_) => Ok(()),
                    DefaultFinding::Error(kind) => Err(kind),
                },
            )?;
        }
        Ok(())
    }
}

fn is_timestamp_string(text: &str) -> bool {
    let Some(utc) = text.strip_suffix('Z') else {
        return false;
    };
    // Check the original precision before the shared parser reduces it to milliseconds.
    let fraction = utc.split_once('.').map_or("", |(_, fraction)| fraction);
    if fraction.len() > 9 {
        return false;
    }
    let Some((seconds, _)) = timestamp::parse_rfc3339(text) else {
        return false;
    };
    match seconds {
        -62_135_596_800..253_402_300_799 => true,
        253_402_300_799 => fraction.trim_end_matches('0') <= "999",
        _ => false,
    }
}

pub(super) fn is_scalar_value(keyword: &str, value: &Value) -> bool {
    match value {
        Value::Boolean(_) => matches!(keyword, "boolean" | "document"),
        Value::String(text) => match keyword {
            "string" | "blob" | "document" => true,
            "timestamp" => is_timestamp_string(text),
            "float" | "double" => matches!(text.as_str(), "Infinity" | "-Infinity" | "NaN"),
            _ => false,
        },
        Value::Number(text) => match keyword {
            "float" => text.parse::<f32>().is_ok_and(f32::is_finite),
            "double" => text.parse::<f64>().is_ok_and(f64::is_finite),
            "timestamp" => {
                !metadata::compare_numbers(text, "-62135596800").is_lt()
                    && !metadata::compare_numbers(text, "253402300799.999").is_gt()
            }
            "bigDecimal" | "document" => true,
            _ => is_integer_value(keyword, text),
        },
        _ => keyword == "document",
    }
}

pub(super) fn is_integer_value(keyword: &str, text: &str) -> bool {
    match keyword {
        "byte" => text.parse::<i8>().is_ok(),
        "short" => text.parse::<i16>().is_ok(),
        "integer" => text.parse::<i32>().is_ok(),
        "long" => text.parse::<i64>().is_ok(),
        "bigInteger" => !text.contains(['.', 'e', 'E']),
        _ => false,
    }
}

// The Java decoder allows omitted padding but rejects partial or extra padding.
pub(super) fn base64_len(text: &str) -> Option<usize> {
    let data = text.trim_end_matches('=');
    let padding = text.len() - data.len();
    (matches!((data.len() % 4, padding), (0, 0) | (2, 0 | 2) | (3, 0 | 1))
        && data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/')))
    .then(|| data.len() / 4 * 3 + data.len() % 4 * 3 / 4)
}
