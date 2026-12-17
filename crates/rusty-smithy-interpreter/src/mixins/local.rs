use std::collections::{BTreeMap, HashMap, HashSet};
use std::convert::Infallible;

use crate::{
    Declaration, Declarations, DiagnosticKind, Model, ResolvedShape,
    reconcile::{Candidate, MixinRejections, Rejections},
    traits::Relationships,
};

use super::{
    Exclusions, MemberSites, MixinMarker, Parent, Parents, elision_spans, is_directly_private,
};

pub(in crate::mixins) struct Provider<'d> {
    pub(super) definition: ResolvedShape,
    rejections: Rejections,
    pub(super) origins: MemberSites<'d>,
}

#[derive(Default)]
pub(crate) struct LocalMixins<'d> {
    providers: HashMap<String, HashMap<usize, Provider<'d>>>,
}

impl<'d> LocalMixins<'d> {
    pub(crate) fn definition(&self, id: &str, file: usize) -> Option<&ResolvedShape> {
        Some(&self.provider(id, file)?.definition)
    }

    pub(in crate::mixins) fn provider(&self, id: &str, file: usize) -> Option<&Provider<'d>> {
        self.providers.get(id)?.get(&file)
    }

    pub(in crate::mixins) fn rejections(&self, id: &str, file: usize) -> Option<&Rejections> {
        Some(&self.provider(id, file)?.rejections)
    }

    pub(crate) fn build(
        model: &mut Model,
        parents: &Parents<'_>,
        candidates: &[Candidate<'d>],
        declarations: &Declarations<'d>,
        (exclusions, relationships): (&Exclusions, &Relationships<'_>),
        rejected: &HashMap<String, Rejections>,
    ) -> Self {
        let mut result = Self::default();
        let mut pending: Vec<_> = candidates
            .iter()
            .filter(|c| matches!(exclusions.get(&c.id), Some(MixinMarker::Valid(_))))
            .map(|c| (c.id.as_str(), c.file_index))
            .collect();
        if pending.is_empty() {
            return result;
        }
        let occurrences: HashMap<_, _> = candidates
            .iter()
            .map(|c| ((c.id.as_str(), c.file_index), c))
            .collect();
        let parent_file = |id: &str, file| {
            declarations.get(id).map(|d| {
                if d.in_file(file).is_some() {
                    file
                } else {
                    d.file_index
                }
            })
        };
        let node_id = |id: &str, file| format!("{file}:{id}");
        // Schedule only repeated mixins and their ancestors. Dependencies refer
        // to source occurrences, so a local chain can differ from the model graph.
        let mut raw = BTreeMap::new();
        let mut nodes = HashMap::new();
        while let Some((id, file)) = pending.pop() {
            let key = node_id(id, file);
            if nodes.contains_key(&key) {
                continue;
            }
            let bases: Vec<_> = occurrences.get(&(id, file)).map_or_else(
                || {
                    parents
                        .get(id)
                        .into_iter()
                        .flatten()
                        .map(|edge| edge.id)
                        .collect()
                },
                |c| c.parents.iter().map(String::as_str).collect(),
            );
            let dependencies = bases
                .iter()
                .map(|&base| {
                    let occurrence = parent_file(base, file);
                    if let Some(file) = occurrence {
                        pending.push((base, file));
                    }
                    node_id(base, occurrence.unwrap_or(file))
                })
                .collect();
            drop(raw.insert(key.clone(), dependencies));
            drop(nodes.insert(key, ((id, file), bases)));
        }
        // An authored root has no dependency edges but can still be a local provider.
        let mut schedule = super::unique_parents(&raw);
        let Ok(order) = super::order(&mut schedule, |_, _| Ok::<_, Infallible>(()));
        for key in order {
            let ((id, file), bases) = &nodes[key];
            let (id, file) = (*id, *file);
            let candidate = occurrences.get(&(id, file));
            let (definition, rejections) = candidate.map_or_else(
                || {
                    (
                        model.shapes[id].clone(),
                        rejected.get(id).cloned().unwrap_or_default(),
                    )
                },
                |c| (c.definition.clone(), c.rejections.clone()),
            );
            let edges: Vec<_> = schedule[key]
                .iter()
                .map(|edge| Parent {
                    id: bases[edge.position],
                    position: edge.position,
                    cyclic: edge.cyclic,
                    blocks_markers: false,
                })
                .collect();
            let provider = result.compose_provider(
                model,
                (
                    id,
                    declarations[id].shape_for(Some(file)),
                    candidate.map_or(declarations[id].source, |c| c.source),
                ),
                (definition, rejections),
                (&edges, exclusions),
                |parent| parent_file(parent, file),
                |target, ns| is_directly_private(target, ns, relationships, declarations),
            );
            drop(
                result
                    .providers
                    .entry(id.into())
                    .or_default()
                    .insert(file, provider),
            );
        }
        result
    }

    fn compose_provider(
        &self,
        model: &mut Model,
        (id, shape, source): (&str, &'d rusty_smithy_ast::Shape, &'d str),
        (definition, mut rejections): (ResolvedShape, Rejections),
        (edges, exclusions): (&[Parent<'_>], &Exclusions),
        parent_file: impl Fn(&str) -> Option<usize>,
        private: impl Fn(&str, &str) -> bool,
    ) -> Provider<'d> {
        let local_sites = || {
            Declaration::member_spans(shape)
                .into_iter()
                .map(|(name, span)| (name, (source, span)))
        };
        if edges.is_empty() {
            return Provider {
                definition,
                rejections,
                origins: local_sites().collect(),
            };
        }
        // Resolve the occurrence with the ordinary composition rules, while
        // leaving the canonical model and its diagnostic traversal intact.
        let original = model
            .shapes
            .insert(id.into(), definition)
            .expect("indexed mixin");
        let mut rejected_targets = MixinRejections::new(model.shapes[id].members());
        let mut rejected_members = HashSet::new();
        let Ok(inheritance) = model.inherit(
            id,
            edges,
            exclusions,
            (private, |parent| {
                self.definition(parent, parent_file(parent)?)
            }),
            (
                &elision_spans(shape),
                std::mem::take(&mut rejections.ambiguous),
            ),
            |_, kind, _| {
                rejected_targets.capture(&kind);
                if let DiagnosticKind::MixinConflict(member) = kind
                    && let Some((_, name)) = member.split_once('$')
                {
                    let _ = rejected_members.insert(name.to_owned());
                }
                Ok::<_, Infallible>(())
            },
        );
        let definition = model
            .shapes
            .insert(id.into(), original)
            .expect("indexed mixin");
        let accepted = inheritance
            .parents
            .iter()
            .filter_map(|parent| self.rejections(parent, parent_file(parent)?));
        rejected_targets.merge(definition.members(), &mut rejections, accepted);
        let local_parent = |parent: &str| self.provider(parent, parent_file(parent)?);
        let mut origins = inheritance.collect_member_origins(
            model,
            |parent| local_parent(parent).map(|p| &p.definition),
            |parent, name| {
                local_parent(parent)?
                    .origins
                    .get_key_value(name)
                    .map(|(&name, &site)| (name, site))
            },
        );
        origins.extend(local_sites().filter(|(name, _)| !rejected_members.contains(*name)));
        Provider {
            definition,
            rejections,
            origins,
        }
    }
}
