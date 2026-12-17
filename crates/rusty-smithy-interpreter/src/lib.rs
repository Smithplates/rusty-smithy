//! Assembly and semantic validation of Smithy documents.

use std::collections::{BTreeMap, HashMap, btree_map::Entry};
use std::convert::Infallible;
use std::fmt;
use std::ops::Range;

use rusty_smithy_ast::{
    Document, EnumKind, Shape, ShapeKind, SimpleType, SpannedText, StatementKind,
};

mod aggregate;
mod binding;
mod conflicts;
mod defaults;
mod diagnostic;
mod entity;
mod enums;
mod indexes;
mod metadata;
mod mixins;
mod operation;
pub mod prelude;
mod reconcile;
mod schema;
mod selector;
mod shape_id;
mod target;
mod traits;
use shape_id::{Scope, ShapeId};

pub use diagnostic::{AssemblyReport, Diagnostic, DiagnosticKind, Severity, SourceRange};
pub use entity::{EntityRef, ResolvedResource, ResolvedService};
pub use enums::{ENUM_VALUE, EnumValues, UNIT};
pub use metadata::MetadataValue;
pub use operation::ResolvedOperation;
pub use schema::normalize_trait_value;

/// Effective applications keyed by absolute trait ID.
pub type Traits = BTreeMap<String, MetadataValue>;

/// A model assembled from one or more Smithy documents.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Model {
    /// User and synthetic declarations keyed by absolute shape ID.
    pub shapes: BTreeMap<String, ResolvedShape>,
    /// Model-wide metadata keyed by literal name.
    pub metadata: BTreeMap<String, MetadataValue>,
    /// Nonempty trait sets keyed by absolute shape or member ID.
    pub traits: BTreeMap<String, Traits>,
    /// Direct mixin IDs per consumer, in first occurrence order.
    pub mixins: BTreeMap<String, Vec<String>>,
    /// Inherited trait IDs by target. Inherited members have an entry even without traits.
    pub inherited: BTreeMap<String, std::collections::BTreeSet<String>>,
    /// Service and operation bindings before composition, keyed by mixin consumer.
    pub introduced_bindings: BTreeMap<String, ResolvedShape>,
}

/// A fallible transformation over resolved definitions, without copying the model.
pub trait ModelVisitor<'model> {
    /// Failure reported by this transformation.
    type Error;
    /// Visit one model-wide metadata entry.
    ///
    /// # Errors
    /// Returns the visitor's error when it cannot process the value.
    fn visit_metadata(
        &mut self,
        key: &'model str,
        value: &'model MetadataValue,
    ) -> Result<(), Self::Error>;
    /// Visit one simple shape by absolute ID.
    ///
    /// # Errors
    /// Returns the visitor's error when it cannot process the shape.
    fn visit_simple(&mut self, id: &'model str, kind: SimpleType) -> Result<(), Self::Error>;
    /// Visit an aggregate or enumeration with members and effective traits in declaration order.
    ///
    /// # Errors
    /// Returns the visitor's error when it cannot process the aggregate.
    fn visit_aggregate(
        &mut self,
        id: &'model str,
        keyword: &'static str,
        members: MemberIter<'model>,
    ) -> Result<(), Self::Error>;
    /// Visit an operation with absolute relationships and explicit Unit defaults.
    ///
    /// # Errors
    /// Returns the visitor's error when it cannot process the operation.
    fn visit_operation(
        &mut self,
        id: &'model str,
        operation: &'model ResolvedOperation,
    ) -> Result<(), Self::Error>;
    /// Visit a service or resource with resolved relationships.
    ///
    /// # Errors
    /// Returns the visitor's error when it cannot process the entity.
    fn visit_entity(
        &mut self,
        id: &'model str,
        entity: EntityRef<'model>,
    ) -> Result<(), Self::Error>;
}

/// Borrowed members paired with their effective applications, without cloning trait values.
#[derive(Clone, Debug)]
pub struct MemberIter<'model> {
    id: &'model str,
    members: std::slice::Iter<'model, ResolvedMember>,
    traits: &'model BTreeMap<String, Traits>,
}

impl<'model> Iterator for MemberIter<'model> {
    type Item = (&'model ResolvedMember, Option<&'model Traits>);

    fn next(&mut self) -> Option<Self::Item> {
        let member = self.members.next()?;
        let traits = self.traits.get(&format!("{}${}", self.id, member.name));
        Some((member, traits))
    }
}

impl Model {
    /// Whether this ID defines a public prelude trait or a user trait.
    #[must_use]
    pub fn is_trait(&self, id: &str) -> bool {
        self.is_trait_with_declaration(id, self.shapes.contains_key(id))
    }

    fn is_trait_with_declaration(&self, id: &str, is_declared: bool) -> bool {
        prelude::lookup(id).is_some_and(|shape| shape.is_public && shape.is_trait)
            || is_declared && self.has_trait_definition(id)
    }

    fn has_trait_definition(&self, id: &str) -> bool {
        self.traits
            .get(id)
            .is_some_and(|traits| traits.contains_key("smithy.api#trait"))
    }

    /// Whether the effective traits mark this shape as a mixin.
    #[must_use]
    pub fn is_mixin(&self, id: &str) -> bool {
        self.traits
            .get(id)
            .is_some_and(|traits| traits.contains_key(mixins::MIXIN))
    }

    /// Visit metadata by key, then user shapes by absolute ID.
    ///
    /// # Errors
    /// Stops at and returns the first visitor error.
    pub fn visit<'model, V: ModelVisitor<'model>>(
        &'model self,
        visitor: &mut V,
    ) -> Result<(), V::Error> {
        self.visit_shapes(visitor, |_, shape| shape)
    }

    /// Like [`Self::visit`], but emit only declared service and operation bindings.
    ///
    /// # Errors
    /// Returns the first visitor error.
    pub fn visit_introduced_bindings<'model, V: ModelVisitor<'model>>(
        &'model self,
        visitor: &mut V,
    ) -> Result<(), V::Error> {
        self.visit_shapes(visitor, |id, shape| {
            self.introduced_bindings.get(id).unwrap_or(shape)
        })
    }

    fn visit_shapes<'model, V: ModelVisitor<'model>>(
        &'model self,
        visitor: &mut V,
        select: impl Fn(&str, &'model ResolvedShape) -> &'model ResolvedShape,
    ) -> Result<(), V::Error> {
        for (key, value) in &self.metadata {
            visitor.visit_metadata(key, value)?;
        }
        for (id, shape) in &self.shapes {
            let shape = select(id, shape);
            if let ResolvedShape::Simple(kind) = shape {
                visitor.visit_simple(id, *kind)?;
            } else if let ResolvedShape::Operation(operation) = shape {
                visitor.visit_operation(id, operation)?;
            } else if let Some(entity) = shape.entity() {
                visitor.visit_entity(id, entity)?;
            } else {
                visitor.visit_aggregate(id, shape.keyword(), self.member_iter(id, shape))?;
            }
        }
        Ok(())
    }

    fn member_iter<'model>(
        &'model self,
        id: &'model str,
        shape: &'model ResolvedShape,
    ) -> MemberIter<'model> {
        MemberIter {
            id,
            members: shape.members().iter(),
            traits: &self.traits,
        }
    }
}

/// A shape with its member targets resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedShape {
    /// Service roots and contextual names.
    Service(ResolvedService),
    /// Resource state and bindings.
    Resource(ResolvedResource),
    /// An operation with resolved input, output and error targets.
    Operation(ResolvedOperation),
    /// A scalar declaration.
    Simple(SimpleType),
    /// A structure with members in declaration order.
    Structure(Vec<ResolvedMember>),
    /// Enum members target `smithy.api#Unit` and carry effective `enumValue` traits.
    Enum(EnumKind, Vec<ResolvedMember>),
    /// An ordered collection with a `member` field.
    List(Vec<ResolvedMember>),
    /// A dictionary with `key` and `value` in declaration order.
    Map(Vec<ResolvedMember>),
    /// Named alternatives in declaration order.
    Union(Vec<ResolvedMember>),
}

impl ResolvedShape {
    /// Smithy type name for IDL and JSON AST.
    #[must_use]
    pub const fn keyword(&self) -> &'static str {
        match self {
            Self::Simple(kind) => kind.keyword(),
            Self::Operation(_) => "operation",
            Self::Service(_) => "service",
            Self::Resource(_) => "resource",
            Self::Enum(kind, _) => kind.keyword(),
            Self::Structure(_) => "structure",
            Self::List(_) => "list",
            Self::Map(_) => "map",
            Self::Union(_) => "union",
        }
    }

    /// Members in declaration order, empty for simple and service types.
    #[must_use]
    pub fn members(&self) -> &[ResolvedMember] {
        match self {
            Self::Simple(_) | Self::Operation(_) | Self::Service(_) | Self::Resource(_) => &[],
            Self::Structure(fields)
            | Self::Enum(_, fields)
            | Self::List(fields)
            | Self::Map(fields)
            | Self::Union(fields) => fields,
        }
    }

    fn has_member(&self, name: &str) -> bool {
        self.members().iter().any(|member| member.name == name)
    }
}

/// A member and its absolute target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedMember {
    /// Name local to the containing shape.
    pub name: String,
    /// Absolute shape ID.
    pub target: String,
}

/// A source-located assembly diagnostic.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssemblyError {
    /// Source identity supplied to [`assemble`].
    pub source: String,
    /// Offending half-open UTF-8 byte range.
    pub span: Range<usize>,
    /// Description of the assembly error.
    pub message: String,
}

impl fmt::Display for AssemblyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {} at bytes {}..{}",
            self.source, self.message, self.span.start, self.span.end
        )
    }
}

impl std::error::Error for AssemblyError {}

/// Assemble parsed documents paired with their source identities.
///
/// Relative member targets resolve through file-local imports, the current
/// namespace, and the supported prelude, in that order.
/// Equivalent cross-file declarations share traits and retain the first member order.
/// Bare metadata references resolve in `smithy.api`.
/// Stops on the first finding, even an unused missing import. See
/// [`assemble_with_diagnostics`] for pass order, warning recovery and structured
/// locations.
///
/// # Errors
///
/// Returns a located error for identity collisions, incompatible definitions,
/// conflicting imports, unknown references, and conflicting metadata values.
pub fn assemble(files: &[(&str, &Document)]) -> Result<Model, AssemblyError> {
    assemble_model(files, &mut |diagnostic| Err(diagnostic.into()))
}

/// Validate all files, retaining a model only for success or warnings alone.
///
/// After declaration indexing, imports, mixin dependency checks, and trait
/// collection, parent selection reports any unstable mixin target cycles.
/// Trait definition checks and shape resolution precede buffered parent
/// findings, mixin expansion and reconciliation. Enum values and resource identifier and
/// property targets are checked before indexes, aggregates, defaults, and
/// trait values. Remaining entity checks, declared trait conflicts, selectors, and
/// metadata follow.
#[must_use]
pub fn assemble_with_diagnostics(files: &[(&str, &Document)]) -> AssemblyReport {
    let mut diagnostics = Vec::new();
    let Ok(model) = assemble_model(files, &mut |diagnostic| {
        diagnostics.push(diagnostic);
        Ok::<_, Infallible>(())
    });
    let publish = diagnostics
        .iter()
        .all(|d| d.severity() == Severity::Warning);
    AssemblyReport {
        model: publish.then_some(model),
        diagnostics,
    }
}

type Emit<'a, E> = dyn FnMut(Diagnostic) -> Result<(), E> + 'a;
type Declarations<'a> = BTreeMap<String, Declaration<'a>>;

struct Declaration<'a> {
    file_index: usize,
    source: &'a str,
    shape: &'a Shape,
    inherited: mixins::MemberOrigins<'a>,
    generated_by: Option<operation::InlineIo<'a>>,
    failed_member_targets: HashMap<&'a str, Option<String>>,
}

impl Declaration<'_> {
    fn is_occurrence(&self, file_index: usize, shape: &Shape) -> bool {
        self.file_index == file_index && std::ptr::eq(self.shape, shape)
    }
}

#[derive(Default)]
struct Dependencies<'a> {
    bindings: Vec<BTreeMap<&'a str, &'a SpannedText>>,
    mixins: mixins::Parents,
    resources: BTreeMap<String, ResolvedShape>,
    entities: BTreeMap<String, entity::Locations>,
}

fn index_dependencies<'a, E>(
    files: &[(&'a str, &'a Document)],
    candidates: &[Vec<&'a Shape>],
    declarations: &Declarations<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<Dependencies<'a>, E> {
    let mut index = Dependencies::default();
    for (file_index, (&(source, document), shapes)) in files.iter().zip(candidates).enumerate() {
        let namespace = namespace(document);
        let imports = resolve_imports(source, document, declarations, emit)?;
        let scope = Scope::File {
            namespace,
            imports: &imports,
        };
        // Resource fields use the resource file's imports, even for forward bindings.
        for &shape in shapes
            .iter()
            .filter(|s| !s.mixins.is_empty() || matches!(s.kind, ShapeKind::Resource(_)))
        {
            let id = format!("{namespace}#{}", shape.name.value);
            if !declarations[&id].is_occurrence(file_index, shape) {
                continue;
            }
            if let ShapeKind::Resource(properties) = &shape.kind {
                let locations = index.entities.entry(id.clone()).or_default();
                let resource = locations.resolve(source, scope, declarations, properties, false);
                drop(index.resources.insert(id.clone(), resource));
            }
            if !shape.mixins.is_empty() {
                let parents = reconcile::parents(shape, scope, declarations);
                drop(index.mixins.insert(id, parents));
            }
        }
        index.bindings.push(imports);
    }
    Ok(index)
}

fn collect_traits<E>(
    files: &[(&str, &Document)],
    bindings: &[BTreeMap<&str, &SpannedText>],
    declarations: &Declarations<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<traits::Applications, E> {
    let mut applications = traits::Applications::default();
    for (&(source, document), imports) in files.iter().zip(bindings) {
        applications.collect(
            source,
            document,
            Scope::File {
                namespace: namespace(document),
                imports,
            },
            declarations,
            emit,
        )?;
    }
    Ok(applications)
}

fn assemble_model<E>(files: &[(&str, &Document)], emit: &mut Emit<'_, E>) -> Result<Model, E> {
    let index = reconcile::index(files, |_, _| true, emit)?;
    if index.candidates.iter().map(Vec::len).sum::<usize>() == index.declarations.len() {
        return assemble_pass(files, index, None, emit);
    }
    reconcile::validate(files, index, emit)
}

fn assemble_pass<'a, E>(
    files: &[(&'a str, &'a Document)],
    index: reconcile::Index<'a>,
    graph: Option<&mut Vec<Diagnostic>>,
    emit: &mut Emit<'_, E>,
) -> Result<Model, E> {
    let reconcile::Index {
        mut declarations,
        candidates,
        roots,
        member_cases,
    } = index;
    let Dependencies {
        bindings,
        mixins,
        resources,
        mut entities,
    } = index_dependencies(files, &candidates, &declarations, emit)?;
    let order = mixins::index(&mixins, &mut declarations, emit)?;
    let mut applications = collect_traits(files, &bindings, &declarations, emit)?;
    let mut origins = traits::Origins::default();
    let mut resolver = target::Resolver::new(
        &declarations,
        Model {
            shapes: resources,
            traits: applications.take_values(&mut origins),
            ..Model::default()
        },
    );
    // Keep direct origins for schema validation, which reports each application once.
    let mut effective_origins = mixins::TraitOrigins::new(&origins);
    let selection = mixins::select_idl_parents(
        &mut resolver,
        &order,
        &mixins,
        files,
        &bindings,
        &mut effective_origins,
        emit,
    )?;
    resolver.unknown_mixin_ancestors = Some(&selection.unknown_ancestors);
    applications.check_definitions(&resolver.model, emit)?;
    let (repeated, io_uses) = resolve_shapes(
        files,
        bindings,
        candidates,
        &mut resolver,
        &mut entities,
        emit,
    )?;
    let mut model = resolver.model;
    let ordered = resolver.ordered;
    let mut missing_members = resolver.missing_members;
    for (id, failed) in resolver.failed_member_targets {
        if let Some(declaration) = declarations.get_mut(&id) {
            declaration.failed_member_targets = failed;
        }
    }
    reconcile::check_generated(roots, &ordered, emit)?;
    let expansion = selection.apply(
        &mut model,
        &mut declarations,
        &mut effective_origins,
        &mut missing_members,
        emit,
    )?;
    model.mixins = mixins::direct_parents(&mixins);
    let unavailable = mixins
        .keys()
        .map(String::as_str)
        .filter(|id| !expansion.available.contains(id))
        .collect();
    reconcile::check_definitions(
        repeated,
        &mut model,
        &mixins,
        expansion,
        &declarations,
        member_cases,
        emit,
    )?;
    let rejected = check_effective_shapes(
        &mut model,
        &ordered,
        &origins,
        &declarations,
        &entities,
        graph,
        emit,
    )?;
    model.check_conflicts(&effective_origins, &declarations, &io_uses, emit)?;
    model.check_selectors(
        &origins,
        &declarations,
        &io_uses.invalid_targets,
        &rejected,
        &selector::Recovery {
            unavailable_mixins: &unavailable,
            missing_members: &missing_members,
        },
        emit,
    )?;
    model.metadata = metadata::assemble_metadata(files, &declarations, emit)?;
    Ok(model)
}

fn check_effective_shapes<E>(
    model: &mut Model,
    ordered: &[(String, &str, aggregate::Origin<'_>)],
    origins: &traits::Origins,
    declarations: &Declarations<'_>,
    entities: &BTreeMap<String, entity::Locations>,
    graph: Option<&mut Vec<Diagnostic>>,
    emit: &mut Emit<'_, E>,
) -> Result<selector::Rejected, E> {
    model.check_enums(ordered, origins, emit)?;
    entity::Locations::check(
        entities,
        model,
        declarations,
        entity::CheckPhase::ResourceFields,
        emit,
    )?;
    let mut rejected = selector::Rejected::default();
    model.check_indexes(declarations, origins, &mut rejected, emit)?;
    let mut record = |diagnostic: Diagnostic| {
        rejected.record(&diagnostic.kind);
        emit(diagnostic)
    };
    model.check_aggregates(ordered, &mut record)?;
    model.check_defaults(ordered, origins, &mut record)?;
    model.check_trait_values(origins, &mut record)?;
    let check = |phase, report: &mut Emit<'_, E>| {
        entity::Locations::check(entities, model, declarations, phase, report)
    };
    check(entity::CheckPhase::Remaining, emit)?;
    if let Some(graph) = graph {
        check(entity::CheckPhase::Graph, &mut |d| {
            graph.push(d);
            Ok(())
        })?;
    } else {
        check(entity::CheckPhase::Graph, emit)?;
    }
    Ok(rejected)
}

fn resolve_shapes<'a, E>(
    files: &[(&'a str, &'a Document)],
    bindings: Vec<BTreeMap<&'a str, &'a SpannedText>>,
    candidates: Vec<Vec<&'a Shape>>,
    resolver: &mut target::Resolver<'a, '_>,
    entities: &mut BTreeMap<String, entity::Locations>,
    emit: &mut Emit<'_, E>,
) -> Result<(Vec<reconcile::Candidate<'a>>, operation::IoUses), E> {
    let declarations = resolver.declarations;
    let mut io_uses = operation::IoUses::default();
    let mut repeated = Vec::new();
    for (file_index, ((&(source, document), imports), shapes)) in
        files.iter().zip(bindings).zip(candidates).enumerate()
    {
        let namespace = namespace(document);
        let scope = Scope::File {
            namespace,
            imports: &imports,
        };
        for shape in shapes {
            let id = format!("{namespace}#{}", shape.name.value);
            if let Some(import) = imports.get(shape.name.value.as_str()) {
                emit(Diagnostic {
                    kind: DiagnosticKind::ImportCollision(id.clone(), import.value.clone()),
                    primary: SourceRange::new(source, &shape.name.span),
                    related: Some(SourceRange::new(source, &import.span)),
                })?;
            }
            let is_first = declarations[&id].is_occurrence(file_index, shape);
            let parents = (!is_first).then(|| reconcile::parents(shape, scope, declarations));
            let target::Members { fields, failed } = resolver.resolve_members(
                source,
                namespace,
                &imports,
                shape,
                (&id, parents.as_deref()),
                emit,
            )?;
            let mut entity_locations = entity::Locations::default();
            let definition = match &shape.kind {
                ShapeKind::Resource(properties) => {
                    if is_first {
                        resolver
                            .ordered
                            .push((id, source, aggregate::Origin::Named(shape)));
                        continue;
                    }
                    entity_locations.resolve(source, scope, declarations, properties, false)
                }
                ShapeKind::Service(properties) => {
                    let locations = if is_first {
                        entities.entry(id.clone()).or_default()
                    } else {
                        &mut entity_locations
                    };
                    locations.resolve(source, scope, declarations, properties, true)
                }
                ShapeKind::Operation(properties) => ResolvedShape::Operation(operation::resolve(
                    properties,
                    source,
                    scope,
                    declarations,
                    &resolver.model.traits,
                    (is_first, &mut io_uses),
                    emit,
                )?),
                ShapeKind::Simple(kind) => ResolvedShape::Simple(*kind),
                ShapeKind::Enum { kind, .. } => ResolvedShape::Enum(*kind, fields),
                ShapeKind::Structure { .. } => ResolvedShape::Structure(fields),
                ShapeKind::List { .. } => ResolvedShape::List(fields),
                ShapeKind::Map { .. } => ResolvedShape::Map(fields),
                ShapeKind::Union { .. } => ResolvedShape::Union(fields),
            };
            if let ResolvedShape::Operation(op) = &definition
                && let Err(kind) = op.validate_mixin_io(&id, resolver.model.traits.get(&id))
            {
                emit(Diagnostic {
                    kind,
                    primary: SourceRange::new(source, &shape.name.span),
                    related: None,
                })?;
            }
            match resolver.model.shapes.entry(id) {
                Entry::Vacant(entry) => {
                    resolver.ordered.push((
                        entry.key().clone(),
                        source,
                        aggregate::Origin::Named(shape),
                    ));
                    let _ = entry.insert(definition);
                }
                Entry::Occupied(entry) => repeated.push(reconcile::Candidate {
                    id: entry.key().clone(),
                    source,
                    shape,
                    definition,
                    parents: parents
                        .unwrap_or_else(|| reconcile::parents(shape, scope, declarations)),
                    entity_locations,
                    failed,
                }),
            }
        }
    }
    Ok((repeated, io_uses))
}

fn namespace(document: &Document) -> &str {
    document
        .statements
        .iter()
        .find_map(|statement| match &statement.kind {
            StatementKind::Namespace(namespace) => Some(namespace.value.as_str()),
            _ => None,
        })
        .unwrap_or_default()
}

fn shapes(document: &Document) -> impl Iterator<Item = (&Shape, Option<operation::InlineIo<'_>>)> {
    document
        .statements
        .iter()
        .filter_map(|statement| match &statement.kind {
            StatementKind::Shape(shape) => Some(shape),
            _ => None,
        })
        .flat_map(operation::definitions)
}

fn resolve_imports<'a, E>(
    source: &str,
    document: &'a Document,
    declarations: &Declarations<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<BTreeMap<&'a str, &'a SpannedText>, E> {
    let mut imports: BTreeMap<&str, &SpannedText> = BTreeMap::new();
    for statement in &document.statements {
        let StatementKind::Use(import) = &statement.kind else {
            continue;
        };
        let id = import.value.as_str();
        let name = id.split_once('#').map_or(id, |(_, name)| name);
        if let Some(previous) = imports.get(name) {
            emit(Diagnostic {
                kind: DiagnosticKind::ConflictingImports(id.to_owned(), previous.value.clone()),
                primary: SourceRange::new(source, &import.span),
                related: Some(SourceRange::new(source, &previous.span)),
            })?;
            continue;
        }
        let _ = imports.insert(name, import);
        let imported = ShapeId::split(id);
        if imported.member.is_some() || !imported.exists(declarations) {
            emit(Diagnostic {
                kind: DiagnosticKind::UnknownImport(id.to_owned()),
                primary: SourceRange::new(source, &import.span),
                related: None,
            })?;
        }
    }
    Ok(imports)
}

/// Whether an absolute root ID is reserved by the prelude, including private shapes.
#[must_use]
pub fn is_prelude_id(id: &str) -> bool {
    prelude::lookup(id).is_some()
}
