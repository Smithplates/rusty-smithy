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

pub(super) struct ShapeId<'a> {
    root: &'a str,
    member: Option<&'a str>,
}

impl<'a> ShapeId<'a> {
    pub(super) fn split(id: &'a str) -> Self {
        let (root, member) = id
            .split_once('$')
            .map_or((id, None), |(root, name)| (root, Some(name)));
        Self { root, member }
    }

    pub(super) fn resolve<'s>(
        &self,
        scope: Scope<'s>,
        declarations: &Declarations<'_>,
    ) -> (String, Option<&'s ImportBinding<'s>>) {
        let (mut id, binding) = self.resolve_root(scope, declarations);
        if let Some(member) = self.member {
            id.push('$');
            id.push_str(member);
        }
        (id, binding)
    }

    fn resolve_root<'s>(
        &self,
        scope: Scope<'s>,
        declarations: &Declarations<'_>,
    ) -> (String, Option<&'s ImportBinding<'s>>) {
        if self.root.contains('#') {
            return (self.root.to_owned(), None);
        }
        if let Scope::File { namespace, imports } = scope {
            if let Some(import) = imports.get(self.root) {
                return (import.target.value.clone(), Some(import));
            }
            let local = format!("{namespace}#{}", self.root);
            if declarations.contains_key(&local)
                || !prelude::by_name(self.root).is_some_and(|shape| shape.is_public)
            {
                return (local, None);
            }
        }
        (format!("smithy.api#{}", self.root), None)
    }

    pub(super) fn exists(
        &self,
        declarations: &Declarations<'_>,
        is_visible: impl FnOnce(&prelude::Shape) -> bool,
    ) -> bool {
        if let Some((_, shape)) = declarations.get(self.root) {
            return self.member.is_none_or(|name| {
                matches!(
                    &shape.kind, ShapeKind::Structure { members, .. }
                        if members.iter().any(|member| member.name.value == name)
                )
            });
        }
        prelude::lookup(self.root).is_some_and(|shape| {
            is_visible(shape)
                && self
                    .member
                    .is_none_or(|name| shape.members.iter().any(|member| member.name == name))
        })
    }
}
