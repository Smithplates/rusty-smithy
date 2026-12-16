use std::collections::{BTreeMap, btree_map::Entry};
use std::convert::Infallible;

use rusty_smithy_ast::{Document, ShapeKind, SpannedText, StatementKind, Trait};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, MetadataValue as Value, Scope, ShapeId,
    SourceRange, Traits, metadata, namespace, prelude,
};

#[derive(Default)]
pub(super) struct Applications {
    values: BTreeMap<String, BTreeMap<String, (Value, SourceRange)>>,
}

struct File<'a> {
    source: &'a str,
    scope: Scope<'a>,
    declarations: &'a Declarations<'a>,
}

impl Applications {
    fn attach(
        &mut self,
        file: &File<'_>,
        target: &str,
        documentation: Option<&SpannedText>,
        traits: &[Trait],
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let File {
            source,
            scope,
            declarations,
        } = *file;
        if documentation.is_none() && traits.is_empty() {
            return;
        }
        let values = self.values.entry(target.to_owned()).or_default();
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
        for annotation in traits {
            let (id, binding) = ShapeId::split(&annotation.id.value).resolve(scope, declarations);
            let related = binding.map(|import| SourceRange::new(source, &import.target.span));
            let kind = if let Some((_, shape)) = declarations.get(&id) {
                // `apply` can provide `@trait` in any file. Verify after all applications.
                diagnostics.push(Diagnostic {
                    kind: Kind::NotATrait(id.clone()),
                    primary: SourceRange::new(source, &annotation.id.span),
                    related,
                });
                match &shape.kind {
                    ShapeKind::Structure { .. } => "structure",
                    ShapeKind::Simple(kind) => kind.keyword(),
                }
            } else if let Some(shape) =
                prelude::lookup(&id).filter(|shape| shape.is_public && shape.is_trait)
            {
                shape.kind
            } else {
                let kind = if ShapeId::split(&id).exists(declarations, |shape| shape.is_public) {
                    Kind::NotATrait(id)
                } else {
                    Kind::UnknownTrait(id)
                };
                diagnostics.push(Diagnostic {
                    kind,
                    primary: SourceRange::new(source, &annotation.id.span),
                    related,
                });
                continue;
            };
            let value = if let Some(node) = &annotation.value {
                let Ok(value) =
                    metadata::resolve_node(source, node, scope, declarations, &mut |d| {
                        diagnostics.push(d);
                        Ok::<_, Infallible>(())
                    });
                let Some(value) = value else {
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
                    let id = format!("{namespace}#{}", shape.name.value);
                    self.attach(
                        &file,
                        &id,
                        shape.annotations.documentation.as_ref(),
                        &shape.annotations.traits,
                        diagnostics,
                    );
                    if let ShapeKind::Structure { members, .. } = &shape.kind {
                        for member in members {
                            if member.annotations.first_span().is_some() {
                                self.attach(
                                    &file,
                                    &format!("{id}${}", member.name.value),
                                    member.annotations.documentation.as_ref(),
                                    &member.annotations.traits,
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
                        self.attach(&file, &id, None, traits, diagnostics);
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

    pub(super) fn into_traits(self) -> BTreeMap<String, Traits> {
        self.values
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
            .collect()
    }
}
