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
mod graph;
mod indexes;
mod metadata;
mod mixins;
mod operation;
pub mod prelude;
mod schema;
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
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// User and synthetic declarations keyed by absolute shape ID.
    pub shapes: BTreeMap<String, ResolvedShape>,
    /// Model-wide metadata keyed by literal name.
    pub metadata: BTreeMap<String, MetadataValue>,
    /// Nonempty trait sets keyed by absolute shape or member ID.
    pub traits: BTreeMap<String, Traits>,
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
    /// Visit one structure with members in declaration order.
    ///
    /// # Errors
    /// Returns the visitor's error when it cannot process the structure.
    fn visit_structure(
        &mut self,
        _id: &'model str,
        _members: &'model [ResolvedMember],
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Visit an aggregate or enumeration with members and effective traits in declaration order.
    /// By default, forwards structures to [`Self::visit_structure`] and skips other kinds.
    ///
    /// # Errors
    /// Returns the visitor's error when it cannot process the aggregate.
    fn visit_aggregate(
        &mut self,
        id: &'model str,
        keyword: &'static str,
        members: MemberIter<'model>,
    ) -> Result<(), Self::Error> {
        if keyword == "structure" {
            self.visit_structure(id, members.members.as_slice())?;
        }
        Ok(())
    }

    /// Visit an operation with absolute relationships and explicit Unit defaults.
    ///
    /// # Errors
    /// Returns the visitor's error when it cannot process the operation.
    fn visit_operation(
        &mut self,
        _id: &'model str,
        _operation: &'model ResolvedOperation,
    ) -> Result<(), Self::Error> {
        Ok(())
    }

    /// Visit a service or resource with resolved relationships.
    /// The default implementation skips entities.
    ///
    /// # Errors
    /// Returns the visitor's error when it cannot process the entity.
    fn visit_entity(
        &mut self,
        _id: &'model str,
        _entity: EntityRef<'model>,
    ) -> Result<(), Self::Error> {
        Ok(())
    }
}

/// Borrowed members paired with their effective applications, without cloning trait values.
#[derive(Clone, Debug)]
pub struct MemberIter<'model> {
    id: &'model str,
    members: std::slice::Iter<'model, ResolvedMember>,
    traits: &'model BTreeMap<String, Traits>,
}

impl<'model> MemberIter<'model> {
    fn next_keyed(&mut self) -> Option<(String, &'model ResolvedMember, Option<&'model Traits>)> {
        let member = self.members.next()?;
        let id = format!("{}${}", self.id, member.name);
        let traits = self.traits.get(&id);
        Some((id, member, traits))
    }
}

impl<'model> Iterator for MemberIter<'model> {
    type Item = (&'model ResolvedMember, Option<&'model Traits>);

    fn next(&mut self) -> Option<Self::Item> {
        self.next_keyed()
            .map(|(_, member, traits)| (member, traits))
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

    fn is_applicable_trait(&self, id: &str) -> bool {
        self.is_trait(id) && !self.is_mixin(id)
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
        for (key, value) in &self.metadata {
            visitor.visit_metadata(key, value)?;
        }
        for (id, shape) in &self.shapes {
            if let ResolvedShape::Simple(kind) = shape {
                visitor.visit_simple(id, *kind)?;
            } else if let ResolvedShape::Operation(operation) = shape {
                visitor.visit_operation(id, operation)?;
            } else if let Some(entity) = shape.entity() {
                visitor.visit_entity(id, entity)?;
            } else {
                visitor.visit_aggregate(
                    id,
                    shape.keyword(),
                    self.members_with_traits(id, shape),
                )?;
            }
        }
        Ok(())
    }

    fn members_with_traits<'model>(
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
/// Bare metadata references resolve in `smithy.api`.
/// Stops on the first finding, even an unused missing import. See
/// [`assemble_with_diagnostics`] for pass order, warning recovery and structured
/// locations.
///
/// # Errors
///
/// Returns a located error for duplicate shape IDs, conflicting imports or
/// declarations, unknown references, and conflicting metadata values.
pub fn assemble(files: &[(&str, &Document)]) -> Result<Model, AssemblyError> {
    assemble_model(files, &mut |diagnostic| Err(diagnostic.into()))
}

/// Validate all files, retaining a model only for success or warnings alone.
///
/// After declaration indexing, imports, mixin dependency checks, and trait
/// collection, parent selection reports any unstable mixin target cycles.
/// Trait definition checks and shape resolution precede buffered parent
/// findings and mixin expansion. Enum values, aggregates, defaults, the entity graph,
/// indexes, trait values, resource bindings, declared trait conflicts and metadata follow.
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
    source: &'a str,
    shape: &'a Shape,
    local: BTreeMap<&'a str, &'a rusty_smithy_ast::Member>,
    inherited: BTreeMap<&'a str, (&'a str, &'a rusty_smithy_ast::Member)>,
    // Elisions skipped in favor of inheritance, with any already-diagnosed private target.
    failed_member_targets: HashMap<&'a str, Option<String>>,
}

struct ImportBinding<'a> {
    target: &'a SpannedText,
    kind: Option<RootKind>,
}

#[derive(Clone, Copy)]
enum RootKind {
    Data,
    Trait,
}

fn lookup_root(id: &str, namespace: &str, declarations: &Declarations<'_>) -> Option<RootKind> {
    if declarations.contains_key(id) {
        return Some(RootKind::Data);
    }
    lookup_prelude_root(id, namespace).map(|(root, _)| root)
}

fn lookup_prelude_root(id: &str, namespace: &str) -> Option<(RootKind, &'static str)> {
    prelude::lookup(id)
        .filter(|shape| shape.is_visible_from(namespace))
        .map(|shape| {
            let root = if shape.is_trait {
                RootKind::Trait
            } else {
                RootKind::Data
            };
            (root, shape.kind)
        })
}

fn index_declarations<'a, E>(
    files: &[(&'a str, &'a Document)],
    emit: &mut Emit<'_, E>,
) -> Result<Declarations<'a>, E> {
    let mut declarations = BTreeMap::new();
    for &(source, document) in files {
        let namespace = namespace(document);
        for shape in shapes(document) {
            let id = format!("{namespace}#{}", shape.name.value);
            let (id, related) = match declarations.entry(id) {
                Entry::Vacant(entry) if !is_prelude_id(entry.key()) => {
                    let _ = entry.insert(Declaration {
                        source,
                        shape,
                        local: shape
                            .kind
                            .members()
                            .iter()
                            .map(|m| (m.name.value.as_str(), m))
                            .collect(),
                        inherited: BTreeMap::new(),
                        failed_member_targets: HashMap::new(),
                    });
                    continue;
                }
                Entry::Occupied(entry) => {
                    let original = entry.get();
                    (
                        entry.key().clone(),
                        Some(SourceRange::new(original.source, &original.shape.name.span)),
                    )
                }
                Entry::Vacant(entry) => (entry.into_key(), None),
            };
            emit(Diagnostic {
                kind: DiagnosticKind::DuplicateShape(id),
                primary: SourceRange::new(source, &shape.name.span),
                related,
            })?;
        }
    }

    Ok(declarations)
}

fn assemble_model<E>(files: &[(&str, &Document)], emit: &mut Emit<'_, E>) -> Result<Model, E> {
    let mut declarations = index_declarations(files, emit)?;
    let mut applications = traits::Applications::default();
    let mut bindings = Vec::with_capacity(files.len());
    let mut mixins = BTreeMap::new();
    let mut resources = BTreeMap::new();
    let mut entities = entity::Locations::default();
    for &(source, document) in files {
        let namespace = namespace(document);
        let imports = resolve_imports(source, document, namespace, &declarations, emit)?;
        entities.collect_resources(document, source, &imports, &declarations, &mut resources);
        mixins::collect_parents(document, namespace, &imports, &declarations, &mut mixins);
        bindings.push(imports);
    }
    let mut order = mixins::index(&mixins, &mut declarations, emit)?;
    for (&(source, document), imports) in files.iter().zip(&bindings) {
        applications.collect(
            source,
            document,
            Scope::File {
                namespace: namespace(document),
                imports,
            },
            &declarations,
            emit,
        )?;
    }
    let mut origins = traits::Origins::default();
    let mut resolver = target::Resolver::new(
        &declarations,
        Model {
            shapes: resources,
            metadata: BTreeMap::new(),
            traits: applications.take_values(&mut origins),
        },
    );
    let invalid_mixins = order.check_idl_mixins(&resolver.model.traits, &origins, emit)?;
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
    let mut io_uses = operation::IoUses::default();
    let mut ordered = resolve_shapes(
        files,
        bindings,
        &mut resolver,
        &mut entities,
        &mut io_uses,
        emit,
    )?;
    let mut model = resolver.model;
    for (id, failed) in resolver.failed_member_targets {
        if let Some(declaration) = declarations.get_mut(&id) {
            declaration.failed_member_targets = failed;
        }
    }
    let incomplete_mixins = mixins::incomplete_mixins(&mixins, &selection.selected);
    selection.apply(&mut model, &mut declarations, &mut effective_origins, emit)?;
    for (_, aggregate) in &mut ordered {
        aggregate.align_inline(&model.shapes);
    }
    model.check_enums(&ordered, &origins, emit)?;
    let case_conflicts = model.check_aggregates(&ordered, emit)?;
    model.check_defaults(&ordered, &origins, emit)?;
    // Establish the graph before indexes and validate trait nodes before binding resource fields.
    entities.check(
        &declarations,
        |report| {
            model.check_entity_graph(
                |target| declarations.get(target).map(|d| d.shape.kind.keyword()),
                report,
            )
        },
        emit,
    )?;
    model.check_indexes(
        &declarations,
        &effective_origins,
        &case_conflicts,
        &incomplete_mixins,
        emit,
    )?;
    model.check_trait_values(&origins, &invalid_mixins, emit)?;
    entities.check(
        &declarations,
        |report| model.check_resource_bindings(report),
        emit,
    )?;
    model.check_conflicts(&effective_origins, &declarations, &io_uses, emit)?;
    model.metadata = metadata::assemble_metadata(files, &declarations, emit)?;
    Ok(model)
}

fn resolve_shapes<'a, E>(
    files: &[(&'a str, &'a Document)],
    bindings: Vec<BTreeMap<&'a str, ImportBinding<'a>>>,
    resolver: &mut target::Resolver<'a, '_>,
    entities: &mut entity::Locations,
    io_uses: &mut operation::IoUses,
    emit: &mut Emit<'_, E>,
) -> Result<Vec<(&'a str, aggregate::Aggregate<'a>)>, E> {
    let declarations = resolver.declarations;
    let mut ordered = Vec::new();
    for (&(source, document), imports) in files.iter().zip(bindings) {
        let namespace = namespace(document);
        let scope = Scope::File {
            namespace,
            imports: &imports,
        };
        for shape in shapes(document) {
            let id = format!("{namespace}#{}", shape.name.value);
            if let Some(import) = imports.get(shape.name.value.as_str()) {
                emit(Diagnostic {
                    kind: DiagnosticKind::ImportCollision(id.clone(), import.target.value.clone()),
                    primary: SourceRange::new(source, &shape.name.span),
                    related: Some(SourceRange::new(source, &import.target.span)),
                })?;
            }
            let (fields, mut aggregate) =
                resolver.resolve_members(source, namespace, &imports, shape, &id, emit)?;
            let definition = match &shape.kind {
                ShapeKind::Resource(_) => {
                    if declarations
                        .get(&id)
                        .is_some_and(|d| std::ptr::eq(d.shape, shape))
                    {
                        aggregate.definition = Some((
                            id,
                            aggregate::Origin::Named(aggregate::NamedOrigin::new(shape)),
                        ));
                        ordered.push((source, aggregate));
                    }
                    continue;
                }
                ShapeKind::Service(properties) => {
                    entities.resolve(&id, source, scope, declarations, properties, true)
                }
                ShapeKind::Operation(properties) => ResolvedShape::Operation(operation::resolve(
                    properties,
                    source,
                    scope,
                    declarations,
                    &resolver.model.traits,
                    io_uses,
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
            // Rejected prelude collisions have no declaration to validate.
            if declarations.contains_key(&id)
                && let Entry::Vacant(entry) = resolver.model.shapes.entry(id)
            {
                aggregate.definition = Some((
                    entry.key().clone(),
                    aggregate::Origin::Named(aggregate::NamedOrigin::new(shape)),
                ));
                let _ = entry.insert(definition);
            }
            ordered.push((source, aggregate));
        }
    }
    Ok(ordered)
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

fn shapes(document: &Document) -> impl Iterator<Item = &Shape> {
    document
        .statements
        .iter()
        .filter_map(|statement| match &statement.kind {
            StatementKind::Shape(shape) => Some(shape),
            _ => None,
        })
        .flat_map(|shape| operation::definitions(shape).map(|(definition, _)| definition))
}

fn resolve_imports<'a, E>(
    source: &str,
    document: &'a Document,
    namespace: &str,
    declarations: &Declarations<'_>,
    emit: &mut Emit<'_, E>,
) -> Result<BTreeMap<&'a str, ImportBinding<'a>>, E> {
    let mut imports: BTreeMap<&str, ImportBinding<'_>> = BTreeMap::new();
    for statement in &document.statements {
        let StatementKind::Use(import) = &statement.kind else {
            continue;
        };
        let id = import.value.as_str();
        let name = id.split_once('#').map_or(id, |(_, name)| name);
        if let Some(previous) = imports.get(name) {
            emit(Diagnostic {
                kind: DiagnosticKind::ConflictingImports(
                    id.to_owned(),
                    previous.target.value.clone(),
                ),
                primary: SourceRange::new(source, &import.span),
                related: Some(SourceRange::new(source, &previous.target.span)),
            })?;
            continue;
        }
        let kind = lookup_root(id, namespace, declarations);
        let _ = imports.insert(
            name,
            ImportBinding {
                target: import,
                kind,
            },
        );
        if kind.is_none() {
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
