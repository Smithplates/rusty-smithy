use std::env;

use serde_json::{Map, Value};

pub(super) fn parse(text: &str) -> Result<Value, String> {
    let mut value = serde_json::from_str(&without_comments(text)).map_err(|e| e.to_string())?;
    if text.contains("${") {
        expand(&mut value)?;
    }
    Ok(value)
}

fn without_comments(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut result = String::with_capacity(text.len());
    let mut quoted = false;
    while let Some(c) = chars.next() {
        if !quoted && c == '/' && chars.peek() == Some(&'/') {
            while chars.next_if(|c| !matches!(c, '\r' | '\n')).is_some() {}
            continue;
        }
        result.push(c);
        if c == '"' {
            quoted = !quoted;
        }
        if quoted && c == '\\' {
            result.extend(chars.next());
        }
    }
    result
}

fn expand(value: &mut Value) -> Result<(), String> {
    match value {
        Value::Object(map) => {
            for (key, mut child) in std::mem::take(map) {
                expand(&mut child)?;
                drop(map.insert(expand_string(&key)?, child));
            }
        }
        Value::Array(array) => array.iter_mut().try_for_each(expand)?,
        Value::String(s) => *s = expand_string(s)?,
        _ => {}
    }
    Ok(())
}

fn expand_string(mut text: &str) -> Result<String, String> {
    let mut result = String::new();
    let mut after_match = false;
    while let Some((prefix, rest)) = text.split_once("${") {
        result.push_str(prefix);
        // The Java matcher consumes a preceding character unless at string start.
        if (after_match && prefix.is_empty()) || prefix.ends_with('\\') || rest.starts_with('}') {
            result.push_str("${");
            text = rest;
            after_match = false;
            continue;
        }
        let Some((key, suffix)) = rest.split_once('}') else {
            result.push_str("${");
            text = rest;
            break;
        };
        if key == "SMITHY_ROOT_DIR" {
            result.push_str(
                &env::current_dir()
                    .map_err(|e| e.to_string())?
                    .to_string_lossy(),
            );
        } else {
            result.push_str(&env::var(key).map_err(|_| {
                format!("Unable to expand variable `{key}` to an environment variable")
            })?);
        }
        text = suffix;
        after_match = true;
    }
    result.push_str(text);
    Ok(result.replace("\\$", "$"))
}

/// Replace whole string values in a JSON document once. Keys and partial matches
/// are preserved, and replacement values can have any JSON type.
pub fn substitute_values(value: &mut Value, replacements: &Map<String, Value>) {
    let mut pending = vec![value];
    while let Some(node) = pending.pop() {
        match node {
            Value::Object(map) => pending.extend(map.values_mut()),
            Value::Array(array) => pending.extend(array),
            Value::String(key) => {
                if let Some(replacement) = replacements.get(key) {
                    *node = replacement.clone();
                }
            }
            _ => {}
        }
    }
}
