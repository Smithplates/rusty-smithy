use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};
use std::convert::Infallible;

use rusty_smithy_ast::{
    Document, EnumKind, Node, NodeKind, Shape, ShapeKind, SpannedText, StatementKind, Target, Trait,
};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, EnumValues, IndexedShape,
    MetadataValue as Value, ResolvedShape, Scope, SourceRange, TRAIT_ID, Traits, UNIT, defaults,
    enums, metadata, namespace, prelude, shape_id,
};

#[derive(Default)]
pub(super) struct Applications {
    values: BTreeMap<String, BTreeMap<String, (Value, SourceRange)>>,
    failed_values: HashMap<&'static str, HashSet<String>>,
}

pub(super) struct Application {
    pub(super) target: String,
    pub(super) id: String,
    value: Value,
    location: SourceRange,
    kind: &'static str,
    is_user_trait_reference: bool,
}

struct File<'a> {
    source: &'a str,
    scope: Scope<'a>,
    declarations: &'a Declarations<'a>,
    failed_values: &'a mut HashMap<&'static str, HashSet<String>>,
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
    pub(super) fn collect(
        &mut self,
        file_index: usize,
        source: &str,
        document: &Document,
        scope: Scope<'_>,
        declarations: &Declarations<'_>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Vec<Application> {
        let mut applications = Vec::new();
        let mut file = File {
            source,
            scope,
            declarations,
            failed_values: &mut self.failed_values,
        };
        let namespace = namespace(document);
        for statement in &document.statements {
            match &statement.kind {
                StatementKind::Shape(shape) => {
                    for (shape, marker) in crate::operation::definitions(shape) {
                        let id = format!("{namespace}#{}", shape.name.value);
                        if !crate::is_indexed_declaration(declarations.get(&id), file_index, shape)
                        {
                            continue;
                        }
                        if let Some(marker) = marker {
                            // All files are collected before explicit applications are merged.
                            drop(self.values.entry(id.clone()).or_default().insert(
                                marker.into(),
                                (
                                    Value::Object(BTreeMap::new()),
                                    SourceRange::new(source, &shape.name.span),
                                ),
                            ));
                        }
                        file.attach(
                            &id,
                            shape.annotations.documentation.as_ref(),
                            &shape.annotations.traits,
                            None,
                            &mut applications,
                            diagnostics,
                        );
                        file.attach_members(&id, shape, &mut applications, diagnostics);
                    }
                }
                StatementKind::Apply { target, traits, .. } => {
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
        trait_definitions: &HashSet<String>,
        declarations: &Declarations<'_>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        for Application {
            target,
            id,
            value,
            location,
            kind,
            is_user_trait_reference,
        } in applications
        {
            if is_user_trait_reference && !trait_definitions.contains(&id) {
                continue;
            }
            // Numeric trait equality can discard the original spelling.
            let invalid = if id == defaults::ID {
                defaults::check_number(&target, &value).map(|kind| (defaults::ID, kind))
            } else if id == ENUM_VALUE {
                let member_shape = target
                    .split_once('$')
                    .and_then(|(root, _)| declarations.get(root))
                    .map(|(_, shape)| &shape.kind);
                match member_shape {
                    Some(ShapeKind::Enum {
                        kind: EnumKind::Integer,
                        ..
                    }) => enums::integer_value(&target, Some(&value)).err(),
                    Some(ShapeKind::Enum {
                        kind: EnumKind::String,
                        ..
                    }) => None,
                    _ => Some(Kind::InvalidEnumValueTarget(target.clone())),
                }
                .map(|kind| (ENUM_VALUE, kind))
            } else {
                None
            };
            if let Some((trait_id, kind)) = invalid {
                if !matches!(kind, Kind::InvalidEnumValueTarget(_)) {
                    let _ = self
                        .failed_values
                        .entry(trait_id)
                        .or_default()
                        .insert(target);
                }
                diagnostics.push(Diagnostic {
                    kind,
                    primary: location,
                    related: None,
                });
                continue;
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

    pub(super) fn resolve_enums<'a, E>(
        &mut self,
        ordered: &[IndexedShape<'a>],
        resolved: &BTreeMap<String, ResolvedShape>,
        emit: &mut Emit<'_, E>,
    ) -> Result<BTreeMap<&'a str, EnumValues<SourceRange>>, E> {
        // Infer only after collecting `apply` statements from every file.
        let failed = self.failed_values.get(ENUM_VALUE);
        let mut enum_values = BTreeMap::new();
        for &IndexedShape {
            id: root,
            source,
            shape,
            ..
        } in ordered
        {
            let ShapeKind::Enum { kind, members, .. } = &shape.kind else {
                continue;
            };
            let mut values = EnumValues::new(*kind);
            let mut names = HashSet::new();
            for (member, resolved) in members.iter().zip(resolved[root].members()) {
                let name = &member.name;
                if !names.insert(name.value.as_str()) {
                    continue;
                }
                if resolved.target != UNIT {
                    values.incomplete = true;
                    continue;
                }
                let id = format!("{root}${}", name.value);
                let traits = self.values.entry(id.clone()).or_default();
                let name_location = || SourceRange::new(source, &name.span);
                if let Entry::Vacant(entry) = traits.entry(ENUM_VALUE.into()) {
                    if failed.is_some_and(|targets| targets.contains(&id)) {
                        values.incomplete = true;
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
                    let related = related.cloned();
                    values.incomplete |= matches!(kind, Kind::InvalidEnumValue(..));
                    emit(Diagnostic {
                        kind,
                        primary: location(),
                        related,
                    })?;
                }
            }
            drop(enum_values.insert(root, values));
        }
        Ok(enum_values)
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

impl File<'_> {
    fn attach_members(
        &mut self,
        id: &str,
        shape: &Shape,
        applications: &mut Vec<Application>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let is_enum = matches!(shape.kind, ShapeKind::Enum { .. });
        let unique_members = is_enum || matches!(shape.kind, ShapeKind::Structure { .. });
        let mut names = HashSet::new();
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
                if let Some(default) = &member.default {
                    diagnostics.push(Diagnostic {
                        kind: Kind::InvalidDefaultTarget(member_id()),
                        primary: SourceRange::new(self.source, &default.span),
                        related: None,
                    });
                }
            } else if let Target::EnumValue(value) = &member.target {
                let span = value.as_ref().map_or(&member.name.span, |node| &node.span);
                diagnostics.push(Diagnostic {
                    kind: Kind::UnexpectedEnumValue(member_id()),
                    primary: SourceRange::new(self.source, span),
                    related: None,
                });
            }
            if unique_members && !names.insert(member.name.value.as_str()) {
                continue;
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
            let assignment = match &member.target {
                Target::EnumValue(Some(node)) if is_enum => Some((ENUM_VALUE, node)),
                Target::EnumValue(_) => None,
                _ if !is_enum => member.default.as_ref().map(|node| (defaults::ID, node)),
                _ => None,
            };
            if let Some((id, node)) = assignment {
                self.attach_assignment(&member_id(), id, node, applications, diagnostics);
            }
        }
    }

    fn trait_value(
        &mut self,
        target: &str,
        id: &str,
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
        if value.is_none()
            && let Some(id) = [ENUM_VALUE, defaults::ID]
                .into_iter()
                .find(|&key| key == id)
        {
            let _ = self
                .failed_values
                .entry(id)
                .or_default()
                .insert(target.into());
        }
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
            ..
        } = *self;
        if let Some(doc) = documentation {
            applications.push(Application {
                target: target.to_owned(),
                id: "smithy.api#documentation".into(),
                value: Value::String(doc.value.clone()),
                location: SourceRange::new(source, &doc.span),
                kind: "string",
                is_user_trait_reference: false,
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
            let (kind, is_user_trait_reference) = if let Some((_, shape)) = declarations.get(&id) {
                // `apply` can provide `@trait` in any file. Verify after all applications.
                diagnostics.push(Diagnostic {
                    kind: Kind::NotATrait(id.clone()),
                    primary: SourceRange::new(source, &annotation.id.span),
                    related,
                });
                (shape.kind.keyword(), true)
            } else if let Some(shape) =
                prelude::lookup(&id).filter(|shape| exists && shape.is_trait)
            {
                (shape.kind, false)
            } else {
                let kind = if exists {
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
            if id == TRAIT_ID
                && declarations
                    .get(target)
                    .is_some_and(|(_, shape)| matches!(shape.kind, ShapeKind::Operation { .. }))
            {
                diagnostics.push(Diagnostic {
                    kind: Kind::InvalidOperationTraitDefinition(target.into()),
                    primary: SourceRange::new(source, &annotation.span),
                    related: None,
                });
                continue;
            }
            let Some(value) =
                self.trait_value(target, &id, annotation.value.as_ref(), kind, diagnostics)
            else {
                continue;
            };
            applications.push(Application {
                target: target.to_owned(),
                id,
                value,
                location: SourceRange::new(source, &annotation.span),
                kind,
                is_user_trait_reference,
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

    fn attach_assignment(
        &mut self,
        target: &str,
        id: &str,
        node: &Node,
        applications: &mut Vec<Application>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let kind = "document";
        if let Some(value) = self.trait_value(target, id, Some(node), kind, diagnostics) {
            applications.push(Application {
                target: target.to_owned(),
                id: id.into(),
                value,
                location: SourceRange::new(self.source, &node.span),
                kind,
                is_user_trait_reference: false,
            });
        }
    }
}
