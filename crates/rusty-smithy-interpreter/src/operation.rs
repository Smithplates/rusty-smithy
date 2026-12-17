use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use rusty_smithy_ast::{
    OperationIo, OperationProperty, OperationPropertyKind as Property, Shape, ShapeKind,
};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, Model, ResolvedShape, Scope, ShapeId,
    SourceRange, Traits, UNIT, mixins::TraitOrigins, prelude,
};

const INPUT: &str = "smithy.api#input";
const OUTPUT: &str = "smithy.api#output";
pub(super) const ERROR: &str = "smithy.api#error";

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

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct InlineIo<'a> {
    pub operation: &'a str,
    pub marker: &'static str,
}

pub(super) fn definitions(shape: &Shape) -> impl Iterator<Item = (&Shape, Option<InlineIo<'_>>)> {
    let properties = match &shape.kind {
        ShapeKind::Operation(properties) => properties.as_slice(),
        _ => &[],
    };
    let inline = properties.iter().filter_map(move |property| {
        let (inline, marker) = match &property.kind {
            Property::Input(OperationIo::Inline(inline)) => (inline, INPUT),
            Property::Output(OperationIo::Inline(inline)) => (inline, OUTPUT),
            _ => return None,
        };
        let origin = InlineIo {
            operation: &shape.name.value,
            marker,
        };
        Some((inline.as_ref(), Some(origin)))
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
            let io = [("input", &operation.input), ("output", &operation.output)];
            for (property, target) in io
                .into_iter()
                .chain(operation.errors.iter().map(|id| ("errors", id)))
            {
                let traits = self.traits.get(target);
                let structure = self
                    .shapes
                    .get(target)
                    .map(|s| matches!(s, ResolvedShape::Structure(_)));
                validate_target(property, target, structure, traits)?;
                if is_io(traits) && !used.insert(target) {
                    return Err(DiagnosticKind::ReusedOperationIo(target.clone()));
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
    pub(crate) fn effective_relationships(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("input", self.input.as_str()),
            ("output", self.output.as_str()),
        ]
        .into_iter()
        .filter(|&(_, id)| id != UNIT)
        .chain(self.errors.iter().map(|id| ("error", id.as_str())))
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
    first: BTreeMap<String, (SourceRange, BTreeSet<String>)>,
    rejected_inline: BTreeMap<String, &'static str>,
    pub invalid_targets: BTreeSet<String>,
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
    (owner, used): (&str, &mut IoUses),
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
            if matches!(kind, DiagnosticKind::InvalidOperationTarget { .. }) {
                let _ = used.invalid_targets.insert(id.clone());
            }
            if inline {
                let marker = if property == "input" { INPUT } else { OUTPUT };
                let _ = used.rejected_inline.insert(id.clone(), marker);
            }
            emit(Diagnostic {
                kind,
                primary: location(),
                related: import
                    .map(|binding| SourceRange::new(source, &binding.span))
                    .or_else(|| definition.map(|d| SourceRange::new(d.source, &d.shape.name.span))),
            })?;
        } else if is_io(values) {
            match used.first.entry(id.clone()) {
                Entry::Vacant(entry) => {
                    let _ = entry.insert((location(), BTreeSet::from([owner.to_owned()])));
                }
                Entry::Occupied(mut entry) => {
                    let (first, owners) = entry.get_mut();
                    if owners.insert(owner.to_owned()) {
                        emit(Diagnostic {
                            kind: DiagnosticKind::ReusedOperationIo(id.clone()),
                            primary: location(),
                            related: Some(first.clone()),
                        })?;
                    }
                }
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
