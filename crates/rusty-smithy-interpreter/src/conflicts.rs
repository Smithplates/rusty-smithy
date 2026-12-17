//! Check declared incompatibilities after merging applications and mixins.

use std::collections::{HashMap, HashSet};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue as Value, Model,
    operation::IoUses, shape_id::ShapeId, traits::Origins,
};

impl Model {
    fn visit_conflicts<E>(
        &self,
        mut report: impl FnMut(&str, Vec<(String, String)>) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut resolved_members = HashMap::<_, HashSet<_>>::new();
        let mut conflict_counts = HashMap::<_, HashMap<_, usize>>::new();
        for (target, traits) in &self.traits {
            let mut pairs = Vec::new();
            for id in traits.keys() {
                let Some(Value::Object(definition)) =
                    self.schema_traits(id).get("smithy.api#trait")
                else {
                    continue;
                };
                let Some(Value::Array(conflicts)) = definition.get("conflicts") else {
                    continue;
                };
                if !self.is_applicable_trait(id) {
                    continue;
                }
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
        origins: &Origins,
        declarations: &Declarations<'_>,
        io_uses: &IoUses,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        self.visit_conflicts(|target, mut pairs| {
            pairs.retain(|(left, right)| !io_uses.covers_conflict(target, left, right, origins));
            let Some((left, right)) = pairs.first() else {
                return Ok(());
            };
            let mut sites = [left, right]
                .into_iter()
                .filter_map(|id| origins.get(target)?.get(id))
                .collect::<Vec<_>>();
            sites.sort_unstable_by_key(|site| site.order);
            let primary = sites.pop().map(|site| site.first.clone()).or_else(|| {
                declarations
                    .get(ShapeId::split(target).root)
                    .map(crate::Declaration::name_range)
            });
            if let Some(primary) = primary {
                emit(Diagnostic {
                    related: sites
                        .pop()
                        .map(|site| site.first.clone())
                        .filter(|other| *other != primary),
                    primary,
                    kind: DiagnosticKind::ConflictingTraits {
                        target: target.into(),
                        pairs,
                    },
                })?;
            }
            Ok(())
        })
    }
}
