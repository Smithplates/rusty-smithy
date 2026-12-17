use std::ops::Range;

use rusty_smithy_ast::Shape;

use crate::{
    Declarations, Diagnostic, DiagnosticKind as Kind, Emit, Model, ResolvedShape, Scope, ShapeId,
    SourceRange, target::Resolver,
};

pub(super) enum Binding<'a> {
    Unbound,
    Invalid,
    Resource(String, &'a Range<usize>),
}

impl<'a> Binding<'a> {
    pub(super) fn resolve<E>(
        shape: &'a Shape,
        owner: &str,
        source: &str,
        scope: Scope<'_>,
        declarations: &Declarations<'_>,
        model: &Model,
        emit: &mut Emit<'_, E>,
    ) -> Result<Self, E> {
        let Some(binding) = &shape.resource else {
            return Ok(Self::Unbound);
        };
        let text = &binding.target;
        let (target, import) = ShapeId::split(&text.value).resolve(scope, declarations);
        let definition = declarations.get(&target);
        let kind = if model.is_mixin(&target) {
            Kind::MixinTarget(target)
        } else if matches!(model.shapes.get(&target), Some(ResolvedShape::Resource(_))) {
            if !model.is_private_target(&target, owner) {
                return Ok(Self::Resource(target, &text.span));
            }
            Kind::PrivateResource(target)
        } else if ShapeId::split(&target).exists(declarations) {
            Kind::InvalidRelationship {
                property: "for",
                target,
            }
        } else {
            Kind::UnknownTarget(target)
        };
        emit(Diagnostic {
            kind,
            primary: SourceRange::new(source, &text.span),
            related: definition
                .map(|d| SourceRange::new(d.source, &d.shape.name.span))
                .or_else(|| import.map(|i| SourceRange::new(source, &i.span))),
        })?;
        Ok(Self::Invalid)
    }

    pub(super) fn target<E>(
        &self,
        resolver: &mut Resolver<'_, '_>,
        owner: &str,
        name: &str,
        skip_missing: bool,
        location: (&str, &Range<usize>),
        emit: &mut Emit<'_, E>,
    ) -> Result<Option<String>, E> {
        let (resource, related) = match self {
            Self::Invalid => return Ok(None),
            Self::Unbound => (None, None),
            Self::Resource(id, binding) => {
                let Some(ResolvedShape::Resource(resource)) = resolver.model.shapes.get(id) else {
                    return Ok(None);
                };
                (Some(resource), Some((id, binding)))
            }
        };
        let identifier = resource.and_then(|r| r.identifiers.get(name));
        let property = resource.and_then(|r| r.properties.get(name));
        let is_eligible = |role, target: &str| {
            let kind = resolver
                .declarations
                .get(target)
                .map(|d| d.shape.kind.keyword());
            related.is_some_and(|(id, _)| {
                resolver
                    .model
                    .check_relationship(id, role, target, kind)
                    .is_ok()
            })
        };
        let kind = match (
            identifier.filter(|target| is_eligible("identifiers", target)),
            property.filter(|target| is_eligible("properties", target)),
        ) {
            (Some(a), Some(b)) if a != b => Kind::ConflictingElision {
                member: name.into(),
                first: a.clone(),
                second: b.clone(),
            },
            (Some(target), _) | (_, Some(target)) => {
                if !resolver.model.is_private_target(target, owner) {
                    return Ok(Some(target.clone()));
                }
                // Keep inaccessible resource candidates out of mixin selection.
                if resolver.unknown_mixin_ancestors.is_some() {
                    drop(
                        resolver
                            .private_resource_elisions
                            .entry(owner.into())
                            .or_default()
                            .insert(name.into(), target.clone()),
                    );
                }
                Kind::PrivateTarget(target.clone())
            }
            // Entity validation reports invalid fields at the resource declaration.
            (None, None) if identifier.is_some() || property.is_some() => {
                return Ok(None);
            }
            (None, None) if skip_missing => return Ok(None),
            (None, None) => Kind::MissingElision(name.into()),
        };
        let (source, span) = location;
        emit(Diagnostic {
            kind,
            primary: SourceRange::new(source, span),
            related: related.map(|(_, binding)| SourceRange::new(source, binding)),
        })?;
        Ok(None)
    }
}
