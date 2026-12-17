use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};
use std::ops::Range;

use rusty_smithy_ast::{MAX_INLINE_DEPTH, Shape, ShapeKind, SpannedText, Target};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue, Model, ResolvedMember,
    ResolvedShape, Scope, ShapeId, SourceRange, UNIT, aggregate::Origin, mixins::inherited_members,
    operation, prelude,
};

pub(super) enum MemberTarget {
    Resolved(String),
    Inherited,
    // The private ID, if reported, suppresses a repeat on the same inherited target.
    Failed(Option<String>),
}

pub(super) struct Members<'a> {
    pub fields: Vec<ResolvedMember>,
    pub failed: HashMap<&'a str, Option<String>>,
}

pub(super) struct Resolver<'a, 'd> {
    pub declarations: &'d Declarations<'a>,
    pub unknown_mixin_ancestors: Option<&'d HashSet<&'d str>>,
    pub failed_member_targets: HashMap<String, HashMap<&'a str, Option<String>>>,
    // Selector recovery needs named references even when the model slot is empty.
    pub missing_members: BTreeMap<String, String>,
    pub model: Model,
    pub ordered: Vec<(String, &'a str, Origin<'a>)>,
}

impl<'a, 'd> Resolver<'a, 'd> {
    pub(super) fn new(declarations: &'d Declarations<'a>, model: Model) -> Self {
        Self {
            declarations,
            model,
            unknown_mixin_ancestors: None,
            failed_member_targets: HashMap::new(),
            missing_members: BTreeMap::new(),
            ordered: Vec::new(),
        }
    }

    fn resolve_leaf<E>(
        &self,
        (source, owner): (&str, &str),
        scope: Scope<'_>,
        text: &SpannedText,
        emit: &mut Emit<'_, E>,
    ) -> Result<MemberTarget, E> {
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
        } else if self.model.is_private_target(&id, owner) {
            emit(private_target_diagnostic(
                self.declarations,
                &id,
                source,
                &text.span,
            ))?;
            return Ok(MemberTarget::Failed(Some(id)));
        } else {
            return Ok(MemberTarget::Resolved(id));
        };
        emit(Diagnostic {
            kind,
            primary: SourceRange::new(source, &text.span),
            related: binding.map(|import| SourceRange::new(source, &import.span)),
        })?;
        Ok(MemberTarget::Failed(None))
    }

    pub(super) fn resolve_members<E>(
        &mut self,
        source: &'a str,
        namespace: &str,
        imports: &BTreeMap<&str, &SpannedText>,
        shape: &'a Shape,
        (id, parents): (&str, Option<&[String]>),
        emit: &mut Emit<'_, E>,
    ) -> Result<Members<'a>, E> {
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
        let inherited = parents.map(|parents| inherited_members(parents, self.declarations));
        let names = inherited
            .as_ref()
            .unwrap_or(&self.declarations[id].inherited);
        let members = shape.kind.members();
        let has_unknown_mixin = self.unknown_mixin_ancestors.is_some_and(|ancestors| {
            parents.map_or_else(
                || ancestors.contains(id),
                |parents| {
                    parents.iter().any(|parent| {
                        !self.declarations.contains_key(parent)
                            || ancestors.contains(parent.as_str())
                    })
                },
            )
        });
        let mut fields = Vec::with_capacity(members.len());
        let mut failed = HashMap::new();
        for member in members {
            let name = member.name.value.as_str();
            let mut missing = None;
            let mut emit = |diagnostic: Diagnostic| {
                if parents.is_none()
                    && !matches!(member.target, Target::List { .. } | Target::Map { .. })
                    && let DiagnosticKind::UnknownTarget(target) = &diagnostic.kind
                {
                    missing = Some(target.clone());
                }
                emit(diagnostic)
            };
            let inherited = names.contains_key(name);
            let target = if let Target::Elided(span) = &member.target {
                binding.target(
                    self,
                    id,
                    name,
                    inherited || has_unknown_mixin,
                    (source, span),
                    &mut emit,
                )?
            } else {
                self.resolve(
                    (source, id),
                    namespace,
                    imports,
                    &member.target,
                    0,
                    &mut emit,
                )?
            };
            let target = match target {
                MemberTarget::Resolved(target) => target,
                MemberTarget::Inherited if inherited => continue,
                MemberTarget::Failed(private_target) if inherited => {
                    drop(failed.insert(name, private_target));
                    if matches!(member.target, Target::Elided(_)) {
                        // Recover the slot from a mixin without replacing its origin.
                        continue;
                    }
                    String::new()
                }
                MemberTarget::Inherited | MemberTarget::Failed(_) => String::new(),
            };
            if let Some(missing) = missing {
                let _ = self
                    .missing_members
                    .entry(format!("{id}${name}"))
                    .or_insert(missing);
            }
            fields.push(ResolvedMember {
                name: member.name.value.clone(),
                // Keep positions for later diagnostics when resolution failed.
                target,
            });
        }
        if parents.is_none() && self.unknown_mixin_ancestors.is_some() && !failed.is_empty() {
            drop(
                self.failed_member_targets
                    .insert(id.into(), std::mem::take(&mut failed)),
            );
        }
        Ok(Members { fields, failed })
    }

    fn resolve<E>(
        &mut self,
        consumer: (&'a str, &str),
        namespace: &str,
        imports: &BTreeMap<&str, &SpannedText>,
        target: &'a Target,
        depth: usize,
        emit: &mut Emit<'_, E>,
    ) -> Result<MemberTarget, E> {
        let (source, _) = consumer;
        let (shape, span) = match target {
            Target::Elided(span) => {
                emit(Diagnostic {
                    kind: DiagnosticKind::NestedElision,
                    primary: SourceRange::new(source, span),
                    related: None,
                })?;
                return Ok(MemberTarget::Failed(None));
            }
            Target::EnumValue(_) => return Ok(MemberTarget::Resolved(UNIT.into())),
            Target::Absolute(text) | Target::Relative(text) => {
                let scope = Scope::File { namespace, imports };
                return self.resolve_leaf(consumer, scope, text, emit);
            }
            Target::List { span, .. } | Target::Map { span, .. } if depth >= MAX_INLINE_DEPTH => {
                emit(Diagnostic {
                    kind: DiagnosticKind::InlineDepthExceeded,
                    primary: SourceRange::new(source, span),
                    related: None,
                })?;
                return Ok(MemberTarget::Failed(None));
            }
            Target::List { member, span } => {
                let MemberTarget::Resolved(target) =
                    self.resolve(consumer, namespace, imports, member, depth + 1, emit)?
                else {
                    return Ok(MemberTarget::Failed(None));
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
                let key = self.resolve(consumer, namespace, imports, key, depth + 1, emit)?;
                let value = self.resolve(consumer, namespace, imports, value, depth + 1, emit)?;
                let (MemberTarget::Resolved(key), MemberTarget::Resolved(value)) = (key, value)
                else {
                    return Ok(MemberTarget::Failed(None));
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
            return Ok(MemberTarget::Failed(None));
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
        Ok(MemberTarget::Resolved(id))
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
