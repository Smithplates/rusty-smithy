//! Resolve a parsed spelling before checking eligibility in its use site.

use std::collections::BTreeMap;

use rusty_smithy_ast::{ShapeKind, SpannedText};

use crate::{Declarations, ImportBinding, RootKind, classify_prelude_root, prelude};

struct ShapeId<'a> {
    root: &'a str,
    member: Option<&'a str>,
}

impl<'a> ShapeId<'a> {
    fn split(id: &'a str) -> Self {
        let (root, member) = id
            .split_once('$')
            .map_or((id, None), |(root, name)| (root, Some(name)));
        Self { root, member }
    }

    fn exists(&self, declarations: &Declarations<'_>) -> bool {
        if let Some((_, shape)) = declarations.get(self.root) {
            return self.member.is_none_or(|name| {
                matches!(
                    &shape.kind, ShapeKind::Structure { members, .. }
                        if members.iter().any(|member| member.name.value == name)
                )
            });
        }
        prelude::lookup(self.root).is_some_and(|shape| {
            shape.is_public
                && self
                    .member
                    .is_none_or(|name| shape.members.iter().any(|member| member.name == name))
        })
    }
}

pub(super) fn resolve_relative_root<'a>(
    root: &str,
    namespace: &str,
    imports: &BTreeMap<&str, ImportBinding<'a>>,
    declarations: &Declarations<'_>,
) -> (String, Option<RootKind>, Option<&'a SpannedText>) {
    if let Some(import) = imports.get(root) {
        return (
            import.target.value.clone(),
            import.kind,
            Some(import.target),
        );
    }
    let local = format!("{namespace}#{root}");
    if declarations.contains_key(&local) {
        return (local, Some(RootKind::Data), None);
    }
    if let Some(kind) =
        prelude::by_name(root).and_then(|shape| classify_prelude_root(shape, namespace))
    {
        return (format!("smithy.api#{root}"), Some(kind), None);
    }
    (local, None, None)
}

pub(super) fn resolve_metadata(value: &str, declarations: &Declarations<'_>) -> (String, bool) {
    let ShapeId { root, member } = ShapeId::split(value);
    let mut id = if root.contains('#') {
        root.to_owned()
    } else {
        format!("smithy.api#{root}")
    };
    let exists = ShapeId { root: &id, member }.exists(declarations);
    if let Some(member) = member {
        id.push('$');
        id.push_str(member);
    }
    (id, exists)
}
