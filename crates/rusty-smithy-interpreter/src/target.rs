use std::collections::{BTreeMap, btree_map::Entry};

use rusty_smithy_ast::{MAX_INLINE_DEPTH, Member, ShapeKind, SpannedText, Target};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue, Model, ResolvedMember,
    ResolvedShape, Scope, ShapeId, SourceRange, UNIT, aggregate::Origin, operation, prelude,
};

pub(super) struct Resolver<'a, 'd> {
    pub declarations: &'d Declarations<'a>,
    pub model: Model,
    pub ordered: Vec<(String, &'a str, Origin<'a>)>,
}

impl<'a> Resolver<'a, '_> {
    fn resolve_leaf<E>(
        &self,
        source: &str,
        scope: Scope<'_>,
        text: &SpannedText,
        emit: &mut Emit<'_, E>,
    ) -> Result<Option<String>, E> {
        let (id, binding) = ShapeId::split(&text.value).resolve(scope, self.declarations);
        let kind = if self
            .model
            .traits
            .get(&id)
            .is_some_and(|t| t.contains_key("smithy.api#trait"))
            || prelude::lookup(&id).is_some_and(|shape| shape.is_public && shape.is_trait)
        {
            DiagnosticKind::TraitTarget(id)
        } else if self.model.is_mixin(&id) {
            DiagnosticKind::MixinTarget(id)
        } else if !self.declarations.contains_key(&id) && !prelude::is_member_target(&id) {
            DiagnosticKind::UnknownTarget(id)
        } else if self.declarations.get(&id).is_some_and(|d| {
            matches!(
                d.shape.kind,
                ShapeKind::Operation(_) | ShapeKind::Service(_) | ShapeKind::Resource(_)
            )
        }) || operation::is_io(self.model.traits.get(&id))
        {
            DiagnosticKind::InvalidMemberTarget(id)
        } else {
            return Ok(Some(id));
        };
        emit(Diagnostic {
            kind,
            primary: SourceRange::new(source, &text.span),
            related: binding.map(|import| SourceRange::new(source, &import.span)),
        })?;
        Ok(None)
    }

    pub(super) fn resolve_members<E>(
        &mut self,
        source: &'a str,
        namespace: &str,
        imports: &BTreeMap<&str, &SpannedText>,
        members: &'a [Member],
        emit: &mut Emit<'_, E>,
    ) -> Result<Vec<ResolvedMember>, E> {
        let mut fields = Vec::with_capacity(members.len());
        let scope = Scope::File { namespace, imports };
        for member in members {
            let target = self.resolve(source, namespace, scope, &member.target, 0, emit)?;
            fields.push(ResolvedMember {
                name: member.name.value.clone(),
                // Keep positions for later diagnostics when resolution failed.
                target: target.unwrap_or_default(),
            });
        }
        Ok(fields)
    }

    fn resolve<E>(
        &mut self,
        source: &'a str,
        namespace: &str,
        scope: Scope<'_>,
        target: &'a Target,
        depth: usize,
        emit: &mut Emit<'_, E>,
    ) -> Result<Option<String>, E> {
        let span = match target {
            Target::EnumValue(_) => return Ok(Some(UNIT.into())),
            Target::Absolute(text) | Target::Relative(text) => {
                return self.resolve_leaf(source, scope, text, emit);
            }
            Target::List { span, .. } | Target::Map { span, .. } if depth >= MAX_INLINE_DEPTH => {
                emit(Diagnostic {
                    kind: DiagnosticKind::InlineDepthExceeded,
                    primary: SourceRange::new(source, span),
                    related: None,
                })?;
                return Ok(None);
            }
            Target::List { span, .. } | Target::Map { span, .. } => span,
        };
        let Some(shape) = inline_shape(target, |child| {
            self.resolve(source, namespace, scope, child, depth + 1, emit)
        })?
        else {
            return Ok(None);
        };
        let id = synthetic_id(namespace, &shape);
        if let Some(declaration) = self.declarations.get(&id) {
            emit(Diagnostic {
                kind: DiagnosticKind::DuplicateShape(id),
                primary: SourceRange::new(source, span),
                related: Some(SourceRange::new(
                    declaration.source,
                    &declaration.shape.name.span,
                )),
            })?;
            return Ok(None);
        }
        if let Entry::Vacant(entry) = self.model.shapes.entry(id.clone()) {
            let _ = entry.insert(shape);
            self.ordered
                .push((id.clone(), source, Origin::Inline(target, span)));
            let _previous = self.model.traits.entry(id.clone()).or_default().insert(
                "smithy.api#synthetic".into(),
                MetadataValue::Object(BTreeMap::new()),
            );
        }
        Ok(Some(id))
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
            let Ok(shape) = inline_shape(target, |child| {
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
    mut resolve: impl FnMut(&'a Target) -> Result<Option<String>, E>,
) -> Result<Option<ResolvedShape>, E> {
    Ok(match target {
        Target::List { member, .. } => resolve(member)?.map(|target| {
            ResolvedShape::List(vec![ResolvedMember {
                name: "member".into(),
                target,
            }])
        }),
        Target::Map { key, value, .. } => {
            let key = resolve(key)?;
            let value = resolve(value)?;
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
