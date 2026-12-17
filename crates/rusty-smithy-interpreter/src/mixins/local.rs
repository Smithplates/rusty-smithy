use std::collections::{BTreeMap, HashMap, HashSet};
use std::convert::Infallible;

use crate::{
    Declaration, Declarations, DiagnosticKind, Emit, Model, ResolvedShape, ValidationSources,
    aggregate::NamedOrigin,
    enums::{ENUM_VALUE, Wire, Wires, wire_key},
    reconcile::{Candidate, MixinRejections, Rejections},
    traits::Relationships,
};

use super::{
    Exclusions, Inheritance, MemberSites, MixinMarker, Parent, Parents, elision_spans,
    is_directly_private,
};

pub(in crate::mixins) struct Provider<'d> {
    pub(super) definition: ResolvedShape,
    rejections: Rejections,
    pub(super) origins: MemberSites<'d>,
    enum_inheritance: Option<EnumInheritance>,
    source: &'d str,
}

type Occurrence = (String, usize);

struct EnumInheritance {
    parents: Vec<Occurrence>,
    declared_parents: Vec<String>,
    last_missing_parent: Option<usize>,
    ambiguous: HashSet<String>,
    inaccessible: HashSet<String>,
    complete: bool,
}

impl Provider<'_> {
    fn is_equivalent_enum(&self, other: &Self) -> bool {
        let (Some(first), Some(second)) = (&self.enum_inheritance, &other.enum_inheritance) else {
            return false;
        };
        self.definition
            .is_equivalent(&other.definition, (&self.rejections, &other.rejections))
            && first.declared_parents == second.declared_parents
            && first
                .parents
                .iter()
                .map(|(id, _)| id)
                .eq(second.parents.iter().map(|(id, _)| id))
    }
}

#[derive(Default)]
pub(crate) struct LocalMixins<'d> {
    providers: HashMap<String, HashMap<usize, Provider<'d>>>,
    enum_order: Vec<Occurrence>,
    incompatible_enum_files: HashMap<String, HashSet<usize>>,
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

    pub(crate) fn has_incompatible_enum_occurrence(&self, id: &str, file: usize) -> bool {
        self.incompatible_enum_files
            .get(id)
            .is_some_and(|files| files.contains(&file))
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
        let mut pending = pending_occurrences(model, declarations, candidates, exclusions);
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
        // Schedule repeated mixins, enums and their ancestors by source occurrence.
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
            if provider.enum_inheritance.is_some() {
                result.enum_order.push((id.into(), file));
            }
            drop(
                result
                    .providers
                    .entry(id.into())
                    .or_default()
                    .insert(file, provider),
            );
        }
        result.index_incompatible_enum_occurrences(declarations);
        result
    }

    fn index_incompatible_enum_occurrences(&mut self, declarations: &Declarations<'_>) {
        for (id, file) in &self.enum_order {
            let first = declarations[id].file_index;
            let occurrences = &self.providers[id];
            if *file != first
                && let Some(canonical) = occurrences.get(&first)
                && !canonical.is_equivalent_enum(&occurrences[file])
            {
                let _ = self
                    .incompatible_enum_files
                    .entry(id.clone())
                    .or_default()
                    .insert(*file);
            }
        }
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
        let mut local_sites: MemberSites<'_> = Declaration::member_spans(shape)
            .into_iter()
            .filter(|(name, _)| !rejections.has_rejected_member(name))
            .map(|(name, span)| (name, (source, span)))
            .collect();
        if edges.is_empty() {
            return Provider {
                enum_inheritance: matches!(definition, ResolvedShape::Enum(..)).then(|| {
                    EnumInheritance {
                        parents: Vec::new(),
                        declared_parents: Vec::new(),
                        last_missing_parent: None,
                        ambiguous: HashSet::new(),
                        inaccessible: HashSet::new(),
                        complete: shape.mixins.is_empty(),
                    }
                }),
                definition,
                rejections,
                origins: local_sites,
                source,
            };
        }
        // Resolve the occurrence with the ordinary composition rules, while
        // leaving the canonical model and its diagnostic traversal intact.
        let original = model
            .shapes
            .insert(id.into(), definition)
            .expect("indexed mixin");
        let mut rejected_targets = MixinRejections::new(model.shapes[id].members());
        let mut has_errors = false;
        let Ok(inheritance) = model.inherit(
            (id, false),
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
                has_errors = true;
                rejected_targets.capture(&kind);
                if let DiagnosticKind::MixinConflict(member) = kind
                    && let Some((_, name)) = member.split_once('$')
                {
                    let _ = local_sites.remove(name);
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
        origins.extend(local_sites);
        let enum_inheritance = matches!(definition, ResolvedShape::Enum(..)).then(|| {
            let complete = !has_errors
                && inheritance.is_complete(edges, |parent| {
                    local_parent(parent)
                        .and_then(|provider| provider.enum_inheritance.as_ref())
                        .is_none_or(|scope| !scope.complete)
                });
            EnumInheritance {
                parents: inheritance
                    .parents
                    .iter()
                    .filter_map(|&parent| Some((parent.to_owned(), parent_file(parent)?)))
                    .collect(),
                declared_parents: edges.iter().map(|parent| parent.id.to_owned()).collect(),
                last_missing_parent: inheritance.last_missing_parent,
                ambiguous: inheritance.ambiguous,
                inaccessible: inheritance.inaccessible,
                complete,
            }
        });
        Provider {
            definition,
            rejections,
            origins,
            enum_inheritance,
            source,
        }
    }

    pub(crate) fn check_enum_occurrences<E>(
        &self,
        declarations: &Declarations<'_>,
        merged_model: &Model,
        merged_sources: &mut ValidationSources,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let roots: HashSet<_> = self.enum_order.iter().map(|(id, _)| id.as_str()).collect();
        let (contested, compatible): (HashSet<_>, HashSet<_>) = roots
            .into_iter()
            .partition(|&id| self.is_contested_enum(id, &declarations[id]));
        if contested.is_empty() {
            return Ok(());
        }
        let merged = self.merged_enum_wires(compatible, merged_model, merged_sources);
        let wires = &mut merged_sources.defaults.enum_wires;
        let mut effective = HashMap::<&Occurrence, Wires>::new();
        for occurrence @ (id, file) in &self.enum_order {
            let provider = &self.providers[id][file];
            let scope = provider.enum_inheritance.as_ref().expect("scheduled enum");
            // Resolve inheritance against the selected parent occurrences.
            let mut model = Model {
                shapes: BTreeMap::new(),
                traits: BTreeMap::new(),
                metadata: BTreeMap::new(),
            };
            let mut sources = ValidationSources::default();
            for parent in &scope.parents {
                let base = &self.providers[&parent.0][&parent.1];
                drop(
                    model
                        .shapes
                        .insert(parent.0.clone(), base.definition.clone()),
                );
                if base.enum_inheritance.as_ref().is_some_and(|p| !p.complete) {
                    let _ = sources.uncertain_member_suppliers.insert(parent.0.clone());
                }
                for (id, wire) in &effective[parent] {
                    load_wire(&mut model, &mut sources, id, wire);
                }
            }
            drop(model.shapes.insert(id.clone(), provider.definition.clone()));
            let ResolvedShape::Enum(kind, members) = &provider.definition else {
                unreachable!("scheduled enum");
            };
            let applications = merged.get(id.as_str());
            for member in members {
                let id = format!("{id}${}", member.name);
                let application = match applications {
                    Some(wires) => wires.get(&id),
                    None => wires.application(*file, &id),
                };
                if let Some(wire) = application {
                    let wire = match wire {
                        Wire::Known(value, _) if wire_key(*kind, &id, Some(value)).is_ok() => wire,
                        _ => &Wire::Unavailable,
                    };
                    load_wire(&mut model, &mut sources, &id, wire);
                }
            }
            let inheritance = Inheritance {
                parents: scope.parents.iter().map(|(id, _)| id.as_str()).collect(),
                last_missing_parent: scope.last_missing_parent,
                ambiguous: scope.ambiguous.clone(),
                inaccessible: scope.inaccessible.clone(),
            };
            model.inherit_member_traits(id, &inheritance, &mut sources);
            drop(effective.insert(
                occurrence,
                effective_wires(id, &provider.definition, &model, &sources),
            ));
            if contested.contains(id.as_str()) {
                model.infer_enum_values(&sources);
                let origin = NamedOrigin::new(declarations[id].shape_for(Some(*file)));
                let values = model.check_enum(
                    id,
                    (provider.source, &origin),
                    &sources,
                    scope.complete,
                    &mut |diagnostic| wires.emit_finding(diagnostic, emit),
                )?;
                drop(
                    wires
                        .checked
                        .entry(id.clone())
                        .or_default()
                        .insert(*file, values),
                );
            }
        }
        Ok(())
    }

    fn merged_enum_wires<'a>(
        &self,
        compatible: HashSet<&'a str>,
        model: &Model,
        sources: &ValidationSources,
    ) -> HashMap<&'a str, Wires> {
        compatible
            .into_iter()
            .filter(|id| {
                self.providers[*id].values().all(|provider| {
                    provider
                        .enum_inheritance
                        .as_ref()
                        .is_some_and(|p| p.complete)
                })
            })
            // Member inheritance has not run on the merged model yet. Share
            // only these direct applications and inherit inside each occurrence.
            .map(|id| (id, effective_wires(id, &model.shapes[id], model, sources)))
            .collect()
    }

    fn is_contested_enum(&self, id: &str, declaration: &Declaration<'_>) -> bool {
        declaration.has_kind_conflict || self.incompatible_enum_files.contains_key(id)
    }
}

fn pending_occurrences<'a>(
    model: &Model,
    declarations: &Declarations<'_>,
    candidates: &'a [Candidate<'_>],
    exclusions: &Exclusions,
) -> Vec<(&'a str, usize)> {
    let alternates = candidates
        .iter()
        .filter(|c| {
            matches!(exclusions.get(&c.id), Some(MixinMarker::Valid(_)))
                || matches!(c.definition, ResolvedShape::Enum(..))
        })
        .map(|c| (c.id.as_str(), c.file_index));
    let first_enums = candidates
        .iter()
        .filter(|c| matches!(model.shapes[&c.id], ResolvedShape::Enum(..)))
        .map(|c| (c.id.as_str(), declarations[&c.id].file_index));
    alternates.chain(first_enums).collect()
}

fn load_wire(model: &mut Model, sources: &mut ValidationSources, id: &str, wire: &Wire) {
    if let Wire::Known(value, origin) = wire {
        drop(
            model
                .traits
                .entry(id.into())
                .or_default()
                .insert(ENUM_VALUE.into(), value.clone()),
        );
        drop(
            sources
                .origins
                .entry(id.into())
                .or_default()
                .insert(ENUM_VALUE.into(), origin.clone()),
        );
        drop(sources.enum_values.insert(id.into(), origin.first.clone()));
    } else {
        sources.record_failure(ENUM_VALUE, id.into());
    }
}

fn effective_wires(
    root: &str,
    definition: &ResolvedShape,
    model: &Model,
    sources: &ValidationSources,
) -> Wires {
    definition
        .members()
        .iter()
        .filter_map(|member| {
            let id = format!("{root}${}", member.name);
            if sources.constraint_status(&id).is_unavailable(ENUM_VALUE) {
                return Some((id, Wire::Unavailable));
            }
            let value = model.traits.get(&id)?.get(ENUM_VALUE)?;
            let origin = sources.origins.get(&id)?.get(ENUM_VALUE)?;
            Some((id, Wire::Known(value.clone(), origin.clone())))
        })
        .collect()
}
