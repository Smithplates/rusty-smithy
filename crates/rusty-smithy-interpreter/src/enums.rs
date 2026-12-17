use std::collections::{BTreeMap, HashSet, btree_map::Entry};

use rusty_smithy_ast::EnumKind;
use rusty_smithy_parser::is_valid_number;

use crate::{
    Diagnostic, DiagnosticKind, Emit, MetadataValue, Model, ResolvedShape, SourceRange,
    aggregate::{Aggregate, Origin},
};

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

impl Model {
    pub(super) fn infer_enum_values(
        &mut self,
        failed_values: &HashSet<String>,
        incomplete_mixins: &HashSet<String>,
    ) {
        for (root, shape) in &self.shapes {
            if let ResolvedShape::Enum(EnumKind::String, members) = shape
                && !incomplete_mixins.contains(root)
            {
                for member in members {
                    let id = format!("{root}${}", member.name);
                    if !failed_values.contains(&id) {
                        let _ = self
                            .traits
                            .entry(id)
                            .or_default()
                            .entry(ENUM_VALUE.into())
                            .or_insert_with(|| MetadataValue::String(member.name.clone()));
                    }
                }
            }
        }
    }

    pub(super) fn check_enums<E>(
        &self,
        ordered: &[(&str, Aggregate<'_>)],
        locations: &BTreeMap<String, SourceRange>,
        failed_values: &HashSet<String>,
        incomplete_mixins: &HashSet<String>,
        emit: &mut Emit<'_, E>,
    ) -> Result<HashSet<String>, E> {
        let mut incomplete = HashSet::new();
        for (source, aggregate) in ordered {
            let Some((root, Origin::Named(origin))) = &aggregate.definition else {
                continue;
            };
            let resolved = &self.shapes[root];
            let ResolvedShape::Enum(kind, members) = resolved else {
                continue;
            };
            let is_complete = !incomplete_mixins.contains(root);
            let locate = |index: usize| {
                let id = format!("{root}${}", members[index].name);
                locations.get(&id).cloned().unwrap_or_else(|| {
                    SourceRange::new(source, origin.member_name_span(resolved, Some(index)))
                })
            };
            let mut values = EnumValues::new(*kind);
            let mut names = HashSet::new();
            for (i, member) in members.iter().enumerate() {
                if !names.insert(&member.name) {
                    continue;
                }
                let id = format!("{root}${}", member.name);
                // An incomplete expansion cannot establish a value without a local assignment.
                if failed_values.contains(&id) || (!is_complete && !locations.contains_key(&id)) {
                    let _ = incomplete.insert(root.clone());
                    continue;
                }
                let value = self
                    .traits
                    .get(&id)
                    .and_then(|traits| traits.get(ENUM_VALUE));
                if let Err((kind, related)) = values.check(&id, value, i) {
                    if matches!(kind, DiagnosticKind::InvalidEnumValue(..)) {
                        let _ = incomplete.insert(root.clone());
                    }
                    emit(Diagnostic {
                        kind,
                        primary: locate(i),
                        related: related.copied().map(locate),
                    })?;
                }
            }
        }
        Ok(incomplete)
    }
}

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
            (EnumKind::Integer, value) => integer_value(id, value)
                .map_err(|kind| (kind, None))?
                .to_string(),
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
