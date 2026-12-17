//! Validate effective trait nodes against user definitions and the private prelude graph.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::LazyLock;

use rusty_smithy_parser::is_valid_number;

mod equality;

use crate::{
    Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, MetadataValue as Value, Model,
    ResolvedMember, ShapeId, Traits, defaults, metadata, metadata::NumberParts, prelude,
    traits::Origins,
};

const ENUM: &str = "smithy.api#enum";
const ID_REF: &str = "smithy.api#idRef";
const LENGTH: &str = "smithy.api#length";
const PATTERN: &str = "smithy.api#pattern";
const RANGE: &str = "smithy.api#range";
const UNIQUE_ITEMS: &str = "smithy.api#uniqueItems";

type CompiledPattern = Result<regress::Regex, regress::Error>;

#[derive(Default)]
pub(super) struct ValidationCache<'a> {
    patterns: HashMap<&'a str, Rc<CompiledPattern>>,
    // Key by trait node identity; the model is immutable during a pass.
    pattern_nodes: HashMap<*const Value, Rc<CompiledPattern>>,
    enum_values: HashMap<*const Value, HashSet<&'a str>>,
    prelude_definitions: HashMap<(&'static str, *const Value), bool>,
    bounds: HashMap<(&'static str, *const Value), Option<Bounds<'a>>>,
    member_names: HashMap<&'a str, HashSet<&'a str>>,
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
        let mut cache = ValidationCache::default();
        for (target, traits) in &self.traits {
            for (id, value) in traits {
                self.visit_trait_value(target, id, value, &mut cache, reject_invalid_trait)?;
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
                if self.is_trait(id) && !self.is_mixin(id) {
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
        if id == crate::indexes::IDX
            || id == crate::indexes::INDEXED && !crate::indexes::is_valid_indexed_value(value)
        {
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
            && !bounds.contains_key("min")
            && !bounds.contains_key("max")
        {
            visitor.invalid(format!("$: {id} requires min or max"))?;
        }
        if id == PATTERN
            && let Value::String(pattern) = value
            && let Err(error) = visitor.cache.compile_pattern(value, pattern)
        {
            let reason = format!("$: invalid pattern {pattern:?}: {error}");
            visitor.invalid(reason)?;
        }
        visitor.visit(id, value, "$", 0, None)
    }
}

fn reject_invalid_trait(_: Option<usize>, kind: Kind) -> Result<(), Kind> {
    match kind {
        Kind::UnknownTraitField(..) => Ok(()),
        _ => Err(kind),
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
        if let Some(error) = constraint_error(
            self.model,
            self.cache,
            shape.kind,
            value,
            shape.traits,
            member,
        ) {
            let reason = error.into_reason();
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

pub(super) enum ConstraintError<'a> {
    InvalidBlobEncoding,
    Violation(String),
    Bound {
        constraint: &'static str,
        name: &'static str,
        limit: &'a str,
        actual: Cow<'a, str>,
    },
}

impl ConstraintError<'_> {
    pub(super) fn into_reason(self) -> String {
        match self {
            Self::InvalidBlobEncoding => "invalid Base64 blob".into(),
            Self::Violation(reason) => reason,
            Self::Bound {
                constraint,
                name,
                limit,
                actual,
            } => format!("{constraint} {name} {limit}, found {actual}"),
        }
    }
}

pub(super) fn constraint_error<'a: 'value, 'value>(
    model: &'a Model,
    cache: &mut ValidationCache<'a>,
    kind: &str,
    value: &'value Value,
    target: &'a Traits,
    member: Option<&'a Traits>,
) -> Option<ConstraintError<'value>> {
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
            if kind == "string"
                && let Some(definitions) = effective(ENUM)
                && let Some(values) = cache.enum_wire_values(definitions)
                && !values.contains(text.as_str())
                && cache.is_valid_prelude_trait(ENUM, definitions)
            {
                return Some(ConstraintError::Violation(format!(
                    "expected a wire value from {ENUM}"
                )));
            }
            if let Some(definition @ Value::Object(config)) = effective(ID_REF)
                && cache.is_valid_prelude_trait(ID_REF, definition)
                && let Some(reason) = cache.id_ref_error(model, text, config)
            {
                return Some(ConstraintError::Violation(reason));
            }
            if let Some(node @ Value::String(pattern)) = effective(PATTERN)
                && let Ok(regex) = cache.compile_pattern(node, pattern)
                && regex
                    .find_from_ucs2(&text.encode_utf16().collect::<Vec<_>>(), 0)
                    .next()
                    .is_none()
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
        return cache.bound_error(LENGTH, effective(LENGTH)?, length.to_string().into());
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
    cache.bound_error(RANGE, bounds, node_text(value)?.into())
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

impl<'a> ValidationCache<'a> {
    fn compile_pattern(&mut self, node: &'a Value, pattern: &'a str) -> &CompiledPattern {
        self.pattern_nodes
            .entry(std::ptr::from_ref(node))
            .or_insert_with(|| {
                Rc::clone(self.patterns.entry(pattern).or_insert_with(|| {
                    Rc::new(regress::Regex::from_unicode(
                        pattern.encode_utf16().map(u32::from),
                        "",
                    ))
                }))
            })
    }

    fn enum_wire_values(&mut self, definitions: &'a Value) -> Option<&HashSet<&'a str>> {
        let Value::Array(items) = definitions else {
            return None;
        };
        Some(
            self.enum_values
                .entry(std::ptr::from_ref(definitions))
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

    fn is_valid_prelude_trait(&mut self, id: &'static str, value: &'a Value) -> bool {
        // Leave malformed definitions and unknown field warnings to trait validation.
        static PRELUDE: Model = Model {
            shapes: BTreeMap::new(),
            metadata: BTreeMap::new(),
            traits: BTreeMap::new(),
        };
        let key = (id, std::ptr::from_ref(value));
        if let Some(&valid) = self.prelude_definitions.get(&key) {
            return valid;
        }
        let valid = PRELUDE
            .visit_trait_value(id, id, value, self, reject_invalid_trait)
            .is_ok();
        let _ = self.prelude_definitions.insert(key, valid);
        valid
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

    fn bound_error<'value>(
        &mut self,
        constraint: &'static str,
        definition: &'a Value,
        actual: Cow<'value, str>,
    ) -> Option<ConstraintError<'value>>
    where
        'a: 'value,
    {
        let bounds = self
            .bounds
            .entry((constraint, std::ptr::from_ref(definition)))
            .or_insert_with(|| Bounds::read(constraint, definition))
            .as_ref()?;
        let mut number = None;
        for (name, invalid, limit) in [
            ("min", Ordering::Less, &bounds.min),
            ("max", Ordering::Greater, &bounds.max),
        ] {
            let Some(limit) = limit else {
                continue;
            };
            if match actual.as_ref() {
                "NaN" => {
                    return Some(ConstraintError::Violation(format!(
                        "{constraint} requires an ordered number, found NaN"
                    )));
                }
                "Infinity" => invalid == Ordering::Greater,
                "-Infinity" => invalid == Ordering::Less,
                _ => {
                    number
                        .get_or_insert_with(|| NumberParts::split(&actual))
                        .compare(&limit.number)
                        == invalid
                }
            } {
                return Some(ConstraintError::Bound {
                    constraint,
                    name,
                    limit: limit.text,
                    actual,
                });
            }
        }
        None
    }
}

fn node_text(value: &Value) -> Option<&str> {
    match value {
        Value::Number(text) | Value::String(text) => Some(text),
        _ => None,
    }
}

struct Bound<'a> {
    text: &'a str,
    number: NumberParts<'a>,
}

struct Bounds<'a> {
    min: Option<Bound<'a>>,
    max: Option<Bound<'a>>,
}

impl<'a> Bounds<'a> {
    fn read(constraint: &str, definition: &'a Value) -> Option<Self> {
        let Value::Object(bounds) = definition else {
            return None;
        };
        // A malformed constraint belongs to trait validation, even if its other bound is usable.
        let read_bound = |name| {
            let Some(value) = bounds.get(name) else {
                return Some(None);
            };
            if constraint == LENGTH && !defaults::is_scalar_value("long", value) {
                return None;
            }
            let text = node_text(value).filter(|s| is_valid_number(s))?;
            Some(Some(Bound {
                text,
                number: NumberParts::split(text),
            }))
        };
        Some(Self {
            min: read_bound("min")?,
            max: read_bound("max")?,
        })
    }
}
