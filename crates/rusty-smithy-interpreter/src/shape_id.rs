//! Resolve a parsed spelling before checking eligibility in its use site.

use std::collections::{BTreeMap, HashMap, hash_map::Entry};

use rusty_smithy_ast::SpannedText;

use crate::{Declarations, ImportBinding, RootKind, prelude};

// Keep this index separate from exact resolution. Callers check exact duplicates.
pub(super) fn root_case_collision(id: &str, ids: &mut HashMap<String, String>) -> Option<String> {
    let folded = id.to_ascii_lowercase();
    if let Some(shape) = folded
        .strip_prefix("smithy.api#")
        .and_then(prelude::by_name_ignoring_case)
    {
        let builtin = format!("smithy.api#{}", shape.name);
        return (builtin != id).then_some(builtin);
    }
    match ids.entry(folded) {
        Entry::Occupied(entry) => Some(entry.get().clone()),
        Entry::Vacant(entry) => {
            let _ = entry.insert(id.to_owned());
            None
        }
    }
}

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

    fn exists(&self, declarations: &Declarations<'_>, scope: Scope<'_>) -> bool {
        if let Some(declaration) = declarations.get(self.root) {
            return self.member.is_none_or(|name| {
                declaration.inherited.contains(name)
                    || declaration
                        .shape
                        .kind
                        .members()
                        .iter()
                        .any(|member| member.name.value == name)
            });
        }
        prelude::lookup(self.root).is_some_and(|shape| {
            let is_visible = match scope {
                Scope::Metadata => shape.is_public,
                Scope::File { namespace, .. } => shape.root_kind_from(namespace).is_some(),
            };
            is_visible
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
    if let Some(declaration) = declarations.get(&local) {
        return (
            local,
            Some(RootKind::of_declaration(declaration.shape)),
            None,
        );
    }
    if let Some(kind) = prelude::by_name(root).and_then(|shape| shape.root_kind_from(namespace)) {
        return (format!("smithy.api#{root}"), Some(kind), None);
    }
    (local, None, None)
}

pub(super) fn resolve<'a>(
    value: &str,
    scope: Scope<'a>,
    declarations: &Declarations<'_>,
) -> (String, bool, Option<&'a SpannedText>) {
    let Scope::File { namespace, imports } = scope else {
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
    let (mut root, kind, import) = resolve_relative_root(id.root, namespace, imports, declarations);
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
