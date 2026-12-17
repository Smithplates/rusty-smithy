use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};
use std::ops::Range;

use rusty_smithy_ast::{MAX_INLINE_DEPTH, Shape, ShapeKind, Target};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, FileResolver, MetadataValue, Model, ResolvedMember,
    ResolvedShape, SourceRange, UNIT,
    aggregate::{Aggregate, NamedOrigin, Origin},
    binding::{Contribution, Contributions, Elision},
    is_indexed_declaration, operation, root_case_collision,
};

type ShapeOrigin<'a> = (&'a str, &'a Range<usize>);
pub(super) type Resolution<'a> = (
    Model,
    Vec<(&'a str, Aggregate<'a>)>,
    crate::entity::Locations,
);

pub(super) struct Resolver<'a: 'p, 'd, 'p> {
    declarations: &'d Declarations<'a>,
    folded_ids: HashMap<String, String>,
    origins: BTreeMap<String, ShapeOrigin<'a>>,
    model: Model,
    ordered: Vec<(&'a str, Aggregate<'a>)>,
    pub(super) overrides: crate::mixins::Overrides,
    entities: crate::entity::Locations,
    parents: &'d crate::mixins::Parents<'p>,
    pub(super) contributions: Contributions<'p>,
}

impl<'a: 'p, 'd, 'p> Resolver<'a, 'd, 'p> {
    pub(super) fn new(
        declarations: &'d Declarations<'a>,
        folded_ids: HashMap<String, String>,
        states: &[crate::FileState<'_>],
        parents: &'d crate::mixins::Parents<'p>,
    ) -> Self {
        let mut entities = crate::entity::Locations::default();
        let mut shapes = BTreeMap::new();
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
            overrides: crate::mixins::Overrides::default(),
            entities,
            parents,
            contributions: HashSet::new(),
        }
    }

    pub(super) fn finish(self) -> Resolution<'a> {
        (self.model, self.ordered, self.entities)
    }

    pub(super) fn resolve_shape(
        &mut self,
        file: &FileResolver<'_, 'a>,
        id: String,
        shape: &'a Shape,
        io_uses: &mut operation::IoUses,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let (fields, aggregate) = self.resolve_members(file, &id, shape, diagnostics);
        let definition = match &shape.kind {
            ShapeKind::Resource(_) => {
                let mut aggregate = aggregate;
                if is_indexed_declaration(self.declarations.get(&id), file.file_index, shape) {
                    aggregate.definition = Some((id, Origin::Named(NamedOrigin::new(shape))));
                }
                self.ordered.push((file.source, aggregate));
                return;
            }
            ShapeKind::Service(properties) => self.entities.resolve(
                &id,
                file.source,
                crate::Scope::File {
                    namespace: file.namespace,
                    imports: file.imports,
                },
                self.declarations,
                properties,
                true,
            ),
            ShapeKind::Operation { properties, .. } => {
                ResolvedShape::Operation(operation::resolve(
                    &id,
                    properties,
                    file,
                    io_uses,
                    &mut |id, shape, diagnostics| {
                        let (fields, aggregate) =
                            self.resolve_members(file, &id, shape, diagnostics);
                        self.insert_shape(
                            file,
                            id,
                            shape,
                            ResolvedShape::Structure(fields),
                            aggregate,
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
        self.insert_shape(file, id, shape, definition, aggregate);
    }

    fn insert_shape(
        &mut self,
        file: &FileResolver<'_, 'a>,
        id: String,
        shape: &'a Shape,
        definition: ResolvedShape,
        mut aggregate: Aggregate<'a>,
    ) {
        // Only the indexed named definition is checked. Keep inline descendants
        // of duplicates for diagnostics.
        if is_indexed_declaration(self.declarations.get(&id), file.file_index, shape)
            && let Entry::Vacant(entry) = self.model.shapes.entry(id)
        {
            aggregate.definition =
                Some((entry.key().clone(), Origin::Named(NamedOrigin::new(shape))));
            let _ = entry.insert(definition);
        }
        self.ordered.push((file.source, aggregate));
    }

    fn resolve_members(
        &mut self,
        file: &FileResolver<'_, 'a>,
        id: &str,
        shape: &'a Shape,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> (Vec<ResolvedMember>, Aggregate<'a>) {
        let members = shape.kind.members();
        let mut fields = Vec::with_capacity(members.len());
        let mut aggregate = Aggregate::default();
        let indexed = is_indexed_declaration(self.declarations.get(id), file.file_index, shape);
        let is_mixed = !shape.mixins.is_empty() && indexed;
        let mut local_names = HashSet::new();
        let binding = file.binding(shape, &self.model, diagnostics);
        for (index, member) in members.iter().enumerate() {
            let inherited = is_mixed
                && self.declarations[id]
                    .inherited
                    .contains(member.name.value.as_str());
            let parents = self.parents;
            let participate =
                |contributions: &mut Contributions<'p>, target: &str, foreign_resource: bool| {
                    if indexed
                        && !local_names.contains(member.name.value.as_str())
                        && let Some((&target, _)) = parents.get_key_value(target)
                    {
                        let _ = contributions.insert(Contribution::Target {
                            owner: id.to_owned(),
                            name: &member.name.value,
                            target,
                            crosses_namespace: foreign_resource
                                || crate::mixins::namespace(target) != file.namespace,
                        });
                    }
                };
            let (target, rejected, inline) = if let Target::Elided(span) = &member.target {
                let result = file.elide(
                    &binding,
                    &self.model,
                    (&member.name.value, span),
                    inherited || (is_mixed && self.declarations[id].has_unknown_ancestor),
                    |target, foreign| participate(&mut self.contributions, target, foreign),
                    diagnostics,
                );
                let (target, rejected) = match result {
                    Elision::Resolved(id) => (id, false),
                    Elision::Inherited => (String::new(), false),
                    Elision::Ambiguous => {
                        if inherited && !local_names.contains(member.name.value.as_str()) {
                            let _ = self
                                .overrides
                                .ambiguous
                                .entry(id.to_owned())
                                .or_default()
                                .insert(member.name.value.clone());
                        }
                        (String::new(), true)
                    }
                    Elision::Failed => (String::new(), true),
                };
                (target, rejected, Aggregate::default())
            } else if matches!(member.target, Target::EnumValue(_))
                && !matches!(shape.kind, ShapeKind::Enum { .. })
            {
                // Preserve a malformed member without inventing a Unit edge.
                (String::new(), true, Aggregate::default())
            } else {
                let (target, rejected, inline) = self.resolve(file, &member.target, 0, diagnostics);
                if !rejected {
                    participate(&mut self.contributions, &target, false);
                }
                (target, rejected, inline)
            };
            aggregate.add_inline(index, inline);
            // A caller-edited AST may repeat a local declaration. Diagnose it
            // before expansion can fold both declarations into one override.
            if is_mixed && !local_names.insert(member.name.value.as_str()) {
                let member_id = format!("{id}${}", member.name.value);
                diagnostics.push(Diagnostic {
                    kind: DiagnosticKind::MemberCaseConflict(member_id.clone(), member_id),
                    primary: SourceRange::new(file.source, &member.name.span),
                    related: None,
                });
                continue;
            }
            if rejected && inherited {
                let _ = self
                    .overrides
                    .rejected
                    .insert(format!("{id}${}", member.name.value));
            }
            fields.push(ResolvedMember {
                name: member.name.value.clone(),
                target,
            });
        }
        (fields, aggregate)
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
                let (id, rejected) = file.resolve_member_target(
                    text,
                    matches!(target, Target::Absolute(_)),
                    depth != 0,
                    diagnostics,
                );
                return (id, rejected, aggregate);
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
            let (id, rejected, inline) = self.resolve(file, child, depth + 1, diagnostics);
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
        let id = synthetic_id(file.namespace, &shape);
        if complete {
            if self.origins.contains_key(&id) {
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
            },
        ));
        (resolved, !complete, aggregate)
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
