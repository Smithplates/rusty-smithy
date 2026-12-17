//! Protocol indexes apply to effective members, after mixin expansion.

use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_ast::Target;

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, MetadataValue, Model, ResolvedShape,
    SimpleType, SourceRange, Traits,
    traits::{self, Origins},
};

pub(super) const IDX: &str = "smithy.protocols#idx";
pub(super) const INDEXED: &str = "smithy.protocols#indexed";

pub(super) fn is_valid_indexed_value(value: &MetadataValue) -> bool {
    matches!(value, MetadataValue::Object(_))
}

impl Model {
    /// Check effective protocol indexes in a constructed or deserialized model.
    ///
    /// # Errors
    /// Returns the first invalid application or non-contiguous member set.
    pub fn validate_indexes(&self) -> Result<(), Kind> {
        self.visit_index_errors(&[], |_| true, &mut |_, kind| Err(kind))
    }

    pub(super) fn check_indexes<E>(
        &self,
        declarations: &Declarations<'_>,
        origins: &Origins,
        alternatives: &[crate::reconcile::Candidate<'_>],
        rejected: &mut crate::selector::Rejected,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        // Empty targets are IDL recovery placeholders with an earlier diagnostic.
        let resolved = |target: &str| !target.is_empty();
        self.visit_index_errors(alternatives, resolved, &mut |id, kind| {
            // Record inherited failures even when only the mixin emits a diagnostic.
            rejected.record(&kind);
            let location = match kind {
                Kind::IndexedTarget(_) => {
                    // Inherited applications already have a diagnostic on their mixin.
                    let Some(location) = traits::location(origins, id, INDEXED) else {
                        return Ok(());
                    };
                    Some(location)
                }
                Kind::InvalidIndexedValue(_) => traits::location(origins, id, INDEXED),
                Kind::MissingIndex(_) => None,
                _ => traits::location(origins, id, IDX),
            };
            let primary = location.unwrap_or_else(|| {
                let (root, name) = id.split_once('$').unwrap_or((id, ""));
                let declaration = &declarations[root];
                let shape = declaration.shape;
                let inherited = declaration.inherited.get(name).copied();
                // The effective origin already accounts for failed overrides.
                let member = inherited
                    .filter(|_| matches!(kind, Kind::MissingIndex(_)))
                    .or_else(|| {
                        shape
                            .kind
                            .members()
                            .iter()
                            .find(|m| m.name.value == name)
                            .map(|m| (declaration.source, m))
                    })
                    .or(inherited);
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
        alternatives: &[crate::reconcile::Candidate<'_>],
        include_unindexed_target: impl Fn(&str) -> bool,
        emit: &mut impl FnMut(&str, Kind) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut candidates = BTreeSet::new();
        // Include every reachable binding, but validate each member only once.
        let mut entities = BTreeMap::<_, Vec<_>>::new();
        for candidate in alternatives {
            if let Some(entity) = candidate.definition.entity() {
                entities
                    .entry(candidate.id.as_str())
                    .or_default()
                    .push(entity);
            }
        }
        for (id, traits) in &self.traits {
            if let Some(value) = traits.get(INDEXED) {
                if !is_valid_indexed_value(value) {
                    emit(id, Kind::InvalidIndexedValue(id.clone()))?;
                } else if matches!(self.shapes.get(id), Some(ResolvedShape::Service(_))) {
                    candidates.extend(self.service_closure(id, &entities));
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
                let traits = self.traits.get(&key);
                let Some(value) = traits.and_then(|values| values.get(IDX)) else {
                    if eligible
                        && include_unindexed_target(&member.target)
                        && !self.index_exempt(traits, &member.target)
                    {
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

    fn index_exempt(&self, traits: Option<&Traits>, target: &str) -> bool {
        traits.is_some_and(|values| {
            values.contains_key("smithy.api#eventHeader")
                || values.contains_key("smithy.api#eventPayload")
        }) || (matches!(
            self.shapes.get(target),
            Some(ResolvedShape::Simple(SimpleType::Blob) | ResolvedShape::Union(_))
        ) && self
            .traits
            .get(target)
            .is_some_and(|values| values.contains_key("smithy.api#streaming")))
    }
}
