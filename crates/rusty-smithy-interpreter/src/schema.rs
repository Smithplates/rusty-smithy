//! Validate effective trait nodes against user definitions and the private prelude graph.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use chrono::Datelike as _;
use rusty_smithy_ast::EnumKind;
use rusty_smithy_parser::{is_valid_number, parse_rfc3339_timestamp};

mod equality;

use crate::{
    Diagnostic, DiagnosticKind as Kind, Emit, MetadataValue as Value, Model, ResolvedMember,
    ShapeId, Traits, defaults, enums::EnumMembership, metadata, prelude, traits::Origins,
};

const ENUM: &str = "smithy.api#enum";
const ID_REF: &str = "smithy.api#idRef";
const LENGTH: &str = "smithy.api#length";
const PATTERN: &str = "smithy.api#pattern";
const RANGE: &str = "smithy.api#range";
const UNIQUE_ITEMS: &str = "smithy.api#uniqueItems";

type Patterns<'a> = HashMap<&'a str, Result<regress::Regex, regress::Error>>;

#[derive(Default)]
struct ValidationCache<'a> {
    patterns: Patterns<'a>,
    enums: EnumMembership<'a>,
    // Effective trait nodes are immutable during a pass.
    legacy_enum_values: HashMap<*const Value, HashSet<&'a str>>,
    member_names: HashMap<&'a str, HashSet<&'a str>>,
}

impl<'a> ValidationCache<'a> {
    fn enum_wire_values(&mut self, definition: &'a Value) -> Option<&HashSet<&'a str>> {
        let Value::Array(items) = definition else {
            return None;
        };
        Some(
            self.legacy_enum_values
                .entry(std::ptr::from_ref(definition))
                .or_insert_with(|| {
                    items
                        .iter()
                        .filter_map(|item| {
                            let Value::Object(fields) = item else {
                                return None;
                            };
                            let Value::String(value) = fields.get("value")? else {
                                return None;
                            };
                            Some(value.as_str())
                        })
                        .collect()
                }),
        )
    }

    fn id_ref_error(
        &mut self,
        model: &'a Model,
        text: &str,
        config: &BTreeMap<String, Value>,
    ) -> Option<String> {
        let id = ShapeId::split(text);
        if !id.is_absolute() {
            return Some(format!("expected absolute shape ID, found {text:?}"));
        }
        if config.get("failWhenMissing") == Some(&Value::Boolean(true))
            && !id.exists_in_model(model, &mut self.member_names)
        {
            return Some(match config.get("errorMessage") {
                Some(Value::String(message)) => message.clone(),
                _ => format!("shape ID {text:?} does not exist"),
            });
        }
        None
    }
}

struct Catalog {
    members: BTreeMap<String, Vec<ResolvedMember>>,
    traits: BTreeMap<String, Traits>,
}

static CATALOG: LazyLock<Catalog> = LazyLock::new(|| {
    let mut members = BTreeMap::new();
    let mut traits = BTreeMap::new();
    for shape in prelude::SHAPES {
        let id = format!("smithy.api#{}", shape.name);
        drop(traits.insert(id.clone(), decode(shape.traits)));
        let fields = shape
            .members
            .iter()
            .map(|member| {
                drop(traits.insert(format!("{id}${}", member.name), decode(member.traits)));
                ResolvedMember {
                    name: member.name.into(),
                    target: member.target.into(),
                }
            })
            .collect();
        drop(members.insert(id, fields));
    }
    Catalog { members, traits }
});

/// Substitute the prelude discriminator for an omitted `discriminated` argument.
#[must_use]
pub fn normalize_trait_value(id: &str, value: Value) -> Value {
    if id == "smithy.api#discriminated" && value == Value::Null {
        return CATALOG.traits[id][defaults::ID].clone();
    }
    value
}

fn decode(text: &str) -> Traits {
    fn node(json: serde_json::Value) -> Value {
        use serde_json::Value as Json;
        match json {
            Json::String(s) => Value::String(s),
            Json::Number(n) => Value::Number(n.to_string()),
            Json::Bool(b) => Value::Boolean(b),
            Json::Null => Value::Null,
            Json::Array(items) => Value::Array(items.into_iter().map(node).collect()),
            Json::Object(fields) => {
                Value::Object(fields.into_iter().map(|(k, v)| (k, node(v))).collect())
            }
        }
    }
    let fields: BTreeMap<String, serde_json::Value> =
        serde_json::from_str(text).expect("generated prelude trait object");
    fields.into_iter().map(|(k, v)| (k, node(v))).collect()
}

pub(super) fn prelude_traits(id: &str) -> Option<&'static Traits> {
    CATALOG.traits.get(id)
}

struct Schema<'a> {
    id: &'a str,
    kind: &'static str,
    members: &'a [ResolvedMember],
    traits: &'a Traits,
}

impl Model {
    pub(super) fn schema_traits(&self, id: &str) -> &Traits {
        static EMPTY: Traits = Traits::new();
        self.traits
            .get(id)
            .or_else(|| prelude_traits(id))
            .unwrap_or(&EMPTY)
    }

    fn schema(&self, id: &str) -> Option<Schema<'_>> {
        let (id, kind, members) = if let Some((id, shape)) = self.shapes.get_key_value(id) {
            (id, shape.keyword(), shape.members())
        } else {
            let (id, members) = CATALOG.members.get_key_value(id)?;
            (id, prelude::lookup(id)?.kind, members.as_slice())
        };
        Some(Schema {
            id,
            kind,
            members,
            traits: self.schema_traits(id),
        })
    }

    fn constraint_target_kind(&self, id: &str) -> Option<&'static str> {
        let target = if let Some((root, name)) = id.split_once('$') {
            self.schema(root)?
                .members
                .iter()
                .find(|member| member.name == name)?
                .target
                .as_str()
        } else {
            id
        };
        Some(self.schema(target)?.kind)
    }

    /// Check resolved trait applications, ignoring unknown structure field warnings.
    /// [`Self::validate_indexes`] checks protocol member index values separately.
    ///
    /// # Errors
    /// Returns the first value that violates its trait schema.
    pub fn validate_trait_values(&self) -> Result<(), Kind> {
        let mut cache = ValidationCache::default();
        for (target, traits) in &self.traits {
            for (id, value) in traits {
                self.visit_trait_value(target, id, value, &mut cache, |_, kind| match kind {
                    Kind::UnknownTraitField(..) => Ok(()),
                    _ => Err(kind),
                })?;
            }
        }
        Ok(())
    }

    pub(super) fn check_trait_values<E>(
        &self,
        origins: &Origins,
        invalid_mixins: &BTreeSet<String>,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let mut ordered = Vec::new();
        for (target, traits) in origins {
            for (id, origin) in traits {
                // Resolution and mixin expansion report their own findings.
                if self.is_trait(id)
                    && !self.is_mixin(id)
                    && !(id == crate::mixins::MIXIN && invalid_mixins.contains(target))
                {
                    ordered.push((target, id, origin));
                }
            }
        }
        ordered.sort_unstable_by_key(|(_, _, origin)| origin.order);
        let mut cache = ValidationCache::default();
        for (target, id, origin) in ordered {
            self.visit_trait_value(
                target,
                id,
                &self.traits[target][id],
                &mut cache,
                |index, kind| {
                    emit(Diagnostic {
                        kind,
                        primary: origin.location(index).clone(),
                        related: None,
                    })
                },
            )?;
        }
        Ok(())
    }

    fn visit_trait_value<'a, E>(
        &'a self,
        target: &str,
        id: &str,
        value: &'a Value,
        cache: &mut ValidationCache<'a>,
        mut report: impl FnMut(Option<usize>, Kind) -> Result<(), E>,
    ) -> Result<(), E> {
        // The protocol pass checks index values and the indexed marker's node type.
        if id == crate::indexes::IDX || !crate::indexes::is_constructible_trait(id, value) {
            return Ok(());
        }
        let mut visitor = Visitor {
            model: self,
            target,
            id,
            index: None,
            report: &mut report,
            cache,
        };
        if matches!(id, LENGTH | RANGE)
            && let Value::Object(bounds) = value
            && let Some(reason) =
                bound_definition_error(id, bounds, || self.constraint_target_kind(target))
        {
            visitor.invalid(format!("$: {reason}"))?;
        }
        if id == PATTERN
            && let Value::String(pattern) = value
            && let Err(error) = compile_pattern(&mut visitor.cache.patterns, pattern)
        {
            let reason = format!("$: invalid pattern {pattern:?}: {error}");
            visitor.invalid(reason)?;
        }
        visitor.visit(id, value, "$", 0, None)
    }
}

struct Visitor<'model, 'a, E> {
    model: &'model Model,
    target: &'a str,
    id: &'a str,
    index: Option<usize>,
    report: &'a mut dyn FnMut(Option<usize>, Kind) -> Result<(), E>,
    cache: &'a mut ValidationCache<'model>,
}

impl<'model, E> Visitor<'model, '_, E> {
    fn invalid(&mut self, reason: String) -> Result<(), E> {
        (self.report)(
            self.index,
            Kind::InvalidTraitValue {
                target: self.target.into(),
                trait_id: self.id.into(),
                reason,
            },
        )
    }

    fn visit(
        &mut self,
        id: &str,
        value: &Value,
        path: &str,
        depth: usize,
        member: Option<&'model Traits>,
    ) -> Result<(), E> {
        let Some(shape) = self.model.schema(id) else {
            return Ok(());
        };
        if depth > rusty_smithy_ast::MAX_NODE_DEPTH {
            return self.invalid(format!("{path}: excessive node nesting"));
        }
        let valid = match (shape.kind, value) {
            ("list", _) => matches!(value, Value::Array(_)),
            ("map" | "structure" | "union", _) => matches!(value, Value::Object(_)),
            ("enum" | "intEnum", _) => {
                let kind = if shape.kind == "enum" {
                    EnumKind::String
                } else {
                    EnumKind::Integer
                };
                self.cache
                    .enums
                    .contains(self.model, shape.id, kind, shape.members, value)
            }
            ("document", _) => return Ok(()),
            ("timestamp", Value::String(text)) => parse_timestamp(text).is_some(),
            ("timestamp", Value::Number(text)) => {
                // From 0001-01-01 inclusive to 10000-01-01 exclusive.
                is_valid_number(text)
                    && !metadata::compare_numbers(text, "-62135596800").is_lt()
                    && metadata::compare_numbers(text, "253402300800").is_lt()
            }
            ("bigInteger" | "bigDecimal", Value::String(text)) => {
                is_valid_number(text)
                    && (shape.kind == "bigDecimal" || !text.contains(['.', 'e', 'E']))
            }
            (kind, _) => defaults::is_scalar_value(kind, value),
        };
        if !valid {
            return self.invalid(format!("{path}: expected {} value for {id}", shape.kind));
        }
        let effective = |id| {
            member
                .and_then(|traits| traits.get(id))
                .or_else(|| shape.traits.get(id))
        };
        if let Some(reason) = constraint_error(self.model, self.cache, shape.kind, value, effective)
        {
            self.invalid(format!("{path}: {reason}"))?;
        }
        match value {
            Value::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    if depth == 0 {
                        self.index = Some(i);
                    }
                    self.collection(&shape, "member", item, &format!("{path}[{i}]"), depth)?;
                }
                if effective(UNIQUE_ITEMS).is_some()
                    && let Some(index) = self.model.duplicate_item(&shape, items)
                {
                    if depth == 0 {
                        self.index = Some(index);
                    }
                    self.invalid(format!("{path}[{index}]: duplicate item"))?;
                }
            }
            Value::Object(entries) if shape.kind == "map" => {
                for (key, item) in entries {
                    let field = format!("{path}[{key:?}]");
                    self.collection(
                        &shape,
                        "key",
                        &Value::String(key.clone()),
                        &format!("{field} (key)"),
                        depth,
                    )?;
                    self.collection(&shape, "value", item, &field, depth)?;
                }
            }
            Value::Object(entries) => self.object(&shape, entries, path, depth)?,
            _ => {}
        }
        Ok(())
    }

    fn collection(
        &mut self,
        shape: &Schema<'_>,
        name: &str,
        value: &Value,
        path: &str,
        depth: usize,
    ) -> Result<(), E> {
        if matches!(value, Value::Null) {
            return if shape.traits.contains_key("smithy.api#sparse") {
                Ok(())
            } else {
                self.invalid(format!("{path}: null in non-sparse {}", shape.kind))
            };
        }
        if let Some(member) = shape.members.iter().find(|m| m.name == name) {
            let traits = self.model.schema_traits(&format!("{}${name}", shape.id));
            self.visit(&member.target, value, path, depth + 1, Some(traits))?;
        }
        Ok(())
    }

    fn object(
        &mut self,
        shape: &Schema<'_>,
        entries: &BTreeMap<String, Value>,
        path: &str,
        depth: usize,
    ) -> Result<(), E> {
        let union = shape.kind == "union";
        if union && entries.len() != 1 {
            return self.invalid(format!("{path}: union requires exactly one member"));
        }
        let mut recognized = 0;
        for member in shape.members {
            let name = &member.name;
            let traits = self.model.schema_traits(&format!("{}${name}", shape.id));
            let required = traits.contains_key("smithy.api#required");
            let supplied = entries.get(name);
            recognized += usize::from(supplied.is_some());
            match supplied {
                None if required => {
                    self.invalid(format!("{path}: missing required member {name}"))?;
                }
                Some(Value::Null) if required && !union => {
                    self.invalid(format!("{path}.{name}: unexpected null"))?;
                }
                Some(value) => self.visit(
                    &member.target,
                    value,
                    &format!("{path}.{name}"),
                    depth + 1,
                    Some(traits),
                )?,
                None => {}
            }
        }
        if recognized == entries.len() {
            return Ok(());
        }
        let names: BTreeSet<_> = shape.members.iter().map(|member| &member.name).collect();
        for name in entries.keys() {
            if !names.contains(name) {
                if union {
                    self.invalid(format!("{path}.{name}: unknown union member"))?;
                } else {
                    (self.report)(
                        self.index,
                        Kind::UnknownTraitField(
                            self.target.into(),
                            self.id.into(),
                            format!("{path}.{name}"),
                        ),
                    )?;
                }
            }
        }
        Ok(())
    }
}

fn parse_timestamp(text: &str) -> Option<chrono::DateTime<chrono::FixedOffset>> {
    if !text.ends_with(['Z', 'z']) {
        return None;
    }
    parse_rfc3339_timestamp(text).filter(|date| (1..=9999).contains(&date.year()))
}

fn constraint_error<'a>(
    model: &'a Model,
    cache: &mut ValidationCache<'a>,
    kind: &str,
    value: &Value,
    effective: impl Fn(&'static str) -> Option<&'a Value>,
) -> Option<String> {
    let length = match (kind, value) {
        ("blob", Value::String(text)) => match defaults::base64_len(text) {
            Some(length) => Some(length),
            None => return Some("invalid Base64 blob".into()),
        },
        ("string" | "enum", Value::String(text)) => {
            if let Some(Value::Object(config)) = effective(ID_REF)
                && let Some(reason) = cache.id_ref_error(model, text, config)
            {
                return Some(reason);
            }
            if kind == "string"
                && let Some(definition) = effective(ENUM)
                && let Some(values) = cache.enum_wire_values(definition)
                && !values.contains(text.as_str())
            {
                return Some(format!("{text:?} is not a member of {ENUM}"));
            }
            if let Some(Value::String(pattern)) = effective(PATTERN)
                && let Ok(regex) = compile_pattern(&mut cache.patterns, pattern)
                && regex
                    .find_from_ucs2(&text.encode_utf16().collect::<Vec<_>>(), 0)
                    .next()
                    .is_none()
            {
                return Some(format!("does not match pattern {pattern:?}"));
            }
            effective(LENGTH).map(|_| text.chars().count())
        }
        ("list", Value::Array(items)) => Some(items.len()),
        ("map", Value::Object(entries)) => Some(entries.len()),
        _ => None,
    };
    if let Some(length) = length {
        return bound_error(LENGTH, effective(LENGTH)?, &length.to_string());
    }
    let bounds = effective(RANGE)?;
    if !matches!(
        kind,
        "byte"
            | "short"
            | "integer"
            | "intEnum"
            | "long"
            | "float"
            | "double"
            | "bigInteger"
            | "bigDecimal"
    ) {
        return None;
    }
    bound_error(RANGE, bounds, node_text(value)?)
}

fn compile_pattern<'cache, 'a>(
    patterns: &'cache mut Patterns<'a>,
    pattern: &'a str,
) -> &'cache Result<regress::Regex, regress::Error> {
    patterns
        .entry(pattern)
        .or_insert_with(|| regress::Regex::from_unicode(pattern.encode_utf16().map(u32::from), ""))
}

fn node_text(value: &Value) -> Option<&str> {
    match value {
        Value::Number(text) | Value::String(text) => Some(text),
        _ => None,
    }
}

fn numeric_bound<'a>(constraint: &str, value: &'a Value) -> Option<&'a str> {
    if constraint == LENGTH && !defaults::is_scalar_value("long", value) {
        return None;
    }
    node_text(value).filter(|s| is_valid_number(s))
}

fn bound_definition_error(
    constraint: &str,
    bounds: &BTreeMap<String, Value>,
    target_kind: impl FnOnce() -> Option<&'static str>,
) -> Option<String> {
    if !bounds.contains_key("min") && !bounds.contains_key("max") {
        return Some(format!("{constraint} requires min or max"));
    }
    // Malformed bound nodes are diagnosed by the prelude schema.
    let [min, max] = ["min", "max"].map(|name| {
        bounds
            .get(name)
            .and_then(|value| numeric_bound(constraint, value))
    });
    let kind = (constraint == RANGE).then(target_kind).flatten();
    for (name, limit) in [("min", min), ("max", max)] {
        let Some(limit) = limit else { continue };
        if constraint == LENGTH && metadata::compare_numbers(limit, "0") == Ordering::Less {
            return Some(format!(
                "{constraint} {name} must be nonnegative, found {limit}"
            ));
        }
        if let Some(kind) = kind
            && !fits_range_target(kind, limit)
        {
            return Some(format!("{constraint} {name} {limit} does not fit {kind}"));
        }
    }
    if let (Some(min), Some(max)) = (min, max)
        && metadata::compare_numbers(min, max) == Ordering::Greater
    {
        return Some(format!("{constraint} min {min} exceeds max {max}"));
    }
    None
}

fn fits_range_target(kind: &str, limit: &str) -> bool {
    match kind {
        "byte" | "short" | "integer" | "long" | "bigInteger" => {
            defaults::is_integer_value(kind, limit)
        }
        "intEnum" => defaults::is_integer_value("integer", limit),
        "float" | "double" => {
            let max = if kind == "float" {
                f64::from(f32::MAX)
            } else {
                f64::MAX
            };
            // Compare before rounding the bound to the target floating-point type.
            let magnitude = limit.strip_prefix('-').unwrap_or(limit);
            metadata::compare_numbers(magnitude, &format!("{max:.0}")) != Ordering::Greater
        }
        _ => true,
    }
}

fn bound_error(constraint: &str, bounds: &Value, actual: &str) -> Option<String> {
    let Value::Object(bounds) = bounds else {
        return None;
    };
    // A malformed bound belongs to definition validation, even with a usable peer.
    let read_bound = |name| match bounds.get(name) {
        Some(value) => numeric_bound(constraint, value).map(Some),
        None => Some(None),
    };
    let min = read_bound("min")?;
    let max = read_bound("max")?;
    for (name, invalid, limit) in [
        ("min", Ordering::Less, min),
        ("max", Ordering::Greater, max),
    ] {
        let Some(limit) = limit else { continue };
        if match actual {
            "NaN" => {
                return Some(format!(
                    "{constraint} requires an ordered number, found NaN"
                ));
            }
            "Infinity" => invalid == Ordering::Greater,
            "-Infinity" => invalid == Ordering::Less,
            _ => metadata::compare_numbers(actual, limit) == invalid,
        } {
            return Some(format!("{constraint} {name} {limit}, found {actual}"));
        }
    }
    None
}
