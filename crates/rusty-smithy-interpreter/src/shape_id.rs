//! Resolve a parsed spelling before checking eligibility in its use site.

use std::collections::BTreeMap;

use rusty_smithy_ast::ShapeKind;

use crate::{Declarations, ImportBinding, prelude};

#[derive(Clone, Copy)]
pub(super) enum Scope<'a> {
    Metadata,
    File {
        namespace: &'a str,
        imports: &'a BTreeMap<&'a str, ImportBinding<'a>>,
    },
}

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

pub(super) fn resolve_root<'s>(
    root: &str,
    scope: Scope<'s>,
    declarations: &Declarations<'_>,
) -> (String, Option<&'s ImportBinding<'s>>) {
    match scope {
        Scope::Metadata if root.contains('#') => return (root.to_owned(), None),
        Scope::File { namespace, imports } => {
            if let Some(import) = imports.get(root) {
                return (import.target.value.clone(), Some(import));
            }
            let local = format!("{namespace}#{root}");
            if declarations.contains_key(&local)
                || !prelude::by_name(root).is_some_and(|shape| shape.is_public)
            {
                return (local, None);
            }
        }
        Scope::Metadata => {}
    }
    (format!("smithy.api#{root}"), None)
}

pub(super) fn resolve_metadata(value: &str, declarations: &Declarations<'_>) -> (String, bool) {
    let ShapeId { root, member } = ShapeId::split(value);
    let (mut id, _) = resolve_root(root, Scope::Metadata, declarations);
    let exists = ShapeId { root: &id, member }.exists(declarations);
    if let Some(member) = member {
        id.push('$');
        id.push_str(member);
    }
    (id, exists)
}
