//! Assembly and semantic validation of Smithy documents.

use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};
use std::convert::Infallible;
use std::fmt;
use std::ops::Range;

use rusty_smithy_ast::{
    Document, EnumKind, Shape, ShapeKind, SimpleType, SpannedText, StatementKind, Target,
};

mod aggregate;
mod defaults;
mod diagnostic;
mod enums;
mod metadata;
mod operation;
pub mod prelude;
mod shape_id;
mod traits;
use shape_id::{Scope, is_member_id, resolve_relative_root, root_case_collision};

pub use diagnostic::{AssemblyReport, Diagnostic, DiagnosticKind, Severity, SourceRange};
pub use enums::{CheckedEnums, ENUM_VALUE, EnumValues, UNIT};
pub use metadata::MetadataValue;
pub use operation::ResolvedOperation;

/// Effective applications keyed by absolute trait ID.
pub type Traits = BTreeMap<String, MetadataValue>;

/// A model assembled from one or more Smithy documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// User declarations keyed by absolute shape ID.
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
        let traits = member_traits(self.traits, self.id, &member.name);
        Some((member, traits))
    }
}

fn member_traits<'model>(
    traits: &'model BTreeMap<String, Traits>,
    id: &str,
    name: &str,
) -> Option<&'model Traits> {
    traits.get(&format!("{id}${name}"))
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
            .filter(|shape| !matches!(shape, ResolvedShape::Operation(_)))
            .map(ResolvedShape::keyword)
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
            Self::Enum(kind, _) => kind.keyword(),
            Self::Structure(_) => "structure",
            Self::List(_) => "list",
            Self::Map(_) => "map",
            Self::Union(_) => "union",
        }
    }

    /// Members in declaration order, empty for simple shapes and operations.
    #[must_use]
    pub fn members(&self) -> &[ResolvedMember] {
        match self {
            Self::Simple(_) | Self::Operation(_) => &[],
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
/// Returns a located error for duplicate shape IDs, member imports, conflicting
/// imports or declarations, unknown references, and conflicting metadata values.
pub fn assemble(files: &[(&str, &Document)]) -> Result<Model, AssemblyError> {
    assemble_model(files, &mut |diagnostic| Err(diagnostic.into()))
}

/// Validate all files, retaining a model only for success or warnings alone.
///
/// Findings follow declaration indexing, then each file's imports and
/// source-ordered syntax diagnostics, then enum values, aggregate constraints,
/// defaults and metadata. Default checks skip rejected member targets and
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

struct Declaration<'a> {
    file_index: usize,
    source: &'a str,
    shape: &'a Shape,
    members: HashMap<&'a str, &'a Range<usize>>,
    io_marker: Option<&'static str>,
}

impl Declaration<'_> {
    fn name_range(&self) -> SourceRange {
        SourceRange::new(self.source, &self.shape.name.span)
    }
}

struct IndexedShape<'a> {
    id: &'a str,
    source: &'a str,
    shape: &'a Shape,
    // Member indices in syntax order, including inline operation I/O.
    rejected_members: Vec<usize>,
}

struct MemberResolution {
    fields: Vec<ResolvedMember>,
    rejected: Vec<usize>,
}

fn is_indexed_declaration(
    definition: Option<&Declaration<'_>>,
    file_index: usize,
    shape: &Shape,
) -> bool {
    definition.is_some_and(|definition| {
        definition.file_index == file_index && std::ptr::eq(definition.shape, shape)
    })
}

struct ImportBinding<'a> {
    target: &'a SpannedText,
    kind: Option<RootKind>,
}

#[derive(Clone, Copy)]
enum RootKind {
    Data,
    Trait,
    Operation,
}

impl RootKind {
    fn of_declaration(shape: &Shape) -> Self {
        match shape.kind {
            ShapeKind::Operation { .. } => Self::Operation,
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
    emit: &mut Emit<'_, E>,
) -> Result<Declarations<'a>, E> {
    let mut declarations = Declarations::new();
    let mut folded_ids = HashMap::new();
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
                            let members = shape
                                .kind
                                .members()
                                .iter()
                                .map(|member| (member.name.value.as_str(), &member.name.span))
                                .collect();
                            let entry = entry.insert_entry(Declaration {
                                file_index,
                                source,
                                shape,
                                members,
                                io_marker: marker,
                            });
                            let Some(previous) = root_case_collision(entry.key(), &mut folded_ids)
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
    namespace: &'d str,
    imports: BTreeMap<&'d str, ImportBinding<'d>>,
    import_count: usize,
    diagnostics: Vec<Diagnostic>,
}

fn collect_file_state<'d, E>(
    files: &[(&'d str, &'d Document)],
    declarations: &Declarations<'_>,
    effective: &mut traits::Applications,
    emit: &mut Emit<'_, E>,
) -> Result<(Vec<FileState<'d>>, HashSet<String>), E> {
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
        let import_count = diagnostics.len();
        file_state.push(FileState {
            namespace,
            imports,
            import_count,
            diagnostics,
        });
    }
    let operation_targets = operation::referenced_targets(declarations, &file_state);
    effective.seed_io_markers(declarations);
    // Later applications can affect relationships in earlier files.
    for (file_index, (&file, state)) in files.iter().zip(&mut file_state).enumerate() {
        let applications = effective.collect(
            file_index,
            file,
            Scope::File {
                namespace: state.namespace,
                imports: &state.imports,
            },
            declarations,
            traits::Phase::Relationships(&operation_targets),
            &mut state.diagnostics,
        );
        effective.merge(applications, declarations, &mut state.diagnostics);
    }
    Ok((file_state, operation_targets))
}

fn assemble_model<'d, E>(
    files: &[(&'d str, &'d Document)],
    emit: &mut Emit<'_, E>,
) -> Result<Model, E> {
    let declarations = index_declarations(files, emit)?;
    let mut effective = traits::Applications::default();
    let (file_state, operation_targets) =
        collect_file_state(files, &declarations, &mut effective, emit)?;
    let mut resolved = BTreeMap::new();
    let mut ordered = Vec::new();
    let mut insert =
        |id: String, file_index, source, shape: &'d Shape, definition, rejected_members| {
            // Only the indexed definition participates in validation.
            if let Some((declared_id, definition_entry)) = declarations.get_key_value(&id)
                && is_indexed_declaration(Some(definition_entry), file_index, shape)
                && let Entry::Vacant(entry) = resolved.entry(id)
            {
                ordered.push(IndexedShape {
                    id: declared_id,
                    source,
                    shape,
                    rejected_members,
                });
                let _ = entry.insert(definition);
            }
        };
    let mut io_uses = operation::IoUses::default();
    for (file_index, (&(source, document), state)) in files.iter().zip(file_state).enumerate() {
        let FileState {
            namespace,
            imports,
            import_count,
            diagnostics: mut syntax,
        } = state;
        for diagnostic in syntax.drain(..import_count) {
            emit(diagnostic)?;
        }
        let applications = effective.collect(
            file_index,
            (source, document),
            Scope::File {
                namespace,
                imports: &imports,
            },
            &declarations,
            traits::Phase::Remaining(&operation_targets),
            &mut syntax,
        );
        effective.merge(applications, &declarations, &mut syntax);
        let file = FileResolver {
            file_index,
            source,
            namespace,
            imports: &imports,
            declarations: &declarations,
            applications: &effective,
        };
        for shape in top_level_shapes(document) {
            let id = format!("{}#{}", file.namespace, shape.name.value);
            if matches!(shape.kind, ShapeKind::Operation { .. })
                && !is_indexed_declaration(declarations.get(&id), file_index, shape)
            {
                continue;
            }
            let (definition, rejected) = file.resolve_shape(
                &id,
                shape,
                &mut io_uses,
                &mut |id, shape, members| {
                    insert(
                        id,
                        file_index,
                        source,
                        shape,
                        ResolvedShape::Structure(members.fields),
                        members.rejected,
                    );
                },
                &mut syntax,
            );
            insert(id, file_index, source, shape, definition, rejected);
        }
        emit_file_diagnostics(source, document, syntax, emit)?;
    }
    let enum_values = effective.resolve_enums(&ordered, &resolved, emit)?;
    let (traits, defaults) = effective.into_traits();
    let mut model = Model {
        shapes: resolved,
        metadata: BTreeMap::new(),
        traits,
    };
    model.check_aggregates(&ordered, &defaults.locations, emit)?;
    model.check_defaults(&ordered, &defaults, &enum_values, emit)?;
    model.metadata = metadata::assemble_metadata(files, &declarations, emit)?;
    Ok(model)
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
    traits
        .get(id)
        .is_some_and(|values| values.contains_key(TRAIT_ID))
}

struct FileResolver<'a, 'd> {
    file_index: usize,
    source: &'a str,
    namespace: &'a str,
    imports: &'a BTreeMap<&'a str, ImportBinding<'a>>,
    declarations: &'a Declarations<'d>,
    applications: &'a traits::Applications,
}

impl FileResolver<'_, '_> {
    fn check_import_collision(&self, shape: &Shape, id: &str, diagnostics: &mut Vec<Diagnostic>) {
        if let Some(import) = self.imports.get(shape.name.value.as_str()) {
            diagnostics.push(Diagnostic {
                kind: DiagnosticKind::ImportCollision(id.into(), import.target.value.clone()),
                primary: SourceRange::new(self.source, &shape.name.span),
                related: Some(SourceRange::new(self.source, &import.target.span)),
            });
        }
    }

    fn resolve_shape<'d>(
        &self,
        id: &str,
        shape: &'d Shape,
        io_uses: &mut operation::IoUses,
        insert_inline: &mut impl FnMut(String, &'d Shape, MemberResolution),
        diagnostics: &mut Vec<Diagnostic>,
    ) -> (ResolvedShape, Vec<usize>) {
        self.check_import_collision(shape, id, diagnostics);
        let MemberResolution { fields, rejected } = self.resolve_members(shape, diagnostics);
        let definition = match &shape.kind {
            ShapeKind::Operation { properties, .. } => ResolvedShape::Operation(
                operation::resolve(id, properties, self, io_uses, insert_inline, diagnostics),
            ),
            ShapeKind::Simple(kind) => ResolvedShape::Simple(*kind),
            ShapeKind::Enum { kind, .. } => ResolvedShape::Enum(*kind, fields),
            ShapeKind::Structure { .. } => ResolvedShape::Structure(fields),
            ShapeKind::List { .. } => ResolvedShape::List(fields),
            ShapeKind::Map { .. } => ResolvedShape::Map(fields),
            ShapeKind::Union { .. } => ResolvedShape::Union(fields),
        };
        (definition, rejected)
    }

    fn resolve_members(
        &self,
        shape: &Shape,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> MemberResolution {
        let members = shape.kind.members();
        let mut fields = Vec::with_capacity(members.len());
        let mut rejected = Vec::new();
        let is_enum = matches!(shape.kind, ShapeKind::Enum { .. });
        let is_structure = matches!(shape.kind, ShapeKind::Structure { .. });
        let mut names = HashSet::new();
        for (index, member) in members.iter().enumerate() {
            let duplicate = is_structure && !names.insert(member.name.value.as_str());
            let (text, target, root, import) = match &member.target {
                Target::Absolute(text) => (
                    text,
                    text.value.clone(),
                    lookup_root(&text.value, self.namespace, self.declarations),
                    None,
                ),
                Target::Relative(text) => {
                    let (id, root, import) = resolve_relative_root(
                        &text.value,
                        self.namespace,
                        self.imports,
                        self.declarations,
                    );
                    (text, id, root, import)
                }
                Target::EnumValue(_) => {
                    // Preserve members after a syntax diagnostic without inventing a target.
                    if !is_enum {
                        rejected.push(index);
                    }
                    fields.push(ResolvedMember {
                        name: member.name.value.clone(),
                        target: if is_enum { UNIT.into() } else { String::new() },
                    });
                    continue;
                }
            };
            let diagnostic = match root.filter(|_| !is_member_id(&target)) {
                Some(RootKind::Trait) => Some(DiagnosticKind::TraitTarget(target.clone())),
                Some(_) if self.applications.has_trait(&target, TRAIT_ID) => {
                    Some(DiagnosticKind::TraitTarget(target.clone()))
                }
                Some(kind)
                    if matches!(kind, RootKind::Operation)
                        || operation::is_io(|id| self.applications.has_trait(&target, id)) =>
                {
                    Some(DiagnosticKind::InvalidMemberTarget(target.clone()))
                }
                Some(_) => None,
                None => Some(DiagnosticKind::UnknownTarget(target.clone())),
            };
            if duplicate || diagnostic.is_some() {
                rejected.push(index);
            }
            if let Some(kind) = diagnostic {
                diagnostics.push(Diagnostic {
                    kind,
                    primary: SourceRange::new(self.source, &text.span),
                    related: import.map(|target| SourceRange::new(self.source, &target.span)),
                });
            }
            fields.push(ResolvedMember {
                name: member.name.value.clone(),
                target,
            });
        }
        MemberResolution { fields, rejected }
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
