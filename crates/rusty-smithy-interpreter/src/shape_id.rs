//! Resolve a parsed spelling before checking eligibility in its use site.

use std::collections::{BTreeMap, HashMap, HashSet};

use rusty_smithy_ast::SpannedText;
use rusty_smithy_parser::{is_valid_absolute_root_id, is_valid_identifier};

use crate::{Declarations, Model, prelude};

#[derive(Clone, Copy)]
pub(super) enum Scope<'a> {
    Metadata,
    File {
        namespace: &'a str,
        imports: &'a BTreeMap<&'a str, &'a SpannedText>,
    },
}

pub(super) struct ShapeId<'a> {
    root: &'a str,
    pub member: Option<&'a str>,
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
    ) -> (String, Option<&'s SpannedText>) {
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
    ) -> (String, Option<&'s SpannedText>) {
        if self.root.contains('#') {
            return (self.root.to_owned(), None);
        }
        if let Scope::File { namespace, imports } = scope {
            if let Some(&import) = imports.get(self.root) {
                return (import.value.clone(), Some(import));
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

    pub(super) fn exists(&self, declarations: &Declarations<'_>) -> bool {
        if let Some(declaration) = declarations.get(self.root) {
            return self.member.is_none_or(|name| {
                declaration.inherited.contains_key(name)
                    || declaration
                        .shape
                        .kind
                        .members()
                        .iter()
                        .any(|member| member.name.value == name)
            });
        }
        self.prelude_root().is_some_and(|shape| shape.is_public)
    }

    pub(super) fn is_absolute(&self) -> bool {
        is_valid_absolute_root_id(self.root) && self.member.is_none_or(is_valid_identifier)
    }

    pub(super) fn exists_in_model<'m>(
        &self,
        model: &'m Model,
        member_names: &mut HashMap<&'m str, HashSet<&'m str>>,
    ) -> bool {
        if let Some((root, shape)) = model.shapes.get_key_value(self.root) {
            return self.member.is_none_or(|name| {
                member_names
                    .entry(root)
                    .or_insert_with(|| shape.members().iter().map(|m| m.name.as_str()).collect())
                    .contains(name)
            });
        }
        self.prelude_root().is_some()
    }

    fn prelude_root(&self) -> Option<&'static prelude::Shape> {
        prelude::lookup(self.root).filter(|shape| {
            self.member
                .is_none_or(|name| shape.members.iter().any(|member| member.name == name))
        })
    }
}
