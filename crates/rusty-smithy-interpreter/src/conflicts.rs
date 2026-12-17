//! Check declared incompatibilities after merging applications and mixins.

use std::collections::{HashMap, HashSet};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue as Value, Model, ShapeId,
    SourceRange, mixins::TraitOrigins, operation::IoUses,
};

impl Model {
    fn visit_conflicts<E>(
        &self,
        mut report: impl FnMut(&str, Vec<(String, String)>) -> Result<(), E>,
    ) -> Result<(), E> {
        let mut member_names = HashMap::<_, HashSet<_>>::new();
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
                for other in conflicts {
                    if let Value::String(name) = other
                        && traits.contains_key(name)
                        && self.is_applicable_trait(name)
                    {
                        pairs.push((id.clone(), name.clone()));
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
                && !member_names
                    .entry(id.root)
                    .or_insert_with(|| {
                        shape
                            .members()
                            .iter()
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
        origins: &TraitOrigins<'_>,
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
                .filter_map(|id| origins.get(target, id))
                .collect::<Vec<_>>();
            sites.sort_unstable_by_key(|site| site.order);
            let primary = sites.pop().map(|site| site.first.clone()).or_else(|| {
                declarations
                    .get(ShapeId::split(target).root)
                    .map(|d| SourceRange::new(d.source, &d.shape.name.span))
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
