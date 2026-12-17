//! Transform assembled Smithy 2.0 models into JSON ASTs and canonical IDL.
//! Source comments, imports and positions belong to the parser, not the model.

mod idl;
mod json;

use std::collections::HashSet;

use rusty_smithy_interpreter::{MetadataValue, Model, ResolvedShape, prelude};
use rusty_smithy_parser::{is_valid_identifier, is_valid_number};

pub use idl::to_idl;
pub use json::{from_json_ast, from_json_reader, to_json_ast, to_json_writer};

fn validate_model(model: &Model) -> Result<(), String> {
    for (id, shape) in &model.shapes {
        let Some((namespace, name)) = id.split_once('#') else {
            return Err(format!("expected absolute shape ID: {id}"));
        };
        if !namespace.split('.').all(is_valid_identifier)
            || !is_valid_identifier(name)
            || prelude::is_reserved_declaration(id)
        {
            return Err(format!("invalid user shape ID: {id}"));
        }
        if let ResolvedShape::Structure(members) = shape {
            let mut names = HashSet::new();
            for member in members {
                if !is_valid_identifier(&member.name) || !names.insert(&member.name) {
                    return Err(format!("invalid or repeated member {id}${}", member.name));
                }
                if !model.shapes.contains_key(&member.target)
                    && !prelude::is_member_target_from(&member.target, namespace)
                {
                    return Err(format!(
                        "unknown target {} for {id}${}",
                        member.target, member.name
                    ));
                }
            }
        }
    }
    model
        .metadata
        .values()
        .try_for_each(|value| validate_value(value, 0))
}

fn validate_value(value: &MetadataValue, depth: usize) -> Result<(), String> {
    match value {
        MetadataValue::Object(_) | MetadataValue::Array(_)
            if depth >= rusty_smithy_ast::MAX_NODE_DEPTH =>
        {
            Err("metadata exceeds 64 containers".into())
        }
        MetadataValue::Object(entries) => entries
            .values()
            .try_for_each(|value| validate_value(value, depth + 1)),
        MetadataValue::Array(items) => items
            .iter()
            .try_for_each(|value| validate_value(value, depth + 1)),
        MetadataValue::Number(text) if !is_valid_number(text) => {
            Err(format!("invalid metadata number: {text}"))
        }
        _ => Ok(()),
    }
}
