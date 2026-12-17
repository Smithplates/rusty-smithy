use std::cell::OnceCell;
use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};
use std::convert::Infallible;

use rusty_smithy_ast::{
    Document, EnumKind, Node, NodeKind, Shape, ShapeKind, SpannedText, StatementKind, Target, Trait,
};

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, EnumValues,
    MetadataValue as Value, ResolvedShape, Scope, SourceRange, TRAIT_ID, Traits, UNIT,
    aggregate::{Aggregate, Origin},
    defaults, enums, metadata, operation, prelude, shape_id,
};

type LocatedTraits = BTreeMap<String, BTreeMap<String, (Value, SourceRange)>>;

#[derive(Default)]
pub(super) struct Applications {
    values: LocatedTraits,
    failed_values: HashMap<&'static str, HashSet<String>>,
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
    failed_values: &'a mut HashMap<&'static str, HashSet<String>>,
    relationships: &'a Relationships<'a>,
}

#[derive(Default)]
struct Candidates<'a> {
    annotations: Vec<(Option<&'a Node>, Scope<'a>)>,
    effective: OnceCell<Option<operation::TraitValue>>,
}

#[derive(Default)]
pub(super) struct Relationships<'a> {
    candidates: BTreeMap<String, BTreeMap<String, Candidates<'a>>>,
}

impl<'a> Relationships<'a> {
    pub(super) fn index(
        &mut self,
        file_index: usize,
        file: (&str, &'a Document),
        scope: Scope<'a>,
        declarations: &Declarations<'_>,
    ) {
        visit_roots(
            file_index,
            file,
            scope,
            declarations,
            |traits| traits.iter().any(is_relationship_spelling),
            |root| {
                let Ok(root) = root else { return };
                if shape_id::is_member_id(&root.id) {
                    return;
                }
                for annotation in root.traits.iter().filter(|a| is_relationship_spelling(a)) {
                    let (id, exists, _) =
                        shape_id::resolve(&annotation.id.value, scope, declarations);
                    if exists
                        && operation::is_relationship_trait(&id)
                        && !(id == TRAIT_ID && operation::is_operation(&root.id, declarations))
                    {
                        self.candidates
                            .entry(root.id.clone())
                            .or_default()
                            .entry(id)
                            .or_default()
                            .annotations
                            .push((annotation.value.as_ref(), scope));
                    }
                }
            },
        );
    }

    pub(super) fn value(
        &self,
        target: &str,
        id: &str,
        declarations: &Declarations<'_>,
    ) -> Option<operation::TraitValue> {
        if declarations.get(target).and_then(|decl| decl.io_marker) == Some(id) {
            return Some(operation::TraitValue::Object);
        }
        let candidates = self.candidates.get(target)?.get(id)?;
        // These prelude traits retain the first resolvable value. Lowering and
        // conflict diagnostics belong to the ordinary, source-ordered pass.
        *candidates.effective.get_or_init(|| {
            candidates.annotations.iter().find_map(|&(node, scope)| {
                if node.is_some_and(|node| !metadata::has_resolved_ids(node, scope, declarations)) {
                    return None;
                }
                Some(operation::TraitValue::of_node(id, node))
            })
        })
    }
}

fn is_relationship_spelling(annotation: &Trait) -> bool {
    let name = annotation.id.value.as_str();
    operation::is_relationship_trait(name)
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
        relationships: &Relationships<'_>,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Vec<Application> {
        let mut applications = Vec::new();
        let mut file = File {
            source,
            scope,
            declarations,
            failed_values: &mut self.failed_values,
            relationships,
        };
        visit_roots(
            file_index,
            (source, document),
            scope,
            declarations,
            |_| true,
            |root| match root {
                Ok(RootApplication { id, shape, traits }) => {
                    file.attach(
                        &id,
                        shape.and_then(|shape| shape.annotations.documentation.as_ref()),
                        traits,
                        None,
                        &mut applications,
                        diagnostics,
                    );
                    if let Some(shape) = shape {
                        file.attach_members(&id, shape, &mut applications, diagnostics);
                    }
                }
                Err(diagnostic) => diagnostics.push(diagnostic),
            },
        );
        applications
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
                    if entry.key() == operation::MIXIN
                        && operation::is_operation(&target, declarations)
                        && let Err(kind) = operation::is_operation_mixin(
                            &target,
                            Some(operation::TraitValue::of_value(&value)),
                        )
                    {
                        diagnostics.push(Diagnostic {
                            kind,
                            primary: location.clone(),
                            related: None,
                        });
                    }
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
        ordered: &'a [(&str, Aggregate<'_>)],
        resolved: &BTreeMap<String, ResolvedShape>,
        emit: &mut Emit<'_, E>,
    ) -> Result<BTreeMap<&'a str, EnumValues<SourceRange>>, E> {
        // Infer only after collecting `apply` statements from every file.
        let failed = self.failed_values.get(ENUM_VALUE);
        let mut enum_values = BTreeMap::new();
        for (source, aggregate) in ordered {
            let Some((root, Origin::Named(shape, _))) = &aggregate.definition else {
                continue;
            };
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
            drop(enum_values.insert(root.as_str(), values));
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
                let traits = values
                    .into_iter()
                    .map(|(id, (value, location))| {
                        if id == defaults::ID {
                            drop(defaults.locations.insert(target.clone(), location));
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
        let is_structure = matches!(shape.kind, ShapeKind::Structure { .. });
        let unique_members = is_enum || is_structure;
        let mut names = HashSet::new();
        for member in shape.kind.members() {
            let mut index = member.index.as_ref();
            let member_id = || format!("{id}${}", member.name.value);
            if is_enum && let Some(digits) = index.take() {
                diagnostics.push(Diagnostic {
                    kind: Kind::UnexpectedEnumIndex(member_id()),
                    primary: SourceRange::new(self.source, &digits.span),
                    related: None,
                });
            }
            if !is_structure && let Some(default) = &member.default {
                diagnostics.push(Diagnostic {
                    kind: Kind::InvalidDefaultTarget(member_id()),
                    primary: SourceRange::new(self.source, &default.span),
                    related: None,
                });
            }
            if !is_enum && let Target::EnumValue(value) = &member.target {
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
                _ if is_structure => member.default.as_ref().map(|node| (defaults::ID, node)),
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
            relationships,
            ..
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
                let is_trait = relationships.value(&id, TRAIT_ID, declarations).is_some();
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
            if id == TRAIT_ID && operation::is_operation(target, declarations) {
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
            });
        }
    }
}

struct RootApplication<'a> {
    id: String,
    shape: Option<&'a Shape>,
    traits: &'a [Trait],
}

fn visit_roots<'a>(
    file_index: usize,
    (source, document): (&str, &'a Document),
    scope: Scope<'_>,
    declarations: &Declarations<'_>,
    visits: impl Fn(&[Trait]) -> bool,
    mut visit: impl FnMut(Result<RootApplication<'a>, Diagnostic>),
) {
    let namespace = crate::namespace(document);
    for statement in &document.statements {
        match &statement.kind {
            StatementKind::Shape(shape) => {
                for (shape, _) in operation::definitions(shape) {
                    let traits = &shape.annotations.traits;
                    if visits(traits) {
                        let id = format!("{namespace}#{}", shape.name.value);
                        if crate::is_indexed_declaration(declarations.get(&id), file_index, shape) {
                            visit(Ok(RootApplication {
                                id,
                                shape: Some(shape),
                                traits,
                            }));
                        }
                    }
                }
            }
            StatementKind::Apply { target, traits, .. } if visits(traits) => {
                let (id, exists, import) = shape_id::resolve(&target.value, scope, declarations);
                let kind = if !exists {
                    Kind::UnknownApplyTarget(id)
                } else if prelude::lookup(id.split('$').next().unwrap_or_default()).is_some() {
                    Kind::ImmutablePrelude(id)
                } else {
                    visit(Ok(RootApplication {
                        id,
                        shape: None,
                        traits,
                    }));
                    continue;
                };
                visit(Err(Diagnostic {
                    kind,
                    primary: SourceRange::new(source, &target.span),
                    related: import.map(|target| SourceRange::new(source, &target.span)),
                }));
            }
            _ => {}
        }
    }
}
