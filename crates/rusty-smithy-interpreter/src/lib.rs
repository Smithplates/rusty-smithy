//! Assembly and semantic validation of Smithy documents.

use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};
use std::convert::Infallible;
use std::fmt;
use std::ops::Range;

use rusty_smithy_ast::{
    Document, EnumKind, Shape, ShapeKind, SimpleType, SpannedText, StatementKind,
};

mod aggregate;
mod defaults;
mod diagnostic;
mod entity;
mod enums;
mod indexes;
mod metadata;
mod mixins;
mod operation;
pub mod prelude;
mod schema;
mod shape_id;
mod target;
mod traits;
use shape_id::{Scope, resolve_relative_root, root_case_collision};

pub use diagnostic::{AssemblyReport, Diagnostic, DiagnosticKind, Severity, SourceRange};
pub use entity::{EntityRef, ResolvedResource, ResolvedService};
pub use enums::{CheckedEnums, ENUM_VALUE, EnumValues, UNIT};
pub use metadata::MetadataValue;
pub use operation::ResolvedOperation;
pub use schema::normalize_trait_value;

/// Effective applications keyed by absolute trait ID.
pub type Traits = BTreeMap<String, MetadataValue>;

/// A model assembled from one or more Smithy documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// Assembled shapes keyed by absolute shape ID, including generated inline
    /// lists and maps marked with `smithy.api#synthetic`.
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

impl<'model> Iterator for MemberIter<'model> {
    type Item = (&'model ResolvedMember, Option<&'model Traits>);

    fn next(&mut self) -> Option<Self::Item> {
        self.next_keyed()
            .map(|(_, member, traits)| (member, traits))
    }
}

impl<'model> MemberIter<'model> {
    fn next_keyed(&mut self) -> Option<(String, &'model ResolvedMember, Option<&'model Traits>)> {
        let member = self.members.next()?;
        let key = format!("{}${}", self.id, member.name);
        let traits = self.traits.get(&key);
        Some((key, member, traits))
    }
}

impl Model {
    /// Whether this ID defines a public prelude trait or a user trait.
    #[must_use]
    pub fn is_trait(&self, id: &str) -> bool {
        self.trait_kind(id).is_some()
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

    /// Visit metadata by key, then all shapes by absolute ID. Generated inline
    /// lists and maps are passed to [`ModelVisitor::visit_aggregate`].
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
    assemble_model(files, &mut |diagnostic| Err(diagnostic.into()))
}

/// Validate all files, retaining a model only for success or warnings alone.
///
/// Findings follow declaration indexing and mixin cycle checks, then each
/// file's imports and source-ordered syntax diagnostics. Mixin expansion
/// precedes enum values, aggregate constraints, defaults, the entity graph,
/// indexes, trait values, resource bindings and metadata.
/// Default checks skip rejected member targets and
/// suppress missing defaults when an explicit default failed to resolve.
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
type MemberLocations<'a> = BTreeMap<&'a str, (&'a str, &'a SpannedText)>;

#[derive(Default)]
struct ValidationSources {
    defaults: defaults::Sources,
    enum_values: BTreeMap<String, SourceRange>,
    indexes: indexes::IndexLocations,
    origins: traits::Origins,
}

struct Declaration<'a> {
    file_index: usize,
    source: &'a str,
    shape: &'a Shape,
    member_locations: MemberLocations<'a>,
    inherited: MemberLocations<'a>,
    io_marker: Option<&'static str>,
}

impl Declaration<'_> {
    fn name_range(&self) -> SourceRange {
        SourceRange::new(self.source, &self.shape.name.span)
    }

    fn member_range(&self, name: &str) -> Option<SourceRange> {
        let (source, text) = self
            .member_locations
            .get(name)
            .or_else(|| self.inherited.get(name))?;
        Some(SourceRange::new(source, &text.span))
    }
}

fn is_indexed_declaration(
    definition: Option<&Declaration<'_>>,
    file_index: usize,
    shape: &Shape,
) -> bool {
    definition.is_some_and(|d| d.file_index == file_index && std::ptr::eq(d.shape, shape))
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
                let id = format!("{namespace}#{}", shape.name.value);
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
                            let member_locations = shape
                                .kind
                                .members()
                                .iter()
                                .map(|member| (member.name.value.as_str(), (source, &member.name)))
                                .collect();
                            let entry = entry.insert_entry(Declaration {
                                file_index,
                                source,
                                shape,
                                member_locations,
                                io_marker: marker,
                                inherited: BTreeMap::new(),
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
                    Entry::Occupied(entry) => (
                        DiagnosticKind::DuplicateShape(entry.key().clone()),
                        Some(entry.get().name_range()),
                        true,
                    ),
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
    imports: BTreeMap<&'d str, ImportBinding<'d>>,
    import_count: usize,
    diagnostics: Vec<Diagnostic>,
    member_applications: Vec<traits::Application>,
}

fn index_file_state<'d>(
    files: &[(&'d str, &'d Document)],
    declarations: &Declarations<'_>,
    mixins: &mut BTreeMap<String, Vec<String>>,
) -> Vec<FileState<'d>> {
    let mut file_state = Vec::with_capacity(files.len());
    for (file_index, &(source, document)) in files.iter().enumerate() {
        let namespace = namespace(document);
        let mut diagnostics = Vec::new();
        let imports = resolve_imports(source, document, namespace, declarations, &mut diagnostics);
        let import_count = diagnostics.len();
        let scope = Scope::File {
            namespace,
            imports: &imports,
        };
        for (shape, _) in top_level_shapes(document).flat_map(operation::definitions) {
            if shape.mixins.is_empty() {
                continue;
            }
            let id = format!("{namespace}#{}", shape.name.value);
            if is_indexed_declaration(declarations.get(&id), file_index, shape) {
                let parents = shape
                    .mixins
                    .iter()
                    .map(|m| shape_id::resolve(&m.value, scope, declarations).0)
                    .collect();
                drop(mixins.insert(id, parents));
            }
        }
        file_state.push(FileState {
            member_applications: Vec::new(),
            imports,
            import_count,
            diagnostics,
        });
    }
    file_state
}

fn collect_applications<'d>(
    files: &[(&'d str, &'d Document)],
    file_state: &mut [FileState<'d>],
    declarations: &Declarations<'_>,
    order: &[&str],
    parents: &mixins::Parents<'_>,
    defaults: &mut defaults::Sources,
) -> traits::Applications {
    let mut effective = traits::Applications::default();
    effective.seed_io_markers(declarations);
    let applications: Vec<_> = files
        .iter()
        .zip(&mut *file_state)
        .enumerate()
        .map(|(file_index, (&(source, document), state))| {
            traits::Applications::collect(
                file_index,
                (source, document),
                Scope::File {
                    namespace: namespace(document),
                    imports: &state.imports,
                },
                declarations,
                &mut state.diagnostics,
            )
        })
        .collect();
    // `apply` can mark a user trait in any file, after uses of that trait.
    let mut trait_definitions: HashSet<_> = applications
        .iter()
        .flatten()
        .filter(|application| {
            application.id == TRAIT_ID && declarations.contains_key(&application.target)
        })
        .map(|application| application.target.clone())
        .collect();
    // Defer eligibility checks for candidates until effective traits are available.
    for &id in order {
        if parents[id]
            .iter()
            .any(|parent| trait_definitions.contains(parent.id))
        {
            let _ = trait_definitions.insert(id.to_owned());
        }
    }
    for (file_index, (state, applications)) in file_state.iter_mut().zip(applications).enumerate() {
        // Resolve targets against effective root traits before merging member
        // annotations with independent applies. Diagnose misplaced markers now.
        let roots = applications.into_iter().filter_map(|application| {
            if application.id != mixins::MIXIN && shape_id::is_member_id(&application.target) {
                state.member_applications.push(application);
                return None;
            }
            Some(application)
        });
        effective.merge(
            file_index,
            roots,
            |id| trait_definitions.contains(id),
            declarations,
            defaults,
            &mut state.diagnostics,
        );
    }
    effective
}

fn check_mixin_markers(
    declarations: &Declarations<'_>,
    traits: &BTreeMap<String, Traits>,
    sources: &mut ValidationSources,
    mut locations: traits::MixinLocations,
    files: &mut [FileState<'_>],
) -> mixins::Exclusions {
    let Ok(mut exclusions) = mixins::mixin_exclusions(
        traits,
        &sources.defaults.unresolved,
        |id| operation::is_operation(id, declarations),
        |id, kind| {
            if let Some(origins) = sources.origins.get_mut(id) {
                drop(origins.remove(mixins::MIXIN));
            }
            let (file_index, primary) = locations.remove(id).expect("indexed mixin application");
            files[file_index].diagnostics.push(Diagnostic {
                kind,
                primary,
                related: None,
            });
            Ok::<_, Infallible>(())
        },
    );
    for target in locations.into_keys() {
        let _ = exclusions.entry(target).or_insert(None);
    }
    exclusions
}

// Without inheritance, resolve each file against borrowed annotations. A strict
// error can stop assembly before lowering values from unrelated later files.
fn resolve_unmixed<'d, E>(
    files: &[(&'d str, &'d Document)],
    states: &mut [FileState<'d>],
    declarations: &Declarations<'d>,
    resolver: &mut target::Resolver<'d, '_>,
    sources: &mut ValidationSources,
    emit: &mut Emit<'_, E>,
) -> Result<BTreeMap<String, Traits>, E> {
    let mut relationships = traits::Relationships::default();
    for (index, (&file, state)) in files.iter().zip(&*states).enumerate() {
        let scope = Scope::File {
            namespace: namespace(file.1),
            imports: &state.imports,
        };
        relationships.index(index, file, scope, declarations);
    }
    let mut effective = traits::Applications::default();
    effective.seed_io_markers(declarations);
    let mut io_uses = operation::IoUses::default();
    let mut deferred = Vec::new();
    for (file_index, (&(source, document), state)) in files.iter().zip(&*states).enumerate() {
        if deferred.is_empty() {
            for diagnostic in &state.diagnostics {
                emit(diagnostic.clone())?;
            }
        }
        let file = FileResolver {
            file_index,
            source,
            namespace: namespace(document),
            imports: &state.imports,
            declarations,
            relationship: &|id, key| relationships.value(id, key, declarations),
        };
        let mut syntax = Vec::new();
        let applications = traits::Applications::collect(
            file_index,
            (source, document),
            file.scope(),
            declarations,
            &mut syntax,
        );
        effective.merge(
            file_index,
            applications,
            |id| file.has_trait(id, TRAIT_ID) && !file.has_trait(id, mixins::MIXIN),
            declarations,
            &mut sources.defaults,
            &mut syntax,
        );
        file.resolve_shapes(document, resolver, &mut io_uses, &mut syntax);
        file.check_trait_definitions(&mut syntax);
        // localTraits can name an application in a later file.
        if effective.has_mixin_markers() {
            deferred.push(syntax);
        } else {
            emit_file_diagnostics(source, document, syntax, emit)?;
        }
    }
    let (traits, locations) = effective.finish(sources);
    if !deferred.is_empty() {
        drop(check_mixin_markers(
            declarations,
            &traits,
            sources,
            locations,
            states,
        ));
        let first = files.len() - deferred.len();
        for (index, mut syntax) in (first..).zip(deferred) {
            let state = &mut states[index];
            for diagnostic in state.diagnostics.drain(..state.import_count) {
                if index != first {
                    emit(diagnostic)?;
                }
            }
            syntax.append(&mut state.diagnostics);
            let (source, document) = files[index];
            emit_file_diagnostics(source, document, syntax, emit)?;
        }
    }
    Ok(traits)
}

fn assemble_model<'d, E>(
    files: &[(&'d str, &'d Document)],
    emit: &mut Emit<'_, E>,
) -> Result<Model, E> {
    let mut folded_ids = HashMap::new();
    let mut declarations = index_declarations(files, &mut folded_ids, emit)?;
    let mut raw_mixins = BTreeMap::new();
    let mut file_state = index_file_state(files, &declarations, &mut raw_mixins);
    let parents = mixins::unique_parents(&raw_mixins);
    let order = mixins::index(&parents, &mut declarations, emit)?;
    let mut sources = ValidationSources::default();
    let mut resolver = target::Resolver::new(&declarations, folded_ids);
    let (mut model, ordered, entities) = if parents.is_empty() {
        let traits = resolve_unmixed(
            files,
            &mut file_state,
            &declarations,
            &mut resolver,
            &mut sources,
            emit,
        )?;
        let (mut model, ordered, entities) = resolver.finish();
        model.traits.extend(traits);
        (model, ordered, entities)
    } else {
        resolve_mixed(
            files,
            file_state,
            &declarations,
            resolver,
            (&order, &parents),
            &mut sources,
            emit,
        )?
    };
    let defaults = &sources.defaults;
    model.infer_enum_values(&defaults.failed_enum_values, &defaults.incomplete_mixins);
    let checked = model.check_enums(&ordered, &sources.enum_values, defaults, emit)?;
    let case_conflicts = model.check_aggregates(&ordered, defaults, emit)?;
    model.check_defaults(&ordered, defaults, &checked, emit)?;
    entities.check(
        &declarations,
        |report| model.check_entity_graph(report),
        emit,
    )?;
    model.check_indexes(
        &declarations,
        &sources.indexes,
        &case_conflicts,
        &defaults.incomplete_mixins,
        emit,
    )?;
    model.check_trait_values(&sources.origins, emit)?;
    entities.check(
        &declarations,
        |report| model.check_resource_bindings(report),
        emit,
    )?;
    model.metadata = metadata::assemble_metadata(files, &declarations, emit)?;
    Ok(model)
}

fn resolve_mixed<'d, E>(
    files: &[(&'d str, &'d Document)],
    mut file_state: Vec<FileState<'d>>,
    declarations: &Declarations<'d>,
    mut resolver: target::Resolver<'d, '_>,
    (order, parents): (&[&str], &mixins::Parents<'_>),
    sources: &mut ValidationSources,
    emit: &mut Emit<'_, E>,
) -> Result<target::Resolution<'d>, E> {
    let effective = collect_applications(
        files,
        &mut file_state,
        declarations,
        order,
        parents,
        &mut sources.defaults,
    );
    let (mut traits, locations) = effective.finish(sources);
    let exclusions =
        check_mixin_markers(declarations, &traits, sources, locations, &mut file_state);
    mixins::inherit_shape_traits(&mut traits, order, parents, &exclusions, sources, |id| {
        declarations.get(id).map(|d| d.shape.kind.keyword())
    });
    let mut io_uses = operation::IoUses::default();
    for (file_index, (&(source, document), state)) in files.iter().zip(&mut file_state).enumerate()
    {
        let file = FileResolver {
            file_index,
            source,
            namespace: namespace(document),
            imports: &state.imports,
            declarations,
            relationship: &|id, key| {
                traits
                    .get(id)?
                    .get(key)
                    .map(operation::TraitValue::of_value)
            },
        };
        file.resolve_shapes(
            document,
            &mut resolver,
            &mut io_uses,
            &mut state.diagnostics,
        );
        file.check_trait_definitions(&mut state.diagnostics);
    }
    // Target conflicts can reject annotations in any file. Settle the slots
    // before merging those annotations with independent member applies.
    let mut rejected = std::mem::take(&mut resolver.rejected_overrides);
    let (mut model, mut ordered, entities) = resolver.finish();
    model.traits.extend(traits);
    let expansion = mixins::expand(
        &mut model,
        order,
        parents,
        &exclusions,
        declarations,
        &mut rejected,
    );
    let mut members = traits::Applications::default();
    for (file_index, (&(source, document), state)) in files.iter().zip(file_state).enumerate() {
        let mut syntax = state.diagnostics;
        for diagnostic in syntax.drain(..state.import_count) {
            emit(diagnostic)?;
        }
        members.merge(
            file_index,
            state
                .member_applications
                .into_iter()
                .filter(|app| app.is_apply || !rejected.contains(&app.target)),
            |id| has_trait_definition(&model.traits, id) && !model.is_mixin(id),
            declarations,
            &mut sources.defaults,
            &mut syntax,
        );
        emit_file_diagnostics(source, document, syntax, emit)?;
    }
    expansion.diagnostics.into_iter().try_for_each(&mut *emit)?;
    let (member_traits, _) = members.finish(sources);
    model.traits.extend(member_traits);
    sources.defaults.incomplete_mixins = expansion.incomplete;
    for (id, inheritance) in expansion.members {
        model.inherit_member_traits(id, &inheritance, sources);
    }
    for (_, aggregate) in &mut ordered {
        aggregate.align_members(&model.shapes);
    }
    Ok((model, ordered, entities))
}

fn emit_file_diagnostics<E>(
    source: &str,
    document: &Document,
    mut syntax: Vec<Diagnostic>,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    for span in &document.dangling_documentation {
        syntax.push(Diagnostic {
            kind: DiagnosticKind::DanglingDocumentation,
            primary: SourceRange::new(source, span),
            related: None,
        });
    }
    syntax.sort_by_key(|diagnostic| diagnostic.primary.span.start);
    syntax.into_iter().try_for_each(emit)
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
    source: &'d str,
    namespace: &'a str,
    imports: &'a BTreeMap<&'a str, ImportBinding<'a>>,
    declarations: &'a Declarations<'d>,
    relationship: &'a dyn Fn(&str, &str) -> Option<operation::TraitValue>,
}

impl<'d> FileResolver<'_, 'd> {
    fn resolve_shapes(
        &self,
        document: &'d Document,
        resolver: &mut target::Resolver<'d, '_>,
        io_uses: &mut operation::IoUses,
        diagnostics: &mut Vec<Diagnostic>,
    ) {
        for shape in top_level_shapes(document) {
            let id = format!("{}#{}", self.namespace, shape.name.value);
            if matches!(shape.kind, ShapeKind::Operation { .. })
                && !is_indexed_declaration(self.declarations.get(&id), self.file_index, shape)
            {
                continue;
            }
            self.check_import_collision(shape, &id, diagnostics);
            resolver.resolve_shape(self, id, shape, io_uses, diagnostics);
        }
    }

    fn has_trait(&self, target: &str, trait_id: &str) -> bool {
        (self.relationship)(target, trait_id).is_some()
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

    fn scope(&self) -> Scope<'_> {
        Scope::File {
            namespace: self.namespace,
            imports: self.imports,
        }
    }

    fn check_import_collision(&self, shape: &Shape, id: &str, diagnostics: &mut Vec<Diagnostic>) {
        if let Some(import) = self.imports.get(shape.name.value.as_str()) {
            diagnostics.push(Diagnostic {
                kind: DiagnosticKind::ImportCollision(id.into(), import.target.value.clone()),
                primary: SourceRange::new(self.source, &shape.name.span),
                related: Some(SourceRange::new(self.source, &import.target.span)),
            });
        }
    }

    fn resolve_member_target(
        &self,
        text: &SpannedText,
        is_absolute: bool,
        is_inline_leaf: bool,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> (String, bool) {
        let (target, root, import) = if is_absolute {
            (
                text.value.clone(),
                lookup_root(&text.value, self.namespace, self.declarations),
                None,
            )
        } else if is_inline_leaf && let Some((name, member)) = text.value.split_once('$') {
            // Qualify the rejected ID and retain the import span without looking up the member.
            let (mut id, _, import) =
                resolve_relative_root(name, self.namespace, self.imports, self.declarations);
            id.push('$');
            id.push_str(member);
            (id, None, import)
        } else {
            resolve_relative_root(&text.value, self.namespace, self.imports, self.declarations)
        };
        let kind = match root.filter(|_| !shape_id::is_member_id(&target)) {
            Some(_)
                if mixins::is_private_from(
                    self.has_trait(&target, mixins::PRIVATE),
                    &target,
                    self.namespace,
                ) =>
            {
                DiagnosticKind::UnknownTarget(target)
            }
            Some(RootKind::Trait) => DiagnosticKind::TraitTarget(target),
            Some(_) if self.has_trait(&target, TRAIT_ID) => DiagnosticKind::TraitTarget(target),
            Some(_) if self.has_trait(&target, mixins::MIXIN) => {
                DiagnosticKind::MixinTarget(target)
            }
            Some(kind)
                if matches!(kind, RootKind::ServiceType)
                    || operation::is_io(|id| self.has_trait(&target, id)) =>
            {
                DiagnosticKind::InvalidMemberTarget(target)
            }
            Some(_) => return (target, false),
            None => DiagnosticKind::UnknownTarget(target),
        };
        diagnostics.push(Diagnostic {
            kind,
            primary: SourceRange::new(self.source, &text.span),
            related: import.map(|target| SourceRange::new(self.source, &target.span)),
        });
        // A rejected spelling must not become an edge to a generated shape.
        (String::new(), true)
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
        if shape_id::is_member_id(id) {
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
