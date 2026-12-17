use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_ast::SimpleType;

use super::{Report, ResolvedService};
use crate::{
    DiagnosticKind, Model, ResolvedMember, ResolvedShape, UNIT, aggregate::MemberCaseConflicts,
    metadata, prelude, schema,
};

impl Model {
    // Enter/leave frames keep deep containment independent of the call stack.
    pub(super) fn check_containment<E>(&self, report: &mut Report<'_, E>) -> Result<(), E> {
        let mut active = BTreeSet::new();
        let mut done = BTreeSet::new();
        let mut children = BTreeSet::new();
        let mut shared = false;
        let mut forks = Vec::new();
        for (root, shape) in &self.shapes {
            if !matches!(shape, ResolvedShape::Resource(_)) || done.contains(root) {
                continue;
            }
            let mut stack = vec![(root, false)];
            while let Some((id, leave)) = stack.pop() {
                if leave {
                    let _ = active.remove(id);
                    let _ = done.insert(id);
                    continue;
                }
                let Some(ResolvedShape::Resource(resource)) = self.shapes.get(id) else {
                    continue;
                };
                if done.contains(id) {
                    continue;
                }
                let _ = active.insert(id);
                stack.push((id, true));
                if resource.resources.len() > 1 {
                    forks.push(id);
                }
                for child in &resource.resources {
                    shared |= !children.insert(child);
                    if active.contains(child) {
                        report(
                            id,
                            "resources",
                            child,
                            DiagnosticKind::ResourceCycle(child.clone()),
                        )?;
                    } else {
                        stack.push((child, false));
                    }
                }
            }
        }
        // Duplicate paths start at a fork. Linear ancestors and independent roots
        // sharing a tail need no second walk.
        if shared {
            for fork in forks {
                let mut seen = BTreeSet::new();
                let mut pending = vec![fork];
                while let Some(id) = pending.pop() {
                    if let Some(ResolvedShape::Resource(resource)) = self.shapes.get(id) {
                        for child in &resource.resources {
                            if seen.insert(child) {
                                pending.push(child);
                            } else {
                                report(
                                    id,
                                    "resources",
                                    child,
                                    DiagnosticKind::MultipleBindings(child.clone()),
                                )?;
                            }
                        }
                    }
                }
            }
        }
        Ok(())
    }

    // Follow effective shapes, not mixin declarations or implicit operation Unit.
    // Supplying aggregate conflicts enables checked edges for index validation.
    pub(crate) fn service_closure<'a>(
        &'a self,
        mut pending: Vec<&'a str>,
        case_conflicts: Option<&MemberCaseConflicts<'_>>,
    ) -> BTreeSet<&'a str> {
        let check_targets = case_conflicts.is_some();
        let mut seen = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if id.is_empty() || !seen.insert(id) {
                continue;
            }
            let Some(shape) = self.shapes.get(id) else {
                continue;
            };
            if let Some(entity) = shape.entity() {
                pending.extend(
                    entity
                        .relationships()
                        .into_iter()
                        .filter_map(|(role, target)| {
                            (!check_targets || self.check_relationship(id, role, target).is_ok())
                                .then_some(target)
                        }),
                );
            } else if let ResolvedShape::Operation(op) = shape {
                pending.extend(op.relationships().filter_map(|(role, target)| {
                    ((target != UNIT || role == "errors")
                        && (!check_targets || self.check_operation_target(role, target).is_ok()))
                    .then_some(target)
                }));
            } else if !matches!(shape, ResolvedShape::Enum(..)) {
                let rejected = case_conflicts.and_then(|conflicts| conflicts.get(id));
                pending.extend(
                    shape
                        .members()
                        .iter()
                        .enumerate()
                        .filter(|(index, member)| {
                            !check_targets
                                || (rejected.is_none_or(|positions| !positions.contains(index))
                                    && self.is_closure_member(id, shape, member))
                        })
                        .map(|(_, member)| member.target.as_str()),
                );
            }
        }
        seen
    }

    fn is_closure_member(
        &self,
        id: &str,
        container: &ResolvedShape,
        member: &ResolvedMember,
    ) -> bool {
        if container.is_unexpected_collection_member(&member.name) {
            return false;
        }
        let target = &member.target;
        let Some(shape) = self.shapes.get(target) else {
            // Prelude leaves cannot contribute candidates.
            return false;
        };
        // Dedicated I/O misuse is diagnosed separately from target resolution in Java.
        !(shape.entity().is_some()
            || matches!(shape, ResolvedShape::Operation(_))
            || self.is_trait(target)
            || self.is_mixin(target)
            || (matches!(container, ResolvedShape::Map(_))
                && member.name == "key"
                && self.is_non_string_target(id, target)))
    }

    pub(super) fn check_service<E>(
        &self,
        root: &str,
        service: &ResolvedService,
        report: &mut Report<'_, E>,
    ) -> Result<(), E> {
        // Keep rejected edges when collecting the remaining entity diagnostics.
        let seen = self.service_closure(vec![root], None);
        let mut bindings = BTreeMap::new();
        let mut names = BTreeMap::new();
        for &id in &seen {
            let contextual = service
                .rename
                .get(id)
                .map_or_else(|| local_name(id), String::as_str);
            if let Some(other) = names.insert(contextual.to_ascii_lowercase(), id)
                && (service.rename.contains_key(id)
                    || service.rename.contains_key(other)
                    || !self.compatible(id, other))
            {
                let subject = if service.rename.contains_key(other) {
                    other
                } else {
                    id
                };
                report(
                    root,
                    "rename",
                    subject,
                    DiagnosticKind::ClosureCollision(id.into(), other.into()),
                )?;
            }
            let Some(shape) = self.shapes.get(id) else {
                continue;
            };
            if let Some(entity) = shape.entity() {
                for (role, target) in entity.relationships() {
                    if matches!(
                        self.shapes.get(target),
                        Some(ResolvedShape::Operation(_) | ResolvedShape::Resource(_))
                    ) && bindings
                        .insert(target, id)
                        .is_some_and(|previous| previous != id)
                    {
                        report(
                            id,
                            role,
                            target,
                            DiagnosticKind::MultipleBindings(target.into()),
                        )?;
                    }
                }
            }
        }
        for (id, name) in &service.rename {
            if !seen.contains(id.as_str())
                || name == local_name(id)
                || matches!(
                    self.shapes.get(id),
                    Some(ResolvedShape::Operation(_) | ResolvedShape::Resource(_))
                )
            {
                report(
                    root,
                    "rename",
                    id,
                    DiagnosticKind::InvalidRename(id.clone()),
                )?;
            }
        }
        Ok(())
    }

    // Only simple shapes and lists of compatible shapes get the name exception.
    fn compatible<'a>(&'a self, mut left: &'a str, mut right: &'a str) -> bool {
        let mut visited = BTreeSet::new();
        while visited.insert((left, right)) {
            match (self.shapes.get(left), self.shapes.get(right)) {
                (Some(ResolvedShape::List(a)), Some(ResolvedShape::List(b))) => {
                    if self.traits.get(left) != self.traits.get(right)
                        || self.traits.get(&format!("{left}$member"))
                            != self.traits.get(&format!("{right}$member"))
                    {
                        return false;
                    }
                    let (Some(a), Some(b)) = (a.first(), b.first()) else {
                        return false;
                    };
                    left = &a.target;
                    right = &b.target;
                }
                (Some(ResolvedShape::Simple(a)), Some(ResolvedShape::Simple(b))) => {
                    return a == b && self.traits.get(left) == self.traits.get(right);
                }
                (Some(ResolvedShape::Simple(kind)), None) => {
                    return self.matches_prelude_simple(left, right, kind.keyword());
                }
                (None, Some(ResolvedShape::Simple(kind))) => {
                    return self.matches_prelude_simple(right, left, kind.keyword());
                }
                (None, None) => {
                    return left == right
                        && prelude::lookup(left).is_some_and(|shape| {
                            !shape.is_trait && SimpleType::from_keyword(shape.kind).is_some()
                        });
                }
                _ => return false,
            }
        }
        false
    }

    fn matches_prelude_simple(&self, local: &str, builtin: &str, kind: &str) -> bool {
        if !prelude::lookup(builtin)
            .is_some_and(|shape| shape.is_public && !shape.is_trait && shape.kind == kind)
        {
            return false;
        }
        let Some(expected) = schema::prelude_traits(builtin) else {
            return false;
        };
        self.traits.get(local).map_or_else(
            || expected.is_empty(),
            |actual| {
                actual.len() == expected.len()
                    && expected.iter().all(|(id, value)| {
                        actual
                            .get(id)
                            .is_some_and(|other| metadata::are_equal(other, value))
                    })
            },
        )
    }
}

fn local_name(id: &str) -> &str {
    id.split_once('#').map_or(id, |(_, name)| name)
}
