use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};

use rusty_smithy_ast::EnumKind;
use rusty_smithy_parser::is_valid_number;

use crate::{
    Diagnostic, DiagnosticKind, Emit, MetadataValue, Model, ResolvedMember, ResolvedShape,
    SourceRange,
    aggregate::{Aggregate, Origin},
};

/// Absolute trait ID used by both enum kinds.
pub const ENUM_VALUE: &str = "smithy.api#enumValue";
/// Implicit target of enum members.
pub const UNIT: &str = "smithy.api#Unit";

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum WireValue<'a> {
    String(&'a str),
    Integer(i32),
}

fn wire_value(kind: EnumKind, value: &MetadataValue) -> Option<WireValue<'_>> {
    match (kind, value) {
        (EnumKind::String, MetadataValue::String(text)) if !text.is_empty() => {
            Some(WireValue::String(text))
        }
        (EnumKind::Integer, MetadataValue::Number(text)) if is_valid_number(text) => {
            text.parse().ok().map(WireValue::Integer)
        }
        _ => None,
    }
}

/// Index effective values lazily for one validation pass over an immutable model.
#[derive(Default)]
pub(super) struct EnumMembership<'a> {
    by_shape: HashMap<&'a str, HashSet<WireValue<'a>>>,
}

impl<'a> EnumMembership<'a> {
    pub(super) fn contains(
        &mut self,
        model: &'a Model,
        id: &'a str,
        kind: EnumKind,
        members: &[ResolvedMember],
        value: &MetadataValue,
    ) -> bool {
        let Some(key) = wire_value(kind, value) else {
            return false;
        };
        self.by_shape
            .entry(id)
            .or_insert_with(|| {
                members
                    .iter()
                    .filter_map(|member| {
                        let traits = model.schema_traits(&format!("{id}${}", member.name));
                        wire_value(kind, traits.get(ENUM_VALUE)?)
                    })
                    .collect()
            })
            .contains(&key)
    }
}

impl Model {
    pub(super) fn infer_enum_values(&mut self) {
        for (root, shape) in &self.shapes {
            if let ResolvedShape::Enum(EnumKind::String, members) = shape {
                for member in members {
                    let _ = self
                        .traits
                        .entry(format!("{root}${}", member.name))
                        .or_default()
                        .entry(ENUM_VALUE.into())
                        .or_insert_with(|| MetadataValue::String(member.name.clone()));
                }
            }
        }
    }

    pub(super) fn check_enums<E>(
        &self,
        ordered: &[(&str, Aggregate<'_>)],
        origins: &crate::traits::Origins,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        for (source, aggregate) in ordered {
            let Some((root, Origin::Named(origin))) = &aggregate.definition else {
                continue;
            };
            let resolved = &self.shapes[root];
            let ResolvedShape::Enum(kind, members) = resolved else {
                continue;
            };
            let locate = |index: usize| {
                let id = format!("{root}${}", members[index].name);
                crate::traits::location(origins, &id, ENUM_VALUE).unwrap_or_else(|| {
                    SourceRange::new(source, origin.member_name_span(resolved, Some(index)))
                })
            };
            let mut values = EnumValues::new(*kind);
            for (i, member) in members.iter().enumerate() {
                let id = format!("{root}${}", member.name);
                let value = self
                    .traits
                    .get(&id)
                    .and_then(|traits| traits.get(ENUM_VALUE));
                if let Err((kind, related)) = values.check(&id, value, i) {
                    emit(Diagnostic {
                        kind,
                        primary: locate(i),
                        related: related.copied().map(locate),
                    })?;
                }
            }
        }
        Ok(())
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
        let key = match value.and_then(|value| wire_value(self.kind, value)) {
            Some(WireValue::String(text)) => text.to_owned(),
            Some(WireValue::Integer(number)) => number.to_string(),
            None => {
                let expected = match self.kind {
                    EnumKind::String => "nonempty string",
                    EnumKind::Integer => "signed 32-bit integer",
                };
                return Err((DiagnosticKind::InvalidEnumValue(id.into(), expected), None));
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
