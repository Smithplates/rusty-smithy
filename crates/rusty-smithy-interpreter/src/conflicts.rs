//! Check declared incompatibilities after merging applications and mixins.

use std::collections::BTreeSet;

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue as Value, Model, SourceRange,
    traits::Origins,
};

impl Model {
    fn visit_conflicts<E>(
        &self,
        mut report: impl FnMut(&str, Vec<(String, String)>) -> Result<(), E>,
    ) -> Result<(), E> {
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
                for other in conflicts {
                    if let Value::String(name) = other
                        && traits.contains_key(name)
                    {
                        pairs.push((id.clone(), name.clone()));
                    }
                }
            }
            if !pairs.is_empty() {
                pairs.sort_unstable();
                report(target, pairs)?;
            }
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
        invalid_io: &BTreeSet<String>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        self.visit_conflicts(|target, mut pairs| {
            // A contradictory input/output marker already invalidated its operation.
            if invalid_io.contains(target) {
                pairs.retain(|(left, right)| {
                    !matches!(left.as_str(), "smithy.api#input" | "smithy.api#output")
                        || !matches!(
                            right.as_str(),
                            "smithy.api#input" | "smithy.api#output" | "smithy.api#error"
                        )
                });
            }
            let Some((left, right)) = pairs.first() else {
                return Ok(());
            };
            let mut sites = [left, right]
                .into_iter()
                .filter_map(|id| origins.get(target)?.get(id))
                .collect::<Vec<_>>();
            sites.sort_unstable_by_key(|site| site.order);
            let primary = sites.pop().map(|site| site.first.clone()).or_else(|| {
                let root = target.split_once('$').map_or(target, |(root, _)| root);
                declarations
                    .get(root)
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
