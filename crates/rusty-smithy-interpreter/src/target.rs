use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};

use rusty_smithy_ast::{MAX_INLINE_DEPTH, Shape, ShapeKind, SpannedText, Target};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue, Model, ResolvedMember,
    ResolvedShape, Scope, ShapeId, SourceRange, UNIT, aggregate::Origin, binding::Elision,
    operation, prelude,
};

pub(super) struct Resolver<'a, 'd> {
    pub declarations: &'d Declarations<'a>,
    pub unknown_mixin_ancestors: Option<&'d HashSet<&'d str>>,
    pub failed_elisions: HashMap<String, HashMap<&'a str, Option<String>>>,
    pub model: Model,
    pub ordered: Vec<(String, &'a str, Origin<'a>)>,
}

impl<'a, 'd> Resolver<'a, 'd> {
    pub(super) fn new(declarations: &'d Declarations<'a>, model: Model) -> Self {
        Self {
            declarations,
            model,
            unknown_mixin_ancestors: None,
            failed_elisions: HashMap::new(),
            ordered: Vec::new(),
        }
    }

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
        shape: &'a Shape,
        id: &str,
        emit: &mut Emit<'_, E>,
    ) -> Result<Vec<ResolvedMember>, E> {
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
        for member in members {
            let target = if let Target::Elided(span) = &member.target {
                let name = &member.name.value;
                let declaration = self.declarations.get(id);
                let inherited =
                    declaration.is_some_and(|d| d.inherited.contains_key(name.as_str()));
                match binding.target(
                    self,
                    id,
                    name,
                    inherited || has_unknown_mixin,
                    (source, span),
                    emit,
                )? {
                    Elision::Resolved(target) => Some(target),
                    Elision::Inherited if inherited => continue,
                    Elision::Inherited => None,
                    Elision::Failed(private_target) => {
                        if inherited {
                            if self.unknown_mixin_ancestors.is_some()
                                && declaration.is_some_and(|d| std::ptr::eq(d.shape, shape))
                            {
                                drop(
                                    self.failed_elisions
                                        .entry(id.into())
                                        .or_default()
                                        .insert(name, private_target),
                                );
                            }
                            // Recover the slot from a mixin without replacing its origin.
                            continue;
                        }
                        None
                    }
                }
            } else {
                self.resolve(source, namespace, imports, &member.target, 0, emit)?
            };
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
        imports: &BTreeMap<&str, &SpannedText>,
        target: &'a Target,
        depth: usize,
        emit: &mut Emit<'_, E>,
    ) -> Result<Option<String>, E> {
        let (shape, span) = match target {
            Target::Elided(span) => {
                emit(Diagnostic {
                    kind: DiagnosticKind::NestedElision,
                    primary: SourceRange::new(source, span),
                    related: None,
                })?;
                return Ok(None);
            }
            Target::EnumValue(_) => return Ok(Some(UNIT.into())),
            Target::Absolute(text) | Target::Relative(text) => {
                let scope = Scope::File { namespace, imports };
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
            Target::List { member, span } => {
                let Some(target) =
                    self.resolve(source, namespace, imports, member, depth + 1, emit)?
                else {
                    return Ok(None);
                };
                (
                    ResolvedShape::List(vec![ResolvedMember {
                        name: "member".into(),
                        target,
                    }]),
                    span,
                )
            }
            Target::Map { key, value, span } => {
                let key = self.resolve(source, namespace, imports, key, depth + 1, emit)?;
                let value = self.resolve(source, namespace, imports, value, depth + 1, emit)?;
                let (Some(key), Some(value)) = (key, value) else {
                    return Ok(None);
                };
                (
                    ResolvedShape::Map(vec![
                        ResolvedMember {
                            name: "key".into(),
                            target: key,
                        },
                        ResolvedMember {
                            name: "value".into(),
                            target: value,
                        },
                    ]),
                    span,
                )
            }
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
