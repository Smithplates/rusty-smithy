use std::fmt;
use std::ops::Range;

use crate::{AssemblyError, Model};

/// Outcome of validating all input documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssemblyReport {
    /// Complete model, absent if any diagnostic is `Danger` or `Error`.
    pub model: Option<Model>,
    /// Findings in assembly traversal order.
    pub diagnostics: Vec<Diagnostic>,
}

/// Severity of a model validation event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Non-blocking in the collecting API.
    Warning,
    /// A likely mistake that prevents publishing a model.
    Danger,
    /// A model constraint was violated.
    Error,
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Warning => "WARNING",
            Self::Danger => "DANGER",
            Self::Error => "ERROR",
        })
    }
}

/// A half-open UTF-8 byte range in an input document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SourceRange {
    /// Caller-supplied file identity.
    pub source: String,
    /// Byte offsets into this file.
    pub span: Range<usize>,
}

impl SourceRange {
    pub(super) fn new(source: &str, span: &Range<usize>) -> Self {
        Self {
            source: source.to_owned(),
            span: span.clone(),
        }
    }
}

/// An assembly finding with machine-readable context.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Diagnostic {
    /// Category and the IDs or key involved.
    pub kind: DiagnosticKind,
    /// Offending syntax.
    pub primary: SourceRange,
    /// Earlier declaration, import or metadata value when applicable.
    pub related: Option<SourceRange>,
}

/// Details of an assembly finding, independent of its rendered message.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum DiagnosticKind {
    /// Standalone documentation without an eligible declaration.
    DanglingDocumentation,
    /// Trait resolution is not implemented yet.
    UnsupportedTraits,
    /// Repeated absolute declaration or collision with a built-in shape.
    DuplicateShape(String),
    /// Later import and earlier import with the same local name.
    ConflictingImports(String, String),
    /// Declaration and import with the same local name.
    ImportCollision(String, String),
    /// Import naming a member instead of a root shape.
    MemberImport(String),
    /// Import naming an undefined shape.
    UnknownImport(String),
    /// Member targeting an undefined shape.
    UnknownTarget(String),
    /// Member targeting a trait definition rather than a data shape.
    TraitTarget(String),
    /// Unquoted node reference to an undefined shape or member.
    UnknownMetadataTarget(String),
    /// Literal key with incompatible metadata values.
    MetadataConflict(String),
}

impl Diagnostic {
    /// Return the severity associated with the category.
    #[must_use]
    pub fn severity(&self) -> Severity {
        match self.kind {
            DiagnosticKind::UnknownImport(_) | DiagnosticKind::DanglingDocumentation => {
                Severity::Warning
            }
            DiagnosticKind::UnknownMetadataTarget(_) => Severity::Danger,
            _ => Severity::Error,
        }
    }
}

impl fmt::Display for DiagnosticKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::DanglingDocumentation => f.write_str("unattached documentation comment"),
            Self::UnsupportedTraits => f.write_str("trait assembly is not supported"),
            Self::DuplicateShape(id) => write!(f, "duplicate shape ID {id}"),
            Self::ConflictingImports(id, previous) => {
                write!(f, "import {id} conflicts with earlier import {previous}")
            }
            Self::ImportCollision(id, import) => {
                write!(f, "declaration {id} conflicts with import {import}")
            }
            Self::MemberImport(id) => write!(f, "cannot import member {id}"),
            Self::UnknownImport(id) => write!(f, "unknown import {id}"),
            Self::UnknownTarget(id) => write!(f, "unknown target {id}"),
            Self::TraitTarget(id) => write!(f, "trait definition {id} cannot be a member target"),
            Self::UnknownMetadataTarget(id) => write!(f, "unknown metadata target {id}"),
            Self::MetadataConflict(key) => write!(f, "metadata conflict for key `{key}`"),
        }
    }
}

impl From<Diagnostic> for AssemblyError {
    fn from(diagnostic: Diagnostic) -> Self {
        let message = match (&diagnostic.kind, diagnostic.related) {
            (DiagnosticKind::MetadataConflict(_), Some(first)) => format!(
                "{}; first defined in {} at bytes {}..{}",
                diagnostic.kind, first.source, first.span.start, first.span.end
            ),
            _ => diagnostic.kind.to_string(),
        };
        Self {
            source: diagnostic.primary.source,
            span: diagnostic.primary.span,
            message,
        }
    }
}
