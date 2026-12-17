//! Offline Smithy 2.0 prelude. See `prelude/README.md` for provenance.

use super::RootKind;
use crate::MetadataValue;

/// A root definition, including private schema dependencies.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    /// Case-sensitive name in `smithy.api`.
    pub name: &'static str,
    /// Smithy shape kind in IDL spelling.
    pub kind: &'static str,
    /// Whether the definition is visible outside the prelude.
    pub is_public: bool,
    /// Whether the shape defines a trait.
    pub is_trait: bool,
    /// JSON object keyed by absolute trait ID, excluding docs and synthetic traits.
    pub traits: &'static str,
    /// Members in declaration order.
    pub members: &'static [Member],
}

impl Shape {
    // These are the only nonempty trait sets on public prelude scalars.
    pub(super) fn primitive_default(self) -> Option<MetadataValue> {
        match self.traits {
            r#"{"smithy.api#default":false}"# => Some(MetadataValue::Boolean(false)),
            r#"{"smithy.api#default":0}"# => Some(MetadataValue::Number("0".into())),
            _ => None,
        }
    }

    pub(super) fn root_kind_from(&self, namespace: &str) -> Option<RootKind> {
        if !self.is_public && namespace != "smithy.api" {
            return None;
        }
        Some(if self.is_trait {
            RootKind::Trait
        } else {
            RootKind::Data
        })
    }
}

/// A member of a prelude definition.
#[derive(Clone, Copy, Debug)]
pub struct Member {
    /// Name after the `$` separator.
    pub name: &'static str,
    /// Absolute target ID, possibly private.
    pub target: &'static str,
    /// Applied traits in the same format as [`Shape::traits`].
    pub traits: &'static str,
}

pub(super) static SHAPES: &[Shape] = include!("../prelude/catalog.in");

/// Look up an absolute root ID without applying visibility rules.
#[must_use]
pub fn lookup(id: &str) -> Option<&'static Shape> {
    by_name(id.strip_prefix("smithy.api#")?)
}

/// Whether a declaration's absolute root ID conflicts with any prelude shape.
///
/// Declaration conflicts compare both namespace and name case-insensitively,
/// including for private prelude shapes.
#[must_use]
pub fn is_reserved_declaration(id: &str) -> bool {
    reserved_declaration(id).is_some()
}

pub(super) fn by_name(name: &str) -> Option<&'static Shape> {
    let index = SHAPES
        .binary_search_by_key(&name, |shape| shape.name)
        .ok()?;
    SHAPES.get(index)
}

pub(super) fn reserved_declaration(id: &str) -> Option<&'static Shape> {
    let (namespace, name) = id.split_once('#')?;
    if !namespace.eq_ignore_ascii_case("smithy.api") {
        return None;
    }
    SHAPES
        .iter()
        .find(|shape| shape.name.eq_ignore_ascii_case(name))
}

/// Whether a prelude root can be used as a data target from the given namespace.
#[must_use]
pub fn is_member_target_from(id: &str, namespace: &str) -> bool {
    member_target_from(id, namespace).is_some()
}

pub(super) fn member_target_from(id: &str, namespace: &str) -> Option<&'static Shape> {
    lookup(id).filter(|shape| matches!(shape.root_kind_from(namespace), Some(RootKind::Data)))
}
