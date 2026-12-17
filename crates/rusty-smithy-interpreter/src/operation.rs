use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_ast::{
    OperationIo, OperationProperty, OperationPropertyKind as Property, Shape, ShapeKind,
};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, Model, ResolvedShape, Scope, ShapeId,
    SourceRange, Traits, UNIT, mixins::TraitOrigins, prelude,
};

const INPUT: &str = "smithy.api#input";
const OUTPUT: &str = "smithy.api#output";
const ERROR: &str = "smithy.api#error";

/// Absolute operation relationships, independent of inline or named syntax.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedOperation {
    /// Request structure, defaulting to `smithy.api#Unit`.
    pub input: String,
    /// Response structure, defaulting to `smithy.api#Unit`.
    pub output: String,
    /// Unique error structures.
    pub errors: BTreeSet<String>,
}

impl Default for ResolvedOperation {
    fn default() -> Self {
        Self {
            input: UNIT.into(),
            output: UNIT.into(),
            errors: BTreeSet::new(),
        }
    }
}

pub(super) fn definitions(shape: &Shape) -> impl Iterator<Item = (&Shape, Option<&'static str>)> {
    let properties = match &shape.kind {
        ShapeKind::Operation(properties) => properties.as_slice(),
        _ => &[],
    };
    let inline = properties
        .iter()
        .filter_map(|property| match &property.kind {
            Property::Input(OperationIo::Inline(shape)) => Some((shape.as_ref(), Some(INPUT))),
            Property::Output(OperationIo::Inline(shape)) => Some((shape.as_ref(), Some(OUTPUT))),
            _ => None,
        });
    std::iter::once((shape, None)).chain(inline)
}

pub(super) fn is_io(traits: Option<&Traits>) -> bool {
    traits.is_some_and(|values| values.contains_key(INPUT) || values.contains_key(OUTPUT))
}

pub(super) fn validate_target(
    property: &'static str,
    target: &str,
    structure: Option<bool>,
    traits: Option<&Traits>,
) -> Result<(), DiagnosticKind> {
    let Some(is_structure) = structure.or_else(|| {
        prelude::lookup(target)
            .filter(|s| s.is_public)
            .map(|s| s.kind == "structure" && !s.is_trait)
    }) else {
        return Err(DiagnosticKind::UnknownTarget(target.into()));
    };
    let has = |id: &str| traits.is_some_and(|values| values.contains_key(id));
    let error = has(ERROR);
    if is_structure
        && !has("smithy.api#trait")
        && !has("smithy.api#mixin")
        && match property {
            "input" => !error && !has(OUTPUT),
            "output" => !error && !has(INPUT),
            _ => error && !is_io(traits),
        }
    {
        Ok(())
    } else {
        Err(DiagnosticKind::InvalidOperationTarget {
            property,
            target: target.into(),
        })
    }
}

impl Model {
    pub(super) fn check_operation_target(
        &self,
        property: &'static str,
        target: &str,
    ) -> Result<Option<&Traits>, DiagnosticKind> {
        let traits = self.traits.get(target);
        let structure = self
            .shapes
            .get(target)
            .map(|shape| matches!(shape, ResolvedShape::Structure(_)));
        validate_target(property, target, structure, traits)?;
        Ok(traits)
    }

    /// Validate operation relationships in a constructed or deserialized model.
    ///
    /// # Errors
    /// Returns the first missing, ineligible or shared dedicated target.
    pub fn validate_operation_targets(&self) -> Result<(), DiagnosticKind> {
        let mut used = BTreeSet::new();
        for (id, shape) in &self.shapes {
            let ResolvedShape::Operation(operation) = shape else {
                continue;
            };
            operation.validate_mixin_io(id, self.traits.get(id))?;
            for (property, target) in operation.relationships() {
                let traits = self.check_operation_target(property, target)?;
                if is_io(traits) && !used.insert(target) {
                    return Err(DiagnosticKind::ReusedOperationIo(target.into()));
                }
            }
        }
        Ok(())
    }

    /// Whether an operation or dedicated input/output excludes this member target.
    #[must_use]
    pub fn is_operation_or_io(&self, id: &str) -> bool {
        matches!(self.shapes.get(id), Some(ResolvedShape::Operation(_)))
            || is_io(self.traits.get(id))
    }
}

impl ResolvedOperation {
    pub(super) fn relationships(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("input", self.input.as_str()),
            ("output", self.output.as_str()),
        ]
        .into_iter()
        .chain(self.errors.iter().map(|id| ("errors", id.as_str())))
    }

    pub(super) fn validate_mixin_io(
        &self,
        id: &str,
        traits: Option<&Traits>,
    ) -> Result<(), DiagnosticKind> {
        if (self.input != UNIT || self.output != UNIT)
            && traits.is_some_and(|t| t.contains_key("smithy.api#mixin"))
        {
            return Err(DiagnosticKind::MixinIo(id.into()));
        }
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct IoUses {
    first: BTreeMap<String, SourceRange>,
    rejected_inline: BTreeMap<String, &'static str>,
}

impl IoUses {
    pub(super) fn covers_conflict(
        &self,
        target: &str,
        left: &str,
        right: &str,
        origins: &TraitOrigins<'_>,
    ) -> bool {
        let Some(&marker) = self.rejected_inline.get(target) else {
            return false;
        };
        let other = if left == marker {
            right
        } else if right == marker {
            left
        } else {
            return false;
        };
        matches!(
            (marker, other),
            (INPUT, OUTPUT | ERROR) | (OUTPUT, INPUT | ERROR)
        ) && origins
            .get(target, marker)
            .is_some_and(|origin| origin.is_synthetic)
    }
}

pub(super) fn resolve<E>(
    properties: &[OperationProperty],
    source: &str,
    scope: Scope<'_>,
    declarations: &Declarations<'_>,
    traits: &BTreeMap<String, Traits>,
    used: &mut IoUses,
    emit: &mut Emit<'_, E>,
) -> Result<ResolvedOperation, E> {
    let mut operation = ResolvedOperation::default();
    let mut resolve = |property, text: &rusty_smithy_ast::SpannedText, inline| {
        let (id, import) = match scope {
            Scope::File { namespace, .. } if inline => {
                (format!("{namespace}#{}", text.value), None)
            }
            _ => ShapeId::split(&text.value).resolve(scope, declarations),
        };
        let definition = declarations.get(&id);
        let structure = definition.map(|d| matches!(d.shape.kind, ShapeKind::Structure { .. }));
        let values = traits.get(&id);
        let location = || SourceRange::new(source, &text.span);
        if let Err(kind) = validate_target(property, &id, structure, values) {
            if inline {
                let marker = if property == "input" { INPUT } else { OUTPUT };
                let _ = used.rejected_inline.insert(id.clone(), marker);
            }
            emit(Diagnostic {
                kind,
                primary: location(),
                related: import
                    .map(|binding| SourceRange::new(source, &binding.target.span))
                    .or_else(|| definition.map(|d| SourceRange::new(d.source, &d.shape.name.span))),
            })?;
        } else if is_io(values) {
            if let Some(first) = used.first.get(&id) {
                emit(Diagnostic {
                    kind: DiagnosticKind::ReusedOperationIo(id.clone()),
                    primary: location(),
                    related: Some(first.clone()),
                })?;
            } else {
                drop(used.first.insert(id.clone(), location()));
            }
        }
        Ok::<_, E>(id)
    };
    for property in properties {
        let (role, target, slot) = match &property.kind {
            Property::Input(target) => ("input", target, &mut operation.input),
            Property::Output(target) => ("output", target, &mut operation.output),
            Property::Errors(errors) => {
                for error in errors {
                    let _ = operation.errors.insert(resolve("errors", error, false)?);
                }
                continue;
            }
        };
        *slot = match target {
            OperationIo::Named(text) => resolve(role, text, false)?,
            OperationIo::Inline(shape) => resolve(role, &shape.name, true)?,
        };
    }
    Ok(operation)
}
