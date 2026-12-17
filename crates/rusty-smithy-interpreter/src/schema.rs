//! Validate effective trait nodes against user definitions and the private prelude graph.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use rusty_smithy_parser::is_valid_number;

mod equality;

use crate::{
    Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, MetadataValue as Value, Model,
    ResolvedMember, Traits, defaults, metadata, prelude, traits::Origins,
};

const LENGTH: &str = "smithy.api#length";
const PATTERN: &str = "smithy.api#pattern";
const UNIQUE_ITEMS: &str = "smithy.api#uniqueItems";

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
            .or_else(|| CATALOG.traits.get(id))
            .unwrap_or(&EMPTY)
    }

    fn schema<'a>(&'a self, id: &'a str) -> Option<Schema<'a>> {
        let (kind, members) = if let Some(shape) = self.shapes.get(id) {
            (shape.keyword(), shape.members())
        } else {
            (
                prelude::lookup(id)?.kind,
                CATALOG.members.get(id)?.as_slice(),
            )
        };
        Some(Schema {
            id,
            kind,
            members,
            traits: self.schema_traits(id),
        })
    }

    pub(super) fn matches_enum(&self, id: &str, members: &[ResolvedMember], value: &Value) -> bool {
        members.iter().any(|member| {
            self.schema_traits(&format!("{id}${}", member.name))
                .get(ENUM_VALUE)
                .is_some_and(|variant| metadata::are_equal(variant, value))
        })
    }

    /// Check resolved trait applications, ignoring unknown structure field warnings.
    /// [`Self::validate_indexes`] checks protocol member index values separately.
    ///
    /// # Errors
    /// Returns the first value that violates its trait schema.
    pub fn validate_trait_values(&self) -> Result<(), Kind> {
        for (target, traits) in &self.traits {
            for (id, value) in traits {
                self.visit_trait_value(target, id, value, |_, kind| match kind {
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
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let mut ordered = Vec::new();
        for (target, traits) in origins {
            for (id, origin) in traits {
                // Invalid trait references already have a resolution diagnostic.
                if self.is_trait(id) {
                    ordered.push((target, id, origin));
                }
            }
        }
        ordered.sort_unstable_by_key(|(_, _, origin)| origin.order);
        for (target, id, origin) in ordered {
            self.visit_trait_value(target, id, &self.traits[target][id], |index, kind| {
                emit(Diagnostic {
                    kind,
                    primary: origin.location(index).clone(),
                    related: None,
                })
            })?;
        }
        Ok(())
    }

    fn visit_trait_value<E>(
        &self,
        target: &str,
        id: &str,
        value: &Value,
        mut report: impl FnMut(Option<usize>, Kind) -> Result<(), E>,
    ) -> Result<(), E> {
        // The protocol pass checks both the integer type and the full wire range.
        if id == crate::indexes::IDX {
            return Ok(());
        }
        Visitor {
            model: self,
            target,
            id,
            index: None,
            report: &mut report,
        }
        .visit(id, value, "$", 0, None)
    }
}

struct Visitor<'a, E> {
    model: &'a Model,
    target: &'a str,
    id: &'a str,
    index: Option<usize>,
    report: &'a mut dyn FnMut(Option<usize>, Kind) -> Result<(), E>,
}

impl<E> Visitor<'_, E> {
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
        member: Option<&Traits>,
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
            ("enum" | "intEnum", _) => self.model.matches_enum(id, shape.members, value),
            ("document", _) => return Ok(()),
            ("bigInteger" | "bigDecimal", Value::String(text)) => {
                is_valid_number(text)
                    && (shape.kind == "bigDecimal" || !text.contains(['.', 'e', 'E']))
            }
            (kind, _) => defaults::is_scalar_value(kind, value),
        };
        if !valid {
            return self.invalid(format!("{path}: expected {} value for {id}", shape.kind));
        }
        if let Some(error) = constraint_error(shape.kind, value, shape.traits, member) {
            let reason = match error {
                ConstraintError::InvalidBlobEncoding => "invalid Base64 blob".into(),
                ConstraintError::Violation(reason) => reason,
            };
            self.invalid(format!("{path}: {reason}"))?;
        }
        if id == PATTERN
            && let Value::String(pattern) = value
            && let Err(error) = compile_pattern(pattern)
        {
            self.invalid(format!("{path}: invalid pattern {pattern:?}: {error}"))?;
        }
        match value {
            Value::Array(items) => {
                for (i, item) in items.iter().enumerate() {
                    if depth == 0 {
                        self.index = Some(i);
                    }
                    self.collection(&shape, "member", item, &format!("{path}[{i}]"), depth)?;
                }
                if (shape.traits.contains_key(UNIQUE_ITEMS)
                    || member.is_some_and(|traits| traits.contains_key(UNIQUE_ITEMS)))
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
                Some(Value::Null) if required || union => {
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

pub(super) enum ConstraintError {
    InvalidBlobEncoding,
    Violation(String),
}

pub(super) fn constraint_error(
    kind: &str,
    value: &Value,
    target: &Traits,
    member: Option<&Traits>,
) -> Option<ConstraintError> {
    let effective = |id: &str| {
        member
            .and_then(|traits| traits.get(id))
            .or_else(|| target.get(id))
    };
    let length = match (kind, value) {
        ("blob", Value::String(text)) => match base64_len(text) {
            Some(length) => Some(length),
            None => return Some(ConstraintError::InvalidBlobEncoding),
        },
        ("string" | "enum", Value::String(text)) => {
            if let Some(Value::String(pattern)) = effective(PATTERN)
                && let Ok(regex) = compile_pattern(pattern)
                && regex.find(text).is_none()
            {
                return Some(ConstraintError::Violation(format!(
                    "does not match pattern {pattern:?}"
                )));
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
    let bounds = effective("smithy.api#range")?;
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
    bound_error("smithy.api#range", bounds, node_text(value)?)
}

// The Java decoder allows omitted padding but rejects partial or extra padding.
fn base64_len(text: &str) -> Option<usize> {
    let data = text.trim_end_matches('=');
    let padding = text.len() - data.len();
    (matches!((data.len() % 4, padding), (0, 0) | (2, 0 | 2) | (3, 0 | 1))
        && data
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/')))
    .then(|| data.len() / 4 * 3 + data.len() % 4 * 3 / 4)
}

fn compile_pattern(pattern: &str) -> Result<regress::Regex, regress::Error> {
    regress::Regex::with_flags(pattern, "u")
}

fn node_text(value: &Value) -> Option<&str> {
    match value {
        Value::Number(text) | Value::String(text) => Some(text),
        _ => None,
    }
}

fn bound_error(constraint: &str, bounds: &Value, actual: &str) -> Option<ConstraintError> {
    let Value::Object(bounds) = bounds else {
        return None;
    };
    if actual == "NaN" {
        return Some(ConstraintError::Violation(format!(
            "{constraint} requires an ordered number, found NaN"
        )));
    }
    for (name, invalid) in [("min", Ordering::Less), ("max", Ordering::Greater)] {
        if let Some(limit) = bounds
            .get(name)
            .filter(|value| constraint != LENGTH || defaults::is_scalar_value("long", value))
            .and_then(node_text)
            .filter(|s| is_valid_number(s))
            && match actual {
                "Infinity" => invalid == Ordering::Greater,
                "-Infinity" => invalid == Ordering::Less,
                _ => metadata::compare_numbers(actual, limit) == invalid,
            }
        {
            return Some(ConstraintError::Violation(format!(
                "{constraint} {name} {limit}, found {actual}"
            )));
        }
    }
    None
}
