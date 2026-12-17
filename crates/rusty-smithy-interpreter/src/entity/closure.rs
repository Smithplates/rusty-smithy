use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use rusty_smithy_ast::SimpleType;

use super::{Relationship, Report, ResolvedService};
use crate::{
    DiagnosticKind, Model, ResolvedShape, UNIT, aggregate::MemberCaseConflicts, metadata, prelude,
    schema::prelude_traits,
};

impl Model {
    // Enter/leave frames keep deep containment independent of the call stack.
    pub(crate) fn check_containment<E>(
        &self,
        report: &mut Report<'_, E>,
    ) -> Result<Vec<&String>, E> {
        let mut active = BTreeSet::new();
        let mut done = BTreeSet::new();
        let mut order = Vec::new();
        let mut incoming: BTreeMap<_, Rc<BTreeSet<_>>> = BTreeMap::new();
        for (root, shape) in &self.shapes {
            // Include service forks here so that service closure validation
            // need not report the same resource edges a second time.
            if let ResolvedShape::Service(service) = shape
                && service.resources.len() > 1
            {
                for child in &service.resources {
                    let _ = Rc::make_mut(incoming.entry(child).or_default()).insert(root);
                }
            }
            if !matches!(shape, ResolvedShape::Resource(_)) || done.contains(root) {
                continue;
            }
            let mut stack = vec![(root, false)];
            while let Some((id, leave)) = stack.pop() {
                if leave {
                    let _ = active.remove(id);
                    let _ = done.insert(id);
                    order.push(id);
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
                for child in &resource.resources {
                    if active.contains(child) {
                        report(
                            id,
                            Relationship::new("resources", child),
                            DiagnosticKind::ResourceCycle(child.clone()),
                        )?;
                    } else {
                        stack.push((child, false));
                    }
                }
            }
        }
        // Propagate the outermost forks in parent-first order. Two paths
        // collide only if they share a fork. Linear tails reuse the same set.
        for &id in order.iter().rev() {
            let _ = done.remove(id);
            let ResolvedShape::Resource(resource) = &self.shapes[id] else {
                continue;
            };
            let forks = match incoming.remove(id) {
                Some(forks) => forks,
                None if resource.resources.len() > 1 => Rc::new(BTreeSet::from([id])),
                None => continue,
            };
            for child in &resource.resources {
                // Exclude non-resource targets and already reported back edges.
                if !done.contains(child) {
                    continue;
                }
                let Some(previous) = incoming.get_mut(child) else {
                    drop(incoming.insert(child, Rc::clone(&forks)));
                    continue;
                };
                if !forks.is_disjoint(previous) {
                    report(
                        id,
                        Relationship::new("resources", child),
                        DiagnosticKind::MultipleBindings(child.clone()),
                    )?;
                }
                if !Rc::ptr_eq(previous, &forks) {
                    Rc::make_mut(previous).extend(forks.iter().copied());
                }
            }
        }
        Ok(order)
    }

    // Follow effective shapes, not mixin declarations or implicit operation Unit.
    // Supplying aggregate conflicts enables checked edges for index validation.
    pub(crate) fn service_closure<'a>(
        &'a self,
        mut pending: Vec<&'a str>,
        case_conflicts: Option<&MemberCaseConflicts<'_>>,
        is_unproven: impl Fn(&str) -> bool,
    ) -> BTreeSet<&'a str> {
        let check_targets = case_conflicts.is_some();
        let mut seen = BTreeSet::new();
        while let Some(id) = pending.pop() {
            if id.is_empty() || is_unproven(id) || !seen.insert(id) {
                continue;
            }
            let Some(shape) = self.shapes.get(id) else {
                continue;
            };
            if let Some(entity) = shape.entity() {
                pending.extend(entity.relationships().into_iter().filter_map(|edge| {
                    (!check_targets
                        || self
                            .check_relationship(id, edge.role, edge.target, None)
                            .is_ok())
                    .then_some(edge.target)
                }));
            } else if let ResolvedShape::Operation(op) = shape {
                let is_mixin = check_targets && self.is_mixin(id);
                pending.extend(op.relationships().filter_map(|(role, target)| {
                    ((target != UNIT || role == "errors")
                        && (!check_targets
                            || self
                                .check_operation_target(
                                    crate::mixins::namespace(id),
                                    role,
                                    target,
                                    is_mixin,
                                    None,
                                )
                                .is_ok()))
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
                                    // Prelude leaves cannot contribute candidates.
                                    && self.shapes.contains_key(&member.target)
                                    && self.eligible_member_target_kind(id, shape, member).is_some())
                        })
                        .map(|(_, member)| member.target.as_str()),
                );
            }
        }
        seen
    }

    pub(crate) fn check_service<'a, E>(
        &'a self,
        root: &'a str,
        service: &ResolvedService,
        incomplete: Option<&BTreeSet<String>>,
        reported: &mut BTreeSet<(&'a str, &'a str)>,
        report: &mut Report<'_, E>,
    ) -> Result<(), E> {
        // Keep rejected edges when collecting the remaining entity diagnostics.
        let seen = self.service_closure(vec![root], None, |_| false);
        let mut bindings = BTreeMap::new();
        let mut names = BTreeMap::new();
        let mut truncated = false;
        for &id in &seen {
            truncated |= incomplete.is_some_and(|ids| ids.contains(id));
            let contextual = service
                .rename
                .get(id)
                .map_or_else(|| local_name(id), String::as_str);
            if let Some(other) = names.insert(contextual.to_ascii_lowercase(), id)
                && (service.rename.contains_key(id)
                    || service.rename.contains_key(other)
                    || !self.may_be_compatible(id, other, incomplete))
            {
                let subject = if service.rename.contains_key(other) {
                    other
                } else {
                    id
                };
                report(
                    root,
                    Relationship::new("rename", subject),
                    DiagnosticKind::ClosureCollision(id.into(), other.into()),
                )?;
            }
            let Some(shape) = self.shapes.get(id) else {
                continue;
            };
            if let Some(entity) = shape.entity() {
                for edge in entity.relationships() {
                    let target = edge.target;
                    if matches!(self.shapes.get(target), Some(ResolvedShape::Operation(_)))
                        && bindings
                            .insert(target, id)
                            .is_some_and(|previous| previous != id)
                        && reported.insert((id, target))
                    {
                        report(id, edge, DiagnosticKind::MultipleBindings(target.into()))?;
                    }
                }
            }
        }
        // A witness missing direct or inherited edges cannot prove absence.
        for (id, name) in &service.rename {
            if (!truncated && !seen.contains(id.as_str()))
                || name == local_name(id)
                || matches!(
                    self.shapes.get(id),
                    Some(ResolvedShape::Operation(_) | ResolvedShape::Resource(_))
                )
            {
                report(
                    root,
                    Relationship::new("rename", id),
                    DiagnosticKind::InvalidRename(id.clone()),
                )?;
            }
        }
        Ok(())
    }

    // Only simple shapes and lists of compatible shapes get the name exception.
    fn may_be_compatible<'a>(
        &'a self,
        mut left: &'a str,
        mut right: &'a str,
        incomplete: Option<&BTreeSet<String>>,
    ) -> bool {
        let mut visited = BTreeSet::new();
        while visited.insert((left, right)) {
            // A witness can lose either the shape or a list's member edge.
            // Only a complete comparison can disprove the name exception.
            if incomplete.is_some_and(|ids| ids.contains(left) || ids.contains(right)) {
                return true;
            }
            match (self.shapes.get(left), self.shapes.get(right)) {
                (Some(ResolvedShape::List(a)), Some(ResolvedShape::List(b))) => {
                    if !self.has_equivalent_traits(left, right)
                        || !self.has_equivalent_traits(
                            &format!("{left}$member"),
                            &format!("{right}$member"),
                        )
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
                    return a == b && self.has_equivalent_traits(left, right);
                }
                // Enum members are not shape traits; only lists recurse into members.
                (Some(ResolvedShape::Enum(a, _)), Some(ResolvedShape::Enum(b, _))) => {
                    return a == b && self.has_equivalent_traits(left, right);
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

    fn has_equivalent_traits(&self, left: &str, right: &str) -> bool {
        metadata::compare_objects(self.schema_traits(left), self.schema_traits(right)).is_eq()
    }

    fn matches_prelude_simple(&self, local: &str, builtin: &str, kind: &str) -> bool {
        if !prelude::lookup(builtin)
            .is_some_and(|shape| shape.is_public && !shape.is_trait && shape.kind == kind)
        {
            return false;
        }
        prelude_traits(builtin).is_some_and(|expected| {
            metadata::compare_objects(self.schema_traits(local), expected).is_eq()
        })
    }
}

fn local_name(id: &str) -> &str {
    id.split_once('#').map_or(id, |(_, name)| name)
}
