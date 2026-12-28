use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

use rusty_smithy_ast::{
    EnumKind, Lifecycle, SimpleType, is_valid_absolute_root_id, is_valid_identifier,
};
use rusty_smithy_interpreter::{
    DiagnosticKind, MetadataValue, Model, ResolvedMember, ResolvedOperation, ResolvedResource,
    ResolvedService, ResolvedShape, Traits, prelude,
};
use serde::Deserialize;
use serde_json::value::RawValue;

use super::{InputObject, Object, VERSION, parse};
use crate::idl::MemberApplies;

/// A decoded model and its first semantic error, for diagnostic plugins.
#[derive(Debug)]
pub(super) struct JsonModelReport {
    /// Expanded but not necessarily valid. Check `error` before generation.
    pub model: Model,
    /// Semantic validation failure, if any.
    pub error: Option<String>,
    pub critical: bool,
}

pub(super) fn inspect(
    json: &str,
    removed_traits: &BTreeSet<String>,
) -> Result<JsonModelReport, String> {
    let (mut model, empty_applies) = decode(json, None)?;
    let parents = std::mem::take(&mut model.mixins);
    let model = model
        .into_expanded_mixins(&parents)
        .map_err(|e| e.to_string())?;
    // Keep the first error for diagnostic plugins, but continue far enough to
    // know whether effective targets, traits and defaults are safe to inspect.
    let mut first = None;
    let failure = crate::validate_model(
        crate::ValidationInput::Model(&model),
        &empty_applies,
        removed_traits,
        |kind| {
            if !kind.is_noncritical_validation_error(Some(&model)) {
                return Err(kind);
            }
            let _ = first.get_or_insert_with(|| kind.to_string());
            Ok(())
        },
    )
    .err();
    Ok(JsonModelReport {
        model,
        critical: failure.is_some(),
        error: first.or(failure),
    })
}

/// Convert a Smithy 2.x JSON AST to IDL documents for joint assembly.
///
/// References, traits and mixins can be defined in other documents. Assemble
/// all returned documents together with those dependencies before use.
///
/// # Errors
///
/// Rejects malformed JSON AST syntax, invalid identifiers and declarations
/// that cannot be represented in IDL, including empty member applies.
pub fn json_ast_to_idl(json: &str) -> Result<BTreeMap<String, String>, String> {
    let mut applies = MemberApplies::default();
    let (model, empty) = decode(json, Some(&mut applies))?;
    if let Some(target) = empty.first() {
        return Err(format!("cannot represent empty apply for {target} in IDL"));
    }
    for (id, shape) in &model.shapes {
        let _ = crate::validate_names(id, shape)?;
        if let ResolvedShape::Service(service) = shape {
            for target in service.rename.keys() {
                check_target(target)?;
            }
        }
        for member in shape.members() {
            if !is_valid_identifier(&member.name) {
                return Err(format!("invalid member {id}${}", member.name));
            }
            if matches!(shape, ResolvedShape::Enum(..))
                && member.target != rusty_smithy_interpreter::UNIT
            {
                return Err(format!(
                    "expected smithy.api#Unit target for {id}${}",
                    member.name
                ));
            }
        }
    }
    for (target, _) in applies.before.iter().chain(&applies.after) {
        if !target.split_once('$').is_some_and(|(root, name)| {
            is_valid_absolute_root_id(root) && is_valid_identifier(name)
        }) {
            return Err(format!("invalid apply target {target:?}"));
        }
    }
    crate::idl::write_documents(&model, Some(&applies))
}

fn decode(
    json: &str,
    mut separate_applies: Option<&mut MemberApplies>,
) -> Result<(Model, Vec<String>), String> {
    let root: InputObject<'_> = parse(json)?;
    root.check_fields(&["smithy", "metadata", "shapes"])?;
    let version: String = root.require("smithy")?;
    if !matches!(version.as_str(), "2" | VERSION | "2.1") {
        return Err(format!("unsupported Smithy version {version:?}"));
    }

    let mut model = Model {
        metadata: root.read_nodes("metadata")?,
        ..Model::default()
    };
    let mut empty_applies = Vec::new();
    let mut applications = Vec::new();
    for (id, raw) in root.object_or_empty("shapes")?.0 {
        read_entry(
            raw.get(),
            &id,
            &mut model,
            &mut empty_applies,
            &mut applications,
            separate_applies.as_deref_mut(),
        )
        .map_err(|error| format!("shape {id:?}: {error}"))?;
    }
    merge_applications(&mut model, applications)?;
    Ok((model, empty_applies))
}

fn read_entry(
    json: &str,
    id: &str,
    model: &mut Model,
    empty_applies: &mut Vec<String>,
    applications: &mut Vec<(String, Traits)>,
    separate_applies: Option<&mut MemberApplies>,
) -> Result<(), String> {
    let shape: InputObject<'_> = parse(json)?;
    let kind: String = shape.require("type")?;
    if kind == "apply" {
        shape.check_fields(&["type", "traits"])?;
        let Some((owner, _)) = id.split_once('$') else {
            return Err("apply requires a member ID".into());
        };
        let destination = match separate_applies {
            Some(applies) if model.shapes.contains_key(owner) => &mut applies.after,
            Some(applies) => &mut applies.before,
            None => applications,
        };
        if !shape.read_traits(id, destination)? {
            empty_applies.push(id.to_owned());
        }
        return Ok(());
    }
    let _ = shape.read_traits(id, applications)?;
    if let Some(references) = shape.field::<Vec<InputObject<'_>>>("mixins")?
        && !references.is_empty()
    {
        let targets = references
            .iter()
            .map(InputObject::reference)
            .collect::<Result<_, _>>()?;
        drop(model.mixins.insert(id.to_owned(), targets));
    }
    let resolved = read_shape(shape, &kind, id, applications)?;
    drop(model.shapes.insert(id.to_owned(), resolved));
    Ok(())
}

fn read_shape(
    shape: InputObject<'_>,
    kind: &str,
    id: &str,
    applications: &mut Vec<(String, Traits)>,
) -> Result<ResolvedShape, String> {
    let fields = match kind {
        "service" => {
            shape.check_fields(&[
                "type",
                "mixins",
                "traits",
                "version",
                "operations",
                "resources",
                "errors",
                "rename",
            ])?;
            return Ok(ResolvedShape::Service(ResolvedService {
                version: shape.field("version")?,
                operations: shape.references("operations")?,
                resources: shape.references("resources")?,
                errors: shape.references("errors")?,
                rename: shape
                    .object_or_empty("rename")?
                    .0
                    .into_iter()
                    .map(|(key, value)| Ok((key, parse(value.get())?)))
                    .collect::<Result<_, String>>()?,
            }));
        }
        "resource" => return shape.resource().map(ResolvedShape::Resource),
        "operation" => {
            shape.check_fields(&["type", "input", "output", "errors", "traits", "mixins"])?;
            let mut operation = ResolvedOperation::default();
            if let Some(input) = shape.field::<InputObject<'_>>("input")? {
                operation.input = input.reference()?;
            }
            if let Some(output) = shape.field::<InputObject<'_>>("output")? {
                operation.output = output.reference()?;
            }
            if let Some(errors) = shape.field::<Vec<InputObject<'_>>>("errors")? {
                let targets = errors
                    .iter()
                    .map(InputObject::reference)
                    .collect::<Result<Vec<_>, _>>()?;
                operation.set_errors(targets);
            }
            return Ok(ResolvedShape::Operation(operation));
        }
        "structure" | "union" | "enum" | "intEnum" => {
            shape.check_fields(&["type", "members", "traits", "mixins"])?;
            shape.object_or_empty("members")?.0
        }
        "list" | "map" => {
            let allowed: &[&str] = if kind == "list" {
                &["type", "traits", "mixins", "member"]
            } else {
                &["type", "traits", "mixins", "key", "value"]
            };
            shape.check_fields(allowed)?;
            let mut fields = shape.0;
            fields.retain(|(name, _)| !matches!(name.as_str(), "type" | "traits" | "mixins"));
            fields
        }
        _ => {
            let kind = SimpleType::from_keyword(kind)
                .ok_or_else(|| format!("unsupported shape type {kind:?}"))?;
            shape.check_fields(&["type", "traits", "mixins"])?;
            return Ok(ResolvedShape::Simple(kind));
        }
    };
    let members = fields
        .into_iter()
        .map(|(name, raw)| {
            let member_id = format!("{id}${name}");
            let target = read_target(raw.get(), &member_id, applications)
                .map_err(|error| format!("member {name:?}: {error}"))?;
            Ok(ResolvedMember { name, target })
        })
        .collect::<Result<_, String>>()?;
    Ok(match kind {
        "list" => ResolvedShape::List(members),
        "map" => ResolvedShape::Map(members),
        "union" => ResolvedShape::Union(members),
        "enum" => ResolvedShape::Enum(EnumKind::String, members),
        "intEnum" => ResolvedShape::Enum(EnumKind::Integer, members),
        _ => ResolvedShape::Structure(members),
    })
}

fn read_target(
    json: &str,
    id: &str,
    applications: &mut Vec<(String, Traits)>,
) -> Result<String, String> {
    let member: InputObject<'_> = parse(json)?;
    member.check_fields(&["target", "traits"])?;
    let _ = member.read_traits(id, applications)?;
    let target: String = member.require("target")?;
    check_target(&target)?;
    Ok(target)
}

fn check_target(target: &str) -> Result<(), String> {
    if !is_valid_absolute_root_id(target) {
        return Err(format!(
            "expected absolute root shape ID for target, got {target:?}"
        ));
    }
    Ok(())
}

fn merge_applications(
    model: &mut Model,
    applications: Vec<(String, Traits)>,
) -> Result<(), String> {
    // Definitions can follow their applications. Replay the explicit values in
    // input order before inheriting traits.
    for (target, values) in applications {
        let existing = model.traits.entry(target.clone()).or_default();
        for (id, value) in values {
            let value = rusty_smithy_interpreter::normalize_trait_value(&id, value);
            match existing.entry(id) {
                Entry::Vacant(entry) => {
                    let _ = entry.insert(value);
                }
                Entry::Occupied(mut entry) => {
                    let kind = model
                        .shapes
                        .get(entry.key())
                        .map(ResolvedShape::keyword)
                        .or_else(|| prelude::lookup(entry.key()).map(|shape| shape.kind));
                    if !entry.get_mut().merge_trait(value, kind) {
                        let trait_id = entry.key().clone();
                        return Err(DiagnosticKind::TraitConflict { target, trait_id }.to_string());
                    }
                }
            }
        }
    }
    Ok(())
}

fn read_node(json: &str, depth: usize) -> Result<MetadataValue, String> {
    // RawValue has already checked the JSON grammar. Parsing numbers into
    // any numeric type here could change their spelling.
    Ok(match json.as_bytes().first() {
        Some(b'[' | b'{') if depth >= rusty_smithy_ast::MAX_NODE_DEPTH => {
            return Err("node nesting exceeds 64 containers".into());
        }
        Some(b'[') => MetadataValue::Array(
            parse::<Vec<&RawValue>>(json)?
                .into_iter()
                .map(|value| read_node(value.get(), depth + 1))
                .collect::<Result<_, _>>()?,
        ),
        Some(b'{') => MetadataValue::Object(
            parse::<InputObject<'_>>(json)?
                .0
                .into_iter()
                .map(|(key, value)| Ok((key, read_node(value.get(), depth + 1)?)))
                .collect::<Result<_, String>>()?,
        ),
        Some(b'"') => MetadataValue::String(parse(json)?),
        Some(b't') => MetadataValue::Boolean(true),
        Some(b'f') => MetadataValue::Boolean(false),
        Some(b'n') => MetadataValue::Null,
        Some(b'-' | b'0'..=b'9') => MetadataValue::Number(json.to_owned()),
        _ => return Err("invalid node value".into()),
    })
}

impl<'a> InputObject<'a> {
    fn resource(&self) -> Result<ResolvedResource, String> {
        let mut lifecycle = BTreeMap::new();
        for (key, raw) in &self.0 {
            if let Some(role) = Lifecycle::from_keyword(key) {
                drop(lifecycle.insert(role, parse::<Self>(raw.get())?.reference()?));
            } else if !matches!(
                key.as_str(),
                "type"
                    | "mixins"
                    | "traits"
                    | "identifiers"
                    | "properties"
                    | "operations"
                    | "collectionOperations"
                    | "resources"
            ) {
                return Err(format!("unknown field {key:?}"));
            }
        }
        let named = |field| {
            self.object_or_empty(field)?
                .0
                .into_iter()
                .map(|(key, raw)| Ok((key, parse::<Self>(raw.get())?.reference()?)))
                .collect::<Result<_, String>>()
        };
        Ok(ResolvedResource {
            identifiers: named("identifiers")?,
            properties: named("properties")?,
            operations: self.references("operations")?,
            collection_operations: self.references("collectionOperations")?,
            resources: self.references("resources")?,
            lifecycle,
        })
    }

    fn references(&self, field: &str) -> Result<BTreeSet<String>, String> {
        self.field::<Vec<Self>>(field)?
            .unwrap_or_default()
            .iter()
            .map(Self::reference)
            .collect()
    }

    fn reference(&self) -> Result<String, String> {
        self.check_fields(&["target"])?;
        let target: String = self.require("target")?;
        check_target(&target)?;
        Ok(target)
    }

    fn read_nodes(&self, field: &str) -> Result<BTreeMap<String, MetadataValue>, String> {
        self.object_or_empty(field)?
            .0
            .into_iter()
            .map(|(key, raw)| {
                let value =
                    read_node(raw.get(), 0).map_err(|error| format!("{field} {key:?}: {error}"))?;
                Ok((key, value))
            })
            .collect()
    }

    fn read_traits(
        &self,
        target: &str,
        applications: &mut Vec<(String, Traits)>,
    ) -> Result<bool, String> {
        let values = self.read_nodes("traits")?;
        if let Some(id) = values.keys().find(|id| !is_valid_absolute_root_id(id)) {
            return Err(format!("invalid trait ID {id} on {target}"));
        }
        if values.is_empty() {
            return Ok(false);
        }
        applications.push((target.to_owned(), values));
        Ok(true)
    }

    fn check_fields(&self, allowed: &[&str]) -> Result<(), String> {
        for (key, _) in &self.0 {
            if !allowed.contains(&key.as_str()) {
                return Err(format!("unknown field {key:?}"));
            }
        }
        Ok(())
    }

    fn require<T: Deserialize<'a>>(&self, name: &str) -> Result<T, String> {
        self.field(name)?
            .ok_or_else(|| format!("missing field {name:?}"))
    }

    fn object_or_empty(&self, name: &str) -> Result<Self, String> {
        Ok(self.field(name)?.unwrap_or_else(|| Object(Vec::new())))
    }

    fn field<T: Deserialize<'a>>(&self, name: &str) -> Result<Option<T>, String> {
        self.0
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| {
                parse(value.get()).map_err(|error| format!("field {name:?}: {error}"))
            })
            .transpose()
    }
}
