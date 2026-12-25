//! Offline Smithy 2.0 prelude. See `prelude/README.md` for provenance.

use std::collections::HashMap;
use std::sync::LazyLock;

use super::RootKind;
use serde_json::{Value, json};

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
    /// JSON object keyed by absolute trait ID, excluding synthetic traits.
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

pub(super) static SHAPES: &[Shape] = include!("../prelude/catalog.in");

/// Return the Smithy JSON AST `shapes` object for the complete pinned prelude.
///
/// # Errors
/// Returns an error if the catalog contains invalid trait JSON.
pub fn json_shapes() -> Result<Value, String> {
    let mut shapes = json!({});
    for shape in SHAPES {
        let mut definition = json!({"type": shape.kind});
        let members = match shape.kind {
            "structure" | "union" | "enum" | "intEnum" => {
                definition["members"] = json!({});
                &mut definition["members"]
            }
            _ => &mut definition,
        };
        for member in shape.members {
            let mut reference = json!({"target": member.target});
            add_traits(&mut reference, member.traits)?;
            members[member.name] = reference;
        }
        add_traits(&mut definition, shape.traits)?;
        shapes[format!("smithy.api#{}", shape.name)] = definition;
    }
    Ok(shapes)
}

fn add_traits(node: &mut Value, traits: &str) -> Result<(), String> {
    if traits != "{}" {
        node["traits"] = serde_json::from_str(traits).map_err(|error| error.to_string())?;
    }
    Ok(())
}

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
    static INDEX: LazyLock<HashMap<&str, &Shape>> =
        LazyLock::new(|| SHAPES.iter().map(|shape| (shape.name, shape)).collect());
    INDEX.get(name).copied()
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

#[cfg(test)]
mod tests {
    use super::{json, json_shapes};

    #[test]
    fn json_shapes_preserves_pinned_prelude_member_layout_and_traits() {
        let shapes = json_shapes().unwrap();
        assert_eq!(shapes.as_object().unwrap().len(), 145);
        assert_eq!(
            shapes["smithy.api#BigDecimal"],
            json!({"type":"bigDecimal"})
        );
        assert_eq!(shapes["smithy.api#Unit"]["members"], json!({}));
        let target = json!({"target":"smithy.api#NonEmptyString"});
        assert_eq!(shapes["smithy.api#NonEmptyStringList"]["member"], target);
        assert_eq!(shapes["smithy.api#NonEmptyStringMap"]["key"], target);
        let locations = &shapes["smithy.api#HttpApiKeyLocations"];
        assert_eq!(locations["traits"], json!({"smithy.api#private":{}}));
        assert_eq!(
            locations["members"]["HEADER"],
            json!({"target":"smithy.api#Unit","traits":{"smithy.api#enumValue":"header"}})
        );
    }
}
