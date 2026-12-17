use std::collections::{BTreeMap, HashSet, btree_map::Entry};
use std::convert::Infallible;

use rusty_smithy_ast::{
    Document, EnumKind, Node, NodeKind, Shape, ShapeKind, SpannedText, StatementKind, Target, Trait,
};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, MetadataValue as Value, Scope,
    SourceRange, TRAIT_ID, Traits, defaults, enums,
    indexes::{IDX, INDEXED, IndexLocations},
    metadata,
    mixins::MIXIN,
    namespace, prelude, shape_id,
};

pub(super) type MixinLocations = BTreeMap<String, (usize, SourceRange)>;

#[derive(Default)]
pub(super) struct Applications {
    values: BTreeMap<String, BTreeMap<String, (Value, SourceRange)>>,
    mixin_locations: MixinLocations,
}

pub(super) struct Application {
    pub(super) target: String,
    pub(super) id: String,
    value: Option<Value>,
    pub(super) is_apply: bool,
    location: SourceRange,
    kind: &'static str,
    is_user_trait_reference: bool,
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
                        let start = applications.len();
                        file.attach(&id, None, traits, None, &mut applications, diagnostics);
                        for application in &mut applications[start..] {
                            application.is_apply = true;
                        }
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

    pub(super) fn merge(
        &mut self,
        file_index: usize,
        applications: impl IntoIterator<Item = Application>,
        is_trait: impl Fn(&str) -> bool,
        declarations: &Declarations<'_>,
        defaults: &mut defaults::Sources,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        for Application {
            target,
            id,
            value,
            location,
            kind,
            is_user_trait_reference,
            ..
        } in applications
        {
            if is_user_trait_reference && !is_trait(&id) {
                continue;
            }
            let Some(value) = value else {
                defaults.record_failure(&id, target);
                continue;
            };
            // Numeric trait equality can discard the original spelling.
            let invalid = if id == defaults::ID {
                defaults::check_number(&target, &value).map(|kind| (defaults::ID, kind))
            } else if id == ENUM_VALUE {
                let member_shape = target
                    .split_once('$')
                    .and_then(|(root, _)| declarations.get(root))
                    .map(|declaration| &declaration.shape.kind);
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
                    defaults.record_failure(trait_id, target);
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
                    if entry.key() == MIXIN {
                        drop(
                            self.mixin_locations
                                .insert(target, (file_index, location.clone())),
                        );
                    }
                    let _ = entry.insert((value, location));
                }
                Entry::Occupied(mut entry) => {
                    if !entry.get_mut().0.merge_trait(value, Some(kind)) {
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

    pub(super) fn finish(
        self,
        defaults: &mut defaults::Sources,
        enum_values: &mut BTreeMap<String, SourceRange>,
        index_locations: &mut IndexLocations,
    ) -> (BTreeMap<String, Traits>, MixinLocations) {
        let traits = self
            .values
            .into_iter()
            .filter(|(_, values)| !values.is_empty())
            .map(|(target, values)| {
                for (id, spans) in [
                    (defaults::ID, &mut defaults.locations),
                    (ENUM_VALUE, &mut *enum_values),
                ] {
                    if let Some((_, location)) = values.get(id) {
                        drop(spans.insert(target.clone(), location.clone()));
                    }
                }
                for id in [IDX, INDEXED] {
                    if let Some((_, location)) = values.get(id) {
                        drop(
                            index_locations
                                .entry(id.to_owned())
                                .or_default()
                                .insert(target.clone(), location.clone()),
                        );
                    }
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
        defaults
            .unresolved
            .retain(|id| !defaults.locations.contains_key(id));
        defaults
            .failed_enum_values
            .retain(|id| !enum_values.contains_key(id));
        (traits, self.mixin_locations)
    }
}

impl File<'_> {
    fn attach_members(
        &self,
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
            let assignment = match &member.target {
                Target::EnumValue(Some(node)) if is_enum => Some((ENUM_VALUE, node)),
                Target::EnumValue(_) => None,
                _ => member.default.as_ref().map(|node| (defaults::ID, node)),
            };
            if let Some((id, node)) = assignment {
                self.attach_assignment(&member_id(), id, node, applications, diagnostics);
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
            ..
        } = *self;
        if let Some(doc) = documentation {
            applications.push(Application {
                target: target.to_owned(),
                id: "smithy.api#documentation".into(),
                value: Some(Value::String(doc.value.clone())),
                is_apply: false,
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
            let (kind, is_user_trait_reference) = if let Some(declaration) = declarations.get(&id) {
                // `apply` can provide `@trait` in any file. Verify after all applications.
                diagnostics.push(Diagnostic {
                    kind: Kind::NotATrait(id.clone()),
                    primary: SourceRange::new(source, &annotation.id.span),
                    related,
                });
                (declaration.shape.kind.keyword(), true)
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
                    .is_some_and(|d| matches!(d.shape.kind, ShapeKind::Operation { .. }))
            {
                diagnostics.push(Diagnostic {
                    kind: Kind::InvalidOperationTraitDefinition(target.into()),
                    primary: SourceRange::new(source, &annotation.span),
                    related: None,
                });
                continue;
            }
            let value = self.trait_value(annotation.value.as_ref(), kind, diagnostics);
            if value.is_none() && id != defaults::ID && id != ENUM_VALUE {
                continue;
            }
            applications.push(Application {
                is_apply: false,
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
        &self,
        target: &str,
        id: &str,
        node: &Node,
        applications: &mut Vec<Application>,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let kind = "document";
        let value = self.trait_value(Some(node), kind, diagnostics);
        applications.push(Application {
            is_apply: false,
            target: target.to_owned(),
            id: id.into(),
            value,
            location: SourceRange::new(self.source, &node.span),
            kind,
            is_user_trait_reference: false,
        });
    }
}
