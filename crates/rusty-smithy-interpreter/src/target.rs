use std::collections::{BTreeMap, btree_map::Entry};
use std::ops::Range;

use rusty_smithy_ast::{MAX_INLINE_DEPTH, ShapeKind, SpannedText, Target};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, ImportBinding, MetadataValue, Model,
    ResolvedMember, ResolvedShape, RootKind, Scope, ShapeId, SourceRange, UNIT,
    aggregate::{Aggregate, Origin},
    lookup_root, operation,
};

type ShapeOrigin<'a> = (&'a str, &'a Range<usize>);

pub(super) struct Resolver<'a, 'd> {
    declarations: &'d Declarations<'a>,
    // Full folded IDs are for collision checking only; resolution stays case-sensitive.
    origins: Option<BTreeMap<String, ShapeOrigin<'a>>>,
    pub model: Model,
}

impl<'a, 'd> Resolver<'a, 'd> {
    pub(super) fn new(declarations: &'d Declarations<'a>, model: Model) -> Self {
        Self {
            declarations,
            origins: None,
            model,
        }
    }

    fn reserve(
        &mut self,
        id: &str,
        source: &'a str,
        span: &'a Range<usize>,
    ) -> Option<ShapeOrigin<'a>> {
        if let Some(&(source, shape)) = self.declarations.get(id) {
            return Some((source, &shape.name.span));
        }
        let origins = self.origins.get_or_insert_with(|| {
            self.declarations
                .iter()
                .map(|(id, &(file, shape))| (id.to_ascii_lowercase(), (file, &shape.name.span)))
                .collect()
        });
        match origins.entry(id.to_ascii_lowercase()) {
            Entry::Occupied(entry) if !self.model.shapes.contains_key(id) => Some(*entry.get()),
            Entry::Occupied(_) => None,
            Entry::Vacant(entry) => {
                let _ = entry.insert((source, span));
                None
            }
        }
    }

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
    ) -> Result<(Option<String>, Aggregate<'a>), E> {
        let mut aggregate = Aggregate::default();
        let (first, second, span) = match target {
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
            Target::List { member, span } => (("member", member), None, span),
            Target::Map { key, value, span } => (("key", key), Some(("value", value)), span),
        };
        let mut complete = true;
        let mut members = Vec::with_capacity(1 + usize::from(second.is_some()));
        for (index, (name, child)) in std::iter::once(first).chain(second).enumerate() {
            let (id, inline) = self.resolve(source, namespace, imports, child, depth + 1, emit)?;
            aggregate.add_inline(index, inline);
            complete &= id.is_some();
            members.push(ResolvedMember {
                name: name.into(),
                target: id.unwrap_or_default(),
            });
        }
        let shape = if second.is_some() {
            ResolvedShape::Map(members)
        } else {
            ResolvedShape::List(members)
        };
        let id = synthetic_id(namespace, &shape);
        if complete && let Some((file, original)) = self.reserve(&id, source, span) {
            emit(Diagnostic {
                kind: DiagnosticKind::DuplicateShape(id.clone()),
                primary: SourceRange::new(source, span),
                related: Some(SourceRange::new(file, original)),
            })?;
            complete = false;
        }
        let rejected = if complete {
            let Entry::Vacant(entry) = self.model.shapes.entry(id.clone()) else {
                return Ok((Some(id), aggregate));
            };
            let _ = entry.insert(shape);
            let _previous = self.model.traits.entry(id.clone()).or_default().insert(
                "smithy.api#synthetic".into(),
                MetadataValue::Object(BTreeMap::new()),
            );
            None
        } else {
            // Validate rejected collections without adding their edges to the graph.
            Some(shape)
        };
        let resolved = complete.then(|| id.clone());
        aggregate.definition = Some((
            id,
            Origin::Inline {
                target,
                span,
                rejected,
            },
        ));
        Ok((resolved, aggregate))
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
