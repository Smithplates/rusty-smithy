use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

use rusty_smithy_ast::{SimpleType, Target};

use crate::shape_id::root_case_collision;
use crate::{
    Diagnostic, DiagnosticKind, Emit, IndexedShape, Model, ResolvedShape, SourceRange, UNIT,
    member_traits, prelude,
};

use crate::defaults::ID as DEFAULT;
const REQUIRED: &str = "smithy.api#required";

impl Model {
    /// Check aggregate constraints after checking exact name uniqueness, resolving
    /// targets and rejecting reserved declarations with [`prelude::is_reserved_declaration`].
    ///
    /// # Errors
    /// Returns the first case-only user ID collision, invalid member set, target
    /// type, default target or recursive definition.
    pub fn validate_aggregates(&self) -> Result<(), DiagnosticKind> {
        let mut folded_ids = HashMap::new();
        for id in self.shapes.keys() {
            if let Some(previous) = root_case_collision(id, &mut folded_ids) {
                return Err(DiagnosticKind::ShapeCaseCollision(id.clone(), previous));
            }
            if let Some((_, kind)) = self.aggregate_errors(id, &[]).into_iter().next() {
                return Err(kind);
            }
        }
        if let Some(id) = self.invalid_recursions().first() {
            return Err(DiagnosticKind::InvalidRecursion((*id).to_owned()));
        }
        Ok(())
    }

    pub(super) fn check_aggregates<E>(
        &self,
        ordered: &[IndexedShape<'_>],
        default_locations: &BTreeMap<String, SourceRange>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let recursive = self.invalid_recursions();
        for &IndexedShape {
            id,
            source,
            shape,
            ref rejected_members,
        } in ordered
        {
            if matches!(
                shape.kind,
                rusty_smithy_ast::ShapeKind::Simple(_)
                    | rusty_smithy_ast::ShapeKind::Operation { .. }
            ) {
                continue;
            }
            let name = &shape.name.span;
            for (index, kind) in self.aggregate_errors(id, rejected_members) {
                let related = match &kind {
                    DiagnosticKind::InvalidDefaultTarget(target) => {
                        default_locations.get(target).cloned()
                    }
                    _ => None,
                };
                let span = index
                    .and_then(|i| shape.kind.members().get(i))
                    .map_or(name, |member| match (&kind, &member.target) {
                        (
                            DiagnosticKind::UnexpectedMember(_)
                            | DiagnosticKind::MemberCaseCollision(_)
                            | DiagnosticKind::InvalidDefaultTarget(_),
                            _,
                        )
                        | (_, Target::EnumValue(_)) => &member.name.span,
                        (_, Target::Absolute(text) | Target::Relative(text)) => &text.span,
                    });
                emit(Diagnostic {
                    kind,
                    primary: SourceRange::new(source, span),
                    related,
                })?;
            }
            if recursive.contains(id) {
                emit(Diagnostic {
                    kind: DiagnosticKind::InvalidRecursion(id.to_owned()),
                    primary: SourceRange::new(source, name),
                    related: None,
                })?;
            }
        }
        Ok(())
    }

    fn aggregate_errors(
        &self,
        id: &str,
        rejected_members: &[usize],
    ) -> Vec<(Option<usize>, DiagnosticKind)> {
        let shape = &self.shapes[id];
        let namespace = id.split_once('#').map_or("", |(namespace, _)| namespace);
        let mut errors = Vec::new();
        if matches!(shape, ResolvedShape::Structure(_) | ResolvedShape::Union(_))
            && self
                .traits
                .get(id)
                .is_some_and(|traits| traits.contains_key(DEFAULT))
        {
            errors.push((None, DiagnosticKind::InvalidDefaultTarget(id.to_owned())));
        }
        let required: &[&str] = match shape {
            ResolvedShape::List(_) => &["member"],
            ResolvedShape::Map(_) => &["key", "value"],
            ResolvedShape::Union(members) if members.is_empty() => {
                errors.push((None, DiagnosticKind::EmptyUnion(id.to_owned())));
                return errors;
            }
            ResolvedShape::Enum(_, members) if members.is_empty() => {
                errors.push((None, DiagnosticKind::EmptyEnum(id.to_owned())));
                return errors;
            }
            _ => &[],
        };
        let is_enum = matches!(shape, ResolvedShape::Enum(..));
        let mut names = HashSet::new();
        let mut reported_enum_defaults = HashSet::new();
        for (i, (member, traits)) in self.members_with_traits(id, shape).enumerate() {
            let target = &member.target;
            let name = member.name.as_str();
            if is_enum && target != UNIT {
                errors.push((
                    Some(i),
                    DiagnosticKind::InvalidEnumTarget(format!("{id}${name}")),
                ));
            }
            if !names.insert(name.to_ascii_lowercase()) {
                errors.push((
                    Some(i),
                    DiagnosticKind::MemberCaseCollision(format!("{id}${name}")),
                ));
                if !is_enum {
                    continue;
                }
            }
            let kind = if !required.is_empty() && !required.contains(&name) {
                DiagnosticKind::UnexpectedMember(format!("{id}${name}"))
            } else if target == UNIT && !is_enum && !matches!(shape, ResolvedShape::Union(_)) {
                DiagnosticKind::UnitTarget(format!("{id}${name}"))
            } else if matches!(shape, ResolvedShape::Map(_))
                && name == "key"
                && self.is_non_string_target(namespace, target)
            {
                DiagnosticKind::InvalidMapKey(target.clone())
            } else if traits.is_some_and(|traits| traits.contains_key(DEFAULT))
                && (!matches!(shape, ResolvedShape::Structure(_))
                    || rejected_members.binary_search(&i).is_err()
                        && self.is_invalid_structure_default_target(namespace, target))
                && (!is_enum || reported_enum_defaults.insert(name))
            {
                DiagnosticKind::InvalidDefaultTarget(format!("{id}${name}"))
            } else {
                continue;
            };
            errors.push((Some(i), kind));
        }
        for name in required {
            if !shape.members().iter().any(|member| member.name == *name) {
                errors.push((None, DiagnosticKind::MissingMember(format!("{id}${name}"))));
            }
        }
        errors
    }

    fn user_data_target(&self, target: &str) -> Option<&ResolvedShape> {
        self.shapes
            .get(target)
            .filter(|_| !self.is_trait(target) && !self.is_operation_or_io(target))
    }

    // Leave unresolved and forbidden targets to the resolution diagnostic.
    fn member_target_kind(&self, namespace: &str, target: &str) -> Option<&'static str> {
        self.user_data_target(target)
            .map(ResolvedShape::keyword)
            .or_else(|| prelude::member_target_from(target, namespace).map(|shape| shape.kind))
    }

    pub(super) fn is_invalid_structure_default_target(
        &self,
        namespace: &str,
        target: &str,
    ) -> bool {
        self.member_target_kind(namespace, target)
            .is_some_and(|kind| {
                !matches!(kind, "list" | "map" | "enum" | "intEnum")
                    && SimpleType::from_keyword(kind).is_none()
            })
    }

    fn is_non_string_target(&self, namespace: &str, target: &str) -> bool {
        self.member_target_kind(namespace, target)
            .is_some_and(|kind| !matches!(kind, "string" | "enum"))
    }

    fn invalid_recursions(&self) -> BTreeSet<&str> {
        let mut collections = HashMap::new();
        for (id, shape) in &self.shapes {
            let name = match shape {
                ResolvedShape::List(_) => "member",
                ResolvedShape::Map(_) => "value",
                _ => continue,
            };
            if let Some(field) = shape.members().iter().find(|m| m.name == name).filter(|m| {
                matches!(
                    self.user_data_target(&m.target),
                    Some(ResolvedShape::List(_) | ResolvedShape::Map(_))
                )
            }) {
                let _ = collections.insert(id.as_str(), field.target.as_str());
            }
        }

        // Each collection has one outgoing value edge. Remove each path once,
        // reporting only its cyclic suffix, never a chain leading into a cycle.
        let mut invalid = self.unterminated_aggregates();
        let mut path = Vec::new();
        for start in self.shapes.keys() {
            let mut id = start.as_str();
            path.clear();
            while let Some(next) = collections.remove(id) {
                path.push(id);
                id = next;
            }
            if let Some(first) = path.iter().position(|&step| step == id) {
                invalid.extend(&path[first..]);
            }
        }
        invalid
    }

    fn unterminated_aggregates(&self) -> BTreeSet<&str> {
        let mut parents: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut remaining = HashMap::new();
        let mut terminating = Vec::new();
        for (id, shape) in &self.shapes {
            let id = id.as_str();
            let is_union = match shape {
                ResolvedShape::Union(members) if members.is_empty() => {
                    // Already invalid on its own; it cannot introduce a recursion edge.
                    terminating.push(id);
                    continue;
                }
                ResolvedShape::Union(_) => true,
                ResolvedShape::Structure(_) => false,
                _ => continue,
            };
            let mut needed = usize::from(is_union);
            for member in shape.members() {
                if !is_union
                    && !member_traits(&self.traits, id, &member.name)
                        .is_some_and(|traits| traits.contains_key(REQUIRED))
                {
                    continue;
                }
                let target = member.target.as_str();
                if matches!(
                    self.user_data_target(target),
                    Some(ResolvedShape::Structure(_) | ResolvedShape::Union(_))
                ) {
                    parents.entry(target).or_default().push(id);
                    needed += usize::from(!is_union);
                } else if is_union {
                    needed = 0;
                    break;
                }
            }
            if needed == 0 {
                terminating.push(id);
            } else {
                let _ = remaining.insert(id, needed);
            }
        }
        // A union needs one terminating alternative; a structure needs all required targets.
        while let Some(target) = terminating.pop() {
            for parent in parents.remove(target).into_iter().flatten() {
                if let Some(needed) = remaining.get_mut(parent) {
                    *needed -= 1;
                    if *needed == 0 {
                        let _ = remaining.remove(parent);
                        terminating.push(parent);
                    }
                }
            }
        }
        parents.retain(|target, dependents| {
            dependents.retain(|id| remaining.contains_key(id));
            remaining.contains_key(target) && !dependents.is_empty()
        });
        cyclic_aggregates(&parents)
    }
}

fn cyclic_aggregates<'a>(parents: &HashMap<&'a str, Vec<&'a str>>) -> BTreeSet<&'a str> {
    // Finishing order over dependency edges, then reverse traversal to isolate
    // strongly connected components. Acyclic dependents also fail to terminate.
    let mut seen = HashSet::new();
    let mut finished = Vec::new();
    let mut stack = Vec::new();
    let mut targets: HashMap<&str, Vec<&str>> = HashMap::new();
    for &start in parents.keys() {
        stack.push((start, false));
        while let Some((id, exiting)) = stack.pop() {
            if exiting {
                finished.push(id);
            } else if seen.insert(id) {
                let _ = targets.entry(id).or_default();
                stack.push((id, true));
                for &parent in parents.get(id).into_iter().flatten() {
                    targets.entry(parent).or_default().push(id);
                    stack.push((parent, false));
                }
            }
        }
    }

    let mut cyclic = BTreeSet::new();
    let mut pending = Vec::new();
    let mut component = Vec::new();
    for root in finished.into_iter().rev() {
        pending.push(root);
        while let Some(id) = pending.pop() {
            if let Some(edges) = targets.remove(id) {
                component.push(id);
                pending.extend(edges);
            }
        }
        if component.len() > 1 || parents.get(root).is_some_and(|edges| edges.contains(&root)) {
            cyclic.extend(&component);
        }
        component.clear();
    }
    cyclic
}
