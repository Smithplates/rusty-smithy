use std::fmt;
use std::ops::Range;

use crate::{
    AssemblyError, HttpResponseCodeEvent, Model, ResolvedShape, UnexpectedPayloadEvent, aggregate,
};

/// Outcome of validating all input documents.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AssemblyReport {
    /// Complete model, absent if any diagnostic is `Danger` or `Error`.
    pub model: Option<Model>,
    /// Findings in assembly traversal order.
    pub diagnostics: Vec<Diagnostic>,
}

/// Severity of a model validation event.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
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
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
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
    /// Earlier source location when applicable.
    pub related: Option<SourceRange>,
}

/// Details of an assembly finding, independent of its rendered message.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DiagnosticKind {
    /// An operation or error has an incompatible HTTP response code.
    HttpResponseCodeSemantics(HttpResponseCodeEvent),
    /// The operation sends a payload with GET, HEAD, TRACE or DELETE.
    UnexpectedHttpPayload(UnexpectedPayloadEvent),
    /// Standalone documentation without an eligible declaration.
    DanglingDocumentation,
    /// Repeated declaration or collision involving a built-in or generated shape.
    DuplicateShape(String),
    /// Cross-file declarations differ after resolving their relationships.
    IncompatibleShape(String),
    /// Two absolute root IDs differing only in ASCII case.
    ShapeCaseCollision(String, String),
    /// Later import and earlier import with the same local name.
    ConflictingImports(String, String),
    /// Declaration and import with the same local name.
    ImportCollision(String, String),
    /// Import naming a member instead of a root shape.
    MemberImport(String),
    /// Import naming an undefined shape.
    UnknownImport(String),
    /// Relationship targeting an undefined shape.
    UnknownTarget(String),
    /// A relationship directly targets a private shape in another namespace.
    PrivateTarget(String),
    /// Invalid service or resource relationship.
    InvalidRelationship {
        /// Property keyword.
        property: &'static str,
        /// Resolved target ID.
        target: String,
    },
    /// A contextual name is invalid or the shape cannot be renamed.
    InvalidRename(String),
    /// Two distinct shapes share a contextual name.
    ClosureCollision(String, String),
    /// A resource transitively contains itself.
    ResourceCycle(String),
    /// An operation or resource is bound more than once in a closure.
    MultipleBindings(String),
    /// A resource identifier or property is inconsistent with its bindings.
    InvalidResourceField(String),
    /// An aggregate binds a private resource in another namespace.
    PrivateResource(String),
    /// No source supplies a target for this member.
    MissingElision(String),
    /// Inline collection elements have no name to elide.
    NestedElision,
    /// Sources disagree about an elided target.
    ConflictingElision {
        /// Case-sensitive member name.
        member: String,
        /// First absolute target ID.
        first: String,
        /// Incompatible absolute target ID.
        second: String,
    },
    /// Member targeting a service, resource, operation or dedicated input/output.
    InvalidMemberTarget(String),
    /// An operation property targets an ineligible shape.
    InvalidOperationTarget {
        /// Property keyword.
        property: &'static str,
        /// Resolved target ID.
        target: String,
    },
    /// Multiple operations share a dedicated input or output.
    ReusedOperationIo(String),
    /// Member targeting a trait definition rather than a data shape.
    TraitTarget(String),
    /// More than three nested inline lists or maps.
    InlineDepthExceeded,
    /// A list or map lacks a required member.
    MissingMember(String),
    /// A list or map declares an unsupported member.
    UnexpectedMember(String),
    /// A union has no alternatives.
    EmptyUnion(String),
    /// An enum or intEnum has no members.
    EmptyEnum(String),
    /// An enum or intEnum member targets a shape other than `smithy.api#Unit`.
    InvalidEnumTarget(String),
    /// Repeated operation property in an IDL document.
    DuplicateOperationProperty(&'static str),
    /// Repeated error target in a constructed operation.
    DuplicateOperationError {
        /// Absolute operation ID.
        operation: String,
        /// Repeated error shape ID.
        target: String,
    },
    /// A non-enum member uses enum value syntax in the IDL AST.
    UnexpectedEnumValue(String),
    /// An enum member uses index shorthand in the IDL AST.
    UnexpectedEnumIndex(String),
    /// The default trait cannot apply to this shape or member.
    InvalidDefaultTarget(String),
    /// The enumValue trait can only apply to enum and intEnum members.
    InvalidEnumValueTarget(String),
    /// Map key targeting a non-string shape.
    InvalidMapKey(String),
    /// Non-union member targeting the prelude unit type.
    UnitTarget(String),
    /// Collection cycle or structure or union with no finite value.
    InvalidRecursion(String),
    /// Cyclic mixin dependency.
    MixinCycle(String),
    /// Effective markers and member targets do not stabilize.
    UnstableMixinTargets(String),
    /// The referenced shape is not marked with `@mixin`.
    NotAMixin(String),
    /// Invalid configuration or target of the `@mixin` trait.
    InvalidMixinTrait {
        /// Shape marked with the trait.
        target: String,
        /// Reason the application is invalid.
        reason: String,
    },
    /// Mixin and consuming shape have different types.
    MixinKind(String),
    /// An inherited member resolves to incompatible targets.
    MixinConflict(String),
    /// Two effective member IDs differ only in case.
    MemberCaseConflict(String, String),
    /// A `with` clause references a private mixin in a different namespace.
    PrivateMixin(String),
    /// An inherited member references a private shape in a different namespace.
    PrivateInheritedTarget {
        /// Effective member ID.
        member: String,
        /// Inaccessible shape ID.
        target: String,
    },
    /// An operation inherits an error that is private to another namespace.
    PrivateInheritedOperationError {
        /// Consuming operation ID.
        operation: String,
        /// Inaccessible error shape ID.
        target: String,
    },
    /// A mixin cannot be an ordinary relationship target.
    MixinTarget(String),
    /// Resource mixins may only contribute traits.
    MixinResource(String),
    /// Unquoted node reference to an undefined shape or member.
    UnknownMetadataTarget(String),
    /// Unresolved syntactic shape ID in a trait argument.
    UnknownTraitValueTarget(String),
    /// Repeated literal key in a trait object.
    DuplicateTraitObjectKey(String),
    /// A constructed node exceeds the container nesting limit.
    NodeDepthExceeded,
    /// Unknown trait ID.
    UnknownTrait(String),
    /// A shape used as a trait without a trait definition.
    NotATrait(String),
    /// Malformed or unsupported selector on a trait definition.
    InvalidTraitSelector {
        /// Absolute ID of the definition.
        trait_id: String,
        /// Byte offset in the decoded selector.
        offset: usize,
    },
    /// The application is absent from its trait selector's result.
    InvalidTraitTarget {
        /// Absolute shape or member ID.
        target: String,
        /// Absolute ID of the applied trait.
        trait_id: String,
        /// Selector from the trait definition.
        selector: String,
    },
    /// A mixin used as a trait.
    MixinTrait(String),
    /// An operation marked as a trait definition.
    InvalidOperationTraitDefinition(String),
    /// A service or resource marked as a trait definition.
    InvalidEntityTraitDefinition {
        /// Smithy shape keyword.
        shape_kind: &'static str,
        /// Shape ID.
        id: String,
    },
    /// An operation's effective mixin trait is not an object.
    InvalidOperationMixin(String),
    /// Missing shape or member in an apply statement.
    UnknownApplyTarget(String),
    /// A trait cannot be added to a prelude definition.
    ImmutablePrelude(String),
    /// Missing or incorrectly typed enumeration value.
    InvalidEnumValue(String, &'static str),
    /// Another member already has this value.
    DuplicateEnumValue(String),
    /// Member index is malformed or outside the positive signed 32-bit range.
    InvalidMemberIndex,
    /// Default node incompatible with the target type.
    InvalidDefaultValue(String),
    /// A correctly typed default violates an effective constraint.
    DefaultConstraint(String, String),
    /// Smithy permits an out-of-range zero default with a migration warning.
    ZeroDefaultOutOfRange(String, String),
    /// An effective trait node violates its definition.
    InvalidTraitValue {
        /// Shape or member receiving the trait.
        target: String,
        /// Absolute trait ID.
        trait_id: String,
        /// Node path and failed constraint.
        reason: String,
    },
    /// Unrecognized structure field in a trait application.
    UnknownTraitField(String, String, String),
    /// A blob default string is not standard Base64.
    InvalidBlobEncoding(String),
    /// A structure member must repeat its target's default or explicitly use null.
    DefaultMismatch(String),
    /// The protocol index selector excludes this shape.
    IndexTarget(String),
    /// Only services can require indexes across their closure.
    IndexedTarget(String),
    /// The indexed trait requires an object value.
    InvalidIndexedValue(String),
    /// Wire indexes must fit a positive unsigned 16-bit integer.
    IndexRange(String),
    /// An indexable member has no wire index.
    MissingIndex(String),
    /// Two members share a wire index.
    DuplicateIndex(String, u16),
    /// Inclusive range of skipped wire indexes.
    IndexGap(String, u16, u16),
    /// Directed conflict declarations between effective traits on one target.
    ConflictingTraits {
        /// Shape or member receiving the conflicting traits.
        target: String,
        /// Sorted pairs of declaring trait and forbidden trait.
        pairs: Vec<(String, String)>,
    },
    /// Incompatible applications to the same target.
    TraitConflict {
        /// Shape or member that received both applications.
        target: String,
        /// Absolute ID of the conflicting trait.
        trait_id: String,
    },
    /// Literal key with incompatible metadata values.
    MetadataConflict(String),
    /// Malformed suppression or severity override metadata.
    InvalidEventRule(String, String),
}

impl DiagnosticKind {
    /// Errors from validators that run alongside HTTP checks in Smithy Java
    /// 1.75.1 (`ValidationUtils.CRITICAL_VALIDATORS`). Treat loader errors and
    /// unknown failures as blocking: effective traits or targets may be missing.
    #[must_use]
    pub fn is_noncritical_validation_error(&self, model: Option<&Model>) -> bool {
        // The same public diagnostics cover both target and semantic checks.
        if let Self::UnitTarget(member) = self {
            return member.split_once('$').is_some_and(|(owner, name)| {
                model
                    .and_then(|m| m.shapes.get(owner))
                    .is_some_and(|shape| !aggregate::is_map_key(shape.keyword(), name))
            });
        }
        if let Self::InvalidRelationship { property, target } = self {
            if *property == "properties" {
                return target == crate::UNIT
                    || model.is_some_and(|m| {
                        matches!(m.shapes.get(target), Some(ResolvedShape::Structure(_)))
                            && m.has_dedicated_io_marker(target)
                            && !m.is_trait(target)
                            && !m.is_mixin(target)
                    });
            }
            return (matches!(*property, "operations" | "collectionOperations")
                || rusty_smithy_ast::Lifecycle::from_keyword(property).is_some())
                && matches!(
                    model.and_then(|m| m.shapes.get(target)),
                    Some(ResolvedShape::Operation(_))
                );
        }
        // Entity checks have already verified the role against the catalog.
        if let Self::UnknownTarget(target) = self {
            return model.is_some()
                && crate::prelude::lookup(target).is_some_and(|s| !s.is_public && !s.is_trait);
        }
        matches!(
            self,
            Self::InvalidRecursion(_)
                | Self::EmptyUnion(_)
                | Self::ReusedOperationIo(_)
                | Self::InvalidResourceField(_)
                | Self::InvalidRename(_)
                | Self::ClosureCollision(..)
                | Self::PrivateTarget(_)
                | Self::PrivateMixin(_)
                | Self::PrivateInheritedTarget { .. }
                | Self::PrivateInheritedOperationError { .. }
                | Self::MissingIndex(_)
                | Self::DuplicateIndex(..)
                | Self::IndexGap(..)
        )
    }
}

impl Diagnostic {
    pub(super) fn blocks_http_checks(&self, model: Option<&Model>) -> bool {
        self.severity() == Severity::Error && !self.kind.is_noncritical_validation_error(model)
    }

    /// Return the severity associated with the category.
    #[must_use]
    pub fn severity(&self) -> Severity {
        match self.kind {
            DiagnosticKind::HttpResponseCodeSemantics(ref event) => event.severity,
            DiagnosticKind::UnknownImport(_)
            | DiagnosticKind::UnknownTraitField(..)
            | DiagnosticKind::DanglingDocumentation
            | DiagnosticKind::ZeroDefaultOutOfRange(..)
            | DiagnosticKind::InvalidBlobEncoding(_) => Severity::Warning,
            DiagnosticKind::UnknownMetadataTarget(_)
            | DiagnosticKind::UnexpectedHttpPayload(_)
            | DiagnosticKind::PrivateResource(_)
            | DiagnosticKind::UnknownTraitValueTarget(_) => Severity::Danger,
            _ => Severity::Error,
        }
    }
}

fn write_selector(f: &mut fmt::Formatter<'_>, id: &str, offset: usize) -> fmt::Result {
    write!(
        f,
        "invalid or unsupported selector for {id} at byte {offset}"
    )
}

fn write_trait_target(
    f: &mut fmt::Formatter<'_>,
    target: &str,
    id: &str,
    selector: &str,
) -> fmt::Result {
    write!(
        f,
        "trait {id} cannot be applied to {target}; expected selector {selector}"
    )
}

impl fmt::Display for DiagnosticKind {
    #[expect(
        clippy::too_many_lines,
        reason = "one exhaustive match for diagnostic messages"
    )]
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::HttpResponseCodeSemantics(event) => event.fmt(f),
            Self::UnexpectedHttpPayload(event) => crate::http::write_event(
                f, UnexpectedPayloadEvent::ID, &event.target, &event.message,
            ),
            Self::InvalidTraitValue {
                target,
                trait_id: id,
                reason,
            } => write!(f, "invalid trait value for {id} on {target}: {reason}"),
            Self::UnknownTraitField(target, id, path) => {
                write!(f, "unknown structure field {path} in {id} on {target}")
            }
            Self::DanglingDocumentation => f.write_str("unattached documentation comment"),
            Self::DuplicateShape(id) => write!(f, "duplicate shape ID {id}"),
            Self::IncompatibleShape(id) => write!(f, "incompatible definitions of {id}"),
            Self::ShapeCaseCollision(id, previous) => {
                write!(f, "case-insensitive shape ID collision: {id} and {previous}")
            }
            Self::ConflictingImports(id, previous) => {
                write!(f, "import {id} conflicts with earlier import {previous}")
            }
            Self::ImportCollision(id, import) => {
                write!(f, "declaration {id} conflicts with import {import}")
            }
            Self::MemberImport(id) => write!(f, "cannot import member {id}"),
            Self::UnknownImport(id) => write!(f, "unknown import {id}"),
            Self::UnknownTarget(id) => write!(f, "unknown target {id}"),
            Self::InvalidRelationship { property, target } => write!(f, "invalid {property} target {target}"),
            Self::InvalidRename(id) => write!(f, "invalid service rename for {id}"),
            Self::ClosureCollision(a, b) => write!(f, "service closure collision between {a} and {b}"),
            Self::ResourceCycle(id) => write!(f, "resource containment cycle through {id}"),
            Self::MultipleBindings(id) => write!(f, "multiple bindings for {id}"),
            Self::InvalidResourceField(name) => write!(f, "invalid resource field {name}"),
            Self::PrivateResource(id) => write!(f, "cannot bind private resource {id}"),
            Self::MissingElision(name) => write!(f, "no target for elided member ${name}"),
            Self::NestedElision => f.write_str("cannot elide an inline collection element"),
            Self::ConflictingElision { member, first, second } => write!(f, "conflicting targets for ${member}: {first} and {second}"),
            Self::PrivateTarget(id) => write!(f, "cannot target private shape {id} across namespaces"),
            Self::InvalidMemberTarget(id) => write!(
                f,
                "service, resource, operation or dedicated input/output {id} cannot be a member target"
            ),
            Self::InvalidOperationTarget { property, target } => {
                write!(f, "invalid operation {property} target {target}")
            }
            Self::ReusedOperationIo(id) => {
                write!(f, "dedicated operation input/output {id} cannot be shared")
            }
            Self::TraitTarget(id) => write!(f, "trait definition {id} cannot be a member target"),
            Self::InlineDepthExceeded => write!(f, "inline collection nesting exceeds 3 levels"),
            Self::MissingMember(id) => write!(f, "missing member {id}"),
            Self::UnexpectedMember(id) => write!(f, "unexpected member {id}"),
            Self::EmptyUnion(id) => write!(f, "union {id} requires at least one member"),
            Self::EmptyEnum(id) => write!(f, "expected enum member in {id}"),
            Self::InvalidEnumTarget(id) => write!(f, "expected {} target for {id}", crate::UNIT),
            Self::DuplicateOperationProperty(property) => {
                write!(f, "duplicate operation property {property}")
            }
            Self::DuplicateOperationError { operation, target } => {
                write!(f, "duplicate error {target} on operation {operation}")
            }
            Self::UnexpectedEnumValue(id) => write!(f, "enum value syntax cannot apply to {id}"),
            Self::UnexpectedEnumIndex(id) => write!(f, "member index shorthand cannot apply to {id}"),
            Self::InvalidDefaultTarget(id) => write!(f, "smithy.api#default cannot apply to {id}"),
            Self::InvalidEnumValueTarget(id) => write!(f, "{} cannot apply to {id}", crate::ENUM_VALUE),
            Self::InvalidMapKey(id) => write!(f, "map key must target a string, found {id}"),
            Self::UnitTarget(id) => write!(f, "only union members can target smithy.api#Unit: {id}"),
            Self::InvalidRecursion(id) => write!(f, "invalid shape recursion in {id}"),
            Self::MixinCycle(id) => write!(f, "cyclic mixin dependency on {id}"),
            Self::UnstableMixinTargets(id) => write!(f, "cyclic elision and mixin targets are inconsistent at {id}"),
            Self::NotAMixin(id) => write!(f, "{id} is not a mixin"),
            Self::InvalidMixinTrait { target, reason } => {
                write!(f, "invalid @mixin on {target}: {reason}")
            }
            Self::MixinKind(id) => write!(f, "incompatible mixin type for {id}"),
            Self::MixinConflict(id) => write!(f, "conflicting mixin member {id}"),
            Self::MemberCaseConflict(id, earlier) => {
                write!(f, "case-insensitive member ID collision: {id} conflicts with {earlier}")
            }
            Self::PrivateMixin(id) => {
                write!(f, "private mixin {id} cannot be used outside its namespace")
            }
            Self::PrivateInheritedTarget { member, target } => {
                write!(f, "{member} cannot target private shape {target} outside its namespace")
            }
            Self::PrivateInheritedOperationError { operation, target } => {
                write!(f, "{operation} cannot inherit private error {target} outside its namespace")
            }
            Self::MixinTarget(id) => write!(f, "mixin {id} cannot be a relationship target"),
            Self::MixinResource(id) => write!(f, "resource mixin {id} cannot define properties"),
            Self::UnknownMetadataTarget(id) => write!(f, "unknown metadata target {id}"),
            Self::UnknownTraitValueTarget(id) => write!(f, "unknown trait value target {id}"),
            Self::DuplicateTraitObjectKey(key) => write!(f, "duplicate trait object key {key:?}"),
            Self::NodeDepthExceeded => write!(
                f,
                "node nesting exceeds {} containers",
                rusty_smithy_ast::MAX_NODE_DEPTH
            ),
            Self::UnknownTrait(id) => write!(f, "unknown trait {id}"),
            Self::NotATrait(id) => write!(f, "{id} is not a trait definition"),
            Self::InvalidTraitSelector { trait_id, offset } => write_selector(f, trait_id, *offset),
            Self::InvalidTraitTarget {
                target,
                trait_id,
                selector,
            } => write_trait_target(f, target, trait_id, selector),
            Self::MixinTrait(id) => write!(f, "mixin {id} cannot be applied as a trait"),
            Self::InvalidOperationTraitDefinition(id) => {
                write!(f, "{} cannot apply to operation {id}", crate::TRAIT_ID)
            }
            Self::InvalidEntityTraitDefinition { shape_kind, id } => {
                write!(f, "{} cannot apply to {shape_kind} {id}", crate::TRAIT_ID)
            }
            Self::InvalidOperationMixin(id) => {
                write!(f, "expected object for {} on operation {id}", crate::mixins::MIXIN)
            }
            Self::UnknownApplyTarget(id) => write!(f, "unknown apply target {id}"),
            Self::ImmutablePrelude(id) => write!(f, "cannot apply traits to prelude shape {id}"),
            Self::InvalidEnumValue(id, kind) => write!(f, "expected {kind} enum value for {id}"),
            Self::DuplicateEnumValue(id) => write!(f, "duplicate enum value for {id}"),
            Self::InvalidMemberIndex => f.write_str(
                "member index must use decimal digits without leading zeros and be between 1 and 2147483647",
            ),
            Self::IndexTarget(id) => write!(f, "idx cannot target {id}"),
            Self::IndexedTarget(id) => write!(f, "indexed cannot target {id}"),
            Self::InvalidIndexedValue(id) => write!(f, "indexed on {id} must be an object"),
            Self::IndexRange(id) => {
                write!(f, "idx on {id} must be an integer from 1 through 65535")
            }
            Self::MissingIndex(id) => write!(f, "missing idx on {id}"),
            Self::DuplicateIndex(id, value) => write!(f, "duplicate idx {value} on {id}"),
            Self::IndexGap(id, first, last) => {
                write!(f, "missing indexes {first} through {last} before {id}")
            }
            Self::ConflictingTraits { target, pairs } => fmt_conflicting_traits(f, target, pairs),
            Self::TraitConflict { target, trait_id } => {
                write!(f, "conflicting trait {trait_id} on {target}")
            }
            Self::InvalidDefaultValue(id) => write!(f, "invalid default value for {id}"),
            Self::DefaultConstraint(id, reason) | Self::ZeroDefaultOutOfRange(id, reason) => {
                write!(f, "invalid default for {id}: {reason}")
            }
            Self::InvalidBlobEncoding(id) => write!(f, "blob default for {id} should use Base64"),
            Self::DefaultMismatch(id) => {
                write!(f, "{id} must repeat its target's default or use null")
            }
            Self::MetadataConflict(key) => write!(f, "metadata conflict for key `{key}`"),
            Self::InvalidEventRule(key, reason) => write!(f, "invalid metadata `{key}`: {reason}"),
        }
    }
}

fn fmt_conflicting_traits(
    f: &mut fmt::Formatter<'_>,
    target: &str,
    pairs: &[(String, String)],
) -> fmt::Result {
    write!(f, "conflicting traits on {target}")?;
    for (left, right) in pairs {
        write!(f, "; {left} conflicts with {right}")?;
    }
    Ok(())
}

impl From<Diagnostic> for AssemblyError {
    fn from(diagnostic: Diagnostic) -> Self {
        let message = match (&diagnostic.kind, diagnostic.related) {
            (
                DiagnosticKind::MetadataConflict(_) | DiagnosticKind::TraitConflict { .. },
                Some(first),
            ) => format!(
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
