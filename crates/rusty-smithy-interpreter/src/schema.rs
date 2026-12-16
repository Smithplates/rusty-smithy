//! Validate effective trait nodes against user definitions and the private prelude graph.

use std::collections::BTreeMap;
use std::sync::LazyLock;

use crate::{
    Diagnostic, DiagnosticKind as Kind, ENUM_VALUE, Emit, MetadataValue as Value, Model,
    ResolvedMember, Traits, defaults, metadata, prelude, traits::Origins,
};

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
        let valid = match shape.kind {
            "list" => matches!(value, Value::Array(_)),
            "map" | "structure" | "union" => matches!(value, Value::Object(_)),
            "enum" | "intEnum" => self.model.matches_enum(id, shape.members, value),
            "document" => return Ok(()),
            kind => defaults::is_scalar_value(kind, value),
        };
        if !valid {
            return self.invalid(format!("{path}: expected {} value for {id}", shape.kind));
        }
        if let Some(reason) = member
            .and_then(|traits| constraint_error(shape.kind, traits, value))
            .or_else(|| constraint_error(shape.kind, shape.traits, value))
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
        for member in shape.members {
            let name = &member.name;
            let traits = self.model.schema_traits(&format!("{}${name}", shape.id));
            let required = traits.contains_key("smithy.api#required");
            match entries.get(name) {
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
        for name in entries.keys() {
            if !shape.members.iter().any(|m| m.name == *name) {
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

fn constraint_error(kind: &str, traits: &Traits, value: &Value) -> Option<String> {
    let constraint = if matches!(value, Value::Number(_)) {
        "smithy.api#range"
    } else {
        "smithy.api#length"
    };
    let Value::Object(bounds) = traits.get(constraint)? else {
        return None;
    };
    let length;
    let actual = if let Value::Number(n) = value {
        n
    } else {
        length = match value {
            Value::String(s) if kind == "blob" => s.len(),
            Value::String(s) => s.chars().count(),
            Value::Array(items) => items.len(),
            Value::Object(entries) => entries.len(),
            _ => return None,
        }
        .to_string();
        &length
    };
    for (name, invalid) in [
        ("min", std::cmp::Ordering::Less),
        ("max", std::cmp::Ordering::Greater),
    ] {
        if let Some(Value::Number(limit)) = bounds.get(name)
            && metadata::compare_numbers(actual, limit) == invalid
        {
            return Some(format!("{constraint} {name} {limit}, found {actual}"));
        }
    }
    None
}
