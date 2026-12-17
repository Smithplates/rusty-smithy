use std::collections::{BTreeMap, btree_map::Entry};

use rusty_smithy_ast::EnumKind;

use crate::{DiagnosticKind, MetadataValue};

/// Absolute trait ID used by both enum kinds.
pub const ENUM_VALUE: &str = "smithy.api#enumValue";
/// Implicit target of enum members.
pub const UNIT: &str = "smithy.api#Unit";

/// Checks effective values within one enum, retaining the first occurrence.
#[derive(Debug)]
pub struct EnumValues<T> {
    kind: EnumKind,
    seen: BTreeMap<String, T>,
}

impl<T> EnumValues<T> {
    /// Start checking an enumeration.
    #[must_use]
    pub const fn new(kind: EnumKind) -> Self {
        Self {
            kind,
            seen: BTreeMap::new(),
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
        let key = match (self.kind, value) {
            (EnumKind::String, Some(MetadataValue::String(text))) if !text.is_empty() => {
                text.clone()
            }
            (EnumKind::String, _) => {
                return Err((
                    DiagnosticKind::InvalidEnumValue(id.into(), "nonempty string"),
                    None,
                ));
            }
            (EnumKind::Integer, value) => {
                let invalid = || {
                    (
                        DiagnosticKind::InvalidEnumValue(id.into(), "signed 32-bit integer"),
                        None,
                    )
                };
                let Some(MetadataValue::Number(text)) = value else {
                    return Err(invalid());
                };
                let digits = text.strip_prefix('-').unwrap_or(text);
                match digits.as_bytes() {
                    [b'0'] => {}
                    [b'1'..=b'9', rest @ ..] if rest.iter().all(u8::is_ascii_digit) => {}
                    _ => return Err(invalid()),
                }
                text.parse::<i32>().map_err(|_| invalid())?.to_string()
            }
        };
        match self.seen.entry(key) {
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
}
