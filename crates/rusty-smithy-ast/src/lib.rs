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
    /// From the first through the last token, excluding the line break.
    pub span: Range<usize>,
    /// Unresolved contents of this statement.
    pub kind: StatementKind,
}

/// Syntax retained before name resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StatementKind {
    /// Explicit version requirement, preserving `2` versus `2.0`.
    Version(SpannedText),
    /// A model-wide metadata assignment before merging or name resolution.
    Metadata {
        /// Literal key, decoded if quoted.
        key: SpannedText,
        /// Value as written in this file.
        value: Node,
    },
    /// Dotted namespace of shapes declared in this file.
    Namespace(SpannedText),
    /// Absolute root shape ID imported into this file.
    Use(SpannedText),
    /// A named shape declaration in this file's namespace.
    Shape(Shape),
    /// Raw documentation line, including `///` but excluding the line break.
    Documentation(String),
}

/// An owned value with its original source location.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpannedText {
    /// Decoded string, verbatim name or raw documentation line.
    pub value: String,
    /// Original spelling, including any enclosing quotes.
    pub span: Range<usize>,
}

/// A node value in the source document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Node {
    /// Entire value, including quotes or collection delimiters.
    pub span: Range<usize>,
    /// Unresolved value.
    pub kind: NodeKind,
}

/// Node syntax, distinguishing quoted strings from syntactic shape IDs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NodeKind {
    /// Decoded quoted text or text block.
    String(String),
    /// Original spelling, including any fraction or exponent.
    Number(String),
    /// `true` or `false`.
    Boolean(bool),
    /// `null`.
    Null,
    /// A relative or absolute shape ID, optionally naming a member.
    ShapeId(String),
    /// Elements in source order.
    Array(Vec<Node>),
    /// Literal keys and values in source order.
    Object(Vec<(SpannedText, Node)>),
}

/// A declaration whose full span is stored on the enclosing statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape {
    /// Local name without the namespace.
    pub name: SpannedText,
    /// Declared type and any explicit members.
    pub kind: ShapeKind,
}

/// Shape forms supported by the Smithy 2.0 subset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShapeKind {
    /// A scalar declaration.
    Simple(SimpleType),
    /// A structure with explicit member targets.
    Structure {
        /// Members in declaration order.
        members: Vec<Member>,
        /// Raw `///` lines between the name and closing brace, in source order.
        documentation: Vec<SpannedText>,
    },
}

/// Smithy simple shape keywords.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SimpleType {
    /// `blob`
    Blob,
    /// `boolean`
    Boolean,
    /// `document`
    Document,
    /// `string`
    String,
    /// `byte`
    Byte,
    /// `short`
    Short,
    /// `integer`
    Integer,
    /// `long`
    Long,
    /// `float`
    Float,
    /// `double`
    Double,
    /// `bigInteger`
    BigInteger,
    /// `bigDecimal`
    BigDecimal,
    /// `timestamp`
    Timestamp,
}

/// A structure member before target resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// From the member name through the target, excluding trailing trivia.
    pub span: Range<usize>,
    /// Name local to the structure.
    pub name: SpannedText,
    /// Target spelling as written.
    pub target: Target,
}

/// An unresolved root shape reference.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// A name such as `City`, resolved in the declaring file's scope.
    Relative(SpannedText),
    /// A full shape ID such as `example.weather#City`.
    Absolute(SpannedText),
}
