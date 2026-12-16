//! Offline Smithy 2.0 prelude. See `prelude/README.md` for provenance.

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

static SHAPES: &[Shape] = include!("../prelude/catalog.in");

/// Look up an absolute root ID without applying visibility rules.
#[must_use]
pub fn lookup(id: &str) -> Option<&'static Shape> {
    by_name(id.strip_prefix("smithy.api#")?)
}

pub(super) fn by_name(name: &str) -> Option<&'static Shape> {
    let index = SHAPES
        .binary_search_by_key(&name, |shape| shape.name)
        .ok()?;
    SHAPES.get(index)
}

/// Whether a prelude root can be used as a data target in this subset.
#[must_use]
pub fn is_member_target(id: &str) -> bool {
    lookup(id).is_some_and(|shape| shape.is_public && !shape.is_trait)
}

pub(super) fn has_public_id(id: &str) -> bool {
    let Some((root, member)) = id.split_once('$') else {
        return lookup(id).is_some_and(|shape| shape.is_public);
    };
    lookup(root).is_some_and(|shape| {
        shape.is_public
            && shape
                .members
                .iter()
                .any(|candidate| candidate.name == member)
    })
}
