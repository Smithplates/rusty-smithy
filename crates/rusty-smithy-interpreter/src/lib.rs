//! Assembly and semantic validation of Smithy documents.

use std::collections::{BTreeMap, btree_map::Entry};
use std::convert::Infallible;
use std::fmt;
use std::ops::Range;

use rusty_smithy_ast::{
    Document, Shape, ShapeKind, SimpleType, SpannedText, StatementKind, Target,
};

mod diagnostic;
mod metadata;
pub mod prelude;
mod shape_id;
use shape_id::{is_member_id, resolve_relative_root};

pub use diagnostic::{AssemblyReport, Diagnostic, DiagnosticKind, Severity, SourceRange};
pub use metadata::MetadataValue;

/// A model assembled from one or more Smithy documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Model {
    /// User declarations keyed by absolute shape ID.
    pub shapes: BTreeMap<String, ResolvedShape>,
    /// Model-wide metadata keyed by literal name.
    pub metadata: BTreeMap<String, MetadataValue>,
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
        id: &'model str,
        members: &'model [ResolvedMember],
    ) -> Result<(), Self::Error>;
}

impl Model {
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
            match shape {
                ResolvedShape::Simple(kind) => visitor.visit_simple(id, *kind)?,
                ResolvedShape::Structure(members) => visitor.visit_structure(id, members)?,
            }
        }
        Ok(())
    }
}

/// A shape with its member targets resolved.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedShape {
    /// A scalar declaration.
    Simple(SimpleType),
    /// A structure with members in declaration order.
    Structure(Vec<ResolvedMember>),
}

/// A structure member and its absolute target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedMember {
    /// Name local to the structure.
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
/// Findings follow declaration indexing, then each file's imports and syntax
/// traversal, then metadata. Each pass follows input and syntax order.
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
type Declarations<'a> = BTreeMap<String, (&'a str, &'a Shape)>;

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
    prelude::lookup(id).and_then(|shape| shape.root_kind_from(namespace))
}

fn collect_declarations<'a, E>(
    files: &[(&'a str, &'a Document)],
    emit: &mut Emit<'_, E>,
) -> Result<Declarations<'a>, E> {
    let mut declarations = BTreeMap::new();
    for &(source, document) in files {
        let namespace = namespace(document);
        for shape in shapes(document) {
            let id = format!("{namespace}#{}", shape.name.value);
            let (id, related) = match declarations.entry(id) {
                Entry::Vacant(entry) if !prelude::is_reserved_declaration(entry.key()) => {
                    let _ = entry.insert((source, shape));
                    continue;
                }
                Entry::Occupied(entry) => {
                    let &(first, original) = entry.get();
                    (
                        entry.key().clone(),
                        Some(SourceRange::new(first, &original.name.span)),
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
    let declarations = collect_declarations(files, emit)?;
    let mut resolved = BTreeMap::new();
    for &(source, document) in files {
        let namespace = namespace(document);
        let imports = resolve_imports(source, document, namespace, &declarations, emit)?;
        let mut dangling = document.dangling_documentation.as_slice();
        let mut warn_before = |offset, emit: &mut Emit<'_, E>| {
            while let Some((span, rest)) = dangling.split_first()
                && span.start < offset
            {
                emit(Diagnostic {
                    kind: DiagnosticKind::DanglingDocumentation,
                    primary: SourceRange::new(source, span),
                    related: None,
                })?;
                dangling = rest;
            }
            Ok(())
        };
        for statement in &document.statements {
            let shape = match &statement.kind {
                StatementKind::Apply { .. } => {
                    warn_before(statement.span.start, emit)?;
                    reject_traits(source, &statement.span, emit)?;
                    continue;
                }
                StatementKind::Shape(shape) => shape,
                _ => continue,
            };
            if let Some(span) = shape.annotations.first_span() {
                warn_before(span.start, emit)?;
                reject_traits(source, span, emit)?;
            }
            warn_before(shape.name.span.start, emit)?;
            let id = format!("{namespace}#{}", shape.name.value);
            if let Some(import) = imports.get(shape.name.value.as_str()) {
                emit(Diagnostic {
                    kind: DiagnosticKind::ImportCollision(id.clone(), import.target.value.clone()),
                    primary: SourceRange::new(source, &shape.name.span),
                    related: Some(SourceRange::new(source, &import.target.span)),
                })?;
            }
            let shape = match &shape.kind {
                ShapeKind::Simple(kind) => ResolvedShape::Simple(*kind),
                ShapeKind::Structure { members, .. } => {
                    let mut fields = Vec::with_capacity(members.len());
                    for member in members {
                        if let Some(span) = member.annotations.first_span() {
                            warn_before(span.start, emit)?;
                            reject_traits(source, span, emit)?;
                        }
                        warn_before(member.name.span.start, emit)?;
                        let target = resolve_target(
                            source,
                            namespace,
                            &imports,
                            &declarations,
                            &member.target,
                            emit,
                        )?;
                        fields.push(ResolvedMember {
                            name: member.name.value.clone(),
                            target,
                        });
                    }
                    ResolvedShape::Structure(fields)
                }
            };
            if !prelude::is_reserved_declaration(&id) {
                let _ = resolved.entry(id).or_insert(shape);
            }
        }
        warn_before(usize::MAX, emit)?;
    }
    let metadata = metadata::assemble_metadata(files, &declarations, emit)?;
    Ok(Model {
        shapes: resolved,
        metadata,
    })
}

fn reject_traits<E>(source: &str, span: &Range<usize>, emit: &mut Emit<'_, E>) -> Result<(), E> {
    emit(Diagnostic {
        kind: DiagnosticKind::UnsupportedTraits,
        primary: SourceRange::new(source, span),
        related: None,
    })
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
        if is_member_id(id) {
            emit(Diagnostic {
                kind: DiagnosticKind::MemberImport(id.to_owned()),
                primary: SourceRange::new(source, &import.span),
                related: None,
            })?;
            continue;
        }
        let name = id.split_once('#').map_or(id, |(_, name)| name);
        match imports.entry(name) {
            Entry::Occupied(entry) => {
                let previous = entry.get();
                emit(Diagnostic {
                    kind: DiagnosticKind::ConflictingImports(
                        id.to_owned(),
                        previous.target.value.clone(),
                    ),
                    primary: SourceRange::new(source, &import.span),
                    related: Some(SourceRange::new(source, &previous.target.span)),
                })?;
            }
            Entry::Vacant(entry) => {
                let kind = lookup_root(id, namespace, declarations);
                let _ = entry.insert(ImportBinding {
                    target: import,
                    kind,
                });
                if kind.is_none() {
                    emit(Diagnostic {
                        kind: DiagnosticKind::UnknownImport(id.to_owned()),
                        primary: SourceRange::new(source, &import.span),
                        related: None,
                    })?;
                }
            }
        }
    }
    Ok(imports)
}

fn resolve_target<E>(
    source: &str,
    namespace: &str,
    imports: &BTreeMap<&str, ImportBinding<'_>>,
    declarations: &Declarations<'_>,
    target: &Target,
    emit: &mut Emit<'_, E>,
) -> Result<String, E> {
    let (text, id, classification, import) = match target {
        Target::Absolute(text) => (
            text,
            text.value.clone(),
            lookup_root(&text.value, namespace, declarations),
            None,
        ),
        Target::Relative(text) => {
            let (id, classification, import) =
                resolve_relative_root(&text.value, namespace, imports, declarations);
            (text, id, classification, import)
        }
    };
    let resolved = if is_member_id(&id) {
        None
    } else {
        classification
    };
    let kind = match resolved {
        Some(RootKind::Data) => return Ok(id),
        Some(RootKind::Trait) => DiagnosticKind::TraitTarget(id.clone()),
        None => DiagnosticKind::UnknownTarget(id.clone()),
    };
    emit(Diagnostic {
        kind,
        primary: SourceRange::new(source, &text.span),
        related: import.map(|text| SourceRange::new(source, &text.span)),
    })?;
    Ok(id)
}

/// Whether an absolute root ID exactly matches a prelude shape, including private shapes.
#[must_use]
pub fn is_prelude_id(id: &str) -> bool {
    prelude::lookup(id).is_some()
}
