use std::collections::{BTreeMap, btree_map::Entry};

use rusty_smithy_ast::{Document, Node, NodeKind, ShapeKind, SpannedText, StatementKind, Trait};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, MetadataValue as Value, Scope, ShapeId,
    SourceRange, Traits, metadata, namespace, prelude,
};

#[derive(Default)]
pub(super) struct Applications {
    values: BTreeMap<String, BTreeMap<String, (Value, SourceRange)>>,
    pending: Vec<(String, SourceRange)>,
}

struct File<'a> {
    source: &'a str,
    scope: Scope<'a>,
    declarations: &'a Declarations<'a>,
}

fn index_trait(index: &SpannedText) -> Trait {
    Trait {
        id: SpannedText {
            value: "smithy.protocols#idx".into(),
            span: index.span.clone(),
        },
        value: Some(Node {
            kind: NodeKind::Number(index.value.clone()),
            span: index.span.clone(),
        }),
        span: index.span.clone(),
    }
}

impl Applications {
    fn attach<E>(
        &mut self,
        file: &File<'_>,
        target: &str,
        documentation: Option<&SpannedText>,
        traits: &[Trait],
        index: Option<&SpannedText>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let File {
            source,
            scope,
            declarations,
        } = *file;
        if documentation.is_none() && traits.is_empty() && index.is_none() {
            return Ok(());
        }
        let values = self.values.entry(target.to_owned()).or_default();
        let mut insert =
            |id: String, value: Value, location: SourceRange, emit: &mut Emit<'_, E>| {
                match values.entry(id) {
                    Entry::Vacant(entry) => {
                        let _ = entry.insert((value, location));
                    }
                    Entry::Occupied(mut entry) => {
                        if !entry.get_mut().0.merge(value) {
                            emit(Diagnostic {
                                kind: Kind::TraitConflict {
                                    target: target.to_owned(),
                                    trait_id: entry.key().clone(),
                                },
                                primary: location,
                                related: Some(entry.get().1.clone()),
                            })?;
                        }
                    }
                }
                Ok::<_, E>(())
            };
        if let Some(doc) = documentation {
            insert(
                "smithy.api#documentation".into(),
                Value::String(doc.value.clone()),
                SourceRange::new(source, &doc.span),
                emit,
            )?;
        }
        let shorthand = index
            .filter(|index| {
                matches!(index.value.as_bytes().first(), Some(b'1'..=b'9'))
                    && index.value.parse::<i32>().is_ok()
            })
            .map(index_trait);
        for annotation in traits.iter().chain(&shorthand) {
            let (id, binding) = ShapeId::split(&annotation.id.value).resolve(scope, declarations);
            let kind = if let Some((_, shape)) = declarations.get(&id) {
                self.pending
                    .push((id.clone(), SourceRange::new(source, &annotation.id.span)));
                match &shape.kind {
                    ShapeKind::Structure { .. } => "structure",
                    ShapeKind::Simple(kind) => kind.keyword(),
                }
            } else if let Some(shape) =
                prelude::lookup(&id).filter(|shape| shape.is_public && shape.is_trait)
            {
                shape.kind
            } else {
                let kind = if ShapeId::split(&id).exists(declarations) {
                    Kind::NotATrait(id)
                } else {
                    Kind::UnknownTrait(id)
                };
                emit(Diagnostic {
                    kind,
                    primary: SourceRange::new(source, &annotation.id.span),
                    related: binding.map(|import| SourceRange::new(source, &import.target.span)),
                })?;
                continue;
            };
            let value = if let Some(node) = &annotation.value {
                let Some(value) = metadata::resolve_node(source, node, scope, declarations, emit)?
                else {
                    continue;
                };
                value
            } else {
                match kind {
                    "structure" | "map" => Value::Object(BTreeMap::new()),
                    "list" => Value::Array(Vec::new()),
                    _ => Value::Null,
                }
            };
            insert(id, value, SourceRange::new(source, &annotation.span), emit)?;
        }
        if let (Some(index), None) = (index, shorthand) {
            emit(Diagnostic {
                kind: Kind::InvalidMemberIndex,
                primary: SourceRange::new(source, &index.span),
                related: None,
            })?;
        }
        Ok(())
    }

    pub(super) fn collect<E>(
        &mut self,
        source: &str,
        document: &Document,
        scope: Scope<'_>,
        declarations: &Declarations<'_>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let mut dangling = document.dangling_documentation.iter().peekable();
        let mut warn_before = |offset, emit: &mut Emit<'_, E>| {
            while let Some(span) = dangling.next_if(|span| span.start < offset) {
                emit(Diagnostic {
                    kind: Kind::DanglingDocumentation,
                    primary: SourceRange::new(source, span),
                    related: None,
                })?;
            }
            Ok::<_, E>(())
        };
        let ordered = &mut |diagnostic: Diagnostic| {
            warn_before(diagnostic.primary.span.start, emit)?;
            emit(diagnostic)
        };
        let file = File {
            source,
            scope,
            declarations,
        };
        let namespace = namespace(document);
        for statement in &document.statements {
            match &statement.kind {
                StatementKind::Shape(shape) => {
                    let id = format!("{namespace}#{}", shape.name.value);
                    self.attach(
                        &file,
                        &id,
                        shape.annotations.documentation.as_ref(),
                        &shape.annotations.traits,
                        None,
                        ordered,
                    )?;
                    if let ShapeKind::Structure { members, .. } = &shape.kind {
                        for member in members {
                            if member.annotations.first_span().is_some() || member.index.is_some() {
                                self.attach(
                                    &file,
                                    &format!("{id}${}", member.name.value),
                                    member.annotations.documentation.as_ref(),
                                    &member.annotations.traits,
                                    member.index.as_ref(),
                                    ordered,
                                )?;
                            }
                        }
                    }
                }
                StatementKind::Apply { target, traits, .. } => {
                    let (id, binding) = ShapeId::split(&target.value).resolve(scope, declarations);
                    let kind = if !ShapeId::split(&id).exists(declarations) {
                        Kind::UnknownApplyTarget(id)
                    } else if prelude::lookup(id.split('$').next().unwrap_or_default()).is_some() {
                        Kind::ImmutablePrelude(id)
                    } else {
                        self.attach(&file, &id, None, traits, None, ordered)?;
                        continue;
                    };
                    ordered(Diagnostic {
                        kind,
                        primary: SourceRange::new(source, &target.span),
                        related: binding
                            .map(|import| SourceRange::new(source, &import.target.span)),
                    })?;
                }
                _ => {}
            }
        }
        warn_before(usize::MAX, emit)
    }

    pub(super) fn finish<E>(self, emit: &mut Emit<'_, E>) -> Result<BTreeMap<String, Traits>, E> {
        for (id, primary) in self.pending {
            if !self
                .values
                .get(&id)
                .is_some_and(|values| values.contains_key("smithy.api#trait"))
            {
                emit(Diagnostic {
                    kind: Kind::NotATrait(id),
                    primary,
                    related: None,
                })?;
            }
        }
        Ok(self
            .values
            .into_iter()
            .filter(|(_, values)| !values.is_empty())
            .map(|(target, values)| {
                (
                    target,
                    values
                        .into_iter()
                        .map(|(id, (value, _))| (id, value))
                        .collect(),
                )
            })
            .collect())
    }
}
