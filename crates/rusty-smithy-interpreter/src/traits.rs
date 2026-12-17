use std::collections::{BTreeMap, HashSet, btree_map::Entry};
use std::convert::Infallible;

use rusty_smithy_ast::{
    Document, Node, NodeKind, Shape, ShapeKind, SpannedText, StatementKind, Trait,
};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, MetadataValue as Value, Scope, SourceRange,
    TRAIT_ID, Traits, metadata, namespace, prelude, shape_id,
};

#[derive(Default)]
pub(super) struct Applications {
    values: BTreeMap<String, BTreeMap<String, (Value, SourceRange)>>,
}

pub(super) struct Application {
    target: String,
    id: String,
    value: Value,
    location: SourceRange,
    kind: &'static str,
}

struct File<'a> {
    source: &'a str,
    scope: Scope<'a>,
    declarations: &'a Declarations<'a>,
    definitions: &'a HashSet<String>,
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

impl File<'_> {
    fn trait_value(
        &self,
        node: Option<&Node>,
        kind: &str,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Option<Value> {
        let Some(node) = node else {
            return Some(match kind {
                "structure" | "map" => Value::Object(BTreeMap::new()),
                "list" => Value::Array(Vec::new()),
                _ => Value::Null,
            });
        };
        let Ok(value) =
            metadata::resolve_node(self.source, node, self.scope, self.declarations, &mut |d| {
                diagnostics.push(d);
                Ok::<_, Infallible>(())
            });
        value
    }
}

impl Applications {
    pub(super) fn merge(
        &mut self,
        applications: Vec<Application>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        for Application {
            target,
            id,
            value,
            location,
            kind,
        } in applications
        {
            match self.values.entry(target.clone()).or_default().entry(id) {
                Entry::Vacant(entry) => {
                    let _ = entry.insert((value, location));
                }
                Entry::Occupied(mut entry) => {
                    if !entry.get_mut().0.merge_trait(value, kind) {
                        diagnostics.push(Diagnostic {
                            kind: Kind::TraitConflict {
                                target,
                                trait_id: entry.key().clone(),
                            },
                            primary: location,
                            related: Some(entry.get().1.clone()),
                        });
                    }
                }
            }
        }
    }

    pub(super) fn into_traits(self) -> BTreeMap<String, Traits> {
        self.values
            .into_iter()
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

impl File<'_> {
    fn attach(
        &self,
        target: &str,
        documentation: Option<&SpannedText>,
        traits: &[Trait],
        index: Option<&SpannedText>,
        applications: &mut Vec<Application>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let Self {
            source,
            scope,
            declarations,
            definitions,
        } = *self;
        if let Some(doc) = documentation {
            applications.push(Application {
                target: target.to_owned(),
                id: "smithy.api#documentation".into(),
                value: Value::String(doc.value.clone()),
                location: SourceRange::new(source, &doc.span),
                kind: "string",
            });
        }
        let shorthand = index
            .filter(|index| {
                matches!(index.value.as_bytes().first(), Some(b'1'..=b'9'))
                    && index.value.parse::<i32>().is_ok()
            })
            .map(index_trait);
        for annotation in traits.iter().chain(&shorthand) {
            let (id, exists, import) = shape_id::resolve(&annotation.id.value, scope, declarations);
            let related = import.map(|target| SourceRange::new(source, &target.span));
            let (kind, is_trait) = if let Some(declaration) = declarations.get(&id) {
                let is_trait = definitions.contains(&id);
                if !is_trait {
                    diagnostics.push(Diagnostic {
                        kind: Kind::NotATrait(id.clone()),
                        primary: SourceRange::new(source, &annotation.id.span),
                        related: related.or_else(|| Some(declaration.name_range())),
                    });
                }
                let kind = match &declaration.shape.kind {
                    ShapeKind::Structure { .. } => "structure",
                    ShapeKind::Simple(kind) => kind.keyword(),
                };
                (kind, is_trait)
            } else if let Some(shape) =
                prelude::lookup(&id).filter(|shape| exists && shape.is_trait)
            {
                (shape.kind, true)
            } else {
                let (kind, related) = if exists {
                    let related = related.or_else(|| shape_id::member_range(&id, declarations));
                    (Kind::NotATrait(id), related)
                } else {
                    (Kind::UnknownTrait(id), related)
                };
                diagnostics.push(Diagnostic {
                    kind,
                    primary: SourceRange::new(source, &annotation.id.span),
                    related,
                });
                continue;
            };
            let Some(value) = self.trait_value(annotation.value.as_ref(), kind, diagnostics) else {
                continue;
            };
            // Report unresolved arguments even on a non-trait, but never merge it.
            if !is_trait {
                continue;
            }
            applications.push(Application {
                target: target.to_owned(),
                id,
                value,
                location: SourceRange::new(source, &annotation.span),
                kind,
            });
        }
        if let (Some(index), None) = (index, shorthand) {
            diagnostics.push(Diagnostic {
                kind: Kind::InvalidMemberIndex,
                primary: SourceRange::new(source, &index.span),
                related: None,
            });
        }
    }
}

fn accepted_shape_id(
    file_index: usize,
    namespace: &str,
    shape: &Shape,
    declarations: &Declarations<'_>,
) -> Option<String> {
    let id = format!("{namespace}#{}", shape.name.value);
    let declaration = declarations.get(&id)?;
    (declaration.file_index == file_index && std::ptr::eq(declaration.shape, shape)).then_some(id)
}

pub(super) fn discover_definitions(
    file_index: usize,
    source: &str,
    document: &Document,
    scope: Scope<'_>,
    declarations: &Declarations<'_>,
    definitions: &mut HashSet<String>,
) {
    let namespace = namespace(document);
    let is_marker = |annotation: &Trait| {
        let name = annotation.id.value.as_str();
        if !matches!(name, "trait" | TRAIT_ID) {
            return false;
        }
        let (id, exists, _) = shape_id::resolve(name, scope, declarations);
        // An unresolved marker argument invalidates the application. Report it in file order.
        exists
            && id == TRAIT_ID
            && annotation.value.as_ref().is_none_or(|node| {
                matches!(
                    metadata::resolve_node(source, node, scope, declarations, &mut |_| Err(())),
                    Ok(Some(_))
                )
            })
    };
    for statement in &document.statements {
        let target = match &statement.kind {
            StatementKind::Shape(shape) if shape.annotations.traits.iter().any(is_marker) => {
                accepted_shape_id(file_index, namespace, shape, declarations)
            }
            StatementKind::Apply { target, traits, .. } if traits.iter().any(is_marker) => {
                let (id, exists, _) = shape_id::resolve(&target.value, scope, declarations);
                (exists && declarations.contains_key(&id)).then_some(id)
            }
            _ => None,
        };
        if let Some(id) = target {
            let _ = definitions.insert(id);
        }
    }
}

pub(super) fn collect(
    file_index: usize,
    source: &str,
    document: &Document,
    scope: Scope<'_>,
    declarations: &Declarations<'_>,
    definitions: &HashSet<String>,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<Application> {
    let mut applications = Vec::new();
    let file = File {
        source,
        scope,
        declarations,
        definitions,
    };
    let namespace = namespace(document);
    for statement in &document.statements {
        match &statement.kind {
            StatementKind::Shape(shape) => {
                let Some(id) = accepted_shape_id(file_index, namespace, shape, declarations) else {
                    continue;
                };
                file.attach(
                    &id,
                    shape.annotations.documentation.as_ref(),
                    &shape.annotations.traits,
                    None,
                    &mut applications,
                    diagnostics,
                );
                if let ShapeKind::Structure { members, .. } = &shape.kind {
                    for member in members {
                        if member.annotations.first_span().is_some() || member.index.is_some() {
                            file.attach(
                                &format!("{id}${}", member.name.value),
                                member.annotations.documentation.as_ref(),
                                &member.annotations.traits,
                                member.index.as_ref(),
                                &mut applications,
                                diagnostics,
                            );
                        }
                    }
                }
            }
            StatementKind::Apply { target, traits, .. } => {
                let (id, exists, import) = shape_id::resolve(&target.value, scope, declarations);
                let kind = if !exists {
                    Kind::UnknownApplyTarget(id)
                } else if prelude::lookup(id.split('$').next().unwrap_or_default()).is_some() {
                    Kind::ImmutablePrelude(id)
                } else {
                    file.attach(&id, None, traits, None, &mut applications, diagnostics);
                    continue;
                };
                diagnostics.push(Diagnostic {
                    kind,
                    primary: SourceRange::new(source, &target.span),
                    related: import.map(|target| SourceRange::new(source, &target.span)),
                });
            }
            _ => {}
        }
    }
    applications
}
