use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};
use std::ops::Range;

use rusty_smithy_ast::{MAX_INLINE_DEPTH, Member, Shape, ShapeKind, SpannedText, Target};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, FileResolver, MetadataValue, Model, ResolvedMember,
    ResolvedShape, SourceRange, UNIT,
    aggregate::{Aggregate, NamedOrigin, Origin},
    binding::{Binding, Contribution, Contributions, Elision},
    is_indexed_declaration, mixins, operation,
    reconcile::{Candidate, Rejections},
    root_case_collision,
};

type ShapeOrigin<'a> = (&'a str, &'a Range<usize>);
#[derive(Clone)]
pub(super) enum MemberTargetFailure {
    Unresolved(String),
    /// A known data target rejected for visibility or dedicated I/O use.
    Restricted(String),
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
    alternate_files: HashSet<usize>,
    rejections: HashMap<String, Rejections>,
    parents: &'d mixins::Parents<'p>,
    pub(super) contributions: Contributions<'p>,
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
                ..Model::default()
            },
            ordered: Vec::with_capacity(declarations.len()),
            member_target_failures: BTreeMap::new(),
            rejected_overrides: HashSet::new(),
            entities,
            resource_repeats,
            exclusions,
            cyclic_parents: mixins::cyclic_parent_ids(parents),
            repeats: Vec::new(),
            has_repeats: declarations.values().any(|d| !d.repeats.is_empty()),
            alternate_files: if use_local {
                declarations
                    .values()
                    .flat_map(|d| d.repeats.keys().copied())
                    .collect()
            } else {
                HashSet::new()
            },
            rejections: HashMap::new(),
            parents,
            contributions: HashSet::new(),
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

    fn repeat_names(
        &self,
        file: &FileResolver<'_, 'a>,
        id: &str,
        shape: &Shape,
        raw: &[String],
    ) -> (HashSet<&'a str>, bool) {
        let status = |parent: &str, kind: &str| {
            mixins::parent_status(
                id,
                shape.kind.keyword(),
                parent,
                kind,
                file.traits.get(parent),
                self.exclusions,
            )
        };
        if let Some(index) = file
            .local_file
            .filter(|file| self.alternate_files.contains(file))
        {
            let mut names = HashSet::new();
            let mut unknown = false;
            let mut seen = HashSet::from([id.to_owned()]);
            let mut pending = raw.to_vec();
            while let Some(parent) = pending.pop() {
                if !seen.insert(parent.clone()) || self.cyclic_parents.contains(parent.as_str()) {
                    continue;
                }
                let Some(base) = self.declarations.get(&parent) else {
                    unknown |= !crate::is_prelude_id(&parent);
                    continue;
                };
                let definition = base.shape_for(Some(index));
                match status(&parent, definition.kind.keyword()) {
                    mixins::ParentStatus::Rejected => {}
                    mixins::ParentStatus::Unresolved => unknown = true,
                    mixins::ParentStatus::Accepted => {
                        if base.in_file(index).is_some() {
                            names.extend(
                                definition
                                    .kind
                                    .members()
                                    .iter()
                                    .map(|m| m.name.value.as_str()),
                            );
                            pending
                                .extend(file.state.scope().parents(definition, self.declarations));
                        } else {
                            unknown |= base.has_unknown_ancestor;
                            names.extend(base.inherited.iter().copied());
                            names.extend(base.members.keys().copied());
                        }
                    }
                }
            }
            (names, unknown)
        } else {
            let edges = mixins::distinct(raw, |p| self.cyclic_parents.contains(p));
            mixins::inherited_names(&edges, self.declarations, status)
        }
    }

    fn record_member_target_failure(
        &mut self,
        id: &str,
        member: &Member,
        (failure, diagnostic): (Option<MemberTargetFailure>, Option<&Diagnostic>),
        rejected_fields: &[String],
    ) {
        let failure = failure.or_else(|| {
            match (&member.target, rejected_fields, diagnostic.map(|d| &d.kind)) {
                (Target::Elided(_), fields @ [_, ..], _) => {
                    // Only undeclared suppliers can still provide the endpoint.
                    let mut unresolved = fields.iter().filter(|provider| {
                        !self.declarations.contains_key(provider.as_str())
                            && !crate::is_prelude_id(provider)
                    });
                    match unresolved.next() {
                        None => Some(MemberTargetFailure::Rejected),
                        Some(provider) if unresolved.all(|other| other == provider) => {
                            Some(MemberTargetFailure::Unresolved(provider.clone()))
                        }
                        Some(_) => None,
                    }
                }
                (_, _, Some(DiagnosticKind::UnknownTarget(missing))) => {
                    Some(MemberTargetFailure::Unresolved(missing.clone()))
                }
                (
                    _,
                    _,
                    Some(
                        DiagnosticKind::InvalidMemberTarget(_)
                        | DiagnosticKind::TraitTarget(_)
                        | DiagnosticKind::MixinTarget(_),
                    ),
                ) => Some(MemberTargetFailure::Rejected),
                _ => None,
            }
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

    fn elided_member(
        &mut self,
        id: &str,
        name: &str,
        first: bool,
        result: Elision,
    ) -> (String, bool, Vec<String>) {
        match result {
            Elision::Resolved(target) => {
                if first {
                    let _ = self.model.resource_elisions.insert(format!("{id}${name}"));
                }
                (target, false, Vec::new())
            }
            Elision::Inherited => (String::new(), false, Vec::new()),
            Elision::Rejected => (String::new(), true, Vec::new()),
            Elision::Ambiguous(fields) | Elision::Failed(fields) => (String::new(), true, fields),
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
        let repeat_names = self.occurrence_names(file, id, shape, parents, is_mixed);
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
            let graph = (parents.is_none() && indexed && !local_names.contains_key(name))
                .then_some(self.parents);
            let contribution = member_target_contribution(graph, (id, name, file.state.namespace));
            let mut rejected_fields = Vec::new();
            let mut failure = None;
            let (target, rejected, inline) = if let Target::Elided(span) = &member.target {
                let result = self.resolve_elision(
                    file,
                    &binding,
                    (name, span),
                    inherited || unknown,
                    contribution,
                    diagnostics,
                );
                if matches!(result, Elision::Rejected) {
                    failure = Some(MemberTargetFailure::Rejected);
                }
                if matches!(result, Elision::Ambiguous(_))
                    && inherited
                    && !local_names.contains_key(name)
                {
                    let _ = rejections.ambiguous.insert(name.to_owned());
                }
                let (target, rejected, fields) =
                    self.elided_member(id, name, parents.is_none(), result);
                rejected_fields = fields;
                (target, rejected, Aggregate::default())
            } else if matches!(member.target, Target::EnumValue(_))
                && !matches!(shape.kind, ShapeKind::Enum { .. })
            {
                // Preserve a malformed member without inventing a Unit edge.
                (String::new(), true, Aggregate::default())
            } else {
                let (target, rejected, inline) = self.resolve(
                    file,
                    &member.target,
                    0,
                    crate::aggregate::is_map_key(shape.kind.keyword(), name),
                    &mut failure,
                    diagnostics,
                );
                if !rejected {
                    self.contributions.extend(contribution(&target, false));
                }
                (target, rejected, inline)
            };
            if parents.is_none() && !local_names.contains_key(name) {
                self.record_member_target_failure(
                    id,
                    member,
                    (failure, diagnostics.get(start)),
                    &rejected_fields,
                );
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

    fn resolve_elision(
        &mut self,
        file: &FileResolver<'_, 'a>,
        binding: &Binding<'_>,
        member: (&str, &Range<usize>),
        inherited: bool,
        contribution: impl Fn(&str, bool) -> Option<Contribution<'p>>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Elision {
        file.elide(
            binding,
            |id| {
                self.resource_repeats
                    .get(id)
                    .and_then(|repeats| repeats.get(&file.file_index))
                    .or_else(|| self.model.shapes.get(id))
            },
            member,
            inherited,
            |target, foreign| self.contributions.extend(contribution(target, foreign)),
            diagnostics,
        )
    }

    fn occurrence_names(
        &self,
        file: &FileResolver<'_, 'a>,
        id: &str,
        shape: &Shape,
        parents: Option<&[String]>,
        is_mixed: bool,
    ) -> Option<(HashSet<&'a str>, bool)> {
        if !is_mixed || shape.kind.members().is_empty() {
            return None;
        }
        if self.alternate_files.contains(&file.file_index) {
            let raw = file.state.scope().parents(shape, self.declarations);
            return Some(self.repeat_names(file, id, shape, &raw));
        }
        parents.map(|raw| self.repeat_names(file, id, shape, raw))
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
        is_map_key: bool,
        failure: &mut Option<MemberTargetFailure>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> (String, bool, Aggregate<'a>) {
        let mut aggregate = Aggregate::default();
        let mut reject = |kind, span: &Range<usize>| {
            *failure = Some(MemberTargetFailure::Rejected);
            diagnostics.push(Diagnostic {
                kind,
                primary: SourceRange::new(file.source, span),
                related: None,
            });
            (String::new(), true, Aggregate::default())
        };
        let (first, second, span) = match target {
            Target::Elided(span) => return reject(DiagnosticKind::NestedElision, span),
            Target::EnumValue(_) => return (UNIT.into(), false, aggregate),
            Target::Absolute(text) | Target::Relative(text) => {
                return match file.resolve_member_target(
                    text,
                    (matches!(target, Target::Absolute(_)), depth != 0),
                    is_map_key,
                    diagnostics,
                ) {
                    Ok(id) => (id, false, aggregate),
                    Err(reason) => {
                        if matches!(reason, MemberTargetFailure::Rejected) || failure.is_none() {
                            *failure = Some(reason);
                        }
                        (String::new(), true, aggregate)
                    }
                };
            }
            Target::List { span, .. } | Target::Map { span, .. } if depth >= MAX_INLINE_DEPTH => {
                return reject(DiagnosticKind::InlineDepthExceeded, span);
            }
            Target::List { member, span } => (("member", member), None, span),
            Target::Map { key, value, span } => (("key", key), Some(("value", value)), span),
        };
        let mut complete = true;
        let mut members = Vec::with_capacity(1 + usize::from(second.is_some()));
        for (index, (name, child)) in std::iter::once(first).chain(second).enumerate() {
            let (id, rejected, inline) =
                self.resolve(file, child, depth + 1, name == "key", failure, diagnostics);
            aggregate.add_inline(index, inline);
            complete &= !rejected;
            members.push(ResolvedMember {
                name: name.into(),
                target: id,
            });
        }
        let value = members.get(1).map(|member| member.target.as_str());
        let id = inline_collection_id(file.state.namespace, &members[0].target, value);
        let shape = if second.is_some() {
            ResolvedShape::Map(members)
        } else {
            ResolvedShape::List(members)
        };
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
                *failure = Some(MemberTargetFailure::Rejected);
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

fn member_target_contribution<'s, 'p: 's>(
    parents: Option<&'s mixins::Parents<'p>>,
    (owner, name, namespace): (&'s str, &'p str, &'s str),
) -> impl Fn(&str, bool) -> Option<Contribution<'p>> + 's {
    move |target, foreign_resource| {
        let (&target, _) = parents?.get_key_value(target)?;
        Some(Contribution::Target {
            owner: owner.to_owned(),
            name,
            target,
            crosses_namespace: foreign_resource || mixins::namespace(target) != namespace,
        })
    }
}

/// Predict the ID assembly reserves for `[first]` or `{first: value}` given
/// absolute targets. The generated spelling can change between releases.
#[must_use]
pub fn inline_collection_id(namespace: &str, first: &str, value: Option<&str>) -> String {
    let kind = if value.is_some() { "map" } else { "list" };
    let mut id = format!("{namespace}#_Synthetic{kind}");
    // Escape punctuation and the escape character so `_t` only starts a target.
    for target in std::iter::once(first).chain(value) {
        id.push_str("_t");
        for ch in target.chars() {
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
