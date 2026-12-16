//! Source syntax for a single unresolved Smithy document.
//!
//! Spans are half-open UTF-8 byte ranges into the original document. The
//! syntax owns its text, so callers only need the source to render excerpts.

use std::ops::Range;

/// A single file, before import lookup or model assembly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    /// Version selected by the parser, even when the directive was omitted.
    pub effective_version: Version,
    /// Statements and documentation comments in source order.
    pub statements: Vec<Statement>,
}

/// Smithy language versions supported by the parser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Version {
    /// Smithy 2.0.
    V2_0,
}

/// A top-level statement or documentation comment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Statement {
    /// From the first token through the last value, excluding the line break.
    pub span: Range<usize>,
    /// Unresolved contents of this statement.
    pub kind: StatementKind,
}

/// Syntax retained before name resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatementKind {
    /// Explicit version requirement, preserving `2` versus `2.0`.
    Version(SpannedText),
    /// Dotted namespace of shapes declared in this file.
    Namespace(SpannedText),
    /// Absolute root shape ID imported into this file.
    Use(SpannedText),
    /// Raw documentation line, including `///` but excluding the line break.
    Documentation(String),
}

/// An owned value with its original source location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpannedText {
    /// Decoded string or verbatim name.
    pub value: String,
    /// Original spelling, including any enclosing quotes.
    pub span: Range<usize>,
}
