//! Offline Smithy 2.0 prelude. See `prelude/README.md` for provenance.

use super::RootKind;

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

static SHAPES: &[Shape] = include!("../prelude/catalog.in");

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
    id.split_once('#').is_some_and(|(namespace, name)| {
        namespace.eq_ignore_ascii_case("smithy.api")
            && SHAPES
                .iter()
                .any(|shape| shape.name.eq_ignore_ascii_case(name))
    })
}

pub(super) fn by_name(name: &str) -> Option<&'static Shape> {
    let index = SHAPES
        .binary_search_by_key(&name, |shape| shape.name)
        .ok()?;
    SHAPES.get(index)
}

/// Whether a prelude root can be used as a data target from the given namespace.
#[must_use]
pub fn is_member_target_from(id: &str, namespace: &str) -> bool {
    matches!(
        lookup(id).and_then(|shape| shape.root_kind_from(namespace)),
        Some(RootKind::Data)
    )
}

/// `None` for non-catalog roots; otherwise whether the public ID exists.
pub(super) fn public_id_status(id: &str) -> Option<bool> {
    let (root, member) = id
        .split_once('$')
        .map_or((id, None), |(root, member)| (root, Some(member)));
    lookup(root).map(|shape| {
        shape.is_public
            && member.is_none_or(|member| {
                shape
                    .members
                    .iter()
                    .any(|candidate| candidate.name == member)
            })
    })
}
