//! Assembly and semantic validation of Smithy documents.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::ops::Range;

use rusty_smithy_ast::{
    Document, Shape, ShapeKind, SimpleType, SpannedText, StatementKind, Target,
};

mod metadata;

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

impl AssemblyError {
    fn new(source: &str, text: &SpannedText, message: String) -> Self {
        Self::at(source, &text.span, message)
    }

    fn at(source: &str, span: &Range<usize>, message: String) -> Self {
        Self {
            source: source.to_owned(),
            span: span.clone(),
            message,
        }
    }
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
///
/// # Errors
///
/// Returns a located error for duplicate shape IDs, conflicting imports or
/// declarations, unknown references, and conflicting metadata values.
pub fn assemble(files: &[(&str, &Document)]) -> Result<Model, AssemblyError> {
    let mut declarations = BTreeSet::new();
    for &(source, document) in files {
        let namespace = namespace(document);
        for shape in shapes(document) {
            let id = format!("{namespace}#{}", shape.name.value);
            if is_prelude_id(&id) || !declarations.insert(id) {
                return Err(AssemblyError::new(
                    source,
                    &shape.name,
                    format!("duplicate shape ID {namespace}#{}", shape.name.value),
                ));
            }
        }
    }

    let mut resolved = BTreeMap::new();
    for &(source, document) in files {
        let namespace = namespace(document);
        let imports = resolve_imports(source, document, &declarations)?;
        for shape in shapes(document) {
            let id = format!("{namespace}#{}", shape.name.value);
            if let Some(import) = imports.get(shape.name.value.as_str()) {
                return Err(AssemblyError::new(
                    source,
                    &shape.name,
                    format!("declaration {id} conflicts with import {import}"),
                ));
            }
            let shape = match &shape.kind {
                ShapeKind::Simple(kind) => ResolvedShape::Simple(*kind),
                ShapeKind::Structure { members, .. } => {
                    let members = members
                        .iter()
                        .map(|member| {
                            let target = resolve_target(
                                source,
                                namespace,
                                &imports,
                                &declarations,
                                &member.target,
                            )?;
                            Ok(ResolvedMember {
                                name: member.name.value.clone(),
                                target,
                            })
                        })
                        .collect::<Result<_, AssemblyError>>()?;
                    ResolvedShape::Structure(members)
                }
            };
            drop(resolved.insert(id, shape));
        }
    }
    let metadata = metadata::assemble_metadata(files, &resolved)?;
    Ok(Model {
        shapes: resolved,
        metadata,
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

fn resolve_imports<'a>(
    source: &str,
    document: &'a Document,
    declarations: &BTreeSet<String>,
) -> Result<BTreeMap<&'a str, &'a str>, AssemblyError> {
    let mut imports = BTreeMap::new();
    for statement in &document.statements {
        let StatementKind::Use(import) = &statement.kind else {
            continue;
        };
        let id = import.value.as_str();
        let name = id.split_once('#').map_or(id, |(_, name)| name);
        if let Some(previous) = imports.insert(name, id) {
            return Err(AssemblyError::new(
                source,
                import,
                format!("import {id} conflicts with earlier import {previous}"),
            ));
        }
        if !declarations.contains(id) && !is_prelude_id(id) {
            return Err(AssemblyError::new(
                source,
                import,
                format!("unknown import {id}"),
            ));
        }
    }
    Ok(imports)
}

fn resolve_target(
    source: &str,
    namespace: &str,
    imports: &BTreeMap<&str, &str>,
    declarations: &BTreeSet<String>,
    target: &Target,
) -> Result<String, AssemblyError> {
    let (id, text) = match target {
        Target::Absolute(text) => {
            if declarations.contains(&text.value) || is_prelude_id(&text.value) {
                return Ok(text.value.clone());
            }
            (text.value.clone(), text)
        }
        Target::Relative(text) => {
            let name = text.value.as_str();
            if let Some(&id) = imports.get(name) {
                return Ok(id.to_owned());
            }
            let local_id = format!("{namespace}#{name}");
            if declarations.contains(&local_id) {
                return Ok(local_id);
            }
            if is_prelude_name(name) {
                return Ok(format!("smithy.api#{name}"));
            }
            (local_id, text)
        }
    };
    Err(AssemblyError::new(
        source,
        text,
        format!("unknown target {id}"),
    ))
}

/// Whether an absolute ID names a built-in shape in the supported prelude.
#[must_use]
pub fn is_prelude_id(id: &str) -> bool {
    id.strip_prefix("smithy.api#").is_some_and(is_prelude_name)
}

fn is_prelude_name(name: &str) -> bool {
    matches!(
        name,
        "BigDecimal"
            | "BigInteger"
            | "Blob"
            | "Boolean"
            | "Byte"
            | "Document"
            | "Double"
            | "Float"
            | "Integer"
            | "Long"
            | "Short"
            | "String"
            | "Timestamp"
            | "PrimitiveBoolean"
            | "PrimitiveByte"
            | "PrimitiveDouble"
            | "PrimitiveFloat"
            | "PrimitiveInteger"
            | "PrimitiveLong"
            | "PrimitiveShort"
            | "Unit"
    )
}
