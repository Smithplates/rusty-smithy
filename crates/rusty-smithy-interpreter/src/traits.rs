use std::collections::{BTreeMap, HashSet, btree_map::Entry};
use std::convert::Infallible;

use rusty_smithy_ast::{
    Document, EnumKind, Node, NodeKind, Shape, ShapeKind, SpannedText, StatementKind, Target, Trait,
};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, EnumValues,
    MetadataValue as Value, ResolvedShape, Scope, SourceRange, TRAIT_ID, Traits, UNIT, enums,
    metadata, namespace, operation, prelude, shape_id,
};

type LocatedTraits = BTreeMap<String, BTreeMap<String, (Value, SourceRange)>>;

#[derive(Default)]
pub(super) struct Applications {
    values: LocatedTraits,
    failed_enum_values: HashSet<String>,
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
    failed_enum_values: &'a mut HashSet<String>,
    values: &'a LocatedTraits,
    phase: Phase<'a>,
}

#[derive(Clone, Copy)]
pub(super) enum Phase<'a> {
    Relationships(&'a HashSet<String>),
    Remaining(&'a HashSet<String>),
}

impl Phase<'_> {
    fn is_remaining(self) -> bool {
        matches!(self, Self::Remaining(_))
    }

    fn visits(self, traits: &[Trait]) -> bool {
        self.is_remaining() || traits.iter().any(is_relationship_spelling)
    }

    fn includes(self, target: &str, id: &str, declarations: &Declarations<'_>) -> bool {
        let (Self::Relationships(targets) | Self::Remaining(targets)) = self;
        let early = !shape_id::is_member_id(target)
            && operation::is_relationship_trait(
                id,
                || {
                    declarations.get(target).is_some_and(|declaration| {
                        matches!(declaration.shape.kind, ShapeKind::Operation { .. })
                    })
                },
                || targets.contains(target),
            );
        early != self.is_remaining()
    }

    fn may_include(self, is_root: bool, annotation: &Trait) -> bool {
        self.is_remaining() || (is_root && is_relationship_spelling(annotation))
    }
}

fn is_relationship_spelling(annotation: &Trait) -> bool {
    let name = annotation.id.value.as_str();
    operation::is_relationship_trait(name, || true, || true)
        || matches!(
            name,
            "trait" | "input" | "output" | "mixin" | "private" | "error"
        )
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
    pub(super) fn seed_io_markers(&mut self, declarations: &Declarations<'_>) {
        // Seed before any explicit merge so marker conflicts point to the explicit application.
        for (id, declaration) in declarations {
            if let Some(marker) = declaration.io_marker {
                drop(self.values.entry(id.clone()).or_default().insert(
                    marker.into(),
                    (Value::Object(BTreeMap::new()), declaration.name_range()),
                ));
            }
        }
    }

    pub(super) fn collect(
        &mut self,
        file_index: usize,
        (source, document): (&str, &Document),
        scope: Scope<'_>,
        declarations: &Declarations<'_>,
        phase: Phase<'_>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Vec<Application> {
        let mut applications = Vec::new();
        let mut file = File {
            source,
            scope,
            declarations,
            values: &self.values,
            phase,
            failed_enum_values: &mut self.failed_enum_values,
        };
        let namespace = namespace(document);
        for statement in &document.statements {
            match &statement.kind {
                StatementKind::Shape(shape) => {
                    for (shape, _) in operation::definitions(shape) {
                        if !phase.visits(&shape.annotations.traits) {
                            continue;
                        }
                        let Some(id) =
                            accepted_shape_id(file_index, namespace, shape, declarations)
                        else {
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
                        if phase.is_remaining() {
                            file.attach_members(&id, shape, &mut applications, diagnostics);
                        }
                    }
                }
                StatementKind::Apply { target, traits, .. } if phase.visits(traits) => {
                    let (id, exists, import) =
                        shape_id::resolve(&target.value, scope, declarations);
                    let kind = if !exists {
                        Kind::UnknownApplyTarget(id)
                    } else if prelude::lookup(id.split('$').next().unwrap_or_default()).is_some() {
                        Kind::ImmutablePrelude(id)
                    } else {
                        file.attach(&id, None, traits, None, &mut applications, diagnostics);
                        continue;
                    };
                    if phase.is_remaining() {
                        diagnostics.push(Diagnostic {
                            kind,
                            primary: SourceRange::new(source, &target.span),
                            related: import.map(|target| SourceRange::new(source, &target.span)),
                        });
                    }
                }
                _ => {}
            }
        }
        applications
    }

    pub(super) fn has_trait(&self, target: &str, trait_id: &str) -> bool {
        self.trait_value(target, trait_id).is_some()
    }

    pub(super) fn trait_value(&self, target: &str, trait_id: &str) -> Option<&Value> {
        self.values
            .get(target)?
            .get(trait_id)
            .map(|(value, _)| value)
    }

    pub(super) fn merge(
        &mut self,
        applications: Vec<Application>,
        declarations: &Declarations<'_>,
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
            if id == ENUM_VALUE {
                let member_shape = target
                    .split_once('$')
                    .and_then(|(root, _)| declarations.get(root))
                    .map(|declaration| &declaration.shape.kind);
                let result = match member_shape {
                    // Numeric trait equality can discard the original spelling.
                    Some(ShapeKind::Enum {
                        kind: EnumKind::Integer,
                        ..
                    }) => enums::integer_value(&target, Some(&value)).map(|_| ()),
                    Some(ShapeKind::Enum {
                        kind: EnumKind::String,
                        ..
                    }) => Ok(()),
                    _ => Err(Kind::InvalidEnumValueTarget(target.clone())),
                };
                if let Err(kind) = result {
                    if matches!(kind, Kind::InvalidEnumValue(..)) {
                        let _ = self.failed_enum_values.insert(target);
                    }
                    diagnostics.push(Diagnostic {
                        kind,
                        primary: location,
                        related: None,
                    });
                    continue;
                }
            }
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

    pub(super) fn resolve_enums<E>(
        &mut self,
        aggregates: &[(&str, &str, &Shape)],
        resolved: &BTreeMap<String, ResolvedShape>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        // Infer only after collecting `apply` statements from every file.
        for &(root, source, shape) in aggregates {
            let ShapeKind::Enum { kind, members, .. } = &shape.kind else {
                continue;
            };
            let mut values = EnumValues::new(*kind);
            let mut names = HashSet::new();
            for (member, resolved) in members.iter().zip(resolved[root].members()) {
                let name = &member.name;
                if !names.insert(name.value.as_str()) || resolved.target != UNIT {
                    continue;
                }
                let id = format!("{root}${}", name.value);
                let traits = self.values.entry(id.clone()).or_default();
                let name_location = || SourceRange::new(source, &name.span);
                if let Entry::Vacant(entry) = traits.entry(ENUM_VALUE.into()) {
                    if self.failed_enum_values.contains(&id) {
                        continue;
                    }
                    if *kind == EnumKind::String {
                        let _ = entry.insert((Value::String(name.value.clone()), name_location()));
                    }
                }
                let application = traits.get(ENUM_VALUE);
                let location = || application.map_or_else(name_location, |(_, span)| span.clone());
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
        Ok(())
    }

    pub(super) fn into_traits(self) -> (BTreeMap<String, Traits>, BTreeMap<String, SourceRange>) {
        let mut defaults = BTreeMap::new();
        let traits = self
            .values
            .into_iter()
            .filter(|(_, values)| !values.is_empty())
            .map(|(target, values)| {
                let traits = values
                    .into_iter()
                    .map(|(id, (value, location))| {
                        if id == crate::aggregate::DEFAULT {
                            drop(defaults.insert(target.clone(), location));
                        }
                        (id, value)
                    })
                    .collect();
                (target, traits)
            })
            .collect();
        (traits, defaults)
    }
}

impl File<'_> {
    fn attach_members(
        &mut self,
        id: &str,
        shape: &Shape,
        applications: &mut Vec<Application>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let is_enum = matches!(shape.kind, ShapeKind::Enum { .. });
        let mut enum_names = HashSet::new();
        for member in shape.kind.members() {
            let mut index = member.index.as_ref();
            let member_id = || format!("{id}${}", member.name.value);
            if is_enum {
                if let Some(digits) = index.take() {
                    diagnostics.push(Diagnostic {
                        kind: Kind::UnexpectedEnumIndex(member_id()),
                        primary: SourceRange::new(self.source, &digits.span),
                        related: None,
                    });
                }
                if !enum_names.insert(member.name.value.as_str()) {
                    continue;
                }
            } else if let Target::EnumValue(value) = &member.target {
                let span = value.as_ref().map_or(&member.name.span, |node| &node.span);
                diagnostics.push(Diagnostic {
                    kind: Kind::UnexpectedEnumValue(member_id()),
                    primary: SourceRange::new(self.source, span),
                    related: None,
                });
            }
            if member.annotations.first_span().is_some() || index.is_some() {
                self.attach(
                    &member_id(),
                    member.annotations.documentation.as_ref(),
                    &member.annotations.traits,
                    index,
                    applications,
                    diagnostics,
                );
            }
            if is_enum && let Target::EnumValue(Some(node)) = &member.target {
                self.attach_enum_value(&member_id(), node, applications, diagnostics);
            }
        }
    }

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

    fn attach(
        &mut self,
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
            values,
            phase,
            ..
        } = *self;
        if let Some(doc) = documentation.filter(|_| phase.is_remaining()) {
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
        let root = !shape_id::is_member_id(target);
        for annotation in traits
            .iter()
            .chain(&shorthand)
            .filter(|annotation| phase.may_include(root, annotation))
        {
            let (id, exists, import) = shape_id::resolve(&annotation.id.value, scope, declarations);
            if !phase.includes(target, &id, declarations) {
                continue;
            }
            let related = import.map(|target| SourceRange::new(source, &target.span));
            let (kind, is_trait) = if let Some(declaration) = declarations.get(&id) {
                let is_trait = values
                    .get(&id)
                    .is_some_and(|traits| traits.contains_key(TRAIT_ID));
                if !is_trait {
                    diagnostics.push(Diagnostic {
                        kind: Kind::NotATrait(id.clone()),
                        primary: SourceRange::new(source, &annotation.id.span),
                        related: related.or_else(|| Some(declaration.name_range())),
                    });
                }
                (declaration.shape.kind.keyword(), is_trait)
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
            if id == TRAIT_ID
                && declarations.get(target).is_some_and(|declaration| {
                    matches!(declaration.shape.kind, ShapeKind::Operation { .. })
                })
            {
                diagnostics.push(Diagnostic {
                    kind: Kind::InvalidOperationTraitDefinition(target.into()),
                    primary: SourceRange::new(source, &annotation.span),
                    related: None,
                });
                continue;
            }
            let Some(value) = self.trait_value(annotation.value.as_ref(), kind, diagnostics) else {
                if id == ENUM_VALUE {
                    let _ = self.failed_enum_values.insert(target.to_owned());
                }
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

    fn attach_enum_value(
        &mut self,
        target: &str,
        node: &Node,
        applications: &mut Vec<Application>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let kind = "document";
        if let Some(value) = self.trait_value(Some(node), kind, diagnostics) {
            applications.push(Application {
                target: target.to_owned(),
                id: ENUM_VALUE.into(),
                value,
                location: SourceRange::new(self.source, &node.span),
                kind,
            });
        } else {
            let _ = self.failed_enum_values.insert(target.to_owned());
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
    crate::is_indexed_declaration(declarations.get(&id), file_index, shape).then_some(id)
}
