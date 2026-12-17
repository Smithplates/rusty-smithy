use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};
use std::ops::Range;

use rusty_smithy_ast::{MAX_INLINE_DEPTH, Member, Shape, ShapeKind, SpannedText, Target};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, FileResolver, MetadataValue, Model, ResolvedMember,
    ResolvedShape, SourceRange, UNIT,
    aggregate::{Aggregate, NamedOrigin, Origin},
    binding::Elision,
    is_indexed_declaration, mixins, operation,
    reconcile::{Candidate, Rejections},
    root_case_collision,
};

type ShapeOrigin<'a> = (&'a str, &'a Range<usize>);
#[derive(Clone)]
pub(super) enum MemberTargetFailure {
    Unresolved(String),
    Rejected,
}

pub(super) type Resolution<'a> = (
    Model,
    Vec<(&'a str, Aggregate<'a>)>,
    crate::entity::Locations,
    Vec<Candidate<'a>>,
    HashMap<String, Rejections>,
);

pub(super) struct Resolver<'a: 'p, 'd, 'p> {
    declarations: &'d Declarations<'a>,
    folded_ids: HashMap<String, String>,
    origins: BTreeMap<String, ShapeOrigin<'a>>,
    model: Model,
    ordered: Vec<(&'a str, Aggregate<'a>)>,
    pub(super) member_target_failures: BTreeMap<String, MemberTargetFailure>,
    pub(super) rejected_overrides: HashSet<String>,
    entities: crate::entity::Locations,
    resource_repeats: HashMap<&'d str, HashMap<usize, ResolvedShape>>,
    exclusions: &'d mixins::Exclusions,
    cyclic_parents: HashSet<&'p str>,
    repeats: Vec<Candidate<'a>>,
    has_repeats: bool,
    rejections: HashMap<String, Rejections>,
    parents: &'d mixins::Parents<'p>,
    pub(super) candidates: crate::binding::Candidates<'p>,
}

impl<'a: 'p, 'd, 'p> Resolver<'a, 'd, 'p> {
    pub(super) fn new(
        declarations: &'d Declarations<'a>,
        folded_ids: HashMap<String, String>,
        (states, files): (
            &[crate::FileState<'_>],
            &[(&str, &rusty_smithy_ast::Document)],
        ),
        parents: &'d mixins::Parents<'p>,
        exclusions: &'d mixins::Exclusions,
        use_local: bool,
    ) -> Self {
        let mut entities = crate::entity::Locations::default();
        let mut shapes = BTreeMap::new();
        let mut resource_repeats = HashMap::<_, HashMap<_, _>>::new();
        for (id, declaration) in declarations {
            if let ShapeKind::Resource(properties) = &declaration.shape.kind {
                let resource = entities.resolve(
                    id,
                    declaration.source,
                    states[declaration.file_index].scope(),
                    declarations,
                    properties,
                    false,
                );
                drop(shapes.insert(id.clone(), resource));
            }
            for (&file, shape) in declaration.repeats.iter().filter(|_| use_local) {
                if let ShapeKind::Resource(properties) = &shape.kind {
                    let resource = crate::entity::Locations::default().resolve(
                        id,
                        files[file].0,
                        states[file].scope(),
                        declarations,
                        properties,
                        false,
                    );
                    drop(
                        resource_repeats
                            .entry(id.as_str())
                            .or_default()
                            .insert(file, resource),
                    );
                }
            }
        }
        Self {
            declarations,
            folded_ids,
            origins: BTreeMap::new(),
            model: Model {
                shapes,
                metadata: BTreeMap::new(),
                traits: BTreeMap::new(),
            },
            ordered: Vec::new(),
            member_target_failures: BTreeMap::new(),
            rejected_overrides: HashSet::new(),
            entities,
            resource_repeats,
            exclusions,
            cyclic_parents: mixins::cyclic_parent_ids(parents),
            repeats: Vec::new(),
            has_repeats: declarations.values().any(|d| !d.repeats.is_empty()),
            rejections: HashMap::new(),
            parents,
            candidates: HashSet::new(),
        }
    }

    pub(super) fn finish(self) -> Resolution<'a> {
        (
            self.model,
            self.ordered,
            self.entities,
            self.repeats,
            self.rejections,
        )
    }

    pub(super) fn resolve_shape(
        &mut self,
        file: &FileResolver<'_, 'a>,
        id: String,
        shape: &'a Shape,
        io_uses: &mut operation::IoUses,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let first = self
            .declarations
            .get(&id)
            .is_some_and(|d| d.is_first(file.file_index, shape));
        let mut locations = crate::entity::Locations::default();
        let parents = if first {
            Vec::new()
        } else {
            file.state.scope().parents(shape, self.declarations)
        };
        let (fields, mut aggregate, mut rejections) =
            self.resolve_members(file, &id, shape, (!first).then_some(&parents), diagnostics);
        aggregate.file_index = file.file_index;
        let definition = match &shape.kind {
            ShapeKind::Resource(_) if first => {
                aggregate.definition = Some((id, Origin::Named(NamedOrigin::new(shape))));
                self.ordered.push((file.source, aggregate));
                return;
            }
            ShapeKind::Service(properties) | ShapeKind::Resource(properties) => (if first {
                &mut self.entities
            } else {
                &mut locations
            })
            .resolve(
                &id,
                file.source,
                file.state.scope(),
                self.declarations,
                properties,
                matches!(shape.kind, ShapeKind::Service(_)),
            ),
            ShapeKind::Operation { properties, .. } => {
                ResolvedShape::Operation(operation::resolve(
                    &id,
                    properties,
                    file,
                    (first, io_uses),
                    &mut rejections.errors,
                    &mut |id, shape, diagnostics| {
                        self.resolve_shape(
                            file,
                            id,
                            shape,
                            &mut operation::IoUses::default(),
                            diagnostics,
                        );
                    },
                    diagnostics,
                ))
            }
            ShapeKind::Simple(kind) => ResolvedShape::Simple(*kind),
            ShapeKind::Enum { kind, .. } => ResolvedShape::Enum(*kind, fields),
            ShapeKind::Structure { .. } => ResolvedShape::Structure(fields),
            ShapeKind::List { .. } => ResolvedShape::List(fields),
            ShapeKind::Map { .. } => ResolvedShape::Map(fields),
            ShapeKind::Union { .. } => ResolvedShape::Union(fields),
        };
        // Reconciliation checks repeats after composition. Keep their inline
        // descendants in the ordinary aggregate traversal.
        if !first && is_indexed_declaration(self.declarations.get(&id), file.file_index, shape) {
            self.repeats.push(Candidate {
                rejections,
                id,
                source: file.source,
                file_index: file.file_index,
                shape,
                definition,
                parents,
                locations,
            });
        } else if first && let Entry::Vacant(entry) = self.model.shapes.entry(id) {
            if rejections != Rejections::default() {
                drop(self.rejections.insert(entry.key().clone(), rejections));
            }
            aggregate.definition =
                Some((entry.key().clone(), Origin::Named(NamedOrigin::new(shape))));
            let _ = entry.insert(definition);
        }
        self.ordered.push((file.source, aggregate));
    }

    fn repeated_inherited_names(
        &self,
        file: &FileResolver<'_, 'a>,
        id: &str,
        shape: &Shape,
        parents: &[String],
    ) -> (HashSet<&'a str>, bool) {
        let edges = mixins::distinct(parents, |p| self.cyclic_parents.contains(p));
        mixins::inherited_names(&edges, self.declarations, |parent, kind| {
            mixins::parent_status(
                id,
                shape.kind.keyword(),
                parent,
                kind,
                file.traits.get(parent),
                self.exclusions,
            )
        })
    }

    fn record_member_target_failure(
        &mut self,
        id: &str,
        member: &Member,
        (failure, diagnostic): (Option<MemberTargetFailure>, Option<&Diagnostic>),
    ) {
        let failure = failure.or_else(|| match diagnostic.map(|d| &d.kind) {
            Some(DiagnosticKind::UnknownTarget(missing)) => {
                Some(MemberTargetFailure::Unresolved(missing.clone()))
            }
            Some(
                DiagnosticKind::InvalidMemberTarget(_)
                | DiagnosticKind::TraitTarget(_)
                | DiagnosticKind::MixinTarget(_),
            ) => Some(MemberTargetFailure::Rejected),
            _ => None,
        });
        if let Some(failure) = failure
            && !(matches!(failure, MemberTargetFailure::Unresolved(_))
                && matches!(member.target, Target::List { .. } | Target::Map { .. }))
        {
            let _ = self
                .member_target_failures
                .entry(format!("{id}${}", member.name.value))
                .or_insert(failure);
        }
    }

    fn resolve_members(
        &mut self,
        file: &FileResolver<'_, 'a>,
        id: &str,
        shape: &'a Shape,
        parents: Option<&[String]>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> (Vec<ResolvedMember>, Aggregate<'a>, Rejections) {
        let mut rejections = Rejections::default();
        let members = shape.kind.members();
        let mut fields = Vec::with_capacity(members.len());
        let mut aggregate = Aggregate::default();
        let indexed = is_indexed_declaration(self.declarations.get(id), file.file_index, shape);
        let is_mixed = !shape.mixins.is_empty() && indexed;
        let repeat_names = parents
            .filter(|_| is_mixed && !members.is_empty())
            .map(|raw| self.repeated_inherited_names(file, id, shape, raw));
        let unknown = is_mixed
            && repeat_names.as_ref().map_or_else(
                || self.declarations[id].has_unknown_ancestor,
                |(_, unknown)| *unknown,
            );
        let mut local_names = HashMap::new();
        let binding = file.binding(shape, diagnostics);
        for (index, member) in members.iter().enumerate() {
            let name = member.name.value.as_str();
            let start = diagnostics.len();
            let inherited = is_mixed
                && repeat_names.as_ref().map_or_else(
                    || self.declarations[id].inherited.contains(name),
                    |(names, _)| names.contains(name),
                );
            let mut rejected_fields = Vec::new();
            let mut failure = None;
            let (target, rejected, inline) = if let Target::Elided(span) = &member.target {
                let result = file.elide(
                    &binding,
                    |id| {
                        self.resource_repeats
                            .get(id)
                            .and_then(|repeats| repeats.get(&file.file_index))
                            .or_else(|| self.model.shapes.get(id))
                    },
                    (name, span),
                    inherited || unknown,
                    |target| {
                        if parents.is_none()
                            && indexed
                            && !local_names.contains_key(name)
                            && let Some((&target, _)) = self.parents.get_key_value(target)
                        {
                            let _ = self.candidates.insert((id.to_owned(), name, target));
                        }
                    },
                    diagnostics,
                );
                let (target, rejected) = match result {
                    Elision::Resolved(id) => (id, false),
                    Elision::Inherited => (String::new(), false),
                    Elision::Ambiguous(fields) => {
                        if inherited && !local_names.contains_key(name) {
                            let _ = rejections.ambiguous.insert(name.to_owned());
                        }
                        rejected_fields = fields;
                        (String::new(), true)
                    }
                    Elision::Failed(fields) => {
                        rejected_fields = fields;
                        (String::new(), true)
                    }
                };
                (target, rejected, Aggregate::default())
            } else if matches!(member.target, Target::EnumValue(_))
                && !matches!(shape.kind, ShapeKind::Enum { .. })
            {
                // Preserve a malformed member without inventing a Unit edge.
                (String::new(), true, Aggregate::default())
            } else {
                self.resolve(file, &member.target, 0, &mut failure, diagnostics)
            };
            if parents.is_none() {
                self.record_member_target_failure(id, member, (failure, diagnostics.get(start)));
            }
            aggregate.add_inline(index, inline);
            // A caller-edited AST may repeat a local declaration. Diagnose it
            // before expansion can fold both declarations into one override.
            if (is_mixed || parents.is_some())
                && let Some(previous) = local_names.insert(name, &member.name.span)
            {
                let error = repeated_member_error(id, file.source, &member.name, previous);
                diagnostics.push(error);
                if is_mixed {
                    continue;
                }
            }
            if rejected && self.has_repeats {
                rejections.record_member(name, &member.target, file, rejected_fields);
            }
            if rejected && inherited && parents.is_none() {
                let _ = self.rejected_overrides.insert(format!("{id}${name}"));
            }
            fields.push(ResolvedMember {
                name: member.name.value.clone(),
                target,
            });
        }
        (fields, aggregate, rejections)
    }

    fn reserve(
        &mut self,
        id: &str,
        file: &FileResolver<'_, 'a>,
        span: &'a Range<usize>,
    ) -> Option<Diagnostic> {
        let previous =
            if self.declarations.contains_key(id) || crate::prelude::is_reserved_declaration(id) {
                id.to_owned()
            } else if let Some(previous) = root_case_collision(id, &mut self.folded_ids) {
                previous
            } else {
                let _ = self.origins.insert(id.to_owned(), (file.source, span));
                return None;
            };
        let related = self
            .declarations
            .get(&previous)
            .map(|d| (d.source, &d.shape.name.span))
            .or_else(|| self.origins.get(&previous).copied());
        Some(Diagnostic {
            kind: DiagnosticKind::DuplicateShape(id.to_owned()),
            primary: SourceRange::new(file.source, span),
            related: related.map(|(file, original)| SourceRange::new(file, original)),
        })
    }

    fn resolve(
        &mut self,
        file: &FileResolver<'_, 'a>,
        target: &'a Target,
        depth: usize,
        failure: &mut Option<MemberTargetFailure>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> (String, bool, Aggregate<'a>) {
        let mut aggregate = Aggregate::default();
        let (first, second, span) = match target {
            Target::Elided(span) => {
                diagnostics.push(Diagnostic {
                    kind: DiagnosticKind::NestedElision,
                    primary: SourceRange::new(file.source, span),
                    related: None,
                });
                return (String::new(), true, aggregate);
            }
            Target::EnumValue(_) => return (UNIT.into(), false, aggregate),
            Target::Absolute(text) | Target::Relative(text) => {
                return match file.resolve_member_target(
                    text,
                    matches!(target, Target::Absolute(_)),
                    depth != 0,
                    diagnostics,
                ) {
                    Ok(id) => (id, false, aggregate),
                    Err(reason) => {
                        let _ = failure.get_or_insert(reason);
                        (String::new(), true, aggregate)
                    }
                };
            }
            Target::List { span, .. } | Target::Map { span, .. } if depth >= MAX_INLINE_DEPTH => {
                diagnostics.push(Diagnostic {
                    kind: DiagnosticKind::InlineDepthExceeded,
                    primary: SourceRange::new(file.source, span),
                    related: None,
                });
                return (String::new(), true, aggregate);
            }
            Target::List { member, span } => (("member", member), None, span),
            Target::Map { key, value, span } => (("key", key), Some(("value", value)), span),
        };
        let mut complete = true;
        let mut members = Vec::with_capacity(1 + usize::from(second.is_some()));
        for (index, (name, child)) in std::iter::once(first).chain(second).enumerate() {
            let (id, rejected, inline) = self.resolve(file, child, depth + 1, failure, diagnostics);
            aggregate.add_inline(index, inline);
            complete &= !rejected;
            members.push(ResolvedMember {
                name: name.into(),
                target: id,
            });
        }
        let shape = if second.is_some() {
            ResolvedShape::Map(members)
        } else {
            ResolvedShape::List(members)
        };
        let id = synthetic_id(file.state.namespace, &shape);
        if complete {
            if self.origins.contains_key(&id) {
                if second.is_some() {
                    aggregate.definition = Some((
                        id.clone(),
                        Origin::Inline {
                            target,
                            span,
                            rejected: None,
                            reused: true,
                        },
                    ));
                }
                return (id, false, aggregate);
            }
            if let Some(diagnostic) = self.reserve(&id, file, span) {
                diagnostics.push(diagnostic);
                complete = false;
            }
        }
        let rejected = if complete {
            let _previous_shape = self.model.shapes.insert(id.clone(), shape);
            let _previous = self.model.traits.entry(id.clone()).or_default().insert(
                "smithy.api#synthetic".into(),
                MetadataValue::Object(BTreeMap::new()),
            );
            None
        } else {
            // Validate rejected collections without adding their edges to the graph.
            Some(shape)
        };
        let resolved = if complete { id.clone() } else { String::new() };
        aggregate.definition = Some((
            id,
            Origin::Inline {
                target,
                span,
                rejected,
                reused: false,
            },
        ));
        (resolved, !complete, aggregate)
    }
}

fn repeated_member_error(
    id: &str,
    source: &str,
    name: &SpannedText,
    previous: &Range<usize>,
) -> Diagnostic {
    let member_id = format!("{id}${}", name.value);
    Diagnostic {
        kind: DiagnosticKind::MemberCaseConflict(member_id.clone(), member_id),
        primary: SourceRange::new(source, &name.span),
        related: Some(SourceRange::new(source, previous)),
    }
}

// Escape punctuation and the escape character itself. `_t` only starts a
// target, so ordered tuples of absolute IDs have an unambiguous encoding.
fn synthetic_id(namespace: &str, shape: &ResolvedShape) -> String {
    let mut id = format!("{namespace}#_Synthetic{}", shape.keyword());
    for member in shape.members() {
        id.push_str("_t");
        for ch in member.target.chars() {
            match ch {
                '_' => id.push_str("__"),
                '.' => id.push_str("_d"),
                '#' => id.push_str("_h"),
                _ => id.push(ch),
            }
        }
    }
    id
}
