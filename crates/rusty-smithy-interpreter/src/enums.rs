use std::collections::{BTreeMap, btree_map::Entry};

use rusty_smithy_ast::EnumKind;

use crate::{
    Diagnostic, DiagnosticKind, Emit, MetadataValue, Model, ResolvedShape, SourceRange,
    aggregate::Origin,
};

/// Absolute trait ID used by both enum kinds.
pub const ENUM_VALUE: &str = "smithy.api#enumValue";
/// Implicit target of enum members.
pub const UNIT: &str = "smithy.api#Unit";

impl Model {
    pub(super) fn infer_enum_values(&mut self) {
        for (root, shape) in &self.shapes {
            if let ResolvedShape::Enum(EnumKind::String, members) = shape {
                for member in members {
                    let target = format!("{root}${}", member.name);
                    let _ = self
                        .traits
                        .entry(target.clone())
                        .or_default()
                        .entry(ENUM_VALUE.into())
                        .or_insert_with(|| {
                            if let Some(names) = self.inherited.get_mut(&target) {
                                let _ = names.insert(ENUM_VALUE.into());
                            }
                            MetadataValue::String(member.name.clone())
                        });
                }
            }
        }
    }

    pub(super) fn check_enums<E>(
        &self,
        ordered: &[(String, &str, Origin<'_>)],
        origins: &crate::traits::Origins,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        for (root, source, origin) in ordered {
            let resolved = &self.shapes[root];
            let (Origin::Named(shape), ResolvedShape::Enum(kind, members)) = (origin, resolved)
            else {
                continue;
            };
            // Mixed enums may need a local name scan to locate an effective member.
            let locate = |index: usize| {
                let id = format!("{root}${}", members[index].name);
                crate::traits::location(origins, &id, ENUM_VALUE).unwrap_or_else(|| {
                    let span = origin
                        .local_member(resolved, index)
                        .map_or(&shape.name.span, |m| &m.name.span);
                    SourceRange::new(source, span)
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
