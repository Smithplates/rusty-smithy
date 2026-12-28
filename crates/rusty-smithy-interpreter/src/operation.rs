use std::collections::{BTreeMap, BTreeSet, HashSet};

use rusty_smithy_ast::{
    Node, NodeKind, OperationIo, OperationProperty, OperationPropertyKind as Property, Shape,
    ShapeKind, SpannedText,
};

use crate::{
    Declarations, Diagnostic, DiagnosticKind, FileResolver, FileState, MetadataValue, Model,
    ResolvedShape, RootKind, SourceRange, TRAIT_ID, UNIT, has_trait_definition,
    is_indexed_declaration, mixins::MIXIN, prelude, shape_id,
};

const INPUT: &str = "smithy.api#input";
const OUTPUT: &str = "smithy.api#output";
pub(super) const PRIVATE: &str = "smithy.api#private";
pub(super) const ERROR: &str = "smithy.api#error";

pub(super) const ELISION_MARKERS: [&str; 4] = [INPUT, OUTPUT, PRIVATE, TRAIT_ID];

pub(super) fn is_relationship_trait(id: &str) -> bool {
    id == ERROR || ELISION_MARKERS.contains(&id)
}

pub(super) fn is_operation(id: &str, declarations: &Declarations<'_>) -> bool {
    declarations
        .get(id)
        .is_some_and(|decl| matches!(decl.shape.kind, ShapeKind::Operation { .. }))
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum TraitValue {
    Object,
    ErrorClass,
    Other,
}

impl TraitValue {
    pub(super) fn of_node(id: &str, node: Option<&Node>) -> Self {
        match node.map(|node| &node.kind) {
            None if id != ERROR => Self::Object,
            Some(NodeKind::Object(_)) => Self::Object,
            Some(NodeKind::String(value)) if is_error_class(value) => Self::ErrorClass,
            _ => Self::Other,
        }
    }

    pub(super) fn of_value(value: &MetadataValue) -> Self {
        match value {
            MetadataValue::Object(_) => Self::Object,
            MetadataValue::String(value) if is_error_class(value) => Self::ErrorClass,
            _ => Self::Other,
        }
    }
}

pub(super) const ERROR_CLASSES: [&str; 2] = ["client", "server"];

fn is_error_class(value: &str) -> bool {
    ERROR_CLASSES.contains(&value)
}

fn is_optional_marker(value: Option<TraitValue>) -> bool {
    matches!(value, None | Some(TraitValue::Object))
}

pub(super) fn is_operation_mixin(
    id: &str,
    value: Option<TraitValue>,
) -> Result<bool, DiagnosticKind> {
    if is_optional_marker(value) {
        Ok(value.is_some())
    } else {
        Err(DiagnosticKind::InvalidOperationMixin(id.into()))
    }
}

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

impl ResolvedOperation {
    pub(super) fn relationships(&self) -> impl Iterator<Item = (&'static str, &str)> {
        [
            ("input", self.input.as_str()),
            ("output", self.output.as_str()),
        ]
        .into_iter()
        .chain(self.errors.iter().map(|target| ("errors", target.as_str())))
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

pub(super) fn references(property: &OperationProperty) -> (&[SpannedText], Option<&Shape>) {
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
    state: &'a FileState<'a>,
    declarations: &Declarations<'_>,
) -> Option<(String, Option<&'a SpannedText>)> {
    if let Some(shape) = inline {
        let id = format!("{}#{}", state.namespace, text.value);
        return is_indexed_declaration(declarations.get(&id), file_index, shape)
            .then_some((id, None));
    }
    let (id, _, import) = shape_id::resolve(&text.value, state.scope(), declarations);
    Some((id, import))
}

pub(super) fn is_io(has_trait: impl Fn(&str) -> bool) -> bool {
    has_trait(INPUT) || has_trait(OUTPUT)
}

// Keep the public diagnostic and whether the target passed the critical
// kind checks. Visibility and dedicated I/O usage are separate validators.
fn validate_target(
    property: &'static str,
    target: &str,
    namespace: &str,
    is_mixin: bool,
    structure: Option<bool>,
    trait_value: impl Fn(&str) -> Option<TraitValue>,
) -> Result<(), (DiagnosticKind, bool)> {
    let has_trait = |id: &str| trait_value(id).is_some();
    let invalid_target = || DiagnosticKind::InvalidOperationTarget {
        property,
        target: target.into(),
    };
    let private = trait_value(PRIVATE);
    if !is_optional_marker(private) {
        return Err((invalid_target(), false));
    }
    let Some(is_structure) = structure.or_else(|| {
        prelude::lookup(target).and_then(|s| {
            s.root_kind_from(namespace)
                .map(|kind| s.kind == "structure" && matches!(kind, RootKind::Data))
        })
    }) else {
        let private_io = !is_mixin
            && matches!(property, "input" | "output")
            && prelude::member_target_from(target, "smithy.api")
                .is_some_and(|s| s.kind == "structure");
        return Err((DiagnosticKind::UnknownTarget(target.into()), private_io));
    };
    let error = trait_value(ERROR);
    if is_structure
        && !has_trait(TRAIT_ID)
        && !has_trait(MIXIN)
        && (!is_mixin || property == "errors" || target == UNIT)
        && match property {
            "input" | "output" => {
                error.is_none()
                    && is_optional_marker(trait_value(INPUT))
                    && is_optional_marker(trait_value(OUTPUT))
            }
            _ => error == Some(TraitValue::ErrorClass) && !is_io(has_trait),
        }
    {
        if property == "input" && has_trait(OUTPUT) || property == "output" && has_trait(INPUT) {
            return Err((invalid_target(), true));
        }
        if private.is_some() && crate::mixins::namespace(target) != namespace {
            return Err((DiagnosticKind::PrivateTarget(target.into()), true));
        }
        Ok(())
    } else {
        Err((invalid_target(), false))
    }
}

impl Model {
    fn operation_target_traits(&self, target: &str) -> impl Fn(&str) -> Option<TraitValue> {
        let traits = self.traits.get(target);
        move |id| {
            traits
                .and_then(|values| values.get(id))
                .map(TraitValue::of_value)
        }
    }

    pub(super) fn check_operation_target(
        &self,
        namespace: &str,
        property: &'static str,
        target: &str,
        is_mixin: bool,
        local_kind: Option<&str>,
    ) -> Result<(), (DiagnosticKind, bool)> {
        validate_target(
            property,
            target,
            namespace,
            is_mixin,
            local_kind
                .or_else(|| self.shapes.get(target).map(ResolvedShape::keyword))
                .map(|kind| kind == "structure"),
            self.operation_target_traits(target),
        )
    }

    /// Validate operation declarations and relationships in a constructed or deserialized model.
    ///
    /// # Errors
    /// Rejects operation trait definitions, malformed mixin markers, non-Unit mixin I/O,
    /// missing or ineligible targets, duplicate errors, and shared dedicated I/O.
    pub fn validate_operation_targets(&self) -> Result<(), DiagnosticKind> {
        self.check_operation_targets(&mut Err)
    }

    pub(super) fn check_operation_targets(
        &self,
        report: &mut impl FnMut(DiagnosticKind) -> Result<(), DiagnosticKind>,
    ) -> Result<(), DiagnosticKind> {
        let mut used = BTreeSet::new();
        for (id, shape) in &self.shapes {
            let ResolvedShape::Operation(operation) = shape else {
                continue;
            };
            if has_trait_definition(&self.traits, id) {
                return Err(DiagnosticKind::InvalidOperationTraitDefinition(id.clone()));
            }
            let mixin = self
                .traits
                .get(id)
                .and_then(|traits| traits.get(MIXIN))
                .map(TraitValue::of_value);
            let is_mixin = is_operation_mixin(id, mixin)?;
            let namespace = id.split_once('#').map_or("", |(namespace, _)| namespace);
            let mut errors = HashSet::new();
            for (property, target) in operation.relationships() {
                if let Err((kind, noncritical)) =
                    self.check_operation_target(namespace, property, target, is_mixin, None)
                {
                    if !noncritical {
                        return Err(kind);
                    }
                    report(kind)?;
                }
                if property == "errors" && !errors.insert(target) {
                    return Err(DiagnosticKind::DuplicateOperationError {
                        operation: id.clone(),
                        target: target.into(),
                    });
                }
                let trait_value = self.operation_target_traits(target);
                if is_io(|id| trait_value(id).is_some()) && !used.insert(target) {
                    report(DiagnosticKind::ReusedOperationIo(target.into()))?;
                }
            }
        }
        Ok(())
    }

    /// Whether an operation or dedicated input/output excludes this member target.
    #[must_use]
    pub fn is_operation_or_io(&self, id: &str) -> bool {
        matches!(self.shapes.get(id), Some(ResolvedShape::Operation(_)))
            || self.has_dedicated_io_marker(id)
    }

    pub(super) fn has_dedicated_io_marker(&self, target: &str) -> bool {
        let traits = self.traits.get(target);
        is_io(|id| traits.is_some_and(|values| values.contains_key(id)))
    }
}

impl ResolvedOperation {
    pub(super) fn validate_unique_errors(&self, id: &str) -> Result<(), DiagnosticKind> {
        let mut seen = HashSet::new();
        for target in &self.errors {
            if !seen.insert(target) {
                return Err(DiagnosticKind::DuplicateOperationError {
                    operation: id.into(),
                    target: target.clone(),
                });
            }
        }
        Ok(())
    }

    /// Set error targets, retaining the first occurrence of each absolute ID.
    pub fn set_errors(&mut self, errors: impl IntoIterator<Item = String>) {
        let mut seen = HashSet::new();
        self.errors = errors
            .into_iter()
            .filter(|id| seen.insert(id.clone()))
            .collect();
    }
}

#[derive(Default)]
pub(super) struct IoUses {
    pub(super) invalid_targets: BTreeSet<String>,
    pub(super) missing_errors: BTreeMap<String, BTreeSet<String>>,
    first: BTreeMap<String, SourceRange>,
    rejected_inline: BTreeMap<String, &'static str>,
}

impl IoUses {
    pub(super) fn covers_conflict(
        &self,
        target: &str,
        left: &str,
        right: &str,
        origins: &crate::traits::Origins,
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
            .get(target)
            .and_then(|values| values.get(marker))
            .is_some_and(|origin| origin.is_synthetic)
    }
}

pub(super) fn resolve<'d>(
    operation_id: &str,
    properties: &'d [OperationProperty],
    file: &FileResolver<'_, '_>,
    (first_owner, used): (bool, &mut IoUses),
    rejected_errors: &mut BTreeSet<String>,
    inline_shape: &mut impl FnMut(String, &'d Shape, &mut Vec<Diagnostic>),
    diagnostics: &mut Vec<Diagnostic>,
) -> ResolvedOperation {
    let mut operation = ResolvedOperation::default();
    // The per-file merge diagnoses malformed effective markers at their application.
    let is_mixin = file.relationship_trait(operation_id, MIXIN) == Some(TraitValue::Object);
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
            let (id, import) =
                resolve_reference(text, inline, file.file_index, file.state, file.declarations)?;
            let definition = file.declarations.get(&id);
            let structure = definition.map(|declaration| {
                matches!(
                    declaration.shape_for(file.local_file).kind,
                    ShapeKind::Structure { .. }
                )
            });
            let trait_value = |trait_id: &str| file.relationship_trait(&id, trait_id);
            let location = || SourceRange::new(file.source, &text.span);
            if let Err((kind, noncritical)) = validate_target(
                role,
                &id,
                file.state.namespace,
                is_mixin,
                structure,
                trait_value,
            ) {
                if matches!(kind, DiagnosticKind::InvalidOperationTarget { .. }) {
                    let _ = used.invalid_targets.insert(id.clone());
                }
                if first_owner
                    && role == "errors"
                    && matches!(kind, DiagnosticKind::UnknownTarget(_))
                {
                    let _ = used
                        .missing_errors
                        .entry(operation_id.into())
                        .or_default()
                        .insert(id.clone());
                }
                if inline.is_some() {
                    let marker = if role == "input" { INPUT } else { OUTPUT };
                    let _ = used.rejected_inline.insert(id.clone(), marker);
                }
                let diagnostic = Diagnostic {
                    kind,
                    primary: location(),
                    related: import
                        .map(|target| SourceRange::new(file.source, &target.span))
                        .or_else(|| {
                            definition.map(|d| {
                                d.name_range_from(file.local_file.map(|index| (index, file.source)))
                            })
                        }),
                };
                // An inline rejection also covers the synthetic marker's trait conflict.
                file.report_target(diagnostic, noncritical && inline.is_none(), diagnostics);
                if role == "errors" {
                    let _ = rejected_errors.insert(id);
                    return None;
                }
            } else if first_owner && is_io(|id| trait_value(id).is_some()) {
                if let Some(first) = used.first.get(&id) {
                    diagnostics.push(Diagnostic {
                        kind: DiagnosticKind::ReusedOperationIo(id.clone()),
                        primary: location(),
                        related: Some(first.clone()),
                    });
                } else {
                    drop(used.first.insert(id.clone(), location()));
                }
            }
            if let Some(shape) = inline {
                file.check_import_collision(shape, &id, diagnostics);
                inline_shape(id.clone(), shape, diagnostics);
            }
            Some(id)
        };
        let (texts, inline) = references(property);
        let mut ids = texts.iter().filter_map(|text| resolve(text, inline));
        match property.kind {
            Property::Input(_) => {
                if let Some(id) = ids.next() {
                    operation.input = id;
                }
            }
            Property::Output(_) => {
                if let Some(id) = ids.next() {
                    operation.output = id;
                }
            }
            Property::Errors(_) => operation.set_errors(ids),
        }
    }
    operation
}
