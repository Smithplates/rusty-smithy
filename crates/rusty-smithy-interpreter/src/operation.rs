use std::collections::{BTreeMap, BTreeSet, HashSet};

use rusty_smithy_ast::{
    OperationIo, OperationProperty, OperationPropertyKind as Property, Shape, ShapeKind,
    SpannedText,
};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, FileResolver, FileState, ImportBinding,
    MetadataValue, Model, ResolvedMember, ResolvedShape, RootKind, Scope, SourceRange, TRAIT_ID,
    UNIT, has_trait_definition, is_indexed_declaration, prelude, shape_id,
};

const INPUT: &str = "smithy.api#input";
const OUTPUT: &str = "smithy.api#output";
const MIXIN: &str = "smithy.api#mixin";
const PRIVATE: &str = "smithy.api#private";
const ERROR: &str = "smithy.api#error";

pub(super) fn is_relationship_trait(
    id: &str,
    is_operation: impl FnOnce() -> bool,
    is_target: impl FnOnce() -> bool,
) -> bool {
    match id {
        TRAIT_ID | INPUT | OUTPUT => true,
        MIXIN => is_operation() || is_target(),
        PRIVATE | ERROR => is_target(),
        _ => false,
    }
}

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

fn references(property: &OperationProperty) -> (&[SpannedText], Option<&Shape>) {
    match &property.kind {
        Property::Input(OperationIo::Named(text)) | Property::Output(OperationIo::Named(text)) => {
            (std::slice::from_ref(text), None)
        }
        Property::Input(OperationIo::Inline(shape))
        | Property::Output(OperationIo::Inline(shape)) => {
            (std::slice::from_ref(&shape.name), Some(shape))
        }
        Property::Errors(errors) => (errors, None),
    }
}

fn resolve_reference<'a>(
    text: &SpannedText,
    inline: Option<&Shape>,
    file_index: usize,
    namespace: &'a str,
    imports: &'a BTreeMap<&'a str, ImportBinding<'a>>,
    declarations: &Declarations<'_>,
) -> Option<(String, Option<&'a SpannedText>)> {
    if let Some(shape) = inline {
        let id = format!("{namespace}#{}", text.value);
        return is_indexed_declaration(declarations.get(&id), file_index, shape)
            .then_some((id, None));
    }
    let scope = Scope::File { namespace, imports };
    let (id, _, import) = shape_id::resolve(&text.value, scope, declarations);
    Some((id, import))
}

pub(super) fn referenced_targets(
    declarations: &Declarations<'_>,
    files: &[FileState<'_>],
) -> HashSet<String> {
    let mut targets = HashSet::new();
    for declaration in declarations.values() {
        let ShapeKind::Operation { properties, .. } = &declaration.shape.kind else {
            continue;
        };
        let state = &files[declaration.file_index];
        for (_, property, _) in check_properties(properties).filter(|(_, _, first)| first.is_none())
        {
            let (texts, inline) = references(property);
            for text in texts {
                if let Some((id, _)) = resolve_reference(
                    text,
                    inline,
                    declaration.file_index,
                    state.namespace,
                    &state.imports,
                    declarations,
                ) && declarations.contains_key(&id)
                {
                    let _ = targets.insert(id);
                }
            }
        }
    }
    targets
}

pub(super) fn is_io(has_trait: impl Fn(&str) -> bool) -> bool {
    has_trait(INPUT) || has_trait(OUTPUT)
}

fn validate_target<'a>(
    property: &'static str,
    target: &str,
    namespace: &str,
    is_mixin: bool,
    structure: Option<bool>,
    trait_value: impl Fn(&str) -> Option<&'a MetadataValue>,
) -> Result<(), DiagnosticKind> {
    let has_trait = |id: &str| trait_value(id).is_some();
    let invalid_target = || DiagnosticKind::InvalidOperationTarget {
        property,
        target: target.into(),
    };
    let is_optional_marker =
        |value: Option<&MetadataValue>| matches!(value, None | Some(MetadataValue::Object(_)));
    let private = trait_value(PRIVATE);
    if !is_optional_marker(private) {
        return Err(invalid_target());
    }
    if private.is_some() && target.split_once('#').map(|(ns, _)| ns) != Some(namespace) {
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
    let error = trait_value(ERROR);
    if is_structure
        && !has_trait(TRAIT_ID)
        && !has_trait(MIXIN)
        && (!is_mixin || property == "errors" || target == UNIT)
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
    /// Validate operation declarations and relationships in a constructed or deserialized model.
    ///
    /// # Errors
    /// Rejects operation trait definitions, non-Unit mixin I/O, and missing,
    /// ineligible or shared dedicated targets.
    pub fn validate_operation_targets(&self) -> Result<(), DiagnosticKind> {
        let mut used = BTreeSet::new();
        for (id, shape) in &self.shapes {
            let ResolvedShape::Operation(operation) = shape else {
                continue;
            };
            if has_trait_definition(&self.traits, id) {
                return Err(DiagnosticKind::InvalidOperationTraitDefinition(id.clone()));
            }
            let is_mixin = self
                .traits
                .get(id)
                .is_some_and(|traits| traits.contains_key(MIXIN));
            let namespace = id.split_once('#').map_or("", |(namespace, _)| namespace);
            let io = [("input", &operation.input), ("output", &operation.output)];
            for (property, target) in io
                .into_iter()
                .chain(operation.errors.iter().map(|id| ("errors", id)))
            {
                let traits = self.traits.get(target);
                let trait_value = |id: &str| traits.and_then(|values| values.get(id));
                let structure = self
                    .shapes
                    .get(target)
                    .map(|s| matches!(s, ResolvedShape::Structure(_)));
                validate_target(
                    property,
                    target,
                    namespace,
                    is_mixin,
                    structure,
                    trait_value,
                )?;
                if is_io(|id| trait_value(id).is_some()) && !used.insert(target) {
                    return Err(DiagnosticKind::ReusedOperationIo(target.clone()));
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

pub(super) type IoUses = BTreeMap<String, SourceRange>;

pub(super) fn resolve<'d>(
    operation_id: &str,
    properties: &'d [OperationProperty],
    file: &FileResolver<'_, '_>,
    used: &mut IoUses,
    inline_shape: &mut impl FnMut(String, &'d Shape, Vec<ResolvedMember>),
    diagnostics: &mut Vec<Diagnostic>,
) -> ResolvedOperation {
    let mut operation = ResolvedOperation::default();
    let is_mixin = file.applications.has_trait(operation_id, MIXIN);
    for (role, property, first) in check_properties(properties) {
        if let Some(first) = first {
            diagnostics.push(Diagnostic {
                kind: DiagnosticKind::DuplicateOperationProperty(role),
                primary: SourceRange::new(file.source, &property.span),
                related: Some(SourceRange::new(file.source, &first.span)),
            });
            continue;
        }
        let mut resolve = |text: &SpannedText, inline: Option<&'d Shape>| {
            let (id, import) = resolve_reference(
                text,
                inline,
                file.file_index,
                file.namespace,
                file.imports,
                file.declarations,
            )?;
            let definition = file.declarations.get(&id);
            let structure = definition
                .map(|declaration| matches!(declaration.shape.kind, ShapeKind::Structure { .. }));
            let trait_value = |trait_id: &str| file.applications.trait_value(&id, trait_id);
            let location = || SourceRange::new(file.source, &text.span);
            if let Err(kind) =
                validate_target(role, &id, file.namespace, is_mixin, structure, trait_value)
            {
                diagnostics.push(Diagnostic {
                    kind,
                    primary: location(),
                    related: import
                        .map(|target| SourceRange::new(file.source, &target.span))
                        .or_else(|| definition.map(crate::Declaration::name_range)),
                });
            } else if is_io(|id| trait_value(id).is_some()) {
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
                inline_shape(id.clone(), shape, file.resolve_members(shape, diagnostics));
            }
            Some(id)
        };
        let (texts, inline) = references(property);
        for id in texts.iter().filter_map(|text| resolve(text, inline)) {
            match property.kind {
                Property::Input(_) => operation.input = id,
                Property::Output(_) => operation.output = id,
                Property::Errors(_) => {
                    let _ = operation.errors.insert(id);
                }
            }
        }
    }
    operation
}
