use std::collections::{BTreeSet, HashMap};

use rusty_smithy_ast::{EnumKind, Shape, SimpleType, Target};

use crate::{Diagnostic, DiagnosticKind, Emit, Model, ResolvedShape, SourceRange, prelude};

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
        ordered: &[(&str, &str, &Shape)],
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let recursive = self.invalid_recursions();
        for &(id, source, shape) in ordered {
            if matches!(
                shape.kind,
                rusty_smithy_ast::ShapeKind::Simple(_) | rusty_smithy_ast::ShapeKind::Operation(_)
            ) {
                continue;
            }
            let name = &shape.name.span;
            for (index, kind) in self.aggregate_errors(id) {
                let span = index
                    .and_then(|i| shape.kind.members().get(i))
                    .map_or(name, |member| match (&kind, &member.target) {
                        (DiagnosticKind::UnexpectedMember(_), _) | (_, Target::EnumValue(_)) => {
                            &member.name.span
                        }
                        (_, Target::Absolute(text) | Target::Relative(text)) => &text.span,
                    });
                emit(Diagnostic {
                    kind,
                    primary: SourceRange::new(source, span),
                    related: None,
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

    fn aggregate_errors(&self, id: &str) -> Vec<(Option<usize>, DiagnosticKind)> {
        let shape = &self.shapes[id];
        let mut errors = Vec::new();
        let required: &[&str] = match shape {
            ResolvedShape::List(_) => &["member"],
            ResolvedShape::Map(_) => &["key", "value"],
            ResolvedShape::Enum(..) => return errors,
            ResolvedShape::Union(members) if members.is_empty() => {
                return vec![(None, DiagnosticKind::EmptyUnion(id.to_owned()))];
            }
            _ => &[],
        };
        for (i, member) in shape.members().iter().enumerate() {
            let target = &member.target;
            let name = member.name.as_str();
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
        let mut collections = HashMap::new();
        let mut unions = BTreeSet::new();
        let mut parents: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut terminating = Vec::new();
        for (id, shape) in &self.shapes {
            let id = id.as_str();
            match shape {
                ResolvedShape::List(fields) | ResolvedShape::Map(fields) => {
                    let name = if matches!(shape, ResolvedShape::List(_)) {
                        "member"
                    } else {
                        "value"
                    };
                    if let Some(field) = fields.iter().find(|m| m.name == name) {
                        let _ = collections.insert(id, field.target.as_str());
                    }
                }
                ResolvedShape::Union(fields) if !fields.is_empty() => {
                    let _ = unions.insert(id);
                    for field in fields {
                        if matches!(
                            self.shapes.get(&field.target),
                            Some(ResolvedShape::Union(_))
                        ) {
                            parents.entry(&field.target).or_default().push(id);
                        } else {
                            // Structures have no required members in this subset.
                            terminating.push(id);
                            break;
                        }
                    }
                }
                _ => {}
            }
        }
        while let Some(id) = terminating.pop() {
            if unions.remove(id)
                && let Some(containers) = parents.remove(id)
            {
                terminating.extend(containers);
            }
        }

        // Each collection has one outgoing value edge. Remove each path once,
        // reporting only its cyclic suffix, never a chain leading into a cycle.
        let mut invalid = unions;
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
}
