use std::collections::{BTreeMap, btree_map::Entry};

use rusty_smithy_ast::{MAX_INLINE_DEPTH, Member, SpannedText, Target};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, ImportBinding, MetadataValue, Model,
    ResolvedMember, ResolvedShape, RootKind, Scope, ShapeId, SourceRange, UNIT,
    aggregate::{Aggregate, Origin},
    lookup_root, operation,
};

pub(super) struct Resolver<'a, 'd> {
    pub declarations: &'d Declarations<'a>,
    pub model: Model,
}

impl<'a> Resolver<'a, '_> {
    fn resolve_leaf<E>(
        &self,
        source: &str,
        namespace: &str,
        imports: &BTreeMap<&str, ImportBinding<'_>>,
        text: &SpannedText,
        is_inline: bool,
        emit: &mut Emit<'_, E>,
    ) -> Result<Option<String>, E> {
        let scope = Scope::File { namespace, imports };
        let (id, binding) = ShapeId::split(&text.value).resolve(scope, self.declarations);
        let root = binding.map_or_else(
            || lookup_root(&id, namespace, self.declarations),
            |import| import.kind,
        );
        let keyword = self.declarations.get(&id).map(|d| d.shape.kind.keyword());
        let Err(kind) = self.model.check_member_target(&id, root, keyword) else {
            return Ok(Some(id));
        };
        emit(Diagnostic {
            kind,
            primary: SourceRange::new(source, &text.span),
            related: binding.map(|import| SourceRange::new(source, &import.target.span)),
        })?;
        // Keep named edges for later diagnostics without interning invalid collections.
        Ok((!is_inline).then_some(id))
    }

    pub(super) fn resolve_members<E>(
        &mut self,
        source: &'a str,
        namespace: &str,
        imports: &BTreeMap<&str, ImportBinding<'_>>,
        members: &'a [Member],
        emit: &mut Emit<'_, E>,
    ) -> Result<(Vec<ResolvedMember>, Aggregate<'a>), E> {
        let mut fields = Vec::with_capacity(members.len());
        let mut aggregate = Aggregate::default();
        for (index, member) in members.iter().enumerate() {
            let (target, inline) =
                self.resolve(source, namespace, imports, &member.target, 0, emit)?;
            aggregate.add_inline(index, inline);
            fields.push(ResolvedMember {
                name: member.name.value.clone(),
                // Keep positions for later diagnostics when resolution failed.
                target: target.unwrap_or_default(),
            });
        }
        Ok((fields, aggregate))
    }

    fn resolve<E>(
        &mut self,
        source: &'a str,
        namespace: &str,
        imports: &BTreeMap<&str, ImportBinding<'_>>,
        target: &'a Target,
        depth: usize,
        emit: &mut Emit<'_, E>,
    ) -> Result<(Option<String>, Aggregate<'a>), E> {
        let mut aggregate = Aggregate::default();
        let span = match target {
            Target::EnumValue(_) => return Ok((Some(UNIT.into()), aggregate)),
            Target::Absolute(text) | Target::Relative(text) => {
                let id = self.resolve_leaf(source, namespace, imports, text, depth > 0, emit)?;
                return Ok((id, aggregate));
            }
            Target::List { span, .. } | Target::Map { span, .. } if depth >= MAX_INLINE_DEPTH => {
                emit(Diagnostic {
                    kind: DiagnosticKind::InlineDepthExceeded,
                    primary: SourceRange::new(source, span),
                    related: None,
                })?;
                return Ok((None, aggregate));
            }
            Target::List { span, .. } | Target::Map { span, .. } => span,
        };
        let mut complete = true;
        let Some(shape) = inline_shape(target, |index, child| {
            let (id, inline) = self.resolve(source, namespace, imports, child, depth + 1, emit)?;
            aggregate.add_inline(index, inline);
            complete &= id.is_some();
            Ok::<_, E>(Some(id.unwrap_or_default()))
        })?
        else {
            return Ok((None, aggregate));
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
            return Ok((None, aggregate));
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
            return Ok((None, aggregate));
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
        Ok((Some(id), aggregate))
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

// Bind before checking eligibility so rejected targets still have distinct IDs.
pub(super) fn identity(
    target: &Target,
    namespace: &str,
    scope: Scope<'_>,
    declarations: &Declarations<'_>,
    depth: usize,
) -> Option<String> {
    match target {
        Target::EnumValue(_) => Some(UNIT.into()),
        Target::Absolute(text) | Target::Relative(text) => {
            Some(ShapeId::split(&text.value).resolve(scope, declarations).0)
        }
        _ if depth >= MAX_INLINE_DEPTH => None,
        _ => {
            let Ok(shape) = inline_shape(target, |_, child| {
                Ok::<_, std::convert::Infallible>(identity(
                    child,
                    namespace,
                    scope,
                    declarations,
                    depth + 1,
                ))
            });
            shape.map(|shape| synthetic_id(namespace, &shape))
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
