//! Assembly and semantic validation of Smithy documents.

use std::collections::{BTreeMap, HashSet, btree_map::Entry};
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
mod traits;
use shape_id::{Scope, is_member_id, resolve_relative_root};

pub use diagnostic::{AssemblyReport, Diagnostic, DiagnosticKind, Severity, SourceRange};
pub use metadata::MetadataValue;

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
        id: &'model str,
        members: &'model [ResolvedMember],
    ) -> Result<(), Self::Error>;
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
        self.shapes.get(id).map(|shape| match shape {
            ResolvedShape::Simple(kind) => kind.keyword(),
            ResolvedShape::Structure(_) => "structure",
        })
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
/// Findings follow declaration indexing, then each file's imports and
/// source-ordered syntax diagnostics, then metadata.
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
    shape: &'a Shape,
    members: HashSet<&'a str>,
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
    prelude::lookup(id).and_then(|shape| shape.root_kind_from(namespace))
}

fn index_declarations<'a, E>(
    files: &[(&'a str, &'a Document)],
    emit: &mut Emit<'_, E>,
) -> Result<Declarations<'a>, E> {
    let mut declarations = BTreeMap::new();
    for (file_index, &(source, document)) in files.iter().enumerate() {
        let namespace = namespace(document);
        for shape in shapes(document) {
            let id = format!("{namespace}#{}", shape.name.value);
            let (id, related) = match declarations.entry(id) {
                Entry::Vacant(entry) if !prelude::is_reserved_declaration(entry.key()) => {
                    let members = match &shape.kind {
                        ShapeKind::Simple(_) => HashSet::new(),
                        ShapeKind::Structure { members, .. } => members
                            .iter()
                            .map(|member| member.name.value.as_str())
                            .collect(),
                    };
                    let _ = entry.insert(Declaration {
                        file_index,
                        shape,
                        members,
                    });
                    continue;
                }
                Entry::Occupied(entry) => {
                    let original = entry.get();
                    (
                        entry.key().clone(),
                        Some(SourceRange::new(
                            files[original.file_index].0,
                            &original.shape.name.span,
                        )),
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
    let declarations = index_declarations(files, emit)?;
    let mut file_state = Vec::with_capacity(files.len());
    for (file_index, &(source, document)) in files.iter().enumerate() {
        let namespace = namespace(document);
        let mut diagnostics = Vec::new();
        let imports = resolve_imports(source, document, namespace, &declarations, &mut diagnostics);
        let import_count = diagnostics.len();
        let applications = traits::collect(
            file_index,
            source,
            document,
            Scope::File {
                namespace,
                imports: &imports,
            },
            &declarations,
            &mut diagnostics,
        );
        file_state.push((imports, import_count, diagnostics, applications));
    }
    // `apply` can mark a user trait in any file, after uses of that trait.
    let trait_definitions: HashSet<_> = file_state
        .iter()
        .flat_map(|(_, _, _, applications)| applications)
        .filter(|application| {
            application.id == TRAIT_ID && declarations.contains_key(&application.target)
        })
        .map(|application| application.target.clone())
        .collect();
    let mut effective = traits::Applications::default();
    let mut resolved = BTreeMap::new();
    for (&(source, document), (imports, import_count, mut syntax, applications)) in
        files.iter().zip(file_state)
    {
        for diagnostic in syntax.drain(..import_count) {
            emit(diagnostic)?;
        }
        // Discard provisional findings for shapes marked by `@trait` in any file.
        syntax.retain(|diagnostic| {
            !matches!(&diagnostic.kind, DiagnosticKind::NotATrait(id) if trait_definitions.contains(id))
        });
        effective.merge(applications, &trait_definitions, &mut syntax);
        resolve_shapes(
            source,
            document,
            &imports,
            &declarations,
            &trait_definitions,
            &mut resolved,
            &mut syntax,
        );
        syntax.extend(
            document
                .dangling_documentation
                .iter()
                .map(|span| Diagnostic {
                    kind: DiagnosticKind::DanglingDocumentation,
                    primary: SourceRange::new(source, span),
                    related: None,
                }),
        );
        syntax.sort_by_key(|diagnostic| diagnostic.primary.span.start);
        for diagnostic in syntax {
            emit(diagnostic)?;
        }
    }
    let metadata = metadata::assemble_metadata(files, &declarations, emit)?;
    Ok(Model {
        shapes: resolved,
        metadata,
        traits: effective.into_traits(),
    })
}

const TRAIT_ID: &str = "smithy.api#trait";

fn has_trait_definition(traits: &BTreeMap<String, Traits>, id: &str) -> bool {
    traits
        .get(id)
        .is_some_and(|values| values.contains_key(TRAIT_ID))
}

fn resolve_shapes(
    source: &str,
    document: &Document,
    imports: &BTreeMap<&str, ImportBinding<'_>>,
    declarations: &Declarations<'_>,
    trait_definitions: &HashSet<String>,
    resolved: &mut BTreeMap<String, ResolvedShape>,
    diagnostics: &mut Vec<Diagnostic>,
) {
    let namespace = namespace(document);
    for shape in shapes(document) {
        let id = format!("{namespace}#{}", shape.name.value);
        if let Some(import) = imports.get(shape.name.value.as_str()) {
            diagnostics.push(Diagnostic {
                kind: DiagnosticKind::ImportCollision(id.clone(), import.target.value.clone()),
                primary: SourceRange::new(source, &shape.name.span),
                related: Some(SourceRange::new(source, &import.target.span)),
            });
        }
        let shape = match &shape.kind {
            ShapeKind::Simple(kind) => ResolvedShape::Simple(*kind),
            ShapeKind::Structure { members, .. } => {
                let mut fields = Vec::with_capacity(members.len());
                for member in members {
                    let (text, target, root, import) = match &member.target {
                        Target::Absolute(text) => (
                            text,
                            text.value.clone(),
                            lookup_root(&text.value, namespace, declarations),
                            None,
                        ),
                        Target::Relative(text) => {
                            let (id, root, import) = resolve_relative_root(
                                &text.value,
                                namespace,
                                imports,
                                declarations,
                            );
                            (text, id, root, import)
                        }
                    };
                    let root = root.filter(|_| !is_member_id(&target));
                    let diagnostic = match root {
                        Some(RootKind::Trait) => Some(DiagnosticKind::TraitTarget(target.clone())),
                        Some(RootKind::Data) if trait_definitions.contains(&target) => {
                            Some(DiagnosticKind::TraitTarget(target.clone()))
                        }
                        Some(RootKind::Data) => None,
                        None => Some(DiagnosticKind::UnknownTarget(target.clone())),
                    };
                    if let Some(kind) = diagnostic {
                        diagnostics.push(Diagnostic {
                            kind,
                            primary: SourceRange::new(source, &text.span),
                            related: import.map(|target| SourceRange::new(source, &target.span)),
                        });
                    }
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
