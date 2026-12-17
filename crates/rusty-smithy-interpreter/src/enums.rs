use std::{
    borrow::Cow,
    collections::{BTreeMap, btree_map::Entry},
};

use rusty_smithy_ast::EnumKind;
use rusty_smithy_parser::is_valid_number;

use crate::{DiagnosticKind, MetadataValue, Model, ResolvedShape};

/// Absolute trait ID used by both enum kinds.
pub const ENUM_VALUE: &str = "smithy.api#enumValue";
/// Implicit target of enum members.
pub const UNIT: &str = "smithy.api#Unit";

pub(super) fn integer_value(
    id: &str,
    value: Option<&MetadataValue>,
) -> Result<i32, DiagnosticKind> {
    let invalid = || DiagnosticKind::InvalidEnumValue(id.into(), "signed 32-bit integer");
    let Some(MetadataValue::Number(text)) = value else {
        return Err(invalid());
    };
    if !is_valid_number(text) {
        return Err(invalid());
    }
    text.parse().map_err(|_| invalid())
}

/// Checks effective values within one enum, retaining the first occurrence.
#[derive(Debug)]
pub struct EnumValues<T> {
    kind: EnumKind,
    seen: BTreeMap<String, T>,
    // Assembly can still check default types when a member has no usable value.
    pub(super) incomplete: bool,
}

impl<T> EnumValues<T> {
    /// Start checking an enumeration.
    #[must_use]
    pub const fn new(kind: EnumKind) -> Self {
        Self {
            kind,
            seen: BTreeMap::new(),
            incomplete: false,
        }
    }

    /// Check a member after string inference and trait merging.
    ///
    /// # Errors
    /// Returns the diagnostic and, for duplicates, the first occurrence.
    pub fn check(
        &mut self,
        id: &str,
        value: Option<&MetadataValue>,
        location: T,
    ) -> Result<(), (DiagnosticKind, Option<&T>)> {
        let key = self.key(id, value).map_err(|kind| (kind, None))?;
        match self.seen.entry(key.into_owned()) {
            Entry::Vacant(entry) => {
                let _ = entry.insert(location);
                Ok(())
            }
            Entry::Occupied(entry) => Err((
                DiagnosticKind::DuplicateEnumValue(id.into()),
                Some(entry.into_mut()),
            )),
        }
    }

    pub(super) fn allows_default(&self, id: &str, value: &MetadataValue) -> bool {
        self.key(id, Some(value))
            .is_ok_and(|key| self.incomplete || self.seen.contains_key(key.as_ref()))
    }

    fn key<'a>(
        &self,
        id: &str,
        value: Option<&'a MetadataValue>,
    ) -> Result<Cow<'a, str>, DiagnosticKind> {
        match (self.kind, value) {
            (EnumKind::String, Some(MetadataValue::String(text))) if !text.is_empty() => {
                Ok(Cow::Borrowed(text))
            }
            (EnumKind::String, _) => Err(DiagnosticKind::InvalidEnumValue(
                id.into(),
                "nonempty string",
            )),
            (EnumKind::Integer, value) => {
                integer_value(id, value).map(|number| Cow::Owned(number.to_string()))
            }
        }
    }
}

/// Pass-local enum wire values for validating defaults on the same model.
#[derive(Debug)]
pub struct CheckedEnums<'a> {
    pub(super) model: &'a Model,
    pub(super) values: BTreeMap<&'a str, EnumValues<()>>,
}

impl Model {
    /// Check effective enum values after [`Self::validate_aggregates`].
    ///
    /// # Errors
    /// Returns the first invalid, missing or duplicate enum wire value.
    pub fn validate_enum_values(&self) -> Result<CheckedEnums<'_>, DiagnosticKind> {
        self.collect_enum_values(Err)
    }

    pub(super) fn collect_enum_values(
        &self,
        mut report: impl FnMut(DiagnosticKind) -> Result<(), DiagnosticKind>,
    ) -> Result<CheckedEnums<'_>, DiagnosticKind> {
        let mut enums = BTreeMap::new();
        for (id, shape) in &self.shapes {
            if let ResolvedShape::Enum(kind, members) = shape {
                let mut values = EnumValues::new(*kind);
                for member in members {
                    let member_id = format!("{id}${}", member.name);
                    let value = self
                        .traits
                        .get(&member_id)
                        .and_then(|traits| traits.get(ENUM_VALUE));
                    if let Err((kind, _)) = values.check(&member_id, value, ()) {
                        report(kind)?;
                    }
                }
                drop(enums.insert(id.as_str(), values));
            }
        }
        Ok(CheckedEnums {
            model: self,
            values: enums,
        })
    }
}
