//! Assembly and semantic validation of Smithy documents.

use std::collections::{BTreeMap, HashMap, HashSet, btree_map::Entry};
use std::convert::Infallible;
use std::fmt;
use std::ops::Range;

use rusty_smithy_ast::{
    Document, EnumKind, Shape, ShapeKind, SimpleType, SpannedText, StatementKind, Target,
};

mod aggregate;
mod diagnostic;
mod enums;
mod metadata;
pub mod prelude;
mod shape_id;
mod traits;
use shape_id::{Scope, is_member_id, resolve_relative_root, root_case_collision};

pub use diagnostic::{AssemblyReport, Diagnostic, DiagnosticKind, Severity, SourceRange};
pub use enums::{ENUM_VALUE, EnumValues, UNIT};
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
        self.shapes.get(id).map(ResolvedShape::keyword)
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
    fn from_members(kind: &ShapeKind, fields: Vec<ResolvedMember>) -> Self {
        match kind {
            ShapeKind::Simple(kind) => Self::Simple(*kind),
            ShapeKind::Enum { kind, .. } => Self::Enum(*kind, fields),
            ShapeKind::Structure { .. } => Self::Structure(fields),
            ShapeKind::List { .. } => Self::List(fields),
            ShapeKind::Map { .. } => Self::Map(fields),
            ShapeKind::Union { .. } => Self::Union(fields),
        }
    }

    /// Smithy type name for IDL and JSON AST.
    #[must_use]
    pub const fn keyword(&self) -> &'static str {
        match self {
            Self::Simple(kind) => kind.keyword(),
            Self::Enum(kind, _) => kind.keyword(),
            Self::Structure(_) => "structure",
            Self::List(_) => "list",
            Self::Map(_) => "map",
            Self::Union(_) => "union",
        }
    }

    /// Members in declaration order, empty for simple shapes.
    #[must_use]
    pub fn members(&self) -> &[ResolvedMember] {
        match self {
            Self::Simple(_) => &[],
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
/// source-ordered syntax diagnostics, then enum values, aggregate constraints
/// and metadata.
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
}

impl Declaration<'_> {
    fn name_range(&self) -> SourceRange {
        SourceRange::new(self.source, &self.shape.name.span)
    }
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
    let mut declarations = Declarations::new();
    let mut folded_ids = HashMap::new();
    for (file_index, &(source, document)) in files.iter().enumerate() {
        let namespace = namespace(document);
        for shape in shapes(document) {
            let id = format!("{namespace}#{}", shape.name.value);
            let (kind, related) = match declarations.entry(id) {
                Entry::Vacant(entry) => {
                    if let Some(builtin) = prelude::reserved_declaration(entry.key()) {
                        let id = entry.into_key();
                        let canonical = format!("smithy.api#{}", builtin.name);
                        let kind = if id == canonical {
                            DiagnosticKind::DuplicateShape(id)
                        } else {
                            DiagnosticKind::ShapeCaseCollision(id, canonical)
                        };
                        (kind, None)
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
                        )
                    }
                }
                Entry::Occupied(entry) => (
                    DiagnosticKind::DuplicateShape(entry.key().clone()),
                    Some(entry.get().name_range()),
                ),
            };
            emit(Diagnostic {
                kind,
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
    // A later `apply` can mark a trait used in an earlier file.
    let mut trait_definitions = HashSet::new();
    for (file_index, &(source, document)) in files.iter().enumerate() {
        let namespace = namespace(document);
        let mut diagnostics = Vec::new();
        let imports = resolve_imports(source, document, namespace, &declarations, &mut diagnostics);
        traits::discover_definitions(
            file_index,
            source,
            document,
            Scope::File {
                namespace,
                imports: &imports,
            },
            &declarations,
            &mut trait_definitions,
        );
        file_state.push((imports, diagnostics));
    }
    let mut effective = traits::Applications::default();
    let mut resolved = BTreeMap::new();
    let mut aggregates = Vec::new();
    for (file_index, (&(source, document), (imports, diagnostics))) in
        files.iter().zip(file_state).enumerate()
    {
        for diagnostic in diagnostics {
            emit(diagnostic)?;
        }
        let mut syntax = Vec::new();
        let applications = effective.collect(
            file_index,
            (source, document),
            Scope::File {
                namespace: namespace(document),
                imports: &imports,
            },
            &declarations,
            &trait_definitions,
            &mut syntax,
        );
        effective.merge(applications, &declarations, &mut syntax);
        resolve_shapes(
            (source, document),
            &imports,
            &declarations,
            &trait_definitions,
            &mut resolved,
            &mut aggregates,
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
    effective.resolve_enums(&aggregates, &resolved, emit)?;
    let (traits, defaults) = effective.into_traits();
    let mut model = Model {
        shapes: resolved,
        metadata: BTreeMap::new(),
        traits,
    };
    model.check_aggregates(&aggregates, &defaults, emit)?;
    model.metadata = metadata::assemble_metadata(files, &declarations, emit)?;
    Ok(model)
}

const TRAIT_ID: &str = "smithy.api#trait";

fn has_trait_definition(traits: &BTreeMap<String, Traits>, id: &str) -> bool {
    traits
        .get(id)
        .is_some_and(|values| values.contains_key(TRAIT_ID))
}

fn resolve_shapes<'a>(
    (source, document): (&'a str, &'a Document),
    imports: &BTreeMap<&str, ImportBinding<'_>>,
    declarations: &'a Declarations<'_>,
    trait_definitions: &HashSet<String>,
    resolved: &mut BTreeMap<String, ResolvedShape>,
    aggregates: &mut Vec<(&'a str, &'a str, &'a Shape)>,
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
        let members = shape.kind.members();
        let mut fields = Vec::with_capacity(members.len());
        let is_enum = matches!(shape.kind, ShapeKind::Enum { .. });
        for member in members {
            let (text, target, root, import) = match &member.target {
                Target::Absolute(text) => (
                    text,
                    text.value.clone(),
                    lookup_root(&text.value, namespace, declarations),
                    None,
                ),
                Target::Relative(text) => {
                    let (id, root, import) =
                        resolve_relative_root(&text.value, namespace, imports, declarations);
                    (text, id, root, import)
                }
                Target::EnumValue(_) => {
                    // Preserve members after a syntax diagnostic without inventing a target.
                    fields.push(ResolvedMember {
                        name: member.name.value.clone(),
                        target: if is_enum { UNIT.into() } else { String::new() },
                    });
                    continue;
                }
            };
            let diagnostic = match root.filter(|_| !is_member_id(&target)) {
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
        let Some((declared_id, _)) = declarations.get_key_value(&id) else {
            continue;
        };
        if let Entry::Vacant(entry) = resolved.entry(id) {
            if !matches!(shape.kind, ShapeKind::Simple(_)) {
                aggregates.push((declared_id.as_str(), source, shape));
            }
            let _ = entry.insert(ResolvedShape::from_members(&shape.kind, fields));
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
