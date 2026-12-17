use std::collections::{BTreeMap, btree_map::Entry};

use rusty_smithy_ast::{
    Document, Member, Node, NodeKind, SpannedText, StatementKind, Target, Trait,
};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, MetadataValue as Value,
    Model, Scope, ShapeId, SourceRange, Traits, indexes::IDX, metadata, namespace, prelude,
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
    pub is_synthetic: bool,
    // Starting element of each subsequent array application.
    appended: Vec<(usize, SourceRange)>,
}

impl Origin {
    fn new(first: SourceRange, next_order: &mut usize, is_synthetic: bool) -> Self {
        let order = *next_order;
        *next_order += 1;
        Self {
            first,
            order,
            is_synthetic,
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

fn index_trait(index: &SpannedText) -> Option<Trait> {
    if !matches!(index.value.as_bytes().first(), Some(b'1'..=b'9'))
        || index.value.parse::<i32>().is_err()
    {
        return None;
    }
    Some(Trait {
        id: SpannedText {
            value: IDX.into(),
            span: index.span.clone(),
        },
        value: Some(Node {
            kind: NodeKind::Number(index.value.clone()),
            span: index.span.clone(),
        }),
        span: index.span.clone(),
    })
}

fn omitted_value(kind: &str) -> Value {
    match kind {
        "structure" | "map" => Value::Object(BTreeMap::new()),
        "list" => Value::Array(Vec::new()),
        _ => Value::Null,
    }
}

pub(super) fn location(origins: &Origins, target: &str, id: &str) -> Option<SourceRange> {
    Some(origins.get(target)?.get(id)?.first.clone())
}

impl Applications {
    fn insert<E>(
        &mut self,
        target: &str,
        id: String,
        value: Value,
        location: SourceRange,
        is_synthetic: bool,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        match self.values.entry(target.to_owned()).or_default().entry(id) {
            Entry::Vacant(entry) => {
                let origin = Origin::new(location, &mut self.next_order, is_synthetic);
                let _ = entry.insert((value, origin));
            }
            Entry::Occupied(mut entry) => {
                let (previous, origin) = entry.get_mut();
                if origin.is_synthetic && !is_synthetic && *previous == value {
                    // A coalesced marker takes its location from the source application.
                    *origin = Origin::new(location, &mut self.next_order, false);
                } else if let Err(location) = origin.merge(previous, value, location) {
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
        Ok(())
    }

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
        if let Some(doc) = documentation {
            self.insert(
                target,
                "smithy.api#documentation".into(),
                Value::String(doc.value.clone()),
                SourceRange::new(source, &doc.span),
                false,
                emit,
            )?;
        }
        let index = member.and_then(|m| m.index.as_ref());
        let shorthand = index.and_then(index_trait);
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
                    related: binding.map(|import| SourceRange::new(source, &import.target.span)),
                })?;
                continue;
            };
            let value = if let Some(node) = &annotation.value {
                // Missing syntactic IDs are diagnosed, but conflicts may name absent traits.
                let retain_missing_in = (id == "smithy.api#trait").then_some("conflicts");
                let Some(value) = metadata::resolve_node(
                    source,
                    node,
                    scope,
                    declarations,
                    retain_missing_in,
                    emit,
                )?
                else {
                    continue;
                };
                value
            } else {
                omitted_value(kind)
            };
            let value = crate::normalize_trait_value(&id, value);
            self.insert(
                target,
                id,
                value,
                SourceRange::new(source, &annotation.span),
                false,
                emit,
            )?;
        }
        if let (Some(index), None) = (index, shorthand) {
            emit(Diagnostic {
                kind: Kind::InvalidMemberIndex,
                primary: SourceRange::new(source, &index.span),
                related: None,
            })?;
        }
        let assignment = member.and_then(|m| match &m.target {
            Target::EnumValue(value) => value.as_ref().map(|node| (ENUM_VALUE, node)),
            _ => m.default.as_ref().map(|node| (crate::defaults::ID, node)),
        });
        if let Some((id, node)) = assignment
            && let Some(value) =
                metadata::resolve_node(source, node, scope, declarations, None, emit)?
        {
            self.insert(
                target,
                id.into(),
                value,
                SourceRange::new(source, &node.span),
                false,
                emit,
            )?;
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
                    for (shape, marker) in crate::operation::definitions(shape) {
                        let id = format!("{namespace}#{}", shape.name.value);
                        self.attach(
                            &file,
                            &id,
                            shape.annotations.documentation.as_ref(),
                            &shape.annotations.traits,
                            None,
                            ordered,
                        )?;
                        if let Some(marker) = marker {
                            self.insert(
                                &id,
                                marker.into(),
                                Value::Object(BTreeMap::new()),
                                SourceRange::new(source, &shape.name.span),
                                true,
                                ordered,
                            )?;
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

    pub(super) fn take_values(&mut self, origins: &mut Origins) -> BTreeMap<String, Traits> {
        std::mem::take(&mut self.values)
            .into_iter()
            .map(|(target, values)| {
                let locations = origins.entry(target.clone()).or_default();
                let values = values
                    .into_iter()
                    .map(|(id, (value, origin))| {
                        drop(locations.insert(id.clone(), origin));
                        (id, value)
                    })
                    .collect();
                (target, values)
            })
            .collect()
    }

    pub(super) fn check_definitions<E>(
        self,
        model: &Model,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        for (id, primary) in self.pending {
            let kind = if !model.has_trait_definition(&id) {
                Kind::NotATrait(id)
            } else if model.is_mixin(&id) {
                Kind::MixinTrait(id)
            } else {
                continue;
            };
            emit(Diagnostic {
                kind,
                primary,
                related: None,
            })?;
        }
        Ok(())
    }
}
