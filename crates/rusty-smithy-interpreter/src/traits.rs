use std::collections::{BTreeMap, btree_map::Entry};

use rusty_smithy_ast::{
    Document, Member, Node, NodeKind, SpannedText, StatementKind, Target, Trait,
};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, MetadataValue as Value,
    Scope, ShapeId, SourceRange, Traits, metadata, namespace, prelude,
};

#[derive(Default)]
pub(super) struct Applications {
    values: BTreeMap<String, BTreeMap<String, (Value, Origin)>>,
    pending: Vec<(String, SourceRange)>,
    next_order: usize,
}

pub(super) type Origins = BTreeMap<String, BTreeMap<String, Origin>>;

pub(super) struct Origin {
    pub first: SourceRange,
    pub order: usize,
    // Starting element of each subsequent array application.
    appended: Vec<(usize, SourceRange)>,
}

impl Origin {
    fn new(first: SourceRange, next_order: &mut usize) -> Self {
        let order = *next_order;
        *next_order += 1;
        Self {
            first,
            order,
            appended: Vec::new(),
        }
    }

    fn merge(
        &mut self,
        previous: &mut Value,
        value: Value,
        location: SourceRange,
    ) -> Result<(), SourceRange> {
        let start = match previous {
            Value::Array(items) => Some(items.len()),
            _ => None,
        };
        if !previous.merge(value) {
            return Err(location);
        }
        if let Some(start) = start {
            self.appended.push((start, location));
        }
        Ok(())
    }

    pub(super) fn location(&self, index: Option<usize>) -> &SourceRange {
        let end = self
            .appended
            .partition_point(|(start, _)| Some(*start) <= index);
        end.checked_sub(1)
            .and_then(|i| self.appended.get(i))
            .map_or(&self.first, |(_, location)| location)
    }
}

struct File<'a> {
    source: &'a str,
    scope: Scope<'a>,
    declarations: &'a Declarations<'a>,
}

fn index_trait(index: &SpannedText) -> Trait {
    Trait {
        id: SpannedText {
            value: crate::indexes::IDX.into(),
            span: index.span.clone(),
        },
        value: Some(Node {
            kind: NodeKind::Number(index.value.clone()),
            span: index.span.clone(),
        }),
        span: index.span.clone(),
    }
}

pub(super) fn location(origins: &Origins, target: &str, id: &str) -> Option<SourceRange> {
    Some(origins.get(target)?.get(id)?.first.clone())
}

pub(super) fn declaration_location(
    declarations: &Declarations<'_>,
    target: &str,
) -> Option<SourceRange> {
    let root = target.split_once('$').map_or(target, |(root, _)| root);
    declarations
        .get(root)
        .map(|d| SourceRange::new(d.source, &d.shape.name.span))
}

impl Applications {
    fn attach<E>(
        &mut self,
        file: &File<'_>,
        target: &str,
        documentation: Option<&SpannedText>,
        traits: &[Trait],
        member: Option<&Member>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let File {
            source,
            scope,
            declarations,
        } = *file;
        if documentation.is_none() && traits.is_empty() && member.is_none() {
            return Ok(());
        }
        let values = self.values.entry(target.to_owned()).or_default();
        let mut insert =
            |id: String, value: Value, location: SourceRange, emit: &mut Emit<'_, E>| {
                match values.entry(id) {
                    Entry::Vacant(entry) => {
                        let origin = Origin::new(location, &mut self.next_order);
                        let _ = entry.insert((value, origin));
                    }
                    Entry::Occupied(mut entry) => {
                        let (previous, origin) = entry.get_mut();
                        if let Err(location) = origin.merge(previous, value, location) {
                            emit(Diagnostic {
                                kind: Kind::TraitConflict {
                                    target: target.to_owned(),
                                    trait_id: entry.key().clone(),
                                },
                                primary: location,
                                related: Some(entry.get().1.first.clone()),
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
        let index = member.and_then(|m| m.index.as_ref());
        let shorthand = match index {
            Some(index) if !matches!(index.value.parse::<i32>(), Ok(1..)) => {
                emit(Diagnostic {
                    kind: Kind::InvalidMemberIndex,
                    primary: SourceRange::new(source, &index.span),
                    related: None,
                })?;
                None
            }
            _ => index.map(index_trait),
        };
        for annotation in traits.iter().chain(&shorthand) {
            let (id, binding) = ShapeId::split(&annotation.id.value).resolve(scope, declarations);
            let kind = if let Some(declaration) = declarations.get(&id) {
                self.pending
                    .push((id.clone(), SourceRange::new(source, &annotation.id.span)));
                declaration.shape.kind.keyword()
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
                    related: binding.map(|import| SourceRange::new(source, &import.span)),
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
        let assignment = member.and_then(|m| match &m.target {
            Target::EnumValue(value) => value.as_ref().map(|node| (ENUM_VALUE, node)),
            _ => m.default.as_ref().map(|node| (crate::defaults::ID, node)),
        });
        if let Some((id, node)) = assignment
            && let Some(value) = metadata::resolve_node(source, node, scope, declarations, emit)?
        {
            insert(id.into(), value, SourceRange::new(source, &node.span), emit)?;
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
        for span in &document.dangling_documentation {
            emit(Diagnostic {
                kind: Kind::DanglingDocumentation,
                primary: SourceRange::new(source, span),
                related: None,
            })?;
        }
        let file = File {
            source,
            scope,
            declarations,
        };
        let namespace = namespace(document);
        for statement in &document.statements {
            match &statement.kind {
                StatementKind::Shape(shape) => {
                    for (shape, marker) in crate::operation::definitions(shape) {
                        let id = format!("{namespace}#{}", shape.name.value);
                        if !declarations.contains_key(&id) {
                            continue;
                        }
                        self.attach(
                            &file,
                            &id,
                            shape.annotations.documentation.as_ref(),
                            &shape.annotations.traits,
                            None,
                            emit,
                        )?;
                        if let Some(marker) = marker {
                            let span = shape.name.span.clone();
                            let annotation = Trait {
                                id: SpannedText {
                                    value: marker.into(),
                                    span: span.clone(),
                                },
                                span,
                                value: None,
                            };
                            self.attach(&file, &id, None, &[annotation], None, emit)?;
                        }
                        for member in shape.kind.members() {
                            if member.annotations.first_span().is_some()
                                || member.index.is_some()
                                || member.default.is_some()
                                || matches!(member.target, Target::EnumValue(Some(_)))
                            {
                                self.attach(
                                    &file,
                                    &format!("{id}${}", member.name.value),
                                    member.annotations.documentation.as_ref(),
                                    &member.annotations.traits,
                                    Some(member),
                                    emit,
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
                        self.attach(&file, &id, None, traits, None, emit)?;
                        continue;
                    };
                    emit(Diagnostic {
                        kind,
                        primary: SourceRange::new(source, &target.span),
                        related: binding.map(|import| SourceRange::new(source, &import.span)),
                    })?;
                }
                _ => {}
            }
        }
        Ok(())
    }

    // A trait definition can inherit the trait marker from a mixin.
    pub(super) fn check_definitions<E>(
        self,
        model: &crate::Model,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        for (id, primary) in self.pending {
            if !model
                .traits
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
        Ok(())
    }

    pub(super) fn take_values(&mut self, origins: &mut Origins) -> BTreeMap<String, Traits> {
        std::mem::take(&mut self.values)
            .into_iter()
            .filter(|(_, values)| !values.is_empty())
            .map(|(target, values)| {
                let locations = origins.entry(target.clone()).or_default();
                (
                    target,
                    values
                        .into_iter()
                        .map(|(id, (value, origin))| {
                            drop(locations.insert(id.clone(), origin));
                            (id, value)
                        })
                        .collect(),
                )
            })
            .collect()
    }
}
