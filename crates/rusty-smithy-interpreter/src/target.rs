use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};
use std::ops::Range;

use rusty_smithy_ast::{MAX_INLINE_DEPTH, Shape, SpannedText, Target};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, ImportBinding, MetadataValue, Model,
    ResolvedMember, ResolvedShape, RootKind, Scope, ShapeId, SourceRange, UNIT,
    aggregate::{Aggregate, Origin},
    lookup_root, operation,
};

pub(super) enum MemberTarget {
    Resolved(String),
    Inherited,
    // The private ID, if reported, suppresses a repeat on the same inherited target.
    Failed(Option<String>),
}

pub(super) struct Resolver<'a, 'd> {
    pub declarations: &'d Declarations<'a>,
    pub unknown_mixin_ancestors: Option<&'d HashSet<&'d str>>,
    pub failed_member_targets: HashMap<String, HashMap<&'a str, Option<String>>>,
    pub model: Model,
}

impl<'a, 'd> Resolver<'a, 'd> {
    pub(super) fn new(declarations: &'d Declarations<'a>, model: Model) -> Self {
        Self {
            declarations,
            model,
            unknown_mixin_ancestors: None,
            failed_member_targets: HashMap::new(),
        }
    }

    fn resolve_leaf<E>(
        &self,
        (source, owner): (&str, &str),
        namespace: &str,
        imports: &BTreeMap<&str, ImportBinding<'_>>,
        text: &SpannedText,
        is_inline: bool,
        emit: &mut Emit<'_, E>,
    ) -> Result<MemberTarget, E> {
        let scope = Scope::File { namespace, imports };
        let (id, binding) = ShapeId::split(&text.value).resolve(scope, self.declarations);
        let root = binding.map_or_else(
            || lookup_root(&id, namespace, self.declarations),
            |import| import.kind,
        );
        let keyword = self.declarations.get(&id).map(|d| d.shape.kind.keyword());
        let Err(kind) = self.model.check_member_target(&id, root, keyword) else {
            if self.model.is_private_target(&id, owner) {
                emit(private_target_diagnostic(
                    self.declarations,
                    &id,
                    source,
                    &text.span,
                ))?;
                return Ok(MemberTarget::Failed(Some(id)));
            }
            return Ok(MemberTarget::Resolved(id));
        };
        emit(Diagnostic {
            kind,
            primary: SourceRange::new(source, &text.span),
            related: binding.map(|import| SourceRange::new(source, &import.target.span)),
        })?;
        // Keep declared IDs for mixin comparisons and later edge checks. Unknown
        // targets can still recover from an inherited declaration.
        if !is_inline && root.is_some() {
            Ok(MemberTarget::Resolved(id))
        } else {
            Ok(MemberTarget::Failed(None))
        }
    }

    pub(super) fn resolve_members<E>(
        &mut self,
        source: &'a str,
        namespace: &str,
        imports: &BTreeMap<&str, ImportBinding<'_>>,
        shape: &'a Shape,
        id: &str,
        emit: &mut Emit<'_, E>,
    ) -> Result<(Vec<ResolvedMember>, Aggregate<'a>), E> {
        let mut aggregate = Aggregate::default();
        let scope = Scope::File { namespace, imports };
        let binding = crate::binding::Binding::resolve(
            shape,
            id,
            source,
            scope,
            self.declarations,
            &self.model,
            emit,
        )?;
        let members = shape.kind.members();
        let has_unknown_mixin = self
            .unknown_mixin_ancestors
            .is_some_and(|ancestors| ancestors.contains(id));
        let mut fields = Vec::with_capacity(members.len());
        let declaration = self.declarations.get(id);
        for (index, member) in members.iter().enumerate() {
            let name = member.name.value.as_str();
            let inherited = declaration.is_some_and(|d| d.inherited.contains_key(name));
            let target = if let Target::Elided(span) = &member.target {
                binding.target(
                    self,
                    id,
                    name,
                    inherited || has_unknown_mixin,
                    (source, span),
                    emit,
                )?
            } else {
                let (target, inline) =
                    self.resolve((source, id), namespace, imports, &member.target, 0, emit)?;
                aggregate.add_inline(index, inline);
                target
            };
            let target = match target {
                MemberTarget::Resolved(target) => target,
                MemberTarget::Inherited if inherited => continue,
                MemberTarget::Failed(private_target) if inherited => {
                    if self.unknown_mixin_ancestors.is_some()
                        && declaration.is_some_and(|d| std::ptr::eq(d.shape, shape))
                    {
                        drop(
                            self.failed_member_targets
                                .entry(id.into())
                                .or_default()
                                .insert(name, private_target),
                        );
                    }
                    if matches!(member.target, Target::Elided(_)) {
                        // Recover the slot from a mixin without replacing its origin.
                        continue;
                    }
                    String::new()
                }
                MemberTarget::Inherited | MemberTarget::Failed(_) => String::new(),
            };
            fields.push(ResolvedMember {
                name: member.name.value.clone(),
                // Keep positions for later diagnostics when resolution failed.
                target,
            });
        }
        Ok((fields, aggregate))
    }

    fn resolve<E>(
        &mut self,
        consumer: (&'a str, &str),
        namespace: &str,
        imports: &BTreeMap<&str, ImportBinding<'_>>,
        target: &'a Target,
        depth: usize,
        emit: &mut Emit<'_, E>,
    ) -> Result<(MemberTarget, Aggregate<'a>), E> {
        let (source, _) = consumer;
        let mut aggregate = Aggregate::default();
        let span = match target {
            Target::Elided(span) => {
                emit(Diagnostic {
                    kind: DiagnosticKind::NestedElision,
                    primary: SourceRange::new(source, span),
                    related: None,
                })?;
                return Ok((MemberTarget::Failed(None), aggregate));
            }
            Target::EnumValue(_) => return Ok((MemberTarget::Resolved(UNIT.into()), aggregate)),
            Target::Absolute(text) | Target::Relative(text) => {
                let id = self.resolve_leaf(consumer, namespace, imports, text, depth > 0, emit)?;
                return Ok((id, aggregate));
            }
            Target::List { span, .. } | Target::Map { span, .. } if depth >= MAX_INLINE_DEPTH => {
                emit(Diagnostic {
                    kind: DiagnosticKind::InlineDepthExceeded,
                    primary: SourceRange::new(source, span),
                    related: None,
                })?;
                return Ok((MemberTarget::Failed(None), aggregate));
            }
            Target::List { span, .. } | Target::Map { span, .. } => span,
        };
        let mut complete = true;
        let Some(shape) = inline_shape(target, |index, child| {
            let (id, inline) =
                self.resolve(consumer, namespace, imports, child, depth + 1, emit)?;
            aggregate.add_inline(index, inline);
            if let MemberTarget::Resolved(id) = id {
                Ok::<_, E>(Some(id))
            } else {
                complete = false;
                Ok(Some(String::new()))
            }
        })?
        else {
            return Ok((MemberTarget::Failed(None), aggregate));
        };
        let id = synthetic_id(namespace, &shape);
        if !complete {
            // Validate resolved siblings without letting an incomplete shape into the graph.
            aggregate.definition = Some((
                id,
                Origin::Inline {
                    target,
                    span,
                    incomplete: Some(shape),
                },
            ));
            return Ok((MemberTarget::Failed(None), aggregate));
        }
        if let Some(declaration) = self.declarations.get(&id) {
            emit(Diagnostic {
                kind: DiagnosticKind::DuplicateShape(id),
                primary: SourceRange::new(source, span),
                related: Some(SourceRange::new(
                    declaration.source,
                    &declaration.shape.name.span,
                )),
            })?;
            return Ok((MemberTarget::Failed(None), aggregate));
        }
        if let Entry::Vacant(entry) = self.model.shapes.entry(id.clone()) {
            let _ = entry.insert(shape);
            aggregate.definition = Some((
                id.clone(),
                Origin::Inline {
                    target,
                    span,
                    incomplete: None,
                },
            ));
            let _previous = self.model.traits.entry(id.clone()).or_default().insert(
                "smithy.api#synthetic".into(),
                MetadataValue::Object(BTreeMap::new()),
            );
        }
        Ok((MemberTarget::Resolved(id), aggregate))
    }
}

pub(super) fn private_target_diagnostic(
    declarations: &Declarations<'_>,
    id: &str,
    source: &str,
    span: &Range<usize>,
) -> Diagnostic {
    Diagnostic {
        kind: DiagnosticKind::PrivateTarget(id.into()),
        primary: SourceRange::new(source, span),
        related: declarations
            .get(id)
            .map(|target| SourceRange::new(target.source, &target.shape.name.span)),
    }
}

impl Model {
    // The resolver has declarations, while later checks have effective shapes.
    pub(super) fn check_member_target(
        &self,
        id: &str,
        root: Option<RootKind>,
        keyword: Option<&str>,
    ) -> Result<(), DiagnosticKind> {
        if matches!(root, Some(RootKind::Trait)) || self.has_trait_definition(id) {
            Err(DiagnosticKind::TraitTarget(id.into()))
        } else if self.is_mixin(id) {
            Err(DiagnosticKind::MixinTarget(id.into()))
        } else if root.is_none() {
            Err(DiagnosticKind::UnknownTarget(id.into()))
        } else if matches!(keyword, Some("operation" | "service" | "resource"))
            || operation::is_io(self.traits.get(id))
        {
            Err(DiagnosticKind::InvalidMemberTarget(id.into()))
        } else {
            Ok(())
        }
    }
}

fn inline_shape<'a, E>(
    target: &'a Target,
    mut resolve: impl FnMut(usize, &'a Target) -> Result<Option<String>, E>,
) -> Result<Option<ResolvedShape>, E> {
    Ok(match target {
        Target::List { member, .. } => resolve(0, member)?.map(|target| {
            ResolvedShape::List(vec![ResolvedMember {
                name: "member".into(),
                target,
            }])
        }),
        Target::Map { key, value, .. } => {
            let key = resolve(0, key)?;
            let value = resolve(1, value)?;
            key.zip(value).map(|(key, value)| {
                ResolvedShape::Map(vec![
                    ResolvedMember {
                        name: "key".into(),
                        target: key,
                    },
                    ResolvedMember {
                        name: "value".into(),
                        target: value,
                    },
                ])
            })
        }
        _ => None,
    })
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
