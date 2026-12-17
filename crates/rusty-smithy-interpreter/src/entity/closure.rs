use std::collections::{BTreeMap, BTreeSet};

use super::{Report, ResolvedService};
use crate::{DiagnosticKind, Model, ResolvedShape, UNIT, prelude};

impl Model {
    // Enter/leave frames keep deep containment independent of the call stack.
    pub(super) fn check_containment<E>(&self, report: &mut Report<'_, E>) -> Result<(), E> {
        let mut active = BTreeSet::new();
        let mut done = BTreeSet::new();
        let mut children = BTreeSet::new();
        let mut shared = false;
        let mut branches = false;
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
                branches |= resource.resources.len() > 1;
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
        // After checking cycles, two paths from one root require both a fork and a join.
        if shared && branches {
            for root in done.difference(&children) {
                let mut seen = BTreeSet::new();
                let mut pending = vec![*root];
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
    pub(crate) fn service_closure<'a>(
        &'a self,
        root: &'a str,
        alternatives: &BTreeMap<&str, Vec<super::EntityRef<'a>>>,
    ) -> BTreeSet<&'a str> {
        let mut seen = BTreeSet::new();
        let mut pending = vec![root];
        while let Some(id) = pending.pop() {
            if id.is_empty() || !seen.insert(id) {
                continue;
            }
            let Some(shape) = self.shapes.get(id) else {
                continue;
            };
            if let Some(entity) = shape.entity() {
                for definition in
                    std::iter::once(&entity).chain(alternatives.get(id).into_iter().flatten())
                {
                    pending.extend(
                        definition
                            .relationships()
                            .into_iter()
                            .map(|(_, target)| target),
                    );
                }
            } else if let ResolvedShape::Operation(op) = shape {
                pending.extend(op.errors.iter().map(String::as_str));
                pending.extend(
                    [op.input.as_str(), op.output.as_str()]
                        .into_iter()
                        .filter(|id| *id != UNIT),
                );
            } else if !matches!(shape, ResolvedShape::Enum(..)) {
                pending.extend(shape.members().iter().map(|member| member.target.as_str()));
            }
        }
        seen
    }

    pub(super) fn check_service<E>(
        &self,
        root: &str,
        service: &ResolvedService,
        report: &mut Report<'_, E>,
    ) -> Result<(), E> {
        let seen = self.service_closure(root, &BTreeMap::new());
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
        let kind = |id: &str| match self.shapes.get(id) {
            Some(ResolvedShape::Simple(ty)) => Some(ty.keyword()),
            None => prelude::lookup(id)
                .filter(|s| s.traits == "{}")
                .map(|s| s.kind),
            _ => None,
        };
        let mut visited = BTreeSet::new();
        while visited.insert((left, right)) {
            if self.traits.get(left) != self.traits.get(right) {
                return false;
            }
            match (self.shapes.get(left), self.shapes.get(right)) {
                (Some(ResolvedShape::List(a)), Some(ResolvedShape::List(b))) => {
                    if self.traits.get(&format!("{left}$member"))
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
                _ => return kind(left).is_some() && kind(left) == kind(right),
            }
        }
        false
    }
}

fn local_name(id: &str) -> &str {
    id.split_once('#').map_or(id, |(_, name)| name)
}
