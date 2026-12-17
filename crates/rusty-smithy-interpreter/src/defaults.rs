use crate::{
    Diagnostic, DiagnosticKind as Kind, Emit, MetadataValue as Value, Model, ResolvedShape,
    SourceRange, aggregate::Origin, metadata, prelude, schema,
};

pub(super) const ID: &str = "smithy.api#default";

impl Model {
    /// Check default applications after resolving member targets and merging traits.
    ///
    /// # Errors
    /// Returns the first forbidden, incompatible or missing default.
    pub fn validate_defaults(&self) -> Result<(), Kind> {
        let mut cache = schema::ValidationCache::default();
        for root in self.shapes.keys() {
            self.visit_defaults(root, &mut cache, |_, _, kind| match kind {
                Kind::InvalidBlobEncoding(_) | Kind::ZeroDefaultOutOfRange(..) => Ok(()),
                _ => Err(kind),
            })?;
        }
        Ok(())
    }

    pub(super) fn check_defaults<E>(
        &self,
        ordered: &[(String, &str, Origin<'_>)],
        origins: &crate::traits::Origins,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let location = |id: &str| crate::traits::location(origins, id, ID);
        let mut cache = schema::ValidationCache::default();
        for (root, source, origin) in ordered {
            let Origin::Named(shape) = origin else {
                continue;
            };
            self.visit_defaults(root, &mut cache, |index, id, kind| {
                let primary = location(id).unwrap_or_else(|| {
                    let span = index
                        .and_then(|i| origin.local_member(&self.shapes[root], i))
                        .map_or(&shape.name.span, |m| &m.name.span);
                    SourceRange::new(source, span)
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
        cache: &mut schema::ValidationCache<'a>,
        mut report: impl FnMut(Option<usize>, &str, Kind) -> Result<(), E>,
    ) -> Result<(), E> {
        let shape = &self.shapes[root];
        if let Some(value) = self.default_value(root)
            && let Some(kind) = self.default_finding(root, root, value, cache)
        {
            report(None, root, kind)?;
        }
        for (i, member) in shape.members().iter().enumerate() {
            let id = format!("{root}${}", member.name);
            let value = self.default_value(&id);
            let target = &member.target;
            let error = if matches!(shape, ResolvedShape::Structure(_)) {
                self.member_default_error(&id, target, value, cache)
            } else {
                value.map(|_| Kind::InvalidDefaultTarget(id.clone()))
            };
            if let Some(kind) = error {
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
        cache: &mut schema::ValidationCache<'a>,
    ) -> Option<Kind> {
        let finding = value.and_then(|value| self.default_finding(id, target, value, cache));
        if matches!(value, Some(Value::Null))
            || matches!(
                finding,
                Some(
                    Kind::InvalidDefaultTarget(_)
                        | Kind::InvalidDefaultValue(_)
                        | Kind::DefaultConstraint(..)
                )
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
        cache: &mut schema::ValidationCache<'a>,
    ) -> Option<Kind> {
        let shape = self.shapes.get(target);
        let keyword = shape
            .map(ResolvedShape::keyword)
            .or_else(|| prelude::lookup(target).map(|shape| shape.kind))?;
        if matches!(
            keyword,
            "structure" | "union" | "operation" | "service" | "resource"
        ) {
            return Some(Kind::InvalidDefaultTarget(id.to_owned()));
        }
        let valid = match (value, shape) {
            (Value::Null, _) => id != target,
            (_, Some(ResolvedShape::Enum(_, members))) => self.matches_enum(target, members, value),
            (Value::Array(items), _) => items.is_empty() && matches!(keyword, "list" | "document"),
            (Value::Object(items), _) => items.is_empty() && matches!(keyword, "map" | "document"),
            _ => is_scalar_value(keyword, value),
        };
        if !valid {
            return Some(Kind::InvalidDefaultValue(id.to_owned()));
        }
        let member = (id != target).then(|| self.schema_traits(id));
        let reason = match schema::constraint_error(
            self,
            cache,
            keyword,
            value,
            self.schema_traits(target),
            member,
        )? {
            schema::ConstraintError::InvalidBlobEncoding => {
                return Some(Kind::InvalidBlobEncoding(id.to_owned()));
            }
            schema::ConstraintError::Violation(reason) => reason,
        };
        Some(match value {
            Value::Number(number) if metadata::compare_numbers(number, "0").is_eq() => {
                Kind::ZeroDefaultOutOfRange(id.to_owned(), reason)
            }
            _ => Kind::DefaultConstraint(id.to_owned(), reason),
        })
    }
}

pub(super) fn is_scalar_value(keyword: &str, value: &Value) -> bool {
    match value {
        Value::Boolean(_) => matches!(keyword, "boolean" | "document"),
        Value::String(text) => match keyword {
            "string" | "blob" | "document" => true,
            "timestamp" => parse_timestamp(text).is_some(),
            "float" | "double" => matches!(text.as_str(), "Infinity" | "-Infinity" | "NaN"),
            _ => false,
        },
        Value::Number(text) => match keyword {
            "byte" => text.parse::<i8>().is_ok(),
            "short" => text.parse::<i16>().is_ok(),
            "integer" => text.parse::<i32>().is_ok(),
            "long" => text.parse::<i64>().is_ok(),
            "bigInteger" => !text.contains(['.', 'e', 'E']),
            "float" | "double" | "bigDecimal" | "timestamp" | "document" => true,
            _ => false,
        },
        _ => keyword == "document",
    }
}

pub(super) fn parse_timestamp(text: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    if text.ends_with('Z') && matches!(text.as_bytes().get(10), Some(b'T' | b't')) {
        chrono::DateTime::parse_from_rfc3339(text).ok()
    } else {
        None
    }
}
