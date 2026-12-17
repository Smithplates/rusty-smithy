use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};

use rusty_smithy_ast::timestamp;
use rusty_smithy_parser::is_valid_number;

use crate::{
    CheckedEnums, Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, EnumValues,
    MetadataValue as Value, Model, ResolvedShape, SourceRange, ValidationSources,
    aggregate::{Aggregate, Origin, TargetKinds, is_invalid_structure_default_kind},
    enums::LocalWires,
    metadata, mixins, prelude, schema, traits,
};

pub(super) const ID: &str = "smithy.api#default";

enum DefaultFinding<'a> {
    Error(Kind),
    Warning(schema::ConstraintError<'a>),
}

impl DefaultFinding<'_> {
    fn into_kind(self, id: &str) -> Kind {
        match self {
            Self::Error(kind) => kind,
            Self::Warning(schema::ConstraintError::InvalidBlobEncoding) => {
                Kind::InvalidBlobEncoding(id.to_owned())
            }
            Self::Warning(error) => Kind::ZeroDefaultOutOfRange(id.to_owned(), error.into_reason()),
        }
    }
}

#[derive(Default)]
pub(super) struct Sources {
    pub(super) locations: BTreeMap<String, SourceRange>,
    pub(super) unresolved: HashSet<String>,
    pub(super) incomplete_mixins: HashSet<String>,
    local: Option<HashMap<usize, HashMap<String, Vec<LocalDefault>>>>,
    pub(super) enum_wires: LocalWires,
    pub(super) contested_members: HashSet<String>,
}

pub(super) struct LocalDefault {
    value: Value,
    pub(super) location: SourceRange,
    // The occurrence check settles this value before the merged-default pass.
    invalid: Cell<Option<bool>>,
}

impl Sources {
    pub(super) fn track_locals(&mut self) {
        self.local = Some(HashMap::new());
    }

    pub(super) fn tracks_locals(&self) -> bool {
        self.local.is_some()
    }

    pub(super) fn record_local(
        &mut self,
        file: usize,
        id: &str,
        value: &Value,
        location: &SourceRange,
    ) {
        if let Some(local) = &mut self.local {
            local
                .entry(file)
                .or_default()
                .entry(id.into())
                .or_default()
                .push(LocalDefault {
                    value: value.clone(),
                    location: location.clone(),
                    invalid: Cell::new(None),
                });
        }
    }

    pub(super) fn local(&self, file: usize, id: &str) -> &[LocalDefault] {
        self.local
            .as_ref()
            .and_then(|local| local.get(&file))
            .and_then(|members| members.get(id))
            .map_or(&[], Vec::as_slice)
    }

    pub(super) fn checked_at(&self, id: &str, origin: &traits::Origin) -> Option<bool> {
        self.local(origin.order.0, id)
            .iter()
            .filter(|local| local.location == origin.first)
            .find_map(|local| local.invalid.get())
    }

    fn is_default_known(&self, id: &str, cache: &schema::ValidationCache<'_>) -> bool {
        !cache.constraint_status(id).is_unavailable(ID)
            && (self.locations.contains_key(id) || !self.unresolved.contains(id))
    }

    fn can_check_value(&self, id: &str, cache: &schema::ValidationCache<'_>) -> bool {
        // The retained local application can prove a root error even after a conflict.
        self.locations.contains_key(id) || self.is_default_known(id, cache)
    }

    fn checked_default(&self, id: &str, origins: Option<&traits::Origins>) -> Option<bool> {
        self.checked_at(id, origins?.get(id)?.get(ID)?)
    }

    fn wires_at(&self, target: &str, file: usize) -> Option<&EnumValues<usize>> {
        self.enum_wires
            .checked
            .get(target)?
            .get(&file)
            .map(std::rc::Rc::as_ref)
    }

    fn application_wires(
        &self,
        id: &str,
        target: &str,
        origins: Option<&traits::Origins>,
    ) -> Option<&EnumValues<usize>> {
        self.wires_at(target, origins?.get(id)?.get(ID)?.order.0)
    }

    pub(super) fn has_unproven_relationships(
        &self,
        id: &str,
        omitted_dependencies: Option<&std::collections::BTreeSet<String>>,
    ) -> bool {
        omitted_dependencies.is_some_and(|ids| ids.contains(id))
            && self.incomplete_mixins.contains(id)
    }
}

pub(super) fn check_number(id: &str, value: &Value) -> Option<Kind> {
    if let Value::Number(text) = value
        && !is_valid_number(text)
    {
        return Some(Kind::InvalidDefaultValue(id.to_owned()));
    }
    None
}

impl Model {
    /// Check enum wire values, defaults and inheritance after [`Self::validate_aggregates`].
    ///
    /// # Errors
    /// Returns the first enum wire value error, or the first forbidden, incompatible or missing default.
    pub fn validate_defaults(&self) -> Result<(), Kind> {
        self.validate_enum_values()?.validate_defaults()
    }

    pub(super) fn check_defaults<E>(
        &self,
        ordered: &[(&str, Aggregate<'_>)],
        sources: &ValidationSources,
        enum_values: &BTreeMap<&str, EnumValues<usize>>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let defaults = &sources.defaults;
        let mut cache = schema::ValidationCache::for_assembly(sources);
        let mut discarded = HashMap::new();
        for (id, key, evidence) in &sources.evidence {
            if key == ID {
                let root = id.split_once('$').map_or(id.as_str(), |(root, _)| root);
                discarded
                    .entry(root)
                    .or_insert_with(Vec::new)
                    .push((id, evidence));
            }
        }
        for (source, aggregate) in ordered {
            let Some((root, Origin::Named(origin))) = &aggregate.definition else {
                continue;
            };
            if let Some(mut values) = discarded.remove(root.as_str()) {
                let shape = &self.shapes[root];
                let members: HashMap<_, _> = shape
                    .members()
                    .iter()
                    .map(|member| (member.name.as_str(), member.target.as_str()))
                    .collect();
                values.sort_unstable_by_key(|(_, evidence)| evidence.origin.order);
                for (id, evidence) in values {
                    if defaults.checked_at(id, &evidence.origin).is_some() {
                        continue;
                    }
                    let member = if let Some((_, name)) = id.split_once('$') {
                        let Some(&target) = members.get(name) else {
                            continue;
                        };
                        Some(target)
                    } else {
                        None
                    };
                    let finding =
                        if self.forbids_aggregate_default(shape, mixins::namespace(root), member) {
                            Some(DefaultFinding::Error(Kind::InvalidDefaultTarget(
                                id.clone(),
                            )))
                        } else {
                            self.default_finding(
                                id,
                                member.unwrap_or(root),
                                evidence.node.known_root(),
                                (
                                    enum_values,
                                    defaults
                                        .wires_at(member.unwrap_or(root), evidence.origin.order.0),
                                ),
                                &mut cache,
                            )
                        };
                    if let Some(finding) = finding {
                        emit(Diagnostic {
                            kind: finding.into_kind(id),
                            primary: evidence.origin.first.clone(),
                            related: None,
                        })?;
                    }
                }
            }
            self.visit_defaults(
                root,
                defaults,
                enum_values,
                &mut cache,
                Some(&sources.origins),
                |index, id, finding| {
                    let kind = finding.into_kind(id);
                    let primary = defaults.locations.get(id).cloned().unwrap_or_else(|| {
                        let span = origin.member_name_span(&self.shapes[root], index);
                        SourceRange::new(source, span)
                    });
                    let related = if matches!(kind, Kind::DefaultMismatch(_)) {
                        index.and_then(|i| {
                            defaults
                                .locations
                                .get(&self.shapes[root].members()[i].target)
                                .cloned()
                        })
                    } else {
                        None
                    };
                    emit(Diagnostic {
                        kind,
                        primary,
                        related,
                    })
                },
            )?;
        }
        Ok(())
    }

    fn visit_defaults<'a, E, T>(
        &'a self,
        root: &str,
        sources: &Sources,
        enum_values: &BTreeMap<&str, EnumValues<T>>,
        cache: &mut schema::ValidationCache<'a>,
        origins: Option<&traits::Origins>,
        mut report: impl FnMut(Option<usize>, &str, DefaultFinding<'a>) -> Result<(), E>,
    ) -> Result<(), E> {
        let shape = &self.shapes[root];
        // Aggregate validation owns forbidden aggregate and member locations.
        let namespace = mixins::namespace(root);
        if !self.forbids_aggregate_default(shape, namespace, None)
            && let Some(value) = self.default_value(root)
            && sources.can_check_value(root, cache)
            && sources.checked_default(root, origins).is_none()
            && let Some(kind) = self.default_finding(
                root,
                root,
                Some(value),
                (enum_values, sources.application_wires(root, root, origins)),
                cache,
            )
        {
            report(None, root, kind)?;
        }
        let ResolvedShape::Structure(members) = shape else {
            return Ok(());
        };
        let mut names = HashSet::new();
        for (i, member) in members.iter().enumerate() {
            if !names.insert(member.name.to_ascii_lowercase())
                || member.target.is_empty()
                || self.is_invalid_structure_default_target(namespace, &member.target)
            {
                continue;
            }
            let id = format!("{root}${}", member.name);
            let value = self.default_value(&id);
            let local = sources.checked_default(&id, origins);
            if local == Some(true) {
                continue;
            }
            let finding = value
                .filter(|_| local.is_none() && sources.can_check_value(&id, cache))
                .and_then(|value| {
                    self.default_finding(
                        &id,
                        &member.target,
                        Some(value),
                        (
                            enum_values,
                            sources.application_wires(&id, &member.target, origins),
                        ),
                        cache,
                    )
                });
            // Blob warnings precede a mismatch; zero warnings yield to it.
            let deferred = match finding {
                Some(
                    kind @ DefaultFinding::Warning(schema::ConstraintError::InvalidBlobEncoding),
                ) => {
                    report(Some(i), &id, kind)?;
                    None
                }
                Some(DefaultFinding::Warning(_)) | None => finding,
                Some(kind) => {
                    report(Some(i), &id, kind)?;
                    continue;
                }
            };
            // An invalid parent can hide an inherited default, so absence is uncertain.
            let mismatch = (sources.is_default_known(&id, cache)
                && (value.is_some() || !sources.incomplete_mixins.contains(root))
                && sources.is_default_known(&member.target, cache))
            .then(|| self.member_default_mismatch(&id, &member.target, value))
            .flatten();
            if let Some(kind) = mismatch.map(DefaultFinding::Error).or(deferred) {
                report(Some(i), &id, kind)?;
            }
        }
        Ok(())
    }

    fn default_value(&self, id: &str) -> Option<&Value> {
        self.schema_traits(id).get(ID)
    }

    fn member_default_mismatch(
        &self,
        id: &str,
        target: &str,
        value: Option<&Value>,
    ) -> Option<Kind> {
        if matches!(value, Some(Value::Null)) {
            return None;
        }
        if let Some(required) = self.default_value(target)
            && !value.is_some_and(|v| metadata::are_equal(v, required))
        {
            return Some(Kind::DefaultMismatch(id.to_owned()));
        }
        None
    }

    fn default_finding<'a, T>(
        &'a self,
        id: &str,
        target: &str,
        value: Option<&'a Value>,
        (enum_values, local_wires): (&BTreeMap<&str, EnumValues<T>>, Option<&EnumValues<usize>>),
        cache: &mut schema::ValidationCache<'a>,
    ) -> Option<DefaultFinding<'a>> {
        let shape = self.shapes.get(target);
        let catalog = prelude::lookup(target);
        let keyword = local_wires
            .map(EnumValues::keyword)
            .or_else(|| self.default_target_kind(target))?;
        if matches!(keyword, "operation" | "service" | "resource") {
            return Some(DefaultFinding::Error(Kind::InvalidDefaultTarget(
                id.to_owned(),
            )));
        }
        let value = value?;
        if let Some(kind) = check_number(id, value) {
            return Some(DefaultFinding::Error(kind));
        }
        let valid = match (value, shape) {
            (Value::Null, _) => id != target,
            _ if let Some(wires) = local_wires => wires.allows_value(id, value),
            (_, Some(ResolvedShape::Enum(..))) => enum_values
                .get(target)
                .is_some_and(|values| values.allows_value(id, value)),
            (Value::Array(items), _) => items.is_empty() && matches!(keyword, "list" | "document"),
            (Value::Object(items), _) => items.is_empty() && matches!(keyword, "map" | "document"),
            (Value::String(_), _) if keyword == "enum" => catalog?.members.iter().any(|member| {
                self.schema_traits(&format!("{target}${}", member.name))
                    .get(ENUM_VALUE)
                    == Some(value)
            }),
            _ => is_scalar_value(keyword, value),
        };
        if !valid {
            return Some(DefaultFinding::Error(Kind::InvalidDefaultValue(
                id.to_owned(),
            )));
        }
        let status = cache.constraint_status(id);
        // Disputed defaults can still prove a root error, but have no effective value.
        if status.is_unavailable(ID) {
            return None;
        }
        let member = (id != target).then(|| (self.schema_traits(id), status));
        let target = (self.schema_traits(target), cache.constraint_status(target));
        let error = schema::constraint_error(self, cache, keyword, value, |key| {
            schema::effective_constraint(key, member, target)
        })?;
        if matches!(error, schema::ConstraintError::InvalidBlobEncoding)
            || matches!(value, Value::Number(number) if metadata::compare_numbers(number, "0").is_eq())
        {
            Some(DefaultFinding::Warning(error))
        } else {
            Some(DefaultFinding::Error(Kind::DefaultConstraint(
                id.to_owned(),
                error.into_reason(),
            )))
        }
    }

    pub(super) fn default_target_kind(&self, target: &str) -> Option<&'static str> {
        self.shapes
            .get(target)
            .map(ResolvedShape::keyword)
            .or_else(|| prelude::lookup(target).map(|shape| shape.kind))
    }
}

pub(super) fn check_local_values<E>(
    model: &Model,
    root: &str,
    definition: &ResolvedShape,
    origin: &Origin<'_>,
    scope: TargetKinds<'_, '_>,
    defaults: &Sources,
    emit: &mut Emit<'_, E>,
) -> Result<(), E> {
    if !defaults.tracks_locals() {
        return Ok(());
    }
    let Some(file) = scope.file_index() else {
        return Ok(());
    };
    let check =
        |id: &str, target: &str, local_kind: Option<&str>, is_member, emit: &mut Emit<'_, E>| {
            let applications = scope.local_defaults(defaults, id);
            if !applications.is_empty() {
                let values = defaults.wires_at(target, file);
                let Some(keyword) = local_kind.or_else(|| values.map(EnumValues::keyword)) else {
                    return Ok(());
                };
                if values.is_none() && matches!(keyword, "enum" | "intEnum") {
                    return Ok(());
                }
                let aggregate_reports_target = if is_member {
                    is_invalid_structure_default_kind(keyword)
                } else {
                    matches!(keyword, "structure" | "union")
                };
                for local in applications {
                    local.check(
                        id,
                        target,
                        (keyword, values),
                        aggregate_reports_target,
                        emit,
                    )?;
                }
            }
            Ok(())
        };
    check(root, root, scope.contested_kind(root), false, emit)?;
    let ResolvedShape::Structure(members) = definition else {
        return Ok(());
    };
    let mut names = HashSet::new();
    for (index, member) in members.iter().enumerate() {
        let id = format!("{root}${}", member.name);
        if scope.has_local_member_target(&id, origin.member_target(definition, index))
            && names.insert(member.name.to_ascii_lowercase())
        {
            let kind = scope.member_default_kind(
                &id,
                &member.target,
                origin.member_target(definition, index),
                model,
                Some(defaults),
            );
            check(&id, &member.target, kind, true, emit)?;
        }
    }
    Ok(())
}

impl LocalDefault {
    fn check<E>(
        &self,
        id: &str,
        target: &str,
        (keyword, values): (&str, Option<&EnumValues<usize>>),
        aggregate_reports_target: bool,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        if aggregate_reports_target {
            self.invalid.set(Some(true));
            return Ok(());
        }
        let finding = if matches!(keyword, "operation" | "service" | "resource") {
            Some(Kind::InvalidDefaultTarget(id.to_owned()))
        } else {
            check_default_value(id, target, keyword, &self.value, |value| {
                values.is_some_and(|values| values.allows_value(id, value))
            })
        };
        self.invalid.set(Some(
            finding
                .as_ref()
                .is_some_and(|kind| !matches!(kind, Kind::InvalidBlobEncoding(_))),
        ));
        if let Some(kind) = finding {
            emit(Diagnostic {
                kind,
                primary: self.location.clone(),
                related: None,
            })?;
        }
        Ok(())
    }
}

fn check_default_value(
    id: &str,
    target: &str,
    keyword: &str,
    value: &Value,
    enum_accepts: impl FnOnce(&Value) -> bool,
) -> Option<Kind> {
    if let Some(kind) = check_number(id, value) {
        return Some(kind);
    }
    let valid = match value {
        Value::Null => id != target,
        _ if matches!(keyword, "enum" | "intEnum") => enum_accepts(value),
        Value::Array(items) => items.is_empty() && matches!(keyword, "list" | "document"),
        Value::Object(items) => items.is_empty() && matches!(keyword, "map" | "document"),
        Value::String(text) if keyword == "blob" && base64_len(text).is_none() => {
            return Some(Kind::InvalidBlobEncoding(id.to_owned()));
        }
        _ => is_scalar_value(keyword, value),
    };
    (!valid).then(|| Kind::InvalidDefaultValue(id.to_owned()))
}

impl CheckedEnums<'_> {
    /// Check defaults and inheritance using the collected enum wire values.
    ///
    /// # Errors
    /// Returns the first forbidden, incompatible or missing default.
    pub fn validate_defaults(&self) -> Result<(), Kind> {
        let sources = Sources::default();
        let mut cache = schema::ValidationCache::default();
        for root in self.model.shapes.keys() {
            self.model.visit_defaults(
                root,
                &sources,
                &self.values,
                &mut cache,
                None,
                |_, _, finding| match finding {
                    DefaultFinding::Warning(_) => Ok(()),
                    DefaultFinding::Error(kind) => Err(kind),
                },
            )?;
        }
        Ok(())
    }
}

fn is_timestamp_string(text: &str) -> bool {
    let Some(utc) = text.strip_suffix('Z') else {
        return false;
    };
    // Check the original precision before the shared parser reduces it to milliseconds.
    let fraction = utc.split_once('.').map_or("", |(_, fraction)| fraction);
    if fraction.len() > 9 {
        return false;
    }
    let Some((seconds, _)) = timestamp::parse_rfc3339(text) else {
        return false;
    };
    match seconds {
        -62_135_596_800..253_402_300_799 => true,
        253_402_300_799 => fraction.trim_end_matches('0') <= "999",
        _ => false,
    }
}

pub(super) fn is_scalar_value(keyword: &str, value: &Value) -> bool {
    match value {
        Value::Boolean(_) => matches!(keyword, "boolean" | "document"),
        Value::String(text) => match keyword {
            "string" | "blob" | "document" => true,
            "timestamp" => is_timestamp_string(text),
            "float" | "double" => matches!(text.as_str(), "Infinity" | "-Infinity" | "NaN"),
            _ => false,
        },
        Value::Number(text) => match keyword {
            "float" => text.parse::<f32>().is_ok_and(f32::is_finite),
            "double" => text.parse::<f64>().is_ok_and(f64::is_finite),
            "timestamp" => {
                !metadata::compare_numbers(text, "-62135596800").is_lt()
                    && !metadata::compare_numbers(text, "253402300799.999").is_gt()
            }
            "bigDecimal" | "document" => true,
            _ => is_integer_value(keyword, text),
        },
        _ => keyword == "document",
    }
}

pub(super) fn is_integer_value(keyword: &str, text: &str) -> bool {
    match keyword {
        "byte" => text.parse::<i8>().is_ok(),
        "short" => text.parse::<i16>().is_ok(),
        "integer" => text.parse::<i32>().is_ok(),
        "long" => text.parse::<i64>().is_ok(),
        "bigInteger" => !text.contains(['.', 'e', 'E']),
        _ => false,
    }
}

// The Java decoder allows omitted padding but rejects partial or extra padding.
pub(super) fn base64_len(text: &str) -> Option<usize> {
    let data = text.trim_end_matches('=');
    let padding = text.len() - data.len();
    (matches!((data.len() % 4, padding), (0, 0) | (2, 0 | 2) | (3, 0 | 1))
        && data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/')))
    .then(|| data.len() / 4 * 3 + data.len() % 4 * 3 / 4)
}
