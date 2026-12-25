//! Resolve a parsed spelling before checking eligibility in its use site.

use std::collections::{HashMap, hash_map::Entry};

use rusty_smithy_ast::SpannedText;

use crate::{Declarations, FileState, RootKind, prelude};

pub(super) fn is_member_id(id: &str) -> bool {
    id.contains('$')
}

pub(super) fn set_member_id(key: &mut String, root: &str, name: &str) {
    key.clear();
    key.reserve(root.len() + 1 + name.len());
    key.push_str(root);
    key.push('$');
    key.push_str(name);
}

// Keep this index separate from exact resolution. Callers check exact duplicates.
pub(super) fn root_case_collision<'a, T: From<&'a str> + AsRef<str>>(
    id: &'a str,
    ids: &mut HashMap<String, T>,
) -> Option<String> {
    match ids.entry(id.to_ascii_lowercase()) {
        Entry::Occupied(entry) => Some(entry.get().as_ref().to_owned()),
        Entry::Vacant(entry) => {
            let _ = entry.insert(id.into());
            None
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Scope<'a> {
    Metadata,
    File(&'a FileState<'a>),
}

pub(super) struct ShapeId<'a> {
    pub(super) root: &'a str,
    pub(super) member: Option<&'a str>,
}

impl<'a> ShapeId<'a> {
    pub(super) fn split(id: &'a str) -> Self {
        let (root, member) = id
            .split_once('$')
            .map_or((id, None), |(root, name)| (root, Some(name)));
        Self { root, member }
    }

    fn exists(&self, declarations: &Declarations<'_>, scope: Scope<'_>) -> bool {
        if let Some(shape) = prelude::lookup(self.root) {
            let is_visible = match scope {
                Scope::Metadata => shape.is_public,
                Scope::File(file) => shape.root_kind_from(file.namespace).is_some(),
            };
            return is_visible
                && self
                    .member
                    .is_none_or(|name| shape.members.iter().any(|member| member.name == name));
        }
        declarations.get(self.root).is_some_and(|declaration| {
            self.member.is_none_or(|name| {
                declaration.members.contains_key(name) || declaration.inherited.contains(name)
            })
        })
    }
}

pub(super) fn resolve_relative_root<'a>(
    root: &str,
    file: &FileState<'a>,
    declarations: &Declarations<'_>,
) -> (String, Option<RootKind>, Option<&'a SpannedText>) {
    const PRELUDE: &str = "smithy.api";
    let namespace = file.namespace;
    if let Some(import) = file.imports.get(root) {
        return (
            import.target.value.clone(),
            import.kind,
            Some(import.target),
        );
    }
    let mut local = String::with_capacity(namespace.len().max(PRELUDE.len()) + 1 + root.len());
    local.push_str(namespace);
    local.push('#');
    local.push_str(root);
    if let Some(declaration) = declarations.get(&local) {
        return (
            local,
            Some(RootKind::of_declaration(declaration.shape)),
            None,
        );
    }
    // A reduced graph omits edges, not the local names shadowing the prelude.
    if let Some(kind) = prelude::by_name(root).and_then(|shape| shape.root_kind_from(namespace))
        && !file.omitted.contains(&local)
    {
        // Reuse the lookup allocation without retaining arbitrarily long
        // local namespace prefixes on every prelude reference.
        if namespace.len() > 2 * (PRELUDE.len() + 1 + root.len()) {
            return (["smithy.api#", root].concat(), Some(kind), None);
        }
        local.replace_range(..namespace.len(), PRELUDE);
        return (local, Some(kind), None);
    }
    (local, None, None)
}

pub(super) fn resolve<'a>(
    value: &str,
    scope: Scope<'a>,
    declarations: &Declarations<'_>,
) -> (String, bool, Option<&'a SpannedText>) {
    let Scope::File(file) = scope else {
        let id = if value.contains('#') {
            value.to_owned()
        } else {
            ["smithy.api#", value].concat()
        };
        let exists = ShapeId::split(&id).exists(declarations, scope);
        return (id, exists, None);
    };
    let id = ShapeId::split(value);
    if id.root.contains('#') {
        return (value.to_owned(), id.exists(declarations, scope), None);
    }
    let (mut root, kind, import) = resolve_relative_root(id.root, file, declarations);
    let exists = kind.is_some()
        && id.member.is_none_or(|member| {
            ShapeId {
                root: &root,
                member: Some(member),
            }
            .exists(declarations, scope)
        });
    if let Some(member) = id.member {
        root.push('$');
        root.push_str(member);
    }
    (root, exists, import)
}
