use std::cell::OnceCell;
use std::collections::{BTreeSet, HashMap, HashSet};

use rusty_smithy_ast::{EnumKind, Member, Shape, SimpleType, Target};

use crate::{Diagnostic, DiagnosticKind, Emit, Model, ResolvedShape, SourceRange, prelude};

pub(super) enum Origin<'a> {
    Named(NamedOrigin<'a>),
    Inline(&'a Target, &'a std::ops::Range<usize>),
}

pub(super) struct NamedOrigin<'a> {
    shape: &'a Shape,
    mixed_members: OnceCell<HashMap<&'a str, &'a Member>>,
}

impl<'a> NamedOrigin<'a> {
    pub(super) const fn new(shape: &'a Shape) -> Self {
        Self {
            shape,
            mixed_members: OnceCell::new(),
        }
    }

    fn local_member(&self, shape: &ResolvedShape, index: usize) -> Option<&'a Member> {
        if self.shape.mixins.is_empty() {
            return self.shape.kind.members().get(index);
        }
        let name = &shape.members().get(index)?.name;
        // Effective positions can differ from the positions in the declaration.
        let members = self.mixed_members.get_or_init(|| {
            let mut index = HashMap::new();
            for member in self.shape.kind.members() {
                let _ = index.entry(member.name.value.as_str()).or_insert(member);
            }
            index
        });
        members.get(name.as_str()).copied()
    }

    pub(super) fn member_name_span(
        &self,
        shape: &ResolvedShape,
        index: Option<usize>,
    ) -> &'a std::ops::Range<usize> {
        index
            .and_then(|i| self.local_member(shape, i))
            .map_or(&self.shape.name.span, |member| &member.name.span)
    }
}

impl Origin<'_> {
    fn span(
        &self,
        resolved: &ResolvedShape,
        index: Option<usize>,
        kind: &DiagnosticKind,
    ) -> &std::ops::Range<usize> {
        match self {
            Self::Named(origin) => index.and_then(|i| origin.local_member(resolved, i)).map_or(
                &origin.shape.name.span,
                |member| {
                    if matches!(
                        kind,
                        DiagnosticKind::UnexpectedMember(_)
                            | DiagnosticKind::MemberCaseConflict(..)
                    ) {
                        &member.name.span
                    } else {
                        member.target.span().unwrap_or(&member.name.span)
                    }
                },
            ),
            Self::Inline(target, span) => match (target, index) {
                (Target::List { member, .. }, Some(0)) => member.span(),
                (Target::Map { key, .. }, Some(0)) => key.span(),
                (Target::Map { value, .. }, Some(1)) => value.span(),
                _ => None,
            }
            .unwrap_or(span),
        }
    }
}

impl Model {
    /// Check aggregate constraints after checking unique names and resolving targets.
    ///
    /// # Errors
    /// Returns the first invalid member set, target type or recursive definition.
    pub fn validate_aggregates(&self) -> Result<(), DiagnosticKind> {
        for id in self.shapes.keys() {
            if let Some((_, kind)) = self.aggregate_errors(id).into_iter().next() {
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
        aggregates: &[(String, &str, Origin<'_>)],
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let recursive = self.invalid_recursions();
        for (id, source, origin) in aggregates {
            for (index, kind) in self.aggregate_errors(id) {
                emit(Diagnostic {
                    primary: SourceRange::new(source, origin.span(&self.shapes[id], index, &kind)),
                    kind,
                    related: None,
                })?;
            }
            if recursive.contains(id.as_str()) {
                let kind = DiagnosticKind::InvalidRecursion(id.clone());
                emit(Diagnostic {
                    primary: SourceRange::new(source, origin.span(&self.shapes[id], None, &kind)),
                    kind,
                    related: None,
                })?;
            }
        }
        Ok(())
    }

    fn aggregate_errors(&self, id: &str) -> Vec<(Option<usize>, DiagnosticKind)> {
        let shape = &self.shapes[id];
        let mut errors = Vec::new();
        let required: &[&str] = match shape {
            ResolvedShape::List(_) => &["member"],
            ResolvedShape::Map(_) => &["key", "value"],
            ResolvedShape::Union(members) if members.is_empty() => {
                return vec![(None, DiagnosticKind::EmptyUnion(id.to_owned()))];
            }
            _ => &[],
        };
        let mut names = HashMap::new();
        for (i, member) in shape.members().iter().enumerate() {
            let target = &member.target;
            let name = member.name.as_str();
            let earlier = *names.entry(name.to_ascii_lowercase()).or_insert(name);
            if earlier != name {
                errors.push((
                    Some(i),
                    DiagnosticKind::MemberCaseConflict(
                        format!("{id}${name}"),
                        format!("{id}${earlier}"),
                    ),
                ));
            }
            if matches!(shape, ResolvedShape::Enum(..)) {
                continue;
            }
            let kind = if !required.is_empty() && !required.contains(&name) {
                DiagnosticKind::UnexpectedMember(format!("{id}${name}"))
            } else if target == "smithy.api#Unit" && !matches!(shape, ResolvedShape::Union(_)) {
                DiagnosticKind::UnitTarget(format!("{id}${name}"))
            } else if matches!(shape, ResolvedShape::Map(_))
                && name == "key"
                && self.is_non_string_target(target)
            {
                DiagnosticKind::InvalidMapKey(target.clone())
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

    // Leave unresolved and forbidden targets to the resolution diagnostic.
    fn is_non_string_target(&self, target: &str) -> bool {
        match self.shapes.get(target) {
            Some(shape) => {
                !self.is_trait(target)
                    && !matches!(
                        shape,
                        ResolvedShape::Simple(SimpleType::String)
                            | ResolvedShape::Enum(EnumKind::String, _)
                    )
            }
            None => prelude::lookup(target).is_some_and(|shape| {
                shape.is_public && !shape.is_trait && !matches!(shape.kind, "string" | "enum")
            }),
        }
    }

    fn invalid_recursions(&self) -> BTreeSet<&str> {
        let mut edges: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut remaining = HashMap::new();
        let mut pending_unions = BTreeSet::new();
        let mut parents: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut terminating = Vec::new();
        'shapes: for (id, shape) in &self.shapes {
            let id = id.as_str();
            match shape {
                ResolvedShape::List(fields) | ResolvedShape::Map(fields) => {
                    let name = if matches!(shape, ResolvedShape::List(_)) {
                        "member"
                    } else {
                        "value"
                    };
                    if let Some(field) = fields.iter().find(|m| m.name == name)
                        && matches!(
                            self.shapes.get(&field.target),
                            Some(ResolvedShape::List(_) | ResolvedShape::Map(_))
                        )
                    {
                        edges.entry(id).or_default().push(&field.target);
                    }
                }
                ResolvedShape::Structure(_) => {
                    let mut count = 0;
                    for (field, traits) in self.member_iter(id, shape) {
                        if !traits.is_some_and(|values| values.contains_key("smithy.api#required"))
                        {
                            continue;
                        }
                        match self.shapes.get(&field.target) {
                            Some(ResolvedShape::Structure(_)) => {
                                edges.entry(id).or_default().push(&field.target);
                            }
                            Some(ResolvedShape::Union(_)) => {}
                            _ => continue,
                        }
                        count += 1;
                        parents.entry(&field.target).or_default().push(id);
                    }
                    if count == 0 {
                        terminating.push(id);
                    } else {
                        let _ = remaining.insert(id, count);
                    }
                }
                ResolvedShape::Union(fields) if !fields.is_empty() => {
                    for field in fields {
                        if matches!(
                            self.shapes.get(&field.target),
                            Some(ResolvedShape::Union(_) | ResolvedShape::Structure(_))
                        ) {
                            parents.entry(&field.target).or_default().push(id);
                        } else {
                            terminating.push(id);
                            continue 'shapes;
                        }
                    }
                    let _ = pending_unions.insert(id);
                }
                _ => {}
            }
        }
        while !pending_unions.is_empty()
            && let Some(id) = terminating.pop()
        {
            if let Some(containers) = parents.remove(id) {
                for parent in containers {
                    // A union needs one terminating alternative, a structure
                    // needs every required member (including repeated targets).
                    let is_terminating = if let Some(count) = remaining.get_mut(parent) {
                        *count -= 1;
                        *count == 0
                    } else {
                        pending_unions.remove(parent)
                    };
                    if is_terminating {
                        terminating.push(parent);
                    }
                }
            }
        }
        add_cycles(&edges, &mut pending_unions);
        pending_unions
    }
}

// Iterative Kosaraju traversal. Only cyclic components are errors; a
// required path leading into one does not make the prefix a cycle.
fn add_cycles<'a>(edges: &HashMap<&'a str, Vec<&'a str>>, invalid: &mut BTreeSet<&'a str>) {
    let mut reverse: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut visited = HashSet::new();
    let mut finished = Vec::new();
    let mut stack = Vec::new();
    for &root in edges.keys() {
        stack.push((root, false));
        while let Some((id, leaving)) = stack.pop() {
            if leaving {
                finished.push(id);
            } else if visited.insert(id) {
                stack.push((id, true));
                if let Some(children) = edges.get(id) {
                    for &child in children {
                        reverse.entry(child).or_default().push(id);
                        stack.push((child, false));
                    }
                }
            }
        }
    }
    let mut component = Vec::new();
    let mut pending = Vec::new();
    for root in finished.into_iter().rev() {
        if !visited.contains(root) {
            continue;
        }
        component.clear();
        pending.push(root);
        while let Some(id) = pending.pop() {
            if visited.remove(id) {
                component.push(id);
                if let Some(parents) = reverse.get(id) {
                    pending.extend(parents);
                }
            }
        }
        if component.len() > 1 || edges.get(root).is_some_and(|next| next.contains(&root)) {
            invalid.extend(component.iter().copied());
        }
    }
}
