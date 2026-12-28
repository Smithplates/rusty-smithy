//! Assembly and semantic validation of Smithy documents.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, btree_map::Entry};
use std::convert::Infallible;
use std::fmt;
use std::ops::Range;

use rusty_smithy_ast::{
    Document, EntityPropertyKind, EnumKind, Shape, ShapeKind, SimpleType, SpannedText,
    StatementKind,
};

mod aggregate;
mod binding;
mod conflicts;
mod defaults;
mod diagnostic;
mod entity;
mod enums;
mod graph;
mod http_response;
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
use shape_id::{Scope, is_member_id, resolve_relative_root, root_case_collision};

pub use diagnostic::{AssemblyReport, Diagnostic, DiagnosticKind, Severity, SourceRange};
pub use entity::{EntityRef, ResolvedResource, ResolvedService};
pub use enums::{CheckedEnums, ENUM_VALUE, EnumValues, UNIT};
pub use http_response::HttpResponseCodeEvent;
pub use indexes::IDX;
pub use metadata::MetadataValue;
pub use operation::ResolvedOperation;
pub use schema::normalize_trait_value;
pub use target::inline_collection_id;

/// Effective applications keyed by absolute trait ID.
pub type Traits = BTreeMap<String, MetadataValue>;

/// A model assembled from one or more Smithy documents.
///
/// Equality compares the effective model, direct mixin edges and binding provenance.
/// It ignores replay details: local declaration order before composition,
/// redundant member declarations, resource elisions and whether enum values were inferred.
#[derive(Clone, Debug, Default)]
pub struct Model {
    /// Assembled shapes keyed by absolute shape ID, including generated inline
    /// lists and maps marked with `smithy.api#synthetic`.
    pub shapes: BTreeMap<String, ResolvedShape>,
    /// Model-wide metadata keyed by literal name.
    pub metadata: BTreeMap<String, MetadataValue>,
    /// Nonempty trait sets keyed by absolute shape or member ID.
    pub traits: BTreeMap<String, Traits>,
    /// Direct mixin IDs per consumer, in first occurrence order.
    pub mixins: BTreeMap<String, Vec<String>>,
    /// Inherited trait IDs by target. Inherited members have an entry even without traits.
    pub inherited: BTreeMap<String, BTreeSet<String>>,
    /// Locally declared service bindings and operation errors, keyed by mixin consumer.
    pub introduced_bindings: BTreeMap<String, IntroducedBindings>,
    /// Local declarations in source order for consumers where a mixin
    /// occupies a locally declared slot. Other consumers need no snapshot.
    pub overlapping_declarations: BTreeMap<String, Vec<ResolvedMember>>,
    /// Absolute member IDs resolved from a resource. Inherited elisions are
    /// sparse on output, but remain local declarations for in-memory replay.
    pub resource_elisions: BTreeSet<String>,
    /// Locally inferred string enum values, keyed by absolute member ID.
    /// Remove an entry when explicitly assigning the member name as its wire value.
    pub inferred_enum_values: BTreeSet<String>,
}

impl PartialEq for Model {
    fn eq(&self, other: &Self) -> bool {
        self.shapes == other.shapes
            && self.metadata == other.metadata
            && self.traits == other.traits
            && self.mixins == other.mixins
            && self.inherited == other.inherited
            && self.introduced_bindings == other.introduced_bindings
    }
}

impl Eq for Model {}

/// Local relationships retained for replay of a service or operation with mixins.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IntroducedBindings {
    /// The complete service definition before composition.
    Service(ResolvedService),
    /// Explicit operation errors, including repeats of inherited errors.
    /// An empty list means all effective errors were inherited, if any.
    Operation(Vec<String>),
}

impl IntroducedBindings {
    fn capture(shape: &ResolvedShape) -> Option<Self> {
        match shape {
            ResolvedShape::Service(service) => Some(Self::Service(service.clone())),
            ResolvedShape::Operation(operation) => Some(Self::Operation(operation.errors.clone())),
            _ => None,
        }
    }
}

/// Borrowed operation relationships for traversal.
#[derive(Clone, Copy, Debug)]
pub struct OperationRef<'model> {
    /// Effective input, with an explicit Unit default.
    pub input: &'model str,
    /// Effective output, with an explicit Unit default.
    pub output: &'model str,
    /// Effective or locally introduced errors, according to the traversal.
    pub errors: &'model [String],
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

    /// Visit an effective operation with absolute relationships and explicit Unit defaults.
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

    /// Visit operation bindings for the current traversal. Defaults to visiting
    /// the effective operation through [`Self::visit_operation`].
    ///
    /// # Errors
    /// Returns the visitor's error when it cannot process the operation.
    fn visit_operation_bindings(
        &mut self,
        id: &'model str,
        _bindings: OperationRef<'model>,
        effective: &'model ResolvedOperation,
    ) -> Result<(), Self::Error> {
        self.visit_operation(id, effective)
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
    model: &'model Model,
}

impl<'model> Iterator for MemberIter<'model> {
    type Item = (&'model ResolvedMember, Option<&'model Traits>);

    fn next(&mut self) -> Option<Self::Item> {
        self.next_keyed()
            .map(|(_, member, traits)| (member, traits))
    }
}

impl<'model> MemberIter<'model> {
    /// Iterate declarations for sparse output in their original order.
    /// Omit inherited elisions and emit inherited slot overrides as `apply`.
    pub fn declarations(mut self) -> impl Iterator<Item = <Self as Iterator>::Item> {
        let model = self.model;
        let local = model.overlapping_declarations.get(self.id);
        if let Some(members) = local {
            self.members = members.iter();
        }
        let mixed = model.mixins.contains_key(self.id);
        std::iter::from_fn(move || {
            while let Some((key, member, traits)) = self.next_keyed() {
                if !mixed || !model.inherited.contains_key(&key) {
                    return Some((member, traits));
                }
                if local.is_some() && !model.resource_elisions.contains(&key) {
                    return Some((member, None));
                }
            }
            None
        })
    }

    fn next_keyed(&mut self) -> Option<(String, &'model ResolvedMember, Option<&'model Traits>)> {
        let member = self.members.next()?;
        let key = [self.id, "$", &member.name].concat();
        let traits = self.model.traits.get(&key);
        Some((key, member, traits))
    }
}

impl Model {
    /// Whether this ID defines a public prelude trait or a user trait.
    #[must_use]
    pub fn is_trait(&self, id: &str) -> bool {
        self.trait_kind(id).is_some()
    }

    fn is_applicable_trait(&self, id: &str) -> bool {
        self.is_trait(id) && !self.is_mixin(id)
    }

    /// The Smithy type keyword of a public prelude trait or an effective user trait.
    #[must_use]
    pub fn trait_kind(&self, id: &str) -> Option<&'static str> {
        if let Some(shape) = prelude::lookup(id).filter(|shape| shape.is_public && shape.is_trait) {
            return Some(shape.kind);
        }
        if !has_trait_definition(&self.traits, id) {
            return None;
        }
        self.shapes
            .get(id)
            .map(ResolvedShape::keyword)
            .filter(|kind| traits::can_define_trait(kind))
    }

    /// Whether the effective traits mark this shape as a mixin.
    #[must_use]
    pub fn is_mixin(&self, id: &str) -> bool {
        has_trait(&self.traits, id, mixins::MIXIN)
    }

    /// Iterate the member declarations used for sparse output, if the shape exists.
    pub fn member_declarations(
        &self,
        id: &str,
    ) -> impl Iterator<Item = (&ResolvedMember, Option<&Traits>)> + use<'_> {
        self.shapes
            .get_key_value(id)
            .into_iter()
            .flat_map(|(id, shape)| self.members_with_traits(id, shape).declarations())
    }

    /// Visit metadata by key, then all shapes by absolute ID. Generated inline
    /// lists and maps are passed to [`ModelVisitor::visit_aggregate`].
    ///
    /// # Errors
    /// Stops at and returns the first visitor error.
    pub fn visit<'model, V: ModelVisitor<'model>>(
        &'model self,
        visitor: &mut V,
    ) -> Result<(), V::Error> {
        self.visit_shapes(visitor, |_| None)
    }

    /// Like [`Self::visit`], with declared service bindings and operation errors.
    /// Override [`ModelVisitor::visit_operation_bindings`] to receive declared
    /// errors alongside the operation's current input and output.
    ///
    /// # Errors
    /// Returns the first visitor error.
    pub fn visit_introduced_bindings<'model, V: ModelVisitor<'model>>(
        &'model self,
        visitor: &mut V,
    ) -> Result<(), V::Error> {
        self.visit_shapes(visitor, |id| self.introduced_bindings.get(id))
    }

    fn visit_shapes<'model, V: ModelVisitor<'model>>(
        &'model self,
        visitor: &mut V,
        introduced: impl Fn(&str) -> Option<&'model IntroducedBindings>,
    ) -> Result<(), V::Error> {
        for (key, value) in &self.metadata {
            visitor.visit_metadata(key, value)?;
        }
        for (id, shape) in &self.shapes {
            if let ResolvedShape::Simple(kind) = shape {
                visitor.visit_simple(id, *kind)?;
            } else if let ResolvedShape::Operation(operation) = shape {
                let errors = match introduced(id) {
                    Some(IntroducedBindings::Operation(errors)) => errors,
                    _ => &operation.errors,
                };
                visitor.visit_operation_bindings(
                    id,
                    OperationRef {
                        input: &operation.input,
                        output: &operation.output,
                        errors,
                    },
                    operation,
                )?;
            } else if let Some(entity) = shape.entity() {
                let entity = match introduced(id) {
                    Some(IntroducedBindings::Service(service)) => EntityRef::Service(service),
                    _ => entity,
                };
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
            model: self,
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
/// Stops on the first finding, even an unused missing import. For warning
/// recovery and structured locations use [`assemble_with_diagnostics`].
///
/// # Errors
///
/// Returns a located error for duplicate shape IDs, conflicting imports or
/// declarations, unknown references, and conflicting metadata values.
pub fn assemble(files: &[(&str, &Document)]) -> Result<Model, AssemblyError> {
    assemble_model(files, Findings::First, &mut |diagnostic| {
        Err(diagnostic.into())
    })
    .map(AssembledModel::into_model)
}

/// Validate all files, retaining a model only for success or warnings alone.
///
/// Findings follow declaration indexing and mixin cycle checks, then each
/// file's imports and source-ordered syntax diagnostics. Mixin expansion
/// precedes enum values, aggregate constraints, defaults, the entity graph,
/// indexes, trait values, resource bindings, declared trait conflicts, selectors
/// and metadata.
/// Default checks skip rejected member targets and
/// suppress missing defaults when an explicit default failed to resolve.
#[must_use]
pub fn assemble_with_diagnostics(files: &[(&str, &Document)]) -> AssemblyReport {
    let (model, diagnostics) = AssembledModel::assemble(files);
    AssemblyReport {
        model: model.map(AssembledModel::into_model),
        diagnostics,
    }
}

/// Immutable assembly result. Only checks completed on this exact model can
/// be reused; consuming it discards that evidence.
/// Publication requires a valid entity graph, resource bindings and no
/// conflicting traits. A rejected I/O target blocks publication even when
/// its more specific diagnostic replaces a trait conflict.
#[derive(Debug)]
pub struct AssembledModel {
    model: Model,
    selectors_checked: bool,
}

impl AssembledModel {
    /// Assemble with the same publication rules and diagnostics as
    /// [`assemble_with_diagnostics`].
    #[must_use]
    pub fn assemble(files: &[(&str, &Document)]) -> (Option<Self>, Vec<Diagnostic>) {
        let mut diagnostics = Vec::new();
        let Ok(model) = assemble_model(files, Findings::All, &mut |diagnostic| {
            diagnostics.push(diagnostic);
            Ok::<_, Infallible>(())
        });
        let publish = diagnostics
            .iter()
            .all(|d| d.severity() == Severity::Warning);
        (publish.then_some(model), diagnostics)
    }

    /// Borrow the effective model without invalidating its checks.
    #[must_use]
    pub fn model(&self) -> &Model {
        &self.model
    }

    /// Take the freely mutable model.
    #[must_use]
    pub fn into_model(self) -> Model {
        self.model
    }

    /// Validate entity targets against the final definitions. Assembly
    /// already checked containment, service closures and resource bindings.
    ///
    /// # Errors
    /// Returns the first invalid relationship in the merged model.
    pub fn validate_entities(&self) -> Result<(), DiagnosticKind> {
        self.model
            .check_entity_targets(None, &mut |_, _, kind| Err(kind))
    }

    /// Check selectors without assembly recovery or diagnostic suppression.
    ///
    /// # Errors
    /// Returns the first invalid selector or incompatible target.
    pub fn validate_trait_selectors(&self) -> Result<(), DiagnosticKind> {
        if self.selectors_checked {
            Ok(())
        } else {
            self.model.validate_trait_selectors()
        }
    }
}

type Emit<'a, E> = dyn FnMut(Diagnostic) -> Result<(), E> + 'a;
type Declarations<'a> = BTreeMap<String, Declaration<'a>>;

struct Declaration<'a> {
    file_index: usize,
    source: &'a str,
    shape: &'a Shape,
    inherited: HashSet<&'a str>,
    has_unknown_ancestor: bool,
    members: HashMap<&'a str, &'a Range<usize>>,
    io_marker: Option<&'static str>,
    io_owner: Option<&'a str>,
    repeats: BTreeMap<usize, &'a Shape>,
    has_kind_conflict: bool,
}

impl<'a> Declaration<'a> {
    fn member_spans(shape: &'a Shape) -> HashMap<&'a str, &'a Range<usize>> {
        shape
            .kind
            .members()
            .iter()
            .map(|member| {
                let span = match &member.target {
                    rusty_smithy_ast::Target::Elided(span) => span,
                    _ => &member.name.span,
                };
                (member.name.value.as_str(), span)
            })
            .collect()
    }

    // Choose the first included occurrence for lookup without losing the
    // applications of other declarations sharing this ID.
    fn select(
        &mut self,
        files: &[(&'a str, &Document)],
        include: impl Fn(usize, &Shape) -> bool,
    ) -> bool {
        if include(self.file_index, self.shape) {
            return true;
        }
        let Some((&file_index, &shape)) = self
            .repeats
            .iter()
            .find(|&(&file, &shape)| include(file, shape))
        else {
            return false;
        };
        let _ = self.repeats.remove(&file_index);
        let _ = self.repeats.insert(self.file_index, self.shape);
        self.file_index = file_index;
        self.source = files[file_index].0;
        self.shape = shape;
        self.members = Self::member_spans(shape);
        true
    }

    fn is_first(&self, file_index: usize, shape: &Shape) -> bool {
        self.file_index == file_index && std::ptr::eq(self.shape, shape)
    }

    fn has_single_authored_operation(&self) -> bool {
        // Resolved operation sets and reconciled findings both erase repeats.
        std::iter::once(self.shape)
            .chain(self.repeats.values().copied())
            .filter_map(|shape| match &shape.kind {
                ShapeKind::Service(properties) => Some(properties),
                _ => None,
            })
            .flatten()
            .filter_map(|property| match &property.kind {
                EntityPropertyKind::Operations(ids) => Some(ids.len()),
                _ => None,
            })
            .sum::<usize>()
            == 1
    }

    fn in_file(&self, file_index: usize) -> Option<&'a Shape> {
        if self.file_index == file_index {
            Some(self.shape)
        } else {
            self.repeats.get(&file_index).copied()
        }
    }

    fn shape_for(&self, file: Option<usize>) -> &'a Shape {
        file.and_then(|file| self.in_file(file))
            .unwrap_or(self.shape)
    }

    fn name_range(&self) -> SourceRange {
        SourceRange::new(self.source, &self.shape.name.span)
    }

    fn name_range_from(&self, local: Option<(usize, &str)>) -> SourceRange {
        local
            .and_then(|(file, source)| {
                Some(SourceRange::new(source, &self.in_file(file)?.name.span))
            })
            .unwrap_or_else(|| self.name_range())
    }
}

fn is_indexed_declaration(
    definition: Option<&Declaration<'_>>,
    file_index: usize,
    shape: &Shape,
) -> bool {
    definition
        .and_then(|definition| definition.in_file(file_index))
        .is_some_and(|other| std::ptr::eq(other, shape))
}

struct ImportBinding<'a> {
    target: &'a SpannedText,
    kind: Option<RootKind>,
}

#[derive(Clone, Copy)]
enum RootKind {
    Data,
    Trait,
    ServiceType,
}

impl RootKind {
    fn of_declaration(shape: &Shape) -> Self {
        match shape.kind {
            ShapeKind::Operation { .. } | ShapeKind::Service(_) | ShapeKind::Resource(_) => {
                Self::ServiceType
            }
            _ => Self::Data,
        }
    }
}

fn lookup_root(id: &str, namespace: &str, declarations: &Declarations<'_>) -> Option<RootKind> {
    if let Some(declaration) = declarations.get(id) {
        return Some(RootKind::of_declaration(declaration.shape));
    }
    prelude::lookup(id).and_then(|shape| shape.root_kind_from(namespace))
}

fn index_declarations<'a, E>(
    files: &[(&'a str, &'a Document)],
    folded_ids: &mut HashMap<String, String>,
    emit: &mut Emit<'_, E>,
) -> Result<Declarations<'a>, E> {
    let mut declarations = Declarations::new();
    for (file_index, &(source, document)) in files.iter().enumerate() {
        let namespace = namespace(document);
        for root in top_level_shapes(document) {
            for (shape, marker) in operation::definitions(root) {
                let io_owner = marker.map(|_| root.name.value.as_str());
                let id = [namespace, "#", &shape.name.value].concat();
                let (kind, related, rejected) = match declarations.entry(id) {
                    Entry::Vacant(entry) => {
                        if let Some(builtin) = prelude::reserved_declaration(entry.key()) {
                            let id = entry.into_key();
                            let canonical = format!("smithy.api#{}", builtin.name);
                            let kind = if id == canonical {
                                DiagnosticKind::DuplicateShape(id)
                            } else {
                                DiagnosticKind::ShapeCaseCollision(id, canonical)
                            };
                            (kind, None, true)
                        } else {
                            let entry = entry.insert_entry(Declaration {
                                file_index,
                                source,
                                shape,
                                members: Declaration::member_spans(shape),
                                io_marker: marker,
                                io_owner,
                                repeats: BTreeMap::new(),
                                has_kind_conflict: false,
                                inherited: HashSet::new(),
                                has_unknown_ancestor: false,
                            });
                            let Some(previous) = root_case_collision(entry.key(), folded_ids)
                            else {
                                continue;
                            };
                            let id = entry.key().clone();
                            let related = declarations[&previous].name_range();
                            (
                                DiagnosticKind::ShapeCaseCollision(id, previous),
                                Some(related),
                                false,
                            )
                        }
                    }
                    Entry::Occupied(mut entry) => {
                        let first = entry.get_mut();
                        if first.file_index != file_index
                            && first.io_owner == io_owner
                            && first.io_marker == marker
                            && let Entry::Vacant(slot) = first.repeats.entry(file_index)
                        {
                            let _ = slot.insert(shape);
                            first.has_kind_conflict |=
                                first.shape.kind.keyword() != shape.kind.keyword();
                            continue;
                        }
                        let related = first.repeats.get(&file_index).map_or_else(
                            || first.name_range(),
                            |prior| SourceRange::new(source, &prior.name.span),
                        );
                        (
                            DiagnosticKind::DuplicateShape(entry.key().clone()),
                            Some(related),
                            true,
                        )
                    }
                };
                emit(Diagnostic {
                    kind,
                    primary: SourceRange::new(source, &shape.name.span),
                    related,
                })?;
                if marker.is_none() && rejected {
                    break;
                }
            }
        }
    }

    Ok(declarations)
}

struct FileState<'d> {
    source: &'d str,
    shared_source: std::cell::OnceCell<std::rc::Rc<str>>,
    namespace: &'d str,
    omitted: &'d BTreeSet<String>,
    imports: BTreeMap<&'d str, ImportBinding<'d>>,
    diagnostics: Vec<Diagnostic>,
}

fn collect_file_state<'d, E>(
    files: &[(&'d str, &'d Document)],
    declarations: &Declarations<'_>,
    omitted: &'d BTreeSet<String>,
    mixins: &mut BTreeMap<String, Vec<String>>,
    emit: &mut Emit<'_, E>,
) -> Result<Vec<FileState<'d>>, E> {
    let mut file_state = Vec::with_capacity(files.len());
    for (file_index, &(source, document)) in files.iter().enumerate() {
        let namespace = namespace(document);
        let mut diagnostics = Vec::new();
        let imports = resolve_imports(source, document, namespace, declarations, &mut diagnostics);
        // Only the first file's imports precede every file's syntax diagnostics.
        if file_index == 0 {
            for diagnostic in diagnostics.drain(..) {
                emit(diagnostic)?;
            }
        }
        let state = FileState {
            source,
            shared_source: std::cell::OnceCell::new(),
            namespace,
            omitted,
            imports,
            diagnostics,
        };
        for (shape, _) in top_level_shapes(document).flat_map(operation::definitions) {
            if shape.mixins.is_empty() {
                continue;
            }
            let id = format!("{namespace}#{}", shape.name.value);
            if declarations
                .get(&id)
                .is_some_and(|d| d.is_first(file_index, shape))
            {
                let parents = state.scope().parents(shape, declarations);
                drop(mixins.insert(id, parents));
            }
        }
        file_state.push(state);
    }
    Ok(file_state)
}

impl FileState<'_> {
    fn scope(&self) -> Scope<'_> {
        Scope::File(self)
    }

    fn resolver<'a, 'd>(
        &'a self,
        file_index: usize,
        source: &'d str,
        declarations: &'a Declarations<'d>,
        traits: &'a BTreeMap<String, Traits>,
        relationships: &'a traits::Relationships<'_>,
    ) -> FileResolver<'a, 'd> {
        FileResolver {
            file_index,
            local_file: None,
            source,
            state: self,
            declarations,
            traits,
            relationships,
            member_targets: std::cell::RefCell::default(),
            noncritical_targets: std::cell::RefCell::default(),
        }
    }
}

fn check_mixin_markers(
    traits: &BTreeMap<String, Traits>,
    sources: &mut ValidationSources,
    mut locations: traits::MixinLocations,
    files: &mut [Vec<Diagnostic>],
    declarations: &Declarations<'_>,
) -> mixins::Exclusions {
    let is_incomplete = |target: &str, id: &str| {
        (id == defaults::ID && sources.defaults.unresolved.contains(target))
            || (schema::CONSTRAINTS.contains(&id)
                && sources
                    .incomplete_traits
                    .get(target)
                    .is_some_and(|ids| ids.contains(id)))
    };
    // Only the retained marker supplies exclusions.
    let is_operation = |id: &str| operation::is_operation(id, declarations);
    sources.evidence.retain(|(target, id, evidence)| {
        if id == mixins::MIXIN
            && let Some(config) = evidence.node.known_root()
            && let Err(kind) = mixins::configuration(
                target,
                config,
                &schema::GapNodes::new(config, &evidence.node.gaps),
                |key| {
                    key == mixins::MIXIN
                        || has_trait(traits, target, key)
                        || is_incomplete(target, key)
                },
                is_operation,
            )
        {
            files[evidence.origin.order.0].push(Diagnostic {
                kind,
                primary: evidence.origin.first.to_range(),
                related: None,
            });
            return false;
        }
        true
    });
    let Ok(mut exclusions) =
        mixins::mixin_exclusions(traits, is_incomplete, is_operation, |id, kind| {
            let (file_index, primary) = locations.remove(id).expect("indexed mixin application");
            if let Some(origins) = sources.origins.get_mut(id) {
                drop(origins.remove(mixins::MIXIN));
            }
            files[file_index].push(Diagnostic {
                kind,
                primary: primary.to_range(),
                related: None,
            });
            Ok::<_, Infallible>(())
        });
    for target in locations.into_keys() {
        let _ = exclusions
            .entry(target)
            .or_insert(mixins::MixinMarker::Unresolved);
    }
    exclusions
}

#[derive(Default)]
struct ValidationSources {
    inherited: BTreeMap<String, BTreeSet<String>>,
    member_target_failures: BTreeMap<String, target::MemberTargetFailure>,
    origins: traits::Origins,
    incomplete_traits: HashMap<String, HashSet<String>>,
    evidence: Vec<(String, String, traits::TraitEvidence)>,
    provisional_constraints: HashMap<String, HashSet<&'static str>>,
    // Only open trait maps need exceptions for settled values or absences.
    settled_traits: HashMap<String, HashSet<String>>,
    uncertain_member_suppliers: HashSet<String>,
    uncertain_exports: HashMap<String, HashSet<&'static str>>,
    defaults: defaults::Sources,
    enum_values: BTreeMap<String, traits::Site>,
    io_uses: operation::IoUses,
    disputed: HashMap<String, HashSet<&'static str>>,
    conflicting_indexes: indexes::Conflicts,
    conflicting_policies: indexes::Conflicts,
}

impl ValidationSources {
    fn restricted_member_target(&self, id: &str) -> Option<&str> {
        match self.member_target_failures.get(id)? {
            target::MemberTargetFailure::Restricted(target) => Some(target),
            _ => None,
        }
    }

    fn dispute_trait(&mut self, id: &str, target: String) {
        if id == defaults::ID || schema::CONSTRAINTS.contains(&id) {
            // Retain the definition for diagnostics but mask its value in schema checks.
            let _ = self
                .incomplete_traits
                .entry(target)
                .or_default()
                .insert(id.into());
        } else {
            self.dispute_index_trait(id, target);
        }
    }

    fn record_failure(&mut self, id: &str, target: String) {
        if id == defaults::ID {
            let _ = self.defaults.unresolved.insert(target);
        } else {
            self.dispute_trait(id, target);
        }
    }

    fn dispute_index_trait(&mut self, id: &str, target: String) {
        if let Some(id) = indexes::TRACKED.into_iter().find(|&key| key == id) {
            let _ = self.disputed.entry(target).or_default().insert(id);
        }
    }

    fn is_disputed(&self, target: &str, id: &str) -> bool {
        self.disputed
            .get(target)
            .is_some_and(|ids| ids.contains(id))
    }
}

#[derive(Default)]
struct PreparedRoots {
    traits: BTreeMap<String, Traits>,
    exclusions: mixins::Exclusions,
    sources: ValidationSources,
    remaining: traits::Applications,
    syntax: Vec<Vec<Diagnostic>>,
    noncritical_targets: HashMap<usize, Vec<Diagnostic>>,
}

fn prepare_mixin_roots<'a>(
    files: &[(&str, &Document)],
    file_state: &[FileState<'_>],
    declarations: &mut Declarations<'_>,
    early: &traits::EarlyRoots<'_>,
    relationships: &traits::Relationships<'_>,
    (order, track_defaults): (&[&'a str], bool),
    parents: &mixins::Parents<'a>,
) -> (PreparedRoots, mixins::MarkerEdges<'a>) {
    let mut reconciliation = mixins::Reconciliation::new(declarations, early.len());
    let mut eligible = HashMap::new();
    loop {
        let mut roots = PreparedRoots {
            syntax: vec![Vec::new(); files.len()],
            ..PreparedRoots::default()
        };
        if track_defaults {
            roots.sources.defaults.track_locals();
        }
        let mut effective = traits::Applications::default();
        effective.seed_io_markers(declarations, file_state, early, &mut roots.remaining);
        if !early.is_empty() {
            for (file_index, (&(_, document), state)) in files.iter().zip(file_state).enumerate() {
                let applications = traits::Applications::collect(
                    file_index,
                    document,
                    state,
                    (declarations, None),
                    (early, true),
                    &mut roots.syntax[file_index],
                );
                effective.merge(
                    file_index,
                    applications,
                    |id| {
                        if let Some((&root, _)) = early.get_key_value(id) {
                            // Like inherited members, assume referenced roots are
                            // eligible until their effective markers are known.
                            *eligible.entry(root).or_insert(true)
                        } else {
                            relationships.value(id, TRAIT_ID, declarations).is_some()
                        }
                    },
                    (declarations, None),
                    &mut roots.sources,
                    &mut roots.syntax[file_index],
                );
            }
        }
        let (traits, locations) = effective.finish(&mut roots.sources);
        roots.traits = traits;
        roots.exclusions = check_mixin_markers(
            &roots.traits,
            &mut roots.sources,
            locations,
            &mut roots.syntax,
            declarations,
        );
        let marker_edges = mixins::inherit_shape_traits(
            &mut roots.traits,
            order,
            parents,
            &roots.exclusions,
            &mut roots.sources,
            |id| declarations.get(id).map(|d| d.shape.kind.keyword()),
            operation::is_relationship_trait,
        );
        let mut changed = mixins::reconcile_members(
            order,
            parents,
            declarations,
            &roots.traits,
            &roots.exclusions,
            &reconciliation,
        );
        for (&id, allowed) in &mut eligible {
            let usable = has_trait_definition(&roots.traits, id)
                && !has_trait(&roots.traits, id, mixins::MIXIN);
            if *allowed != usable && (!usable || !reconciliation.only_remove) {
                *allowed = usable;
                changed = true;
            }
        }
        if !changed {
            return (roots, marker_edges);
        }
        // Marker payloads and cached relationship values may name removed slots.
        relationships.invalidate();
        reconciliation.record(order, declarations, &eligible);
    }
}

#[derive(Clone, Copy)]
enum Findings {
    First,
    All,
}

fn assemble_model<'d, E>(
    files: &[(&'d str, &'d Document)],
    findings: Findings,
    emit: &mut Emit<'_, E>,
) -> Result<AssembledModel, E> {
    let mut folded_ids = HashMap::new();
    let mut blocked = false;
    let declarations = index_declarations(files, &mut folded_ids, &mut |d| {
        blocked |= d.severity() >= Severity::Danger;
        emit(d)
    })?;
    let index = (declarations, folded_ids);
    if index.0.values().any(|d| !d.repeats.is_empty()) {
        return reconcile::validate(files, index, blocked, emit);
    }
    assemble_pass(
        files,
        index,
        &BTreeSet::new(),
        None,
        blocked,
        findings,
        emit,
    )
}

fn assemble_pass<'d, E>(
    files: &[(&'d str, &'d Document)],
    (mut declarations, folded_ids): reconcile::Index<'d>,
    omitted: &'d BTreeSet<String>,
    mut graph: Option<reconcile::GraphChecks<'_>>,
    blocked: bool,
    findings: Findings,
    output: &mut Emit<'_, E>,
) -> Result<AssembledModel, E> {
    let (mut errors, mut critical) = (0, blocked);
    let mut invalid = selector::Rejected::default();
    let mut track = |d: Diagnostic, model: Option<&Model>, deferred: bool| {
        invalid.record(&d.kind);
        errors += usize::from(d.severity() >= Severity::Danger);
        critical |= !deferred && d.blocks_response_checks(model);
        output(d)
    };
    let emit: &mut Emit<'_, E> = &mut |d| track(d, None, false);
    let mut raw_mixins = BTreeMap::new();
    let file_state = collect_file_state(files, &declarations, omitted, &mut raw_mixins, emit)?;
    let mut parents = mixins::unique_parents(&raw_mixins);
    let order = mixins::index(&mut parents, &mut declarations, emit)?;
    reconcile::propagate_omissions(&mut graph, &order, &parents);
    let relationships = traits::Relationships::index(files, &file_state, &declarations);
    let selected = graph.as_ref().and_then(|checks| checks.selected);
    // The first reconciliation pass validates co-located definitions. Witnesses
    // resolve graph edges against the selected definitions.
    let pass = TargetPass {
        files,
        states: &file_state,
        early: &relationships.early_roots(&parents, &declarations),
        relationships: &relationships,
        order: &order,
        use_local: graph.is_some() && selected.is_none(),
    };
    let ResolvedTargets {
        resolution: (mut model, ordered, entities, candidates, rejections),
        mut expansion,
        rejected,
        roots,
    } = pass.resolve(&mut declarations, folded_ids, &mut parents);
    let (exclusions, mut sources) = pass.merge_traits(
        roots,
        &mut model,
        &declarations,
        &parents,
        (&expansion, &rejected),
        &mut |d, deferred| track(d, None, deferred),
    )?;
    // Defaults and trait values can traverse mixin edges through @idRef.
    model.mixins = mixins::direct_parents(&parents);
    let checked = check_expanded_enums(
        &mut model,
        &ordered,
        &mut expansion,
        &mut sources,
        (&declarations, &rejected, selected),
        &mut |d| track(d, None, false),
    )?;
    let private_bindings = std::mem::take(&mut expansion.private_bindings);
    let local_mixins = std::mem::take(&mut expansion.local_mixins);
    let comparisons = reconcile::compare(
        candidates,
        &mut model,
        &parents,
        (&mut expansion, &rejected),
        &mixins::Composition {
            declarations: &declarations,
            relationships: &relationships,
            exclusions: &exclusions,
            rejections: &rejections,
            private_bindings: &private_bindings,
            local_mixins: &local_mixins,
        },
        ((&sources.defaults, &checked), selected),
    );
    let mut record = |d| track(d, Some(&model), false);
    expansion.diagnostics.drain(..).try_for_each(&mut record)?;
    let ((case_conflicts, service, invalid_value), selectors_passed) =
        model.with_selector_probe(findings, selected.is_none() && !blocked, || {
            let (case_conflicts, invalid_default) = validate_expansion(
                &model,
                &ordered,
                (&expansion, &sources, &checked),
                (&declarations, &rejected, selected),
                graph.as_ref().map(|checks| &*checks.incomplete),
                &mut record,
            )?;
            comparisons.into_iter().try_for_each(&mut record)?;
            let (service, invalid_trait) = validate_relationships(
                &model,
                &declarations,
                (&entities, &parents, graph.as_mut()),
                (&sources, &case_conflicts),
                checked,
                (&expansion, &rejected),
                &mut record,
            )?;
            Ok::<_, E>((case_conflicts, service, invalid_default || invalid_trait))
        })?;
    // Reconciliation delays graph diagnostics until after file-local findings.
    let blocks = |d: &Diagnostic| d.blocks_response_checks(Some(&model));
    critical |= invalid_value || graph.is_some_and(|checks| checks.entities.iter().any(blocks));
    let repair = service.as_deref().filter(|_| !blocked && errors == 1);
    finish_assembly(
        model,
        files,
        &declarations,
        &sources,
        (&invalid, &case_conflicts),
        (repair, selectors_passed, critical),
        output,
    )
}

fn finish_assembly<E>(
    mut model: Model,
    files: &[(&str, &Document)],
    declarations: &Declarations<'_>,
    sources: &ValidationSources,
    checks: (&selector::Rejected, &aggregate::MemberCaseConflicts<'_>),
    (repair, selectors_passed, mut critical): (Option<&str>, bool, bool),
    output: &mut Emit<'_, E>,
) -> Result<AssembledModel, E> {
    let emit: &mut Emit<'_, E> = &mut |d| {
        critical |= d.blocks_response_checks(None);
        // An invalid default selector still blocks HTTP checks. Rejected member
        // targets already have a resolution error and skip default diagnostics.
        if let DiagnosticKind::InvalidTraitTarget {
            target, trait_id, ..
        } = &d.kind
            && trait_id == defaults::ID
            && sources.restricted_member_target(target).is_some()
        {
            return Ok(());
        }
        output(d)
    };
    let selectors_checked = if let Some(owner) = repair {
        // Metadata errors also block repair. Keep their diagnostics last.
        let mut metadata = Vec::new();
        model.metadata = metadata::assemble_metadata(files, declarations, &mut |d| {
            metadata.push(d);
            Ok::<_, E>(())
        })?;
        let retry = metadata
            .iter()
            .all(|d| d.severity() == Severity::Warning)
            .then_some(owner);
        let _ = model.check_selectors(sources, declarations, checks, retry, false, emit)?;
        metadata.into_iter().try_for_each(emit)?;
        false
    } else {
        // Selectors see shapes, traits and relationships, never file metadata.
        let checked =
            model.check_selectors(sources, declarations, checks, None, selectors_passed, emit)?;
        model.metadata = metadata::assemble_metadata(files, declarations, emit)?;
        checked
    };
    if !critical {
        model.check_http_response_codes(declarations, sources, output)?;
    }
    Ok(AssembledModel {
        model,
        selectors_checked,
    })
}

struct TargetPass<'a, 'd> {
    files: &'a [(&'d str, &'d Document)],
    states: &'a [FileState<'d>],
    early: &'a traits::EarlyRoots<'a>,
    relationships: &'a traits::Relationships<'a>,
    order: &'a [&'a str],
    use_local: bool,
}

struct ResolvedTargets<'a> {
    resolution: target::Resolution<'a>,
    expansion: mixins::Expansion<'a>,
    rejected: HashSet<String>,
    roots: PreparedRoots,
}

impl<'a, 'd: 'a> TargetPass<'a, 'd> {
    fn merge_traits<E>(
        &self,
        roots: PreparedRoots,
        model: &mut Model,
        declarations: &Declarations<'d>,
        parents: &mixins::Parents<'a>,
        (expansion, rejected): (&mixins::Expansion<'a>, &HashSet<String>),
        emit: &mut impl FnMut(Diagnostic, bool) -> Result<(), E>,
    ) -> Result<(mixins::Exclusions, ValidationSources), E> {
        let PreparedRoots {
            exclusions,
            mut sources,
            mut remaining,
            syntax,
            mut noncritical_targets,
            ..
        } = roots;
        if self.use_local {
            sources
                .defaults
                .attach_occurrences(std::rc::Rc::clone(&expansion.local_mixins.occurrences));
        }
        for (file_index, ((&(source, document), state), mut syntax)) in
            self.files.iter().zip(self.states).zip(syntax).enumerate()
        {
            for diagnostic in &state.diagnostics {
                emit(diagnostic.clone(), false)?;
            }
            let file = state.resolver(
                file_index,
                source,
                declarations,
                &model.traits,
                self.relationships,
            );
            file.merge_applications(
                document,
                self.early,
                (rejected, &expansion.local_mixins),
                &mut remaining,
                &mut sources,
                &mut syntax,
            );
            expansion.locate_member_trait_diagnostics(declarations, rejected, &mut syntax);
            let deferred = noncritical_targets.remove(&file_index).unwrap_or_default();
            emit_file_diagnostics(source, document, syntax, deferred, emit)?;
        }
        let (mut traits, _) = remaining.finish(&mut sources);
        // Move the smaller table into the larger one. Later applications
        // still take precedence on targets with early relationship markers.
        let swapped = traits.len() > model.traits.len();
        if swapped {
            std::mem::swap(&mut model.traits, &mut traits);
        }
        for (target, mut values) in traits {
            match model.traits.entry(target) {
                Entry::Vacant(entry) => {
                    let _ = entry.insert(values);
                }
                Entry::Occupied(mut entry) => {
                    if swapped {
                        std::mem::swap(entry.get_mut(), &mut values);
                    }
                    entry.get_mut().extend(values);
                }
            }
        }
        drop(mixins::inherit_shape_traits(
            &mut model.traits,
            self.order,
            parents,
            &exclusions,
            &mut sources,
            |id| declarations.get(id).map(|d| d.shape.kind.keyword()),
            |id| !operation::is_relationship_trait(id),
        ));
        Ok((exclusions, sources))
    }

    fn resolve(
        &self,
        declarations: &mut Declarations<'d>,
        mut folded_ids: HashMap<String, String>,
        parents: &mut mixins::Parents<'a>,
    ) -> ResolvedTargets<'a> {
        let mut markers = binding::MarkerRounds::default();
        let mut unstable = None;
        loop {
            let (mut roots, marker_edges) = prepare_mixin_roots(
                self.files,
                self.states,
                declarations,
                self.early,
                self.relationships,
                (self.order, self.use_local),
                parents,
            );
            let mut resolver = target::Resolver::new(
                declarations,
                folded_ids,
                (self.states, self.files),
                parents,
                &roots.exclusions,
                self.use_local,
            );
            roots.noncritical_targets = self.resolve_files(
                declarations,
                &roots.traits,
                &mut roots.syntax,
                &mut roots.sources.io_uses,
                &mut resolver,
            );
            // Settle targets before merging local annotations and independent applies.
            let mut rejected = std::mem::take(&mut resolver.rejected_overrides);
            roots.sources.member_target_failures =
                std::mem::take(&mut resolver.member_target_failures);
            let contributions = std::mem::take(&mut resolver.contributions);
            let mut resolution = resolver.finish();
            let (model, ordered, _, candidates, rejections) = &mut resolution;
            model.traits.append(&mut roots.traits);
            let local_mixins = mixins::LocalMixins::build(
                model,
                parents,
                if self.use_local { candidates } else { &[] },
                declarations,
                (&roots.exclusions, self.relationships),
                rejections,
            );
            let mut expansion = mixins::expand(
                model,
                self.order,
                parents,
                (&roots.exclusions, &roots.syntax, local_mixins),
                declarations,
                self.relationships,
                (&mut rejected, rejections, !candidates.is_empty()),
            );
            if let Some(diagnostic) = unstable {
                expansion.diagnostics.insert(0, diagnostic);
            } else if let step @ (binding::MarkerStep::Retry | binding::MarkerStep::Unstable) =
                markers.advance(
                    parents,
                    &expansion,
                    model,
                    declarations,
                    contributions,
                    marker_edges,
                )
            {
                if matches!(step, binding::MarkerStep::Unstable) {
                    let id = markers.unstable_root();
                    unstable = Some(Diagnostic {
                        kind: DiagnosticKind::UnstableMixinTargets(id.into()),
                        primary: declarations[id].name_range(),
                        related: None,
                    });
                }
                folded_ids = declarations
                    .keys()
                    .map(|id| (id.to_ascii_lowercase(), id.clone()))
                    .collect();
                self.relationships.invalidate();
                continue;
            }
            for (_, aggregate) in ordered {
                aggregate.align_members(&model.shapes);
            }
            return ResolvedTargets {
                resolution,
                expansion,
                rejected,
                roots,
            };
        }
    }

    fn resolve_files(
        &self,
        declarations: &Declarations<'d>,
        traits: &BTreeMap<String, Traits>,
        syntax: &mut [Vec<Diagnostic>],
        io_uses: &mut operation::IoUses,
        resolver: &mut target::Resolver<'d, '_, '_>,
    ) -> HashMap<usize, Vec<Diagnostic>> {
        let mut noncritical = HashMap::new();
        for (file_index, ((&(source, document), state), findings)) in
            self.files.iter().zip(self.states).zip(syntax).enumerate()
        {
            let mut file =
                state.resolver(file_index, source, declarations, traits, self.relationships);
            file.local_file = self.use_local.then_some(file_index);
            file.resolve_shapes(document, resolver, io_uses, findings);
            let targets = file.noncritical_targets.into_inner();
            if !targets.is_empty() {
                drop(noncritical.insert(file_index, targets));
            }
        }
        noncritical
    }
}

fn validate_relationships<'a, E>(
    model: &Model,
    declarations: &Declarations<'a>,
    (entities, parents, graph): (
        &entity::Locations,
        &mixins::Parents<'_>,
        Option<&mut reconcile::GraphChecks<'_>>,
    ),
    (sources, case_conflicts): (&ValidationSources, &aggregate::MemberCaseConflicts<'_>),
    enums: BTreeMap<&str, EnumValues<usize>>,
    (expansion, rejected): (&mixins::Expansion<'a>, &HashSet<String>),
    emit: &mut Emit<'_, E>,
) -> Result<(Option<String>, bool), E> {
    let use_local = graph
        .as_ref()
        .is_some_and(|checks| checks.selected.is_none());
    let mut service = None;
    entities.check(
        declarations,
        |id| use_local.then(|| declarations[id].file_index),
        |report| {
            model.check_entity_targets(Some((declarations, use_local)), &mut |id, edge, kind| {
                if entities.has_local_service_operation(model, parents, id, edge)
                    && declarations[id].has_single_authored_operation()
                {
                    service = Some(id.to_owned());
                }
                report(id, edge, kind)
            })
        },
        emit,
    )?;
    let (incomplete, mut findings) = graph
        .map(|checks| (&*checks.incomplete, &mut *checks.entities))
        .unzip();
    let mut collect = |d, emit: &mut Emit<'_, E>| {
        if let Some(findings) = &mut findings {
            findings.push(d);
            Ok(())
        } else {
            emit(d)
        }
    };
    entities.check(
        declarations,
        |_| None,
        |report| model.check_entity_graph(incomplete, report),
        &mut |d| collect(d, emit),
    )?;
    let location = |id: &str| expansion.target_range(id, declarations, rejected);
    model.check_indexes(location, sources, case_conflicts, incomplete, emit)?;
    let invalid_trait = model.check_trait_values(sources, enums, emit)?;
    entities.check(
        declarations,
        |_| None,
        |report| {
            model.check_resource_bindings(
                incomplete,
                entity::ResourceBindingReport::Diagnostics(report),
            )
        },
        &mut |d| collect(d, emit),
    )?;
    model.check_conflicts(location, sources, emit)?;
    let service = service.filter(|owner| {
        findings.is_none_or(|events| events.is_empty())
            // Replacing a mixin binding would also change its expanded consumers.
            && !parents.values().flatten().any(|parent| parent.id == owner.as_str())
    });
    Ok((service, invalid_trait))
}

fn check_expanded_enums<'a, E>(
    model: &mut Model,
    ordered: &'a [(&str, aggregate::Aggregate<'_>)],
    expansion: &mut mixins::Expansion<'_>,
    sources: &mut ValidationSources,
    (declarations, rejected, selected): (&Declarations<'_>, &HashSet<String>, Option<&[bool]>),
    emit: &mut Emit<'_, E>,
) -> Result<BTreeMap<&'a str, EnumValues<usize>>, E> {
    if selected.is_none() {
        sources.defaults.settle_application_owners(declarations);
        expansion
            .local_mixins
            .settle_defaults(&mut sources.defaults);
        expansion
            .local_mixins
            .check_enum_occurrences(declarations, model, sources, emit)?;
    }
    expansion.diagnostics.drain(..).try_for_each(&mut *emit)?;
    sources.defaults.incomplete_mixins = std::mem::take(&mut expansion.incomplete);
    for (id, inheritance) in expansion.members.drain(..) {
        model.inherit_member_traits(id, inheritance, sources);
    }
    model.inherited = std::mem::take(&mut sources.inherited);
    model.infer_enum_values(sources);
    model.check_enums(
        ordered,
        sources,
        |id| expansion.member_range(id, declarations, rejected),
        emit,
    )
}

fn validate_expansion<'a, E>(
    model: &Model,
    ordered: &'a [(&str, aggregate::Aggregate<'_>)],
    (expansion, sources, checked): (
        &mixins::Expansion<'_>,
        &ValidationSources,
        &BTreeMap<&str, EnumValues<usize>>,
    ),
    (declarations, rejected, selected): (&Declarations<'_>, &HashSet<String>, Option<&[bool]>),
    incomplete: Option<&BTreeSet<String>>,
    emit: &mut Emit<'_, E>,
) -> Result<(aggregate::MemberCaseConflicts<'a>, bool), E> {
    let case_conflicts = model.check_aggregates(
        ordered,
        (&sources.defaults, checked),
        (declarations, selected, rejected),
        incomplete,
        &mut |mut d| {
            if let DiagnosticKind::MemberCaseConflict(id, previous) = &d.kind
                && id != previous
            {
                if let Some((root, name)) = id.split_once('$')
                    && declarations
                        .get(root)
                        .is_some_and(|decl| !decl.members.contains_key(name))
                {
                    d.primary = expansion.target_range(id, declarations, rejected);
                }
                d.related = Some(expansion.target_range(previous, declarations, rejected));
            }
            emit(d)
        },
    )?;
    let invalid_default = model.check_defaults(ordered, sources, checked, emit)?;
    Ok((case_conflicts, invalid_default))
}

fn emit_file_diagnostics<E>(
    source: &str,
    document: &Document,
    mut syntax: Vec<Diagnostic>,
    deferred: Vec<Diagnostic>,
    emit: &mut impl FnMut(Diagnostic, bool) -> Result<(), E>,
) -> Result<(), E> {
    for span in &document.dangling_documentation {
        syntax.push(Diagnostic {
            kind: DiagnosticKind::DanglingDocumentation,
            primary: SourceRange::new(source, span),
            related: None,
        });
    }
    let mut findings: Vec<_> = syntax
        .into_iter()
        .map(|d| (d, false))
        .chain(deferred.into_iter().map(|d| (d, true)))
        .collect();
    findings.sort_by_key(|(d, _)| d.primary.span.start);
    findings
        .into_iter()
        .try_for_each(|(d, deferred)| emit(d, deferred))
}

const TRAIT_ID: &str = "smithy.api#trait";

fn has_trait_definition(traits: &BTreeMap<String, Traits>, id: &str) -> bool {
    has_trait(traits, id, TRAIT_ID)
}

fn has_trait(traits: &BTreeMap<String, Traits>, id: &str, trait_id: &str) -> bool {
    traits
        .get(id)
        .is_some_and(|values| values.contains_key(trait_id))
}

struct FileResolver<'a, 'd> {
    file_index: usize,
    local_file: Option<usize>,
    source: &'d str,
    state: &'a FileState<'a>,
    declarations: &'a Declarations<'d>,
    traits: &'a BTreeMap<String, Traits>,
    relationships: &'a traits::Relationships<'a>,
    // Imports, local declarations and relationship markers are fixed for
    // one file in one resolution round. Failures always need their own span.
    member_targets: std::cell::RefCell<HashMap<(&'d str, bool, bool), String>>,
    noncritical_targets: std::cell::RefCell<Vec<Diagnostic>>,
}

impl Scope<'_> {
    fn parents(self, shape: &Shape, declarations: &Declarations<'_>) -> Vec<String> {
        shape
            .mixins
            .iter()
            .map(|m| shape_id::resolve(&m.value, self, declarations).0)
            .collect()
    }
}

impl<'d> FileResolver<'_, 'd> {
    // Rejected edges are dropped before aggregate checks. Preserve the
    // distinction between a bad target kind and a usage error at its site.
    fn report_target(
        &self,
        diagnostic: Diagnostic,
        noncritical: bool,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        if noncritical && !matches!(diagnostic.kind, DiagnosticKind::PrivateTarget(_)) {
            self.noncritical_targets.borrow_mut().push(diagnostic);
        } else {
            // Mixin composition needs the original private binding sites.
            diagnostics.push(diagnostic);
        }
    }

    fn resolve_shapes(
        &self,
        document: &'d Document,
        resolver: &mut target::Resolver<'d, '_, '_>,
        io_uses: &mut operation::IoUses,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        for shape in top_level_shapes(document) {
            let id = [self.state.namespace, "#", &shape.name.value].concat();
            if matches!(shape.kind, ShapeKind::Operation { .. })
                && !is_indexed_declaration(self.declarations.get(&id), self.file_index, shape)
            {
                continue;
            }
            self.check_import_collision(shape, &id, diagnostics);
            resolver.resolve_shape(self, id, shape, io_uses, diagnostics);
        }
    }

    fn merge_applications(
        &self,
        document: &Document,
        early: &traits::EarlyRoots<'_>,
        (rejected, local_mixins): (&HashSet<String>, &mixins::LocalMixins<'_>),
        remaining: &mut traits::Applications,
        sources: &mut ValidationSources,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        let applications = traits::Applications::collect(
            self.file_index,
            document,
            self.state,
            (self.declarations, Some(local_mixins)),
            (early, false),
            diagnostics,
        );
        remaining.merge(
            self.file_index,
            applications.into_iter().filter(|app| {
                app.is_apply
                    || app.id == mixins::MIXIN
                    || !(app.id == defaults::ID)
                        .then(|| {
                            local_mixins
                                .occurrences
                                .is_rejected(&app.target, self.file_index)
                        })
                        .flatten()
                        .unwrap_or_else(|| rejected.contains(&app.target))
            }),
            |id| self.has_trait(id, TRAIT_ID),
            (self.declarations, Some(local_mixins)),
            sources,
            diagnostics,
        );
        self.check_trait_definitions(diagnostics);
    }

    fn has_trait(&self, target: &str, trait_id: &str) -> bool {
        self.relationship_trait(target, trait_id).is_some()
    }

    fn relationship_trait(&self, target: &str, id: &str) -> Option<operation::TraitValue> {
        self.traits
            .get(target)
            .and_then(|traits| traits.get(id))
            .map(operation::TraitValue::of_value)
            .or_else(|| self.relationships.value(target, id, self.declarations))
    }

    fn check_trait_definitions(&self, syntax: &mut Vec<Diagnostic>) {
        syntax.retain_mut(|diagnostic| match &diagnostic.kind {
            DiagnosticKind::NotATrait(id) if self.has_trait(id, TRAIT_ID) => {
                if self.has_trait(id, mixins::MIXIN) {
                    diagnostic.kind = DiagnosticKind::MixinTrait(id.clone());
                    true
                } else {
                    false
                }
            }
            DiagnosticKind::TraitConflict { trait_id, .. }
                if self.declarations.contains_key(trait_id) =>
            {
                self.has_trait(trait_id, TRAIT_ID) && !self.has_trait(trait_id, mixins::MIXIN)
            }
            _ => true,
        });
    }

    fn check_import_collision(&self, shape: &Shape, id: &str, diagnostics: &mut Vec<Diagnostic>) {
        if let Some(import) = self.state.imports.get(shape.name.value.as_str()) {
            diagnostics.push(Diagnostic {
                kind: DiagnosticKind::ImportCollision(id.into(), import.target.value.clone()),
                primary: SourceRange::new(self.source, &shape.name.span),
                related: Some(SourceRange::new(self.source, &import.target.span)),
            });
        }
    }

    fn resolve_member_target(
        &self,
        text: &'d SpannedText,
        (is_absolute, is_inline_leaf): (bool, bool),
        is_map_key: bool,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<String, target::MemberTargetFailure> {
        let spelling = (text.value.as_str(), is_absolute, is_inline_leaf);
        if let Some(target) = self.member_targets.borrow().get(&spelling) {
            return Ok(target.clone());
        }
        let namespace = self.state.namespace;
        let (target, root, import) = if is_absolute {
            (
                text.value.clone(),
                lookup_root(&text.value, namespace, self.declarations),
                None,
            )
        } else if is_inline_leaf && let Some((name, member)) = text.value.split_once('$') {
            // Qualify the rejected ID and retain the import span without looking up the member.
            let (mut id, _, import) = resolve_relative_root(name, self.state, self.declarations);
            id.push('$');
            id.push_str(member);
            (id, None, import)
        } else {
            resolve_relative_root(&text.value, self.state, self.declarations)
        };
        let root = self
            .local_file
            .and_then(|file| self.declarations.get(&target)?.in_file(file))
            .map(RootKind::of_declaration)
            .or(root);
        let mut failure = target::MemberTargetFailure::Rejected;
        let mut noncritical = false;
        let kind: fn(String) -> DiagnosticKind = match root.filter(|_| !is_member_id(&target)) {
            Some(RootKind::Trait) => DiagnosticKind::TraitTarget,
            Some(_) if self.has_trait(&target, TRAIT_ID) => DiagnosticKind::TraitTarget,
            Some(_) if self.has_trait(&target, mixins::MIXIN) => DiagnosticKind::MixinTarget,
            Some(kind)
                if matches!(kind, RootKind::ServiceType)
                    || operation::is_io(|id| self.has_trait(&target, id)) =>
            {
                noncritical = !is_map_key
                    && self.declarations.get(&target).is_some_and(|decl| {
                        matches!(
                            decl.shape_for(self.local_file).kind,
                            ShapeKind::Structure { .. }
                        )
                    });
                DiagnosticKind::InvalidMemberTarget
            }
            Some(_)
                if mixins::namespace(&target) != namespace
                    && self.has_trait(&target, operation::PRIVATE) =>
            {
                // Rejected targets lose their edges before aggregate validation.
                if is_map_key
                    && self.declarations.get(&target).is_some_and(|decl| {
                        !aggregate::is_string_kind(decl.shape_for(self.local_file).kind.keyword())
                    })
                {
                    DiagnosticKind::InvalidMapKey
                } else {
                    noncritical = true;
                    DiagnosticKind::PrivateTarget
                }
            }
            Some(_) => {
                drop(
                    self.member_targets
                        .borrow_mut()
                        .insert(spelling, target.clone()),
                );
                return Ok(target);
            }
            None if prelude::lookup(&target).is_some() => {
                noncritical = prelude::member_target_from(&target, "smithy.api")
                    .is_some_and(|s| !is_map_key || aggregate::is_string_kind(s.kind));
                DiagnosticKind::UnknownTarget
            }
            None => {
                failure = target::MemberTargetFailure::Unresolved(target.clone());
                DiagnosticKind::UnknownTarget
            }
        };
        // Only direct references describe the member's own target.
        if noncritical && !is_inline_leaf {
            failure = target::MemberTargetFailure::Restricted(target.clone());
        }
        let diagnostic = Diagnostic {
            kind: kind(target),
            primary: SourceRange::new(self.source, &text.span),
            related: import.map(|target| SourceRange::new(self.source, &target.span)),
        };
        self.report_target(diagnostic, noncritical, diagnostics);
        // A rejected spelling must not become an edge to a generated shape.
        Err(failure)
    }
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

fn top_level_shapes(document: &Document) -> impl Iterator<Item = &Shape> {
    document
        .statements
        .iter()
        .filter_map(|statement| match &statement.kind {
            StatementKind::Shape(shape) => Some(shape),
            _ => None,
        })
}

fn resolve_imports<'a>(
    source: &str,
    document: &'a Document,
    namespace: &str,
    declarations: &Declarations<'_>,
    diagnostics: &mut Vec<Diagnostic>,
) -> BTreeMap<&'a str, ImportBinding<'a>> {
    let mut imports: BTreeMap<&str, ImportBinding<'_>> = BTreeMap::new();
    for statement in &document.statements {
        let StatementKind::Use(import) = &statement.kind else {
            continue;
        };
        let id = import.value.as_str();
        if is_member_id(id) {
            diagnostics.push(Diagnostic {
                kind: DiagnosticKind::MemberImport(id.to_owned()),
                primary: SourceRange::new(source, &import.span),
                related: None,
            });
            continue;
        }
        let name = id.split_once('#').map_or(id, |(_, name)| name);
        match imports.entry(name) {
            Entry::Occupied(entry) => {
                let previous = entry.get();
                diagnostics.push(Diagnostic {
                    kind: DiagnosticKind::ConflictingImports(
                        id.to_owned(),
                        previous.target.value.clone(),
                    ),
                    primary: SourceRange::new(source, &import.span),
                    related: Some(SourceRange::new(source, &previous.target.span)),
                });
            }
            Entry::Vacant(entry) => {
                let kind = lookup_root(id, namespace, declarations);
                let _ = entry.insert(ImportBinding {
                    target: import,
                    kind,
                });
                if kind.is_none() {
                    diagnostics.push(Diagnostic {
                        kind: DiagnosticKind::UnknownImport(id.to_owned()),
                        primary: SourceRange::new(source, &import.span),
                        related: None,
                    });
                }
            }
        }
    }
    imports
}

/// Whether an absolute root ID exactly matches a prelude shape, including private shapes.
#[must_use]
pub fn is_prelude_id(id: &str) -> bool {
    prelude::lookup(id).is_some()
}
