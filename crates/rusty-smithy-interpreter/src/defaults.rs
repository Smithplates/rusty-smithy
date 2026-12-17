use crate::{
    Diagnostic, DiagnosticKind as Kind, Emit, MetadataValue as Value, Model, ResolvedShape,
    SourceRange,
    aggregate::{Aggregate, Origin},
    enums::EnumMembership,
    metadata, prelude, traits,
};

pub(super) const ID: &str = "smithy.api#default";

impl Model {
    /// Check default values and inheritance after [`Self::validate_aggregates`].
    ///
    /// # Errors
    /// Returns the first forbidden, incompatible or missing default.
    pub fn validate_defaults(&self) -> Result<(), Kind> {
        let mut enums = EnumMembership::default();
        for root in self.shapes.keys() {
            self.visit_defaults(root, &mut enums, |_, _, kind| match kind {
                Kind::InvalidBlobEncoding(_) => Ok(()),
                _ => Err(kind),
            })?;
        }
        Ok(())
    }

    pub(super) fn check_defaults<E>(
        &self,
        ordered: &[(&str, Aggregate<'_>)],
        origins: &traits::Origins,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let location = |id: &str| traits::location(origins, id, ID);
        let mut enums = EnumMembership::default();
        for (source, aggregate) in ordered {
            let Some((root, Origin::Named(origin))) = &aggregate.definition else {
                continue;
            };
            self.visit_defaults(root, &mut enums, |index, id, kind| {
                let primary = location(id).unwrap_or_else(|| {
                    SourceRange::new(source, origin.member_name_span(&self.shapes[root], index))
                });
                let related = if matches!(kind, Kind::DefaultMismatch(_)) {
                    index.and_then(|i| location(&self.shapes[root].members()[i].target))
                } else {
                    None
                };
                emit(Diagnostic {
                    kind,
                    primary,
                    related,
                })
            })?;
        }
        Ok(())
    }

    fn visit_defaults<'a, E>(
        &'a self,
        root: &str,
        enums: &mut EnumMembership<'a>,
        mut report: impl FnMut(Option<usize>, &str, Kind) -> Result<(), E>,
    ) -> Result<(), E> {
        let shape = &self.shapes[root];
        // Aggregate validation owns forbidden aggregate and member locations.
        if !matches!(shape, ResolvedShape::Structure(_) | ResolvedShape::Union(_))
            && let Some(value) = self.default_value(root)
            && let Some(kind) = self.default_finding(root, root, value, enums)
        {
            report(None, root, kind)?;
        }
        let ResolvedShape::Structure(members) = shape else {
            return Ok(());
        };
        for (i, member) in members.iter().enumerate() {
            if self.is_invalid_structure_default_target(&member.target) {
                continue;
            }
            let id = format!("{root}${}", member.name);
            let value = self.default_value(&id);
            if let Some(kind) = self.member_default_error(&id, &member.target, value, enums) {
                report(Some(i), &id, kind)?;
            }
        }
        Ok(())
    }

    fn default_value(&self, id: &str) -> Option<&Value> {
        self.schema_traits(id).get(ID)
    }

    fn member_default_error<'a>(
        &'a self,
        id: &str,
        target: &str,
        value: Option<&Value>,
        enums: &mut EnumMembership<'a>,
    ) -> Option<Kind> {
        let finding = value.and_then(|value| self.default_finding(id, target, value, enums));
        if matches!(value, Some(Value::Null))
            || matches!(
                finding,
                Some(Kind::InvalidDefaultTarget(_) | Kind::InvalidDefaultValue(_))
            )
        {
            return finding;
        }
        if let Some(required) = self.default_value(target)
            && !value.is_some_and(|v| metadata::are_equal(v, required))
        {
            return Some(Kind::DefaultMismatch(id.to_owned()));
        }
        finding
    }

    fn default_finding<'a>(
        &'a self,
        id: &str,
        target: &str,
        value: &Value,
        enums: &mut EnumMembership<'a>,
    ) -> Option<Kind> {
        let shape = self.shapes.get_key_value(target);
        let keyword = shape
            .map(|(_, shape)| shape.keyword())
            .or_else(|| prelude::lookup(target).map(|shape| shape.kind))?;
        if matches!(keyword, "operation" | "service" | "resource") {
            return Some(Kind::InvalidDefaultTarget(id.to_owned()));
        }
        let valid = match (value, shape) {
            (Value::Null, _) => id != target,
            (_, Some((root, ResolvedShape::Enum(kind, members)))) => {
                enums.contains(self, root, *kind, members, value)
            }
            (Value::Array(items), _) => items.is_empty() && matches!(keyword, "list" | "document"),
            (Value::Object(items), _) => items.is_empty() && matches!(keyword, "map" | "document"),
            (Value::String(text), _) if keyword == "blob" && base64_len(text).is_none() => {
                return Some(Kind::InvalidBlobEncoding(id.to_owned()));
            }
            _ => is_scalar_value(keyword, value),
        };
        (!valid).then(|| Kind::InvalidDefaultValue(id.to_owned()))
    }
}

pub(super) fn is_scalar_value(keyword: &str, value: &Value) -> bool {
    match value {
        Value::Boolean(_) => matches!(keyword, "boolean" | "document"),
        Value::String(text) => match keyword {
            "string" | "blob" | "document" => true,
            // Defaults retain the parent RFC 3339 parser policy.
            "timestamp" => {
                text.ends_with('Z')
                    && matches!(text.as_bytes().get(10), Some(b'T' | b't'))
                    && chrono::DateTime::parse_from_rfc3339(text).is_ok()
            }
            "float" | "double" => matches!(text.as_str(), "Infinity" | "-Infinity" | "NaN"),
            _ => false,
        },
        Value::Number(text) => match keyword {
            "float" | "double" | "bigDecimal" | "timestamp" | "document" => true,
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
