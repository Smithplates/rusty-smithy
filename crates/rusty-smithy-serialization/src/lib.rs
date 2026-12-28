//! Transform assembled Smithy models into JSON ASTs and canonical IDL.
//! Source comments, imports and positions belong to the parser, not the model.

mod idl;
mod json;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use rusty_smithy_ast::{is_valid_absolute_root_id, is_valid_identifier};
use rusty_smithy_interpreter::{
    AssembledModel, DiagnosticKind, ENUM_VALUE, EntityRef, MetadataValue, Model, OperationRef,
    ResolvedShape, prelude,
};

pub use idl::{to_idl, to_idl_with_version};
pub use json::{
    ModelSnapshot, from_json_ast, from_json_reader, from_projected_json_ast, json_ast_to_idl,
    parse_json_value, to_json_ast, to_json_writer, to_projected_json_ast,
};
pub use rusty_smithy_ast::Version;

// Java ShapeId.compareTo folds ASCII case, then breaks ties by spelling.
fn compare_ids(left: &str, right: &str) -> std::cmp::Ordering {
    left.bytes()
        .map(|b| b.to_ascii_lowercase())
        .cmp(right.bytes().map(|b| b.to_ascii_lowercase()))
        .then_with(|| left.cmp(right))
}

enum Field<'a> {
    Version(&'a str),
    Rename(&'a BTreeMap<String, String>),
    Named(&'a BTreeMap<String, String>),
    Target(&'a str),
    Targets(Vec<&'a str>),
}

type Fields<'a> = Vec<(&'static str, Field<'a>)>;

fn add_targets<'a>(fields: &mut Fields<'a>, name: &'static str, ids: &'a BTreeSet<String>) {
    if !ids.is_empty() {
        let mut sorted: Vec<_> = ids.iter().map(String::as_str).collect();
        sorted.sort_unstable_by(|left, right| compare_ids(left, right));
        fields.push((name, Field::Targets(sorted)));
    }
}

fn operation_fields(operation: OperationRef<'_>) -> Fields<'_> {
    let mut fields = vec![
        ("input", Field::Target(operation.input)),
        ("output", Field::Target(operation.output)),
    ];
    if !operation.errors.is_empty() {
        fields.push((
            "errors",
            Field::Targets(operation.errors.iter().map(String::as_str).collect()),
        ));
    }
    fields
}

fn entity_fields(entity: EntityRef<'_>) -> Fields<'_> {
    let mut fields = Vec::new();
    match entity {
        EntityRef::Service(service) => {
            if let Some(version) = &service.version {
                fields.push(("version", Field::Version(version)));
            }
            add_targets(&mut fields, "operations", &service.operations);
            add_targets(&mut fields, "resources", &service.resources);
            add_targets(&mut fields, "errors", &service.errors);
            if !service.rename.is_empty() {
                fields.push(("rename", Field::Rename(&service.rename)));
            }
        }
        EntityRef::Resource(resource) => {
            for (key, map) in [
                ("identifiers", &resource.identifiers),
                ("properties", &resource.properties),
            ] {
                if !map.is_empty() {
                    fields.push((key, Field::Named(map)));
                }
            }
            fields.extend(
                resource
                    .lifecycle
                    .iter()
                    .map(|(role, id)| (role.keyword(), Field::Target(id))),
            );
            add_targets(&mut fields, "operations", &resource.operations);
            add_targets(
                &mut fields,
                "collectionOperations",
                &resource.collection_operations,
            );
            add_targets(&mut fields, "resources", &resource.resources);
        }
    }
    fields
}

fn validate_names<'a>(id: &'a str, shape: &ResolvedShape) -> Result<&'a str, String> {
    let Some((namespace, _)) = id.split_once('#') else {
        return Err(format!("expected absolute shape ID: {id}"));
    };
    if !is_valid_absolute_root_id(id) || prelude::is_reserved_declaration(id) {
        return Err(format!("invalid user shape ID: {id}"));
    }
    if let ResolvedShape::Service(service) = shape
        && service
            .rename
            .values()
            .any(|name| !is_valid_identifier(name))
    {
        return Err(format!("invalid contextual name in {id}"));
    }
    if let ResolvedShape::Resource(resource) = shape
        && resource
            .identifiers
            .keys()
            .chain(resource.properties.keys())
            .any(|name| !is_valid_identifier(name))
    {
        return Err(format!("invalid resource field name in {id}"));
    }
    Ok(namespace)
}

fn validate_for_write(model: &Model) -> Result<(), String> {
    validate_projection_for_write(model, &BTreeSet::new())
}

fn validate_projection_for_write(
    model: &Model,
    removed_traits: &BTreeSet<String>,
) -> Result<(), String> {
    model.validate_mixins().map_err(|error| error.to_string())?;
    validate_model(ValidationInput::Model(model), &[], removed_traits, Err)
}

#[derive(Clone, Copy)]
enum ValidationInput<'a> {
    Model(&'a Model),
    Assembled(&'a AssembledModel),
}

fn validate_model(
    input: ValidationInput<'_>,
    empty_applies: &[String],
    removed_traits: &BTreeSet<String>,
    mut report: impl FnMut(String) -> Result<(), String>,
) -> Result<(), String> {
    let model = match input {
        ValidationInput::Model(model) => model,
        ValidationInput::Assembled(assembled) => assembled.model(),
    };
    match input {
        ValidationInput::Model(model) => {
            model.validate_relationships(|kind| report(kind.to_string()).map_err(|_| kind))
        }
        ValidationInput::Assembled(assembled) => model
            .validate_operation_targets()
            .and_then(|()| assembled.validate_entities()),
    }
    .map_err(|error| error.to_string())?;
    let mut member_ids = HashSet::new();
    let mut checked_targets = HashSet::new();
    for (id, shape) in &model.shapes {
        let namespace = validate_names(id, shape)?;
        for member in shape.members() {
            if !is_valid_identifier(&member.name)
                || !member_ids.insert((id.as_str(), member.name.as_str()))
            {
                return Err(format!("invalid or repeated member {id}${}", member.name));
            }
            // Enum members have separate Unit checks. Other data targets
            // depend on the referring namespace, not on the member name.
            if matches!(shape, ResolvedShape::Enum(..))
                || !checked_targets.insert((namespace, member.target.as_str()))
            {
                continue;
            }
            let target = model.shapes.get(&member.target);
            if model.is_operation_or_io(&member.target)
                || matches!(
                    target,
                    Some(ResolvedShape::Service(_) | ResolvedShape::Resource(_))
                )
            {
                let error = format!(
                    "invalid member target {} for {id}${}",
                    member.target, member.name
                );
                if !matches!(target, Some(ResolvedShape::Structure(_))) {
                    return Err(error);
                }
                report(error)?;
            }
            if model.is_trait(&member.target) {
                return Err(format!(
                    "trait {} cannot be a data target for {id}${}",
                    member.target, member.name
                ));
            }
            if model.is_mixin(&member.target) {
                return Err(format!(
                    "mixin {} cannot be a data target for {id}${}",
                    member.target, member.name
                ));
            }
            if target.is_none() && !prelude::is_member_target_from(&member.target, namespace) {
                let error = format!("unknown target {} for {id}${}", member.target, member.name);
                if !prelude::is_member_target_from(&member.target, "smithy.api") {
                    return Err(error);
                }
                report(error)?;
            }
            if model.is_target_private_from(&member.target, namespace) {
                report(DiagnosticKind::PrivateTarget(member.target.clone()).to_string())?;
            }
        }
    }
    let mut report = |kind: DiagnosticKind| {
        if kind.is_noncritical_validation_error(Some(model)) {
            report(kind.to_string()).map_err(|_| kind)
        } else {
            Err(kind)
        }
    };
    model
        .visit_aggregate_errors(&mut report)
        .map_err(|error| error.to_string())?;
    let enums = model
        .validate_enum_values()
        .map_err(|error| error.to_string())?;
    validate_applications(model, &member_ids, empty_applies, removed_traits)?;
    enums
        .validate_defaults()
        .and_then(|()| model.visit_protocol_index_errors(|_, kind| report(kind)))
        .and_then(|()| model.validate_trait_values())
        .and_then(|()| match input {
            ValidationInput::Model(model) => model
                .validate_trait_conflicts()
                .and_then(|()| model.validate_trait_selectors()),
            // Published assemblies have already passed the conflict check.
            ValidationInput::Assembled(assembled) => assembled.validate_trait_selectors(),
        })
        .map_err(|error| error.to_string())?;
    model
        .metadata
        .values()
        .try_for_each(MetadataValue::validate_node)
}

fn validate_applications(
    model: &Model,
    member_ids: &HashSet<(&str, &str)>,
    empty_applies: &[String],
    removed_traits: &BTreeSet<String>,
) -> Result<(), String> {
    let applications = model
        .traits
        .iter()
        .map(|(target, traits)| (target, Some(traits)))
        .chain(empty_applies.iter().map(|target| (target, None)));
    let mut checked_traits = HashSet::new();
    for (target, traits) in applications {
        let member = target.split_once('$');
        let exists = match member {
            Some(member) => member_ids.contains(&member),
            None => model.shapes.contains_key(target),
        };
        if !exists {
            return Err(format!("unknown trait target {target}"));
        }
        let Some(traits) = traits else {
            continue;
        };
        if traits.is_empty() {
            return Err(format!("empty trait set for {target}"));
        }
        if traits.contains_key(ENUM_VALUE)
            && !member.is_some_and(|(root, _)| {
                matches!(model.shapes.get(root), Some(ResolvedShape::Enum(..)))
            })
        {
            return Err(DiagnosticKind::InvalidEnumValueTarget(target.clone()).to_string());
        }
        for (id, value) in traits {
            if checked_traits.insert(id.as_str()) {
                if !(model.is_trait(id)
                    || removed_traits.contains(id) && !model.shapes.contains_key(id))
                {
                    return Err(format!("invalid trait ID {id} on {target}"));
                }
                if model.is_mixin(id) {
                    return Err(DiagnosticKind::MixinTrait(id.clone()).to_string());
                }
            }
            value.validate_node()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rusty_smithy_interpreter::{MetadataValue, Traits, assemble};
    use rusty_smithy_parser::parse_document;
    use test_case::test_case;

    use super::{from_json_ast, to_idl, to_json_ast};

    #[test_case("null"; "explicit null")]
    #[test_case(r#"{"a":[true,-0,2.00E+03,"ns#S"]}"#; "nested node")]
    #[test_case("{}"; "empty object")]
    fn round_trips_explicit_traits(value: &str) {
        let json = concat!(
            r#"{"smithy":"2.0","shapes":{"ns#S":{"type":"structure","members":{"a":{"#,
            r#""target":"smithy.api#String","traits":{"ns#note":VALUE,"smithy.api#required":{}}}},"#,
            r#""traits":{"smithy.api#documentation":"Text"}},"#,
            r#""ns#note":{"type":"document","traits":{"smithy.api#trait":{}}}}}"#
        ).replace("VALUE", value);
        let model = from_json_ast(&json).unwrap();
        assert_eq!(to_json_ast(&model).unwrap(), json);
        let files = to_idl(&model).unwrap();
        let source = &files["ns.smithy"];
        assert!(source.contains(&format!(
            "    @ns#note({value})\n    @smithy.api#required({{}})\n"
        )));
        let doc = parse_document(source).unwrap();
        assert_eq!(assemble(&[("ns.smithy", &doc)]).unwrap(), model);
    }

    #[test_case("ns#Missing", "smithy.api#required", "unknown trait target"; "missing root")]
    #[test_case("ns#S$missing", "smithy.api#required", "unknown trait target"; "missing member")]
    #[test_case("ns#S", "ns#Missing", "invalid trait ID"; "missing trait")]
    #[test_case("ns#S", "", "empty trait set"; "empty set")]
    #[test_case("ns#S", "smithy.api#length", "invalid node number"; "invalid number")]
    fn rejects_invalid_trait_maps(target: &str, id: &str, reason: &str) {
        let mut model =
            from_json_ast(r#"{"smithy":"2","shapes":{"ns#S":{"type":"structure"}}}"#).unwrap();
        let traits = if id.is_empty() {
            Traits::new()
        } else {
            Traits::from([(id.into(), MetadataValue::Number("01".into()))])
        };
        drop(model.traits.insert(target.into(), traits));
        assert!(to_json_ast(&model).unwrap_err().contains(reason));
        assert!(to_idl(&model).unwrap_err().contains(reason));
    }
}
