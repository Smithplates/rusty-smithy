use std::collections::{BTreeMap, btree_map::Entry};

use rusty_smithy_ast::{MAX_INLINE_DEPTH, Shape, ShapeKind, SpannedText, Target};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue, Model, ResolvedMember,
    ResolvedShape, Scope, ShapeId, SourceRange, UNIT, aggregate::Origin, mixins::MemberOrigins,
    operation, prelude,
};

pub(super) struct Resolver<'a, 'd> {
    pub declarations: &'d Declarations<'a>,
    pub model: Model,
    pub ordered: Vec<(String, &'a str, Origin<'a>)>,
    // Selector recovery needs named references even when the model slot is empty.
    pub missing_members: BTreeMap<String, String>,
}

impl<'a> Resolver<'a, '_> {
    fn check_leaf<E>(
        &self,
        source: &str,
        span: &std::ops::Range<usize>,
        id: String,
        binding: Option<&SpannedText>,
        emit: &mut Emit<'_, E>,
    ) -> Result<Option<String>, E> {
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
            primary: SourceRange::new(source, span),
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
        inherited: &MemberOrigins<'_>,
        emit: &mut Emit<'_, E>,
    ) -> Result<Vec<ResolvedMember>, E> {
        let scope = Scope::File { namespace, imports };
        let binding = crate::binding::Binding::resolve(
            shape,
            source,
            scope,
            self.declarations,
            &self.model,
            emit,
        )?;
        let members = shape.kind.members();
        let mut fields = Vec::with_capacity(members.len());
        for member in members {
            let mut missing = None;
            let is_direct = !matches!(member.target, Target::List { .. } | Target::Map { .. });
            let mut emit = |diagnostic: Diagnostic| {
                if is_direct && let DiagnosticKind::UnknownTarget(id) = &diagnostic.kind {
                    missing = Some(id.clone());
                }
                emit(diagnostic)
            };
            let target = if let Target::Elided(span) = &member.target {
                let name = &member.name.value;
                let inherited = inherited.contains_key(name.as_str());
                if let Some(value) =
                    binding.target(&self.model, name, inherited, source, span, &mut emit)?
                {
                    self.check_leaf(source, span, value, None, &mut emit)?
                } else if inherited {
                    // The mixin pass supplies the effective slot, target and inherited traits.
                    continue;
                } else {
                    None
                }
            } else {
                self.resolve(source, namespace, imports, &member.target, 0, &mut emit)?
            };
            if let Some(missing) = missing {
                let owner = format!("{namespace}#{}", shape.name.value);
                if !self.model.shapes.contains_key(&owner) {
                    let _ = self
                        .missing_members
                        .entry(format!("{owner}${}", member.name.value))
                        .or_insert(missing);
                }
            }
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
                let (id, binding) = ShapeId::split(&text.value).resolve(scope, self.declarations);
                return self.check_leaf(source, &text.span, id, binding, emit);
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
