//! Source syntax for a single unresolved Smithy document.
//!
//! Spans are half-open UTF-8 byte ranges into the original document. The
//! syntax owns its text, so callers only need the source to render excerpts.

use std::ops::Range;

pub mod timestamp;

/// Returns whether `value` matches the Smithy identifier grammar.
///
/// Identifiers start with an ASCII letter or one or more underscores followed
/// by an ASCII letter or digit. Remaining characters may also be underscores.
#[must_use]
pub fn is_valid_identifier(value: &str) -> bool {
    !value.starts_with(|ch: char| ch.is_ascii_digit())
        && !value.trim_start_matches('_').is_empty()
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
}

/// Returns whether `value` is an absolute shape ID without a member suffix.
#[must_use]
pub fn is_valid_absolute_root_id(value: &str) -> bool {
    value.split_once('#').is_some_and(|(namespace, name)| {
        namespace.split('.').all(is_valid_identifier) && is_valid_identifier(name)
    })
}

/// A single file, before import lookup or model assembly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Document {
    /// Version selected by the parser, even when the directive was omitted.
    pub effective_version: Version,
    /// Statements and documentation comments in source order.
    pub statements: Vec<Statement>,
    /// Standalone documentation groups with no eligible declaration.
    pub dangling_documentation: Vec<Range<usize>>,
}

impl Document {
    /// Suffix for inline operation inputs in this file, defaulting to `Input`.
    #[must_use]
    pub fn operation_input_suffix(&self) -> &str {
        self.control_string("operationInputSuffix")
            .unwrap_or("Input")
    }

    /// Suffix for inline operation outputs in this file, defaulting to `Output`.
    #[must_use]
    pub fn operation_output_suffix(&self) -> &str {
        self.control_string("operationOutputSuffix")
            .unwrap_or("Output")
    }

    fn control_string(&self, name: &str) -> Option<&str> {
        for statement in &self.statements {
            match &statement.kind {
                StatementKind::Control { key, value } => {
                    if key.value == name
                        && let Some(text) = value.string_value()
                    {
                        return Some(text);
                    }
                }
                StatementKind::Documentation(_) | StatementKind::Version(_) => {}
                _ => break,
            }
        }
        None
    }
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
    /// File-local directive other than `$version`. Unknown keys have no effect.
    Control {
        /// Literal key, decoded if quoted, excluding `$`.
        key: SpannedText,
        /// Unresolved node, never included in model metadata.
        value: Node,
    },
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
    /// Traits applied outside a declaration.
    Apply {
        /// Unresolved shape or member ID.
        target: SpannedText,
        /// Whether braces enclosed the annotations.
        is_block: bool,
        /// Applications in source order, including duplicates.
        traits: Vec<Trait>,
    },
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

impl Node {
    /// Returns decoded string text or the original spelling of a shape ID.
    #[must_use]
    pub fn string_value(&self) -> Option<&str> {
        match &self.kind {
            NodeKind::String(text) | NodeKind::ShapeId(text) => Some(text),
            _ => None,
        }
    }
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

/// Prefix of a shape or member declaration.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Annotations {
    /// Joined documentation, spanning the first `///` through the last line.
    pub documentation: Option<SpannedText>,
    /// Explicit annotations in source order.
    pub traits: Vec<Trait>,
}

impl Annotations {
    /// First attached documentation group or explicit annotation.
    #[must_use]
    pub fn first_span(&self) -> Option<&Range<usize>> {
        self.documentation
            .as_ref()
            .map(|doc| &doc.span)
            .or_else(|| self.traits.first().map(|t| &t.span))
    }
}

/// One unresolved `@` annotation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Trait {
    /// Entire annotation, including parentheses when present.
    pub span: Range<usize>,
    /// Shape ID without `@`.
    pub id: SpannedText,
    /// `None` for both `@t` and `@t()`; explicit `null` is a node.
    /// Shorthand objects span the first key through the last value.
    pub value: Option<Node>,
}

/// A declaration whose full span is stored on the enclosing statement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Shape {
    /// Unresolved mixin IDs in `with` order.
    pub mixins: Vec<SpannedText>,
    /// Resource supplying elided aggregate member targets, if present.
    pub resource: Option<ResourceBinding>,
    /// Documentation and traits preceding the shape keyword.
    pub annotations: Annotations,
    /// Local name without the namespace.
    pub name: SpannedText,
    /// Declared type and any explicit members.
    pub kind: ShapeKind,
}

/// An aggregate's `for` clause before target resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResourceBinding {
    /// From `for` through the last byte of the ID.
    pub span: Range<usize>,
    /// Relative or absolute resource root.
    pub target: SpannedText,
}

/// Shape forms supported by the Smithy 2.0 subset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShapeKind {
    /// Service relationships in source order.
    Service(Vec<EntityProperty>),
    /// Resource relationships in source order.
    Resource(Vec<EntityProperty>),
    /// An operation before resolving relationships and applying defaults.
    Operation {
        /// Explicit properties in source order.
        properties: Vec<OperationProperty>,
        /// Raw `///` lines in source order, excluding those inside inline structures.
        documentation: Vec<SpannedText>,
    },
    /// A scalar declaration.
    Simple(SimpleType),
    /// A named or inline structure.
    Structure {
        /// Members in declaration order.
        members: Vec<Member>,
        /// Raw `///` lines between the name and closing brace, in source order.
        documentation: Vec<SpannedText>,
    },
    /// A string or signed integer enumeration.
    Enum {
        /// Value domain.
        kind: EnumKind,
        /// Members in declaration order.
        members: Vec<Member>,
        /// Raw documentation lines in source order.
        documentation: Vec<SpannedText>,
    },
    /// A list before checking its `member` field.
    List {
        /// Members in declaration order.
        members: Vec<Member>,
        /// Raw documentation lines in source order.
        documentation: Vec<SpannedText>,
    },
    /// A map before checking its `key` and `value` fields.
    Map {
        /// Members in declaration order.
        members: Vec<Member>,
        /// Raw documentation lines in source order.
        documentation: Vec<SpannedText>,
    },
    /// A union of named alternatives.
    Union {
        /// Members in declaration order.
        members: Vec<Member>,
        /// Raw documentation lines in source order.
        documentation: Vec<SpannedText>,
    },
}

impl ShapeKind {
    /// Explicit members in declaration order, empty for simple and service types.
    #[must_use]
    pub fn members(&self) -> &[Member] {
        match self {
            Self::Simple(_) | Self::Operation { .. } | Self::Service(_) | Self::Resource(_) => &[],
            Self::Structure { members, .. }
            | Self::Enum { members, .. }
            | Self::List { members, .. }
            | Self::Map { members, .. }
            | Self::Union { members, .. } => members,
        }
    }

    /// Smithy declaration keyword.
    #[must_use]
    pub const fn keyword(&self) -> &'static str {
        match self {
            Self::Simple(kind) => kind.keyword(),
            Self::Operation { .. } => "operation",
            Self::Service(_) => "service",
            Self::Resource(_) => "resource",
            Self::Enum { kind, .. } => kind.keyword(),
            Self::Structure { .. } => "structure",
            Self::List { .. } => "list",
            Self::Map { .. } => "map",
            Self::Union { .. } => "union",
        }
    }
}

/// Value domain of an enumeration.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnumKind {
    /// String values default to the member name.
    String,
    /// Signed 32-bit values require an explicit application.
    Integer,
}

impl EnumKind {
    /// Smithy IDL and JSON spelling.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::String => "enum",
            Self::Integer => "intEnum",
        }
    }

    /// Recognize an enumeration keyword.
    #[must_use]
    pub fn from_keyword(keyword: &str) -> Option<Self> {
        match keyword {
            "enum" => Some(Self::String),
            "intEnum" => Some(Self::Integer),
            _ => None,
        }
    }
}

/// A service or resource property, including its keyword and value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntityProperty {
    /// Full property span.
    pub span: Range<usize>,
    /// Typed, unresolved property.
    pub kind: EntityPropertyKind,
}

/// Values retain source order, including repeated references.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EntityPropertyKind {
    /// Decoded service version.
    Version(SpannedText),
    /// Directly bound operations.
    Operations(Vec<SpannedText>),
    /// Contained resources.
    Resources(Vec<SpannedText>),
    /// Shared service errors.
    Errors(Vec<SpannedText>),
    /// Absolute shape IDs and contextual names.
    Rename(Vec<(SpannedText, SpannedText)>),
    /// Resource identifier names and targets.
    Identifiers(Vec<(SpannedText, SpannedText)>),
    /// Resource property names and targets.
    Properties(Vec<(SpannedText, SpannedText)>),
    /// Lifecycle role and operation.
    Lifecycle(Lifecycle, SpannedText),
    /// Collection operations.
    CollectionOperations(Vec<SpannedText>),
}

/// Resource lifecycle roles in JSON AST emission order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Lifecycle {
    /// Client-supplied identifiers.
    Put,
    /// Service-supplied identifiers.
    Create,
    /// Retrieve an instance.
    Read,
    /// Modify an instance.
    Update,
    /// Remove an instance.
    Delete,
    /// Enumerate instances.
    List,
}

impl Lifecycle {
    /// Smithy property name.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Put => "put",
            Self::Create => "create",
            Self::Read => "read",
            Self::Update => "update",
            Self::Delete => "delete",
            Self::List => "list",
        }
    }

    /// Recognize a lifecycle property.
    #[must_use]
    pub fn from_keyword(name: &str) -> Option<Self> {
        [
            Self::Put,
            Self::Create,
            Self::Read,
            Self::Update,
            Self::Delete,
            Self::List,
        ]
        .into_iter()
        .find(|role| role.keyword() == name)
    }
}

/// An operation relationship, including its keyword and value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OperationProperty {
    /// From the keyword through the last token of the value.
    pub span: Range<usize>,
    /// Explicit relationship syntax.
    pub kind: OperationPropertyKind,
}

/// The three supported operation properties.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperationPropertyKind {
    /// Request structure.
    Input(OperationIo),
    /// Response structure.
    Output(OperationIo),
    /// Error references in source order.
    Errors(Vec<SpannedText>),
}

/// Explicit input or output syntax.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OperationIo {
    /// Unresolved root ID following `:`.
    Named(SpannedText),
    /// Structure following `:=`. Its file-local generated name spans the
    /// property keyword. Only written annotations appear here.
    Inline(Box<Shape>),
}

/// Maximum number of enclosing containers supported by the IDL and JSON readers.
pub const MAX_NODE_DEPTH: usize = 64;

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

impl SimpleType {
    /// The Smithy IDL keyword and JSON AST type name.
    #[must_use]
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Blob => "blob",
            Self::Boolean => "boolean",
            Self::Document => "document",
            Self::String => "string",
            Self::Byte => "byte",
            Self::Short => "short",
            Self::Integer => "integer",
            Self::Long => "long",
            Self::Float => "float",
            Self::Double => "double",
            Self::BigInteger => "bigInteger",
            Self::BigDecimal => "bigDecimal",
            Self::Timestamp => "timestamp",
        }
    }

    /// Look up a case-sensitive simple shape keyword.
    #[must_use]
    pub fn from_keyword(keyword: &str) -> Option<Self> {
        [
            Self::Blob,
            Self::Boolean,
            Self::Document,
            Self::String,
            Self::Byte,
            Self::Short,
            Self::Integer,
            Self::Long,
            Self::Float,
            Self::Double,
            Self::BigInteger,
            Self::BigDecimal,
            Self::Timestamp,
        ]
        .into_iter()
        .find(|kind| kind.keyword() == keyword)
    }
}

/// A member before target resolution.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Member {
    /// Documentation and traits preceding the member name.
    pub annotations: Annotations,
    /// Smithy 2.1 index digits, without the dot or following whitespace.
    pub index: Option<SpannedText>,
    /// From the first explicit annotation, index or name through the target or assignment.
    pub span: Range<usize>,
    /// Name local to the containing shape.
    pub name: SpannedText,
    /// Target spelling or enum assignment as written.
    pub target: Target,
    /// Structure member assignment. An explicit `null` is a node, not omission.
    pub default: Option<Node>,
}

/// Maximum number of inline collection delimiters nested along one target path.
pub const MAX_INLINE_DEPTH: usize = 3;

/// An unresolved member target.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    /// Target supplied by composition. The span covers `$` and the identifier.
    Elided(Range<usize>),
    /// Enum-only implicit `smithy.api#Unit` with an optional `=` assignment.
    EnumValue(Option<Node>),
    /// A name such as `City`, resolved in the declaring file's scope.
    Relative(SpannedText),
    /// A full shape ID such as `example.weather#City`.
    Absolute(SpannedText),
    /// A Smithy 2.1 inline list.
    List {
        /// Includes both brackets.
        span: Range<usize>,
        /// Element target.
        member: Box<Self>,
    },
    /// A Smithy 2.1 inline map.
    Map {
        /// Includes both braces.
        span: Range<usize>,
        /// Key target, checked for string type during assembly.
        key: Box<Self>,
        /// Value target.
        value: Box<Self>,
    },
}

impl Target {
    /// Byte range of an explicit target or `$name`. Enum targets are implicit.
    #[must_use]
    pub fn span(&self) -> Option<&Range<usize>> {
        match self {
            Self::EnumValue(_) => None,
            Self::Relative(text) | Self::Absolute(text) => Some(&text.span),
            Self::Elided(span) | Self::List { span, .. } | Self::Map { span, .. } => Some(span),
        }
    }
}
