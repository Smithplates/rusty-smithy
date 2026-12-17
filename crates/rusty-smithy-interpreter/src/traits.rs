use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};
use std::convert::Infallible;

use rusty_smithy_ast::{
    Document, EnumKind, Member, Node, NodeKind, ShapeKind, SpannedText, StatementKind, Target,
    Trait,
};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, EnumValues,
    MetadataValue as Value, Scope, ShapeId, SourceRange, Traits, defaults, metadata, namespace,
    prelude, shapes,
};

#[derive(Default)]
pub(super) struct Applications {
    values: BTreeMap<String, BTreeMap<String, (Value, SourceRange)>>,
    failed_values: HashMap<&'static str, HashSet<String>>,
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
        _ => member.default.as_ref().map(|node| (defaults::ID, node)),
    }
}

impl File<'_> {
    fn resolve_trait(
        &self,
        annotation: &Trait,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Option<(String, &'static str)> {
        let (id, binding) =
            ShapeId::split(&annotation.id.value).resolve(self.scope, self.declarations);
        let diagnostic = |kind| Diagnostic {
            kind,
            primary: SourceRange::new(self.source, &annotation.id.span),
            related: binding.map(|import| SourceRange::new(self.source, &import.target.span)),
        };
        if let Some((_, shape)) = self.declarations.get(&id) {
            // `apply` can provide `@trait` in any file. Verify after all applications.
            diagnostics.push(diagnostic(Kind::NotATrait(id.clone())));
            return Some((id, shape.kind.keyword()));
        }
        if let Some(shape) = prelude::lookup(&id).filter(|shape| shape.is_public && shape.is_trait)
        {
            return Some((id, shape.kind));
        }
        let kind = if ShapeId::split(&id).exists(self.declarations, |shape| shape.is_public) {
            Kind::NotATrait(id)
        } else {
            Kind::UnknownTrait(id)
        };
        diagnostics.push(diagnostic(kind));
        None
    }

    fn resolve_value(&self, node: &Node, diagnostics: &mut Vec<Diagnostic>) -> Option<Value> {
        let Ok(value) =
            metadata::resolve_node(self.source, node, self.scope, self.declarations, &mut |d| {
                diagnostics.push(d);
                Ok::<_, Infallible>(())
            });
        value
    }
}

impl Applications {
    fn attach(
        &mut self,
        file: &File<'_>,
        target: &str,
        documentation: Option<&SpannedText>,
        traits: &[Trait],
        member: Option<&Member>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let source = file.source;
        if documentation.is_none() && traits.is_empty() && member.is_none() {
            return;
        }
        let values = self.values.entry(target.to_owned()).or_default();
        let mut resolve_value = |id: &str, node: &Node, diagnostics: &mut Vec<Diagnostic>| {
            let value = file.resolve_value(node, diagnostics);
            if value.is_none()
                && let Some(trait_id) = [ENUM_VALUE, defaults::ID]
                    .into_iter()
                    .find(|&key| key == id)
            {
                let _ = self
                    .failed_values
                    .entry(trait_id)
                    .or_default()
                    .insert(target.to_owned());
            }
            value
        };
        let mut insert = |id: String,
                          value: Value,
                          location: SourceRange,
                          concatenate_arrays: bool,
                          diagnostics: &mut Vec<Diagnostic>| {
            match values.entry(id) {
                Entry::Vacant(entry) => {
                    let _ = entry.insert((value, location));
                }
                Entry::Occupied(mut entry) => {
                    if !entry.get_mut().0.merge(value, concatenate_arrays) {
                        diagnostics.push(Diagnostic {
                            kind: Kind::TraitConflict {
                                target: target.to_owned(),
                                trait_id: entry.key().clone(),
                            },
                            primary: location,
                            related: Some(entry.get().1.clone()),
                        });
                    }
                }
            }
        };
        if let Some(doc) = documentation {
            insert(
                "smithy.api#documentation".into(),
                Value::String(doc.value.clone()),
                SourceRange::new(source, &doc.span),
                false,
                diagnostics,
            );
        }
        let index = member.and_then(|m| m.index.as_ref());
        let shorthand = index.and_then(index_trait);
        for annotation in traits.iter().chain(&shorthand) {
            let Some((id, kind)) = file.resolve_trait(annotation, diagnostics) else {
                continue;
            };
            let value = if let Some(node) = &annotation.value {
                let Some(value) = resolve_value(&id, node, diagnostics) else {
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
            insert(
                id,
                value,
                SourceRange::new(source, &annotation.span),
                matches!(kind, "list" | "set"),
                diagnostics,
            );
        }
        if let (Some(index), None) = (index, shorthand) {
            diagnostics.push(Diagnostic {
                kind: Kind::InvalidMemberIndex,
                primary: SourceRange::new(source, &index.span),
                related: None,
            });
        }
        if let Some((id, node)) = member.and_then(assignment)
            && let Some(value) = resolve_value(id, node, diagnostics)
        {
            let location = SourceRange::new(source, &node.span);
            insert(id.into(), value, location, false, diagnostics);
        }
    }

    pub(super) fn collect(
        &mut self,
        source: &str,
        document: &Document,
        scope: Scope<'_>,
        declarations: &Declarations<'_>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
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
                            diagnostics,
                        );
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
                            self.attach(&file, &id, None, &[annotation], None, diagnostics);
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
                                    diagnostics,
                                );
                            }
                        }
                    }
                }
                StatementKind::Apply { target, traits, .. } => {
                    let (id, binding) = ShapeId::split(&target.value).resolve(scope, declarations);
                    let kind = if !ShapeId::split(&id).exists(declarations, |shape| shape.is_public)
                    {
                        Kind::UnknownApplyTarget(id)
                    } else if prelude::lookup(id.split('$').next().unwrap_or_default()).is_some() {
                        Kind::ImmutablePrelude(id)
                    } else {
                        self.attach(&file, &id, None, traits, None, diagnostics);
                        continue;
                    };
                    diagnostics.push(Diagnostic {
                        kind,
                        primary: SourceRange::new(source, &target.span),
                        related: binding
                            .map(|import| SourceRange::new(source, &import.target.span)),
                    });
                }
                _ => {}
            }
        }
    }

    pub(super) fn is_trait_definition(&self, id: &str) -> bool {
        self.has_trait(id, "smithy.api#trait")
    }

    pub(super) fn has_trait(&self, target: &str, trait_id: &str) -> bool {
        self.values
            .get(target)
            .is_some_and(|values| values.contains_key(trait_id))
    }

    pub(super) fn resolve_enums<E>(
        &mut self,
        files: &[(&str, &Document)],
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let failed = self.failed_values.get(ENUM_VALUE);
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
                        if failed.is_some_and(|targets| targets.contains(&id)) {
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

    pub(super) fn into_traits(mut self) -> (BTreeMap<String, Traits>, defaults::Sources) {
        let mut defaults = defaults::Sources {
            locations: BTreeMap::new(),
            unresolved: self.failed_values.remove(defaults::ID).unwrap_or_default(),
        };
        let traits = self
            .values
            .into_iter()
            .filter(|(_, values)| !values.is_empty())
            .map(|(target, values)| {
                if let Some((_, location)) = values.get(defaults::ID) {
                    drop(defaults.locations.insert(target.clone(), location.clone()));
                }
                (
                    target,
                    values
                        .into_iter()
                        .map(|(id, (value, _))| (id, value))
                        .collect(),
                )
            })
            .collect();
        (traits, defaults)
    }
}
