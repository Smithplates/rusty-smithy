//! Protocol indexes apply to effective members, after mixin expansion.

use std::collections::BTreeSet;

use rusty_smithy_ast::Target;

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, MetadataValue, Model, ResolvedMember,
    ResolvedShape, SimpleType, SourceRange,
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
        origins: &crate::traits::Origins,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        self.visit_index_errors(&mut |id, kind| {
            let marker = if matches!(kind, Kind::IndexedTarget(_)) {
                INDEXED
            } else {
                IDX
            };
            let primary = crate::traits::location(origins, id, marker).unwrap_or_else(|| {
                let (root, name) = id.split_once('$').unwrap_or((id, ""));
                let declaration = &declarations[root];
                let shape = declaration.shape;
                let member = shape
                    .kind
                    .members()
                    .iter()
                    .find(|m| m.name.value == name)
                    .map(|m| (declaration.source, m))
                    .or_else(|| declaration.inherited.get(name).copied());
                let Some((source, member)) = member else {
                    return SourceRange::new(declaration.source, &shape.name.span);
                };
                let span = match &member.target {
                    Target::Elided(span) => span,
                    _ => &member.name.span,
                };
                SourceRange::new(source, span)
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
            if traits.contains_key(INDEXED) {
                if matches!(self.shapes.get(id), Some(ResolvedShape::Service(_))) {
                    candidates.extend(self.service_closure(id, None));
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
                && !self.has_marker(id, "smithy.api#mixin");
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
