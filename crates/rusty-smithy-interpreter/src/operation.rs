use std::collections::{BTreeMap, BTreeSet, HashSet};

use rusty_smithy_ast::{
    OperationIo, OperationProperty, OperationPropertyKind as Property, Shape, ShapeKind,
};

use crate::{
    Diagnostic, DiagnosticKind, FileResolver, MetadataValue, Model, ResolvedShape, RootKind,
    SourceRange, TRAIT_ID, Traits, UNIT, has_trait_definition, is_indexed_declaration,
    mixins::{MIXIN, is_private_from},
    prelude, shape_id,
};

const INPUT: &str = "smithy.api#input";
const OUTPUT: &str = "smithy.api#output";

/// Absolute operation relationships, independent of inline or named syntax.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedOperation {
    /// Request structure, defaulting to `smithy.api#Unit`.
    pub input: String,
    /// Response structure, defaulting to `smithy.api#Unit`.
    pub output: String,
    /// Unique error structures in effective model order.
    pub errors: Vec<String>,
}

impl Default for ResolvedOperation {
    fn default() -> Self {
        Self {
            input: UNIT.into(),
            output: UNIT.into(),
            errors: Vec::new(),
        }
    }
}

fn check_properties(
    properties: &[OperationProperty],
) -> impl Iterator<Item = (&'static str, &OperationProperty, Option<&OperationProperty>)> {
    let mut seen = [None; 3];
    properties.iter().map(move |property| {
        let [input, output, errors] = &mut seen;
        let (role, slot) = match property.kind {
            Property::Input(_) => ("input", input),
            Property::Output(_) => ("output", output),
            Property::Errors(_) => ("errors", errors),
        };
        let first = *slot;
        let _ = slot.get_or_insert(property);
        (role, property, first)
    })
}

pub(super) fn definitions(shape: &Shape) -> impl Iterator<Item = (&Shape, Option<&'static str>)> {
    let properties = match &shape.kind {
        ShapeKind::Operation { properties, .. } => properties.as_slice(),
        _ => &[],
    };
    let inline = check_properties(properties)
        .filter(|(_, _, first)| first.is_none())
        .filter_map(|(_, property, _)| match &property.kind {
            Property::Input(OperationIo::Inline(shape)) => Some((shape.as_ref(), Some(INPUT))),
            Property::Output(OperationIo::Inline(shape)) => Some((shape.as_ref(), Some(OUTPUT))),
            _ => None,
        });
    std::iter::once((shape, None)).chain(inline)
}

pub(super) fn is_io(has_trait: impl Fn(&str) -> bool) -> bool {
    has_trait(INPUT) || has_trait(OUTPUT)
}

pub(super) fn validate_target(
    property: &'static str,
    target: &str,
    namespace: &str,
    structure: Option<bool>,
    traits: Option<&Traits>,
) -> Result<(), DiagnosticKind> {
    let trait_value = |id: &str| traits.and_then(|values| values.get(id));
    let has_trait = |id: &str| trait_value(id).is_some();
    let invalid_target = || DiagnosticKind::InvalidOperationTarget {
        property,
        target: target.into(),
    };
    let is_optional_marker =
        |value: Option<&MetadataValue>| matches!(value, None | Some(MetadataValue::Object(_)));
    let private = trait_value("smithy.api#private");
    if !is_optional_marker(private) {
        return Err(invalid_target());
    }
    if is_private_from(traits, target, namespace) {
        return Err(DiagnosticKind::UnknownTarget(target.into()));
    }
    let Some(is_structure) = structure.or_else(|| {
        prelude::lookup(target).and_then(|s| {
            s.root_kind_from(namespace)
                .map(|kind| s.kind == "structure" && matches!(kind, RootKind::Data))
        })
    }) else {
        return Err(DiagnosticKind::UnknownTarget(target.into()));
    };
    let error = trait_value("smithy.api#error");
    if is_structure
        && !has_trait(TRAIT_ID)
        && !has_trait(MIXIN)
        && match property {
            "input" => {
                error.is_none() && !has_trait(OUTPUT) && is_optional_marker(trait_value(INPUT))
            }
            "output" => {
                error.is_none() && !has_trait(INPUT) && is_optional_marker(trait_value(OUTPUT))
            }
            _ => {
                matches!(error, Some(MetadataValue::String(value)) if matches!(value.as_str(), "client" | "server"))
                    && !is_io(has_trait)
            }
        }
    {
        Ok(())
    } else {
        Err(invalid_target())
    }
}

impl Model {
    pub(super) fn check_operation_target(
        &self,
        namespace: &str,
        property: &'static str,
        target: &str,
    ) -> Result<Option<&Traits>, DiagnosticKind> {
        let traits = self.traits.get(target);
        let structure = self
            .shapes
            .get(target)
            .map(|s| matches!(s, ResolvedShape::Structure(_)));
        validate_target(property, target, namespace, structure, traits)?;
        Ok(traits)
    }

    /// Validate operation declarations and relationships in a constructed or deserialized model.
    ///
    /// # Errors
    /// Rejects invalid operation traits and missing, ineligible, repeated error or shared I/O targets.
    pub fn validate_operation_targets(&self) -> Result<(), DiagnosticKind> {
        let mut used = BTreeSet::new();
        for (id, shape) in &self.shapes {
            let ResolvedShape::Operation(operation) = shape else {
                continue;
            };
            if has_trait_definition(&self.traits, id) {
                return Err(DiagnosticKind::InvalidOperationTraitDefinition(id.clone()));
            }
            operation.validate_mixin_io(id, self.traits.get(id))?;
            let namespace = id.split_once('#').map_or("", |(namespace, _)| namespace);
            let mut errors = HashSet::new();
            for (property, target) in operation.relationships() {
                let traits = self.check_operation_target(namespace, property, target)?;
                let has_trait = |id: &str| traits.is_some_and(|values| values.contains_key(id));
                if property == "errors" && !errors.insert(target) {
                    return Err(DiagnosticKind::DuplicateOperationError {
                        operation: id.clone(),
                        target: target.into(),
                    });
                }
                if is_io(has_trait) && !used.insert(target) {
                    return Err(DiagnosticKind::ReusedOperationIo(target.into()));
                }
            }
        }
        Ok(())
    }

    /// Whether an operation or dedicated input/output excludes this member target.
    #[must_use]
    pub fn is_operation_or_io(&self, id: &str) -> bool {
        let traits = self.traits.get(id);
        matches!(self.shapes.get(id), Some(ResolvedShape::Operation(_)))
            || is_io(|id| traits.is_some_and(|values| values.contains_key(id)))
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

    /// Set error targets, retaining the first occurrence of each absolute ID.
    pub fn set_errors(&mut self, errors: impl IntoIterator<Item = String>) {
        let mut seen = HashSet::new();
        self.errors = errors
            .into_iter()
            .filter(|id| seen.insert(id.clone()))
            .collect();
    }

    pub(super) fn validate_mixin_io(
        &self,
        id: &str,
        traits: Option<&Traits>,
    ) -> Result<(), DiagnosticKind> {
        if (self.input != UNIT || self.output != UNIT)
            && traits.is_some_and(|t| t.contains_key(MIXIN))
        {
            return Err(DiagnosticKind::MixinIo(id.into()));
        }
        Ok(())
    }
}

pub(super) type IoUses = BTreeMap<String, SourceRange>;

pub(super) fn resolve<'d>(
    properties: &'d [OperationProperty],
    file: &FileResolver<'_, '_>,
    used: &mut IoUses,
    inline_shape: &mut impl FnMut(String, &'d Shape, &mut Vec<Diagnostic>),
    diagnostics: &mut Vec<Diagnostic>,
) -> ResolvedOperation {
    let mut operation = ResolvedOperation::default();
    for (role, property, first) in check_properties(properties) {
        if let Some(first) = first {
            diagnostics.push(Diagnostic {
                kind: DiagnosticKind::DuplicateOperationProperty(role),
                primary: SourceRange::new(file.source, &property.span),
                related: Some(SourceRange::new(file.source, &first.span)),
            });
            continue;
        }
        let mut resolve = |text: &rusty_smithy_ast::SpannedText, inline: Option<&'d Shape>| {
            let (id, import) = if inline.is_some() {
                (format!("{}#{}", file.namespace, text.value), None)
            } else {
                let (id, _, import) =
                    shape_id::resolve(&text.value, file.scope(), file.declarations);
                (id, import)
            };
            let definition = file.declarations.get(&id);
            if inline
                .is_some_and(|shape| !is_indexed_declaration(definition, file.file_index, shape))
            {
                return None;
            }
            let structure = definition.map(|d| matches!(d.shape.kind, ShapeKind::Structure { .. }));
            let traits = file.traits.get(&id);
            let has_trait =
                |trait_id: &str| traits.is_some_and(|values| values.contains_key(trait_id));
            let location = || SourceRange::new(file.source, &text.span);
            if let Err(kind) = validate_target(role, &id, file.namespace, structure, traits) {
                diagnostics.push(Diagnostic {
                    kind,
                    primary: location(),
                    related: import
                        .map(|target| SourceRange::new(file.source, &target.span))
                        .or_else(|| {
                            definition.map(|d| SourceRange::new(d.source, &d.shape.name.span))
                        }),
                });
                if role == "errors" {
                    return None;
                }
            } else if is_io(has_trait) {
                if let Some(first) = used.get(&id) {
                    diagnostics.push(Diagnostic {
                        kind: DiagnosticKind::ReusedOperationIo(id.clone()),
                        primary: location(),
                        related: Some(first.clone()),
                    });
                } else {
                    drop(used.insert(id.clone(), location()));
                }
            }
            if let Some(shape) = inline {
                file.check_import_collision(shape, &id, diagnostics);
                inline_shape(id.clone(), shape, diagnostics);
            }
            Some(id)
        };
        let (target, slot) = match &property.kind {
            Property::Input(target) => (target, &mut operation.input),
            Property::Output(target) => (target, &mut operation.output),
            Property::Errors(errors) => {
                operation.set_errors(errors.iter().filter_map(|error| resolve(error, None)));
                continue;
            }
        };
        let id = match target {
            OperationIo::Named(text) => resolve(text, None),
            OperationIo::Inline(shape) => resolve(&shape.name, Some(shape)),
        };
        if let Some(id) = id {
            *slot = id;
        }
    }
    operation
}
