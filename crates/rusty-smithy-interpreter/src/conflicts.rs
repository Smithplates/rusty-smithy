//! Check declared incompatibilities after merging applications and mixins.

use std::collections::{HashMap, HashSet};

use crate::{
    Diagnostic, DiagnosticKind, ENUM_VALUE, Emit, MetadataValue as Value, Model, SourceRange,
    ValidationSources, shape_id::ShapeId,
};

impl Model {
    fn declared_conflicts(&self, id: &str) -> Option<&[Value]> {
        let Value::Object(definition) = self.schema_traits(id).get("smithy.api#trait")? else {
            return None;
        };
        let Value::Array(conflicts) = definition.get("conflicts")? else {
            return None;
        };
        self.is_applicable_trait(id).then_some(conflicts)
    }

    fn visit_conflicts<E>(
        &self,
        mut report: impl FnMut(&str, Vec<(String, String)>) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut resolved_members = HashMap::<_, HashSet<_>>::new();
        let mut conflict_counts = HashMap::<_, HashMap<_, usize>>::new();
        let mut declarations = HashMap::new();
        for (target, traits) in &self.traits {
            let mut pairs = Vec::new();
            for id in traits.keys() {
                let Some(conflicts) = *declarations
                    .entry(id.as_str())
                    .or_insert_with(|| self.declared_conflicts(id))
                else {
                    continue;
                };
                let declared = conflicts.iter().filter_map(|value| match value {
                    Value::String(name) => Some(name.as_str()),
                    _ => None,
                });
                let mut add_pairs = |name: &str, count| {
                    if self.is_applicable_trait(name) {
                        pairs.extend((0..count).map(|_| (id.clone(), name.to_owned())));
                    }
                };
                if conflicts.len() <= traits.len() {
                    for name in declared.filter(|&name| traits.contains_key(name)) {
                        add_pairs(name, 1);
                    }
                } else {
                    // Reuse the index across targets and retain duplicate declarations.
                    let counts = conflict_counts.entry(id.as_str()).or_insert_with(|| {
                        let mut counts = HashMap::new();
                        for name in declared {
                            *counts.entry(name).or_default() += 1;
                        }
                        counts
                    });
                    for name in traits.keys() {
                        if let Some(&count) = counts.get(name.as_str()) {
                            add_pairs(name, count);
                        }
                    }
                }
            }
            if pairs.is_empty() {
                continue;
            }
            let id = ShapeId::split(target);
            let Some(shape) = self.shapes.get(id.root) else {
                continue;
            };
            if let Some(name) = id.member
                && !resolved_members
                    .entry(id.root)
                    .or_insert_with(|| {
                        shape
                            .members()
                            .iter()
                            .filter(|field| !field.target.is_empty())
                            .map(|field| field.name.as_str())
                            .collect()
                    })
                    .contains(name)
            {
                continue;
            }
            pairs.sort_unstable();
            report(target, pairs)?;
        }
        Ok(())
    }

    /// Validate declared trait incompatibilities in an effective model.
    ///
    /// # Errors
    /// Returns all conflicting pairs on the first invalid target.
    pub fn validate_trait_conflicts(&self) -> Result<(), DiagnosticKind> {
        self.visit_conflicts(|target, pairs| {
            Err(DiagnosticKind::ConflictingTraits {
                target: target.into(),
                pairs,
            })
        })
    }

    pub(super) fn check_conflicts<E>(
        &self,
        location: impl Fn(&str) -> SourceRange,
        sources: &ValidationSources,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        self.visit_conflicts(|target, mut pairs| {
            pairs.retain(|(left, right)| {
                !sources
                    .io_uses
                    .covers_conflict(target, left, right, &sources.origins)
            });
            let origins = sources.origins.get(target);
            let mut pair_sites = pairs.iter().map(|(left, right)| {
                let mut sites =
                    [left, right].map(|id| (id, origins.and_then(|traits| traits.get(id))));
                sites.sort_unstable_by_key(|(_, site)| site.map(|origin| origin.order));
                let [(id, earlier), (_, later)] = sites;
                let primary = later.map_or_else(|| location(target), |site| site.first.to_range());
                // Inferred enum values have no application; use the member name.
                let related = earlier
                    .map(|site| site.first.to_range())
                    .or_else(|| (id == ENUM_VALUE).then(|| location(target)))
                    .filter(|other| *other != primary);
                (primary, related)
            });
            let Some(first) = pair_sites.next() else {
                return Ok(());
            };
            let (primary, related) = if first.1.is_some() {
                first
            } else {
                pair_sites
                    .find(|(_, related)| related.is_some())
                    .unwrap_or(first)
            };
            emit(Diagnostic {
                related,
                primary,
                kind: DiagnosticKind::ConflictingTraits {
                    target: target.into(),
                    pairs,
                },
            })
        })
    }
}
