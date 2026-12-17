//! Protocol indexes apply to effective members, after mixin expansion.

use std::collections::BTreeSet;

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, MetadataValue, Model, ResolvedMember,
    ResolvedShape, SimpleType, SourceRange,
    traits::{self, Origins},
};

pub(super) const IDX: &str = "smithy.protocols#idx";
pub(super) const INDEXED: &str = "smithy.protocols#indexed";

impl Model {
    /// Check effective protocol indexes in a constructed or deserialized model.
    ///
    /// # Errors
    /// Returns the first invalid application or non-contiguous member set.
    pub fn validate_indexes(&self) -> Result<(), Kind> {
        self.visit_index_errors(&mut |_, kind| Err(kind))
    }

    pub(super) fn check_indexes<E>(
        &self,
        declarations: &Declarations<'_>,
        origins: &Origins,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        self.visit_index_errors(&mut |id, kind| {
            let location = match kind {
                Kind::IndexedTarget(_) | Kind::InvalidIndexedValue(_) => {
                    // Inherited applications already have a diagnostic on their mixin.
                    let Some(location) = traits::location(origins, id, INDEXED) else {
                        return Ok(());
                    };
                    Some(location)
                }
                Kind::MissingIndex(_) => None,
                _ => traits::location(origins, id, IDX),
            };
            let primary = location.unwrap_or_else(|| {
                let (root, name) = id.split_once('$').unwrap_or((id, ""));
                let declaration = &declarations[root];
                let shape = declaration.shape;
                let (source, text) = shape
                    .kind
                    .members()
                    .iter()
                    .find(|m| m.name.value == name)
                    .map(|m| (declaration.source, &m.name))
                    .or_else(|| declaration.inherited.get(name).copied())
                    .unwrap_or((declaration.source, &shape.name));
                SourceRange::new(source, &text.span)
            });
            emit(Diagnostic {
                kind,
                primary,
                related: None,
            })
        })
    }

    fn visit_index_errors<E>(
        &self,
        emit: &mut impl FnMut(&str, Kind) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut candidates = BTreeSet::new();
        for (id, traits) in &self.traits {
            if let Some(value) = traits.get(INDEXED) {
                if !matches!(value, MetadataValue::Object(_)) {
                    emit(id, Kind::InvalidIndexedValue(id.clone()))?;
                } else if matches!(self.shapes.get(id), Some(ResolvedShape::Service(_))) {
                    candidates.extend(self.service_closure(id));
                } else {
                    emit(id, Kind::IndexedTarget(id.clone()))?;
                }
            }
            if traits.contains_key(IDX) {
                if let Some((root, _)) = id.split_once('$') {
                    let _ = candidates.insert(root);
                } else {
                    emit(id, Kind::IndexTarget(id.clone()))?;
                }
            }
        }
        for id in candidates {
            let Some(shape) = self.shapes.get(id) else {
                continue;
            };
            let eligible = matches!(shape, ResolvedShape::Structure(_) | ResolvedShape::Union(_))
                && !self.is_mixin(id);
            let mut indexes = Vec::new();
            let mut missing = Vec::new();
            let mut invalid = false;
            for member in shape.members() {
                let key = format!("{id}${}", member.name);
                let Some(value) = self.traits.get(&key).and_then(|values| values.get(IDX)) else {
                    if eligible && !self.index_exempt(&key, member) {
                        missing.push(key);
                    }
                    continue;
                };
                if !eligible {
                    emit(&key, Kind::IndexTarget(key.clone()))?;
                    continue;
                }
                let index = match value {
                    MetadataValue::Number(n) => n.parse::<u16>().ok().filter(|&n| n != 0),
                    _ => None,
                };
                if let Some(index) = index {
                    indexes.push((index, key));
                } else {
                    invalid = true;
                    emit(&key, Kind::IndexRange(key.clone()))?;
                }
            }
            if invalid {
                continue;
            }
            missing.sort_unstable();
            for key in missing {
                emit(&key, Kind::MissingIndex(key.clone()))?;
            }
            indexes.sort_unstable();
            let mut last = 0;
            for (index, key) in indexes {
                if index == last {
                    emit(&key, Kind::DuplicateIndex(key.clone(), index))?;
                } else if index > last + 1 {
                    emit(&key, Kind::IndexGap(key.clone(), last + 1, index - 1))?;
                }
                last = index;
            }
        }
        Ok(())
    }

    fn has_marker(&self, id: &str, marker: &str) -> bool {
        self.traits
            .get(id)
            .is_some_and(|values| values.contains_key(marker))
    }

    fn index_exempt(&self, id: &str, member: &ResolvedMember) -> bool {
        self.has_marker(id, "smithy.api#eventHeader")
            || self.has_marker(id, "smithy.api#eventPayload")
            || (matches!(
                self.shapes.get(&member.target),
                Some(ResolvedShape::Simple(SimpleType::Blob) | ResolvedShape::Union(_))
            ) && self.has_marker(&member.target, "smithy.api#streaming"))
    }
}
