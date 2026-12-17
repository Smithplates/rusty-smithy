use std::collections::BTreeMap;

use rusty_smithy_ast::timestamp;

use crate::{
    Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, MetadataValue as Value, Model,
    ResolvedShape, SourceRange,
    aggregate::{Aggregate, Origin},
    metadata, prelude,
};

pub(super) const ID: &str = "smithy.api#default";

impl Model {
    /// Check default values and inheritance after [`Self::validate_aggregates`].
    ///
    /// # Errors
    /// Returns the first forbidden, incompatible or missing default.
    pub fn validate_defaults(&self) -> Result<(), Kind> {
        for root in self.shapes.keys() {
            self.visit_defaults(
                root,
                |_, target| matches!(self.shapes.get(target), Some(ResolvedShape::Operation(_))),
                |_, _, kind| match kind {
                    Kind::InvalidBlobEncoding(_) => Ok(()),
                    _ => Err(kind),
                },
            )?;
        }
        Ok(())
    }

    pub(super) fn check_defaults<E>(
        &self,
        ordered: &[(&str, Aggregate<'_>)],
        locations: &BTreeMap<String, SourceRange>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        for (source, aggregate) in ordered {
            let Some((root, Origin::Named(shape, rejected_members))) = &aggregate.definition else {
                continue;
            };
            self.visit_defaults(
                root,
                |i, _| rejected_members.binary_search(&i).is_ok(),
                |index, id, kind| {
                    let primary = locations.get(id).cloned().unwrap_or_else(|| {
                        let span =
                            index.map_or(&shape.name.span, |i| &shape.kind.members()[i].name.span);
                        SourceRange::new(source, span)
                    });
                    let related = if matches!(kind, Kind::DefaultMismatch(_)) {
                        index.and_then(|i| {
                            locations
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

    fn visit_defaults<E>(
        &self,
        root: &str,
        is_rejected: impl Fn(usize, &str) -> bool,
        mut report: impl FnMut(Option<usize>, &str, Kind) -> Result<(), E>,
    ) -> Result<(), E> {
        let shape = &self.shapes[root];
        // Aggregate validation owns forbidden aggregate and member locations.
        if !matches!(shape, ResolvedShape::Structure(_) | ResolvedShape::Union(_))
            && let Some(value) = self.default_value(root)
            && let Some(kind) = self.default_finding(root, root, value)
        {
            report(None, root, kind)?;
        }
        let ResolvedShape::Structure(members) = shape else {
            return Ok(());
        };
        let namespace = root.split_once('#').map_or("", |(namespace, _)| namespace);
        for (i, member) in members.iter().enumerate() {
            if is_rejected(i, &member.target)
                || self.is_invalid_structure_default_target(namespace, &member.target)
            {
                continue;
            }
            let id = format!("{root}${}", member.name);
            let value = self.default_value(&id);
            if let Some(kind) = self.member_default_error(&id, &member.target, value) {
                report(Some(i), &id, kind)?;
            }
        }
        Ok(())
    }

    fn default_value(&self, id: &str) -> Option<&Value> {
        self.traits.get(id)?.get(ID)
    }

    fn member_default_error(&self, id: &str, target: &str, value: Option<&Value>) -> Option<Kind> {
        let finding = value.and_then(|value| self.default_finding(id, target, value));
        if matches!(value, Some(Value::Null))
            || matches!(
                finding,
                Some(Kind::InvalidDefaultTarget(_) | Kind::InvalidDefaultValue(_))
            )
        {
            return finding;
        }
        // The pinned public primitive aliases have only zero and false defaults.
        let primitive = prelude::lookup(target)
            .filter(|shape| shape.name.starts_with("Primitive"))
            .map(|shape| {
                if shape.kind == "boolean" {
                    Value::Boolean(false)
                } else {
                    Value::Number("0".into())
                }
            });
        if let Some(required) = self.default_value(target).or(primitive.as_ref())
            && !value.is_some_and(|v| metadata::are_equal(v, required))
        {
            return Some(Kind::DefaultMismatch(id.to_owned()));
        }
        finding
    }

    fn default_finding(&self, id: &str, target: &str, value: &Value) -> Option<Kind> {
        let shape = self.shapes.get(target);
        let catalog = prelude::lookup(target);
        let keyword = shape
            .map(ResolvedShape::keyword)
            .or_else(|| catalog.map(|shape| shape.kind))?;
        if keyword == "operation" {
            return Some(Kind::InvalidDefaultTarget(id.to_owned()));
        }
        let valid = match (value, shape) {
            (Value::Null, _) => id != target,
            (_, Some(ResolvedShape::Enum(_, members))) => members.iter().any(|member| {
                self.traits
                    .get(&format!("{target}${}", member.name))
                    .and_then(|traits| traits.get(ENUM_VALUE))
                    .is_some_and(|variant| metadata::are_equal(variant, value))
            }),
            (Value::Array(items), _) => items.is_empty() && matches!(keyword, "list" | "document"),
            (Value::Object(items), _) => items.is_empty() && matches!(keyword, "map" | "document"),
            (Value::Boolean(_), _) => matches!(keyword, "boolean" | "document"),
            (Value::String(text), _) => match keyword {
                // Pinned catalog enum members carry one unescaped string trait.
                "enum" => catalog?.members.iter().any(|member| {
                    member
                        .traits
                        .strip_prefix(r#"{"smithy.api#enumValue":""#)
                        .and_then(|value| value.strip_suffix(r#""}"#))
                        == Some(text)
                }),
                "blob" if !is_base64(text) => {
                    return Some(Kind::InvalidBlobEncoding(id.to_owned()));
                }
                "string" | "blob" | "document" => true,
                "timestamp" => is_timestamp_string(text),
                "float" | "double" => matches!(text.as_str(), "Infinity" | "-Infinity" | "NaN"),
                _ => false,
            },
            (Value::Number(text), _) => match keyword {
                "byte" => text.parse::<i8>().is_ok(),
                "short" => text.parse::<i16>().is_ok(),
                "integer" => text.parse::<i32>().is_ok(),
                "long" => text.parse::<i64>().is_ok(),
                "bigInteger" => !text.contains(['.', 'e', 'E']),
                "float" => text.parse::<f32>().is_ok_and(f32::is_finite),
                "double" => text.parse::<f64>().is_ok_and(f64::is_finite),
                "timestamp" => {
                    metadata::is_number_within_bounds(text, "-62135596800", "253402300799.999")
                }
                "bigDecimal" | "document" => true,
                _ => false,
            },
        };
        (!valid).then(|| Kind::InvalidDefaultValue(id.to_owned()))
    }
}

fn is_timestamp_string(text: &str) -> bool {
    if !text.ends_with('Z') {
        return false;
    }
    let Some((seconds, _)) = timestamp::parse_rfc3339(text) else {
        return false;
    };
    match seconds {
        -62_135_596_800..253_402_300_799 => true,
        253_402_300_799 => text.split_once('.').is_none_or(|(_, fraction)| {
            fraction.trim_end_matches('Z').trim_end_matches('0') <= "999"
        }),
        _ => false,
    }
}

// The Java decoder allows omitted padding but rejects partial or extra padding.
fn is_base64(text: &str) -> bool {
    let data = text.trim_end_matches('=');
    let padding = text.len() - data.len();
    matches!((data.len() % 4, padding), (0, 0) | (2, 0 | 2) | (3, 0 | 1))
        && data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/'))
}
