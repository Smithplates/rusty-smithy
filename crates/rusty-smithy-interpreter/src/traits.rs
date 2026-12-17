use std::collections::{BTreeMap, HashSet, btree_map::Entry};

use rusty_smithy_ast::{
    Document, EnumKind, Member, Node, NodeKind, ShapeKind, SpannedText, StatementKind, Target,
    Trait,
};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, EnumValues,
    MetadataValue as Value, Scope, ShapeId, SourceRange, Traits, metadata, namespace, prelude,
    shapes,
};

#[derive(Default)]
pub(super) struct Applications {
    values: BTreeMap<String, BTreeMap<String, (Value, SourceRange)>>,
    pending: Vec<(String, SourceRange)>,
    failed_enum_values: HashSet<String>,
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
            value: "smithy.protocols#idx".into(),
            span: index.span.clone(),
        },
        value: Some(Node {
            kind: NodeKind::Number(index.value.clone()),
            span: index.span.clone(),
        }),
        span: index.span.clone(),
    })
}

fn assignment(member: &Member) -> Option<(&'static str, &Node)> {
    match &member.target {
        Target::EnumValue(value) => value.as_ref().map(|node| (ENUM_VALUE, node)),
        _ => member
            .default
            .as_ref()
            .map(|node| (crate::defaults::ID, node)),
    }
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
        let index = member.and_then(|m| m.index.as_ref());
        let shorthand = index.and_then(index_trait);
        for annotation in traits.iter().chain(&shorthand) {
            let (id, binding) = ShapeId::split(&annotation.id.value).resolve(scope, declarations);
            let kind = if let Some((_, shape)) = declarations.get(&id) {
                self.pending
                    .push((id.clone(), SourceRange::new(source, &annotation.id.span)));
                shape.kind.keyword()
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
                    if id == ENUM_VALUE {
                        let _ = self.failed_enum_values.insert(target.to_owned());
                    }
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
        if let Some((id, node)) = member.and_then(assignment) {
            if let Some(value) = metadata::resolve_node(source, node, scope, declarations, emit)? {
                let location = SourceRange::new(source, &node.span);
                insert(id.into(), value, location, emit)?;
            } else if id == ENUM_VALUE {
                let _ = self.failed_enum_values.insert(target.to_owned());
            }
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
                            let span = shape.name.span.clone();
                            let annotation = Trait {
                                id: SpannedText {
                                    value: marker.into(),
                                    span: span.clone(),
                                },
                                span,
                                value: None,
                            };
                            self.attach(&file, &id, None, &[annotation], None, ordered)?;
                        }
                        for member in shape.kind.members() {
                            if member.annotations.first_span().is_some()
                                || member.index.is_some()
                                || assignment(member).is_some()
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

    pub(super) fn resolve_enums<E>(
        &mut self,
        files: &[(&str, &Document)],
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        // Infer only after collecting `apply` statements from every file.
        for &(source, document) in files {
            let namespace = namespace(document);
            for shape in shapes(document) {
                let ShapeKind::Enum { kind, members, .. } = &shape.kind else {
                    continue;
                };
                let mut values = EnumValues::new(*kind);
                let root = format!("{namespace}#{}", shape.name.value);
                for member in members {
                    let name = &member.name;
                    let id = format!("{root}${}", name.value);
                    let traits = self.values.entry(id.clone()).or_default();
                    let name_location = || SourceRange::new(source, &name.span);
                    if let Entry::Vacant(entry) = traits.entry(ENUM_VALUE.into()) {
                        if self.failed_enum_values.contains(&id) {
                            continue;
                        }
                        if *kind == EnumKind::String {
                            let _ =
                                entry.insert((Value::String(name.value.clone()), name_location()));
                        }
                    }
                    let application = traits.get(ENUM_VALUE);
                    let location =
                        || application.map_or_else(name_location, |(_, span)| span.clone());
                    if let Err((kind, related)) =
                        values.check(&id, application.map(|(value, _)| value), location())
                    {
                        emit(Diagnostic {
                            kind,
                            primary: location(),
                            related: related.cloned(),
                        })?;
                    }
                }
            }
        }
        Ok(())
    }

    pub(super) fn finish<E>(
        self,
        defaults: &mut BTreeMap<String, SourceRange>,
        emit: &mut Emit<'_, E>,
    ) -> Result<BTreeMap<String, Traits>, E> {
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
                if let Some((_, location)) = values.get(crate::defaults::ID) {
                    drop(defaults.insert(target.clone(), location.clone()));
                }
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
