use std::collections::{BTreeMap, btree_map::Entry};

use rusty_smithy_ast::{MAX_INLINE_DEPTH, ShapeKind, SpannedText, Target};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, ImportBinding, MetadataValue, Model,
    ResolvedMember, ResolvedShape, RootKind, Scope, ShapeId, SourceRange, UNIT, aggregate::Origin,
    lookup_root, operation,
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
        let traits = self.model.traits.get(&id);
        let kind = if matches!(root, Some(RootKind::Trait))
            || traits.is_some_and(|values| values.contains_key("smithy.api#trait"))
        {
            DiagnosticKind::TraitTarget(id.clone())
        } else if root.is_none() {
            DiagnosticKind::UnknownTarget(id.clone())
        } else if self
            .declarations
            .get(&id)
            .is_some_and(|(_, s)| matches!(s.kind, ShapeKind::Operation(_)))
            || operation::is_io(traits)
        {
            DiagnosticKind::InvalidMemberTarget(id.clone())
        } else {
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

    pub(super) fn resolve<E>(
        &mut self,
        source: &'a str,
        namespace: &str,
        imports: &BTreeMap<&str, ImportBinding<'_>>,
        target: &'a Target,
        depth: usize,
        emit: &mut Emit<'_, E>,
    ) -> Result<Option<String>, E> {
        let (shape, span) = match target {
            Target::EnumValue(_) => return Ok(Some(UNIT.into())),
            Target::Absolute(text) | Target::Relative(text) => {
                return self.resolve_leaf(source, namespace, imports, text, depth > 0, emit);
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
        if let Some((file, declaration)) = self.declarations.get(&id) {
            emit(Diagnostic {
                kind: DiagnosticKind::DuplicateShape(id),
                primary: SourceRange::new(source, span),
                related: Some(SourceRange::new(file, &declaration.name.span)),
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
