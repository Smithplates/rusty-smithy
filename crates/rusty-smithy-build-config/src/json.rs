use std::env;
use std::fmt;

use serde::de::{MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, value::RawValue};

pub(super) fn parse(text: &str) -> Result<Value, String> {
    let should_expand = text.contains("${");
    let scope = Scope::Config { should_expand };
    let mut value = parse_value(&mask_comments(text), scope).map_err(|e| e.to_string())?;
    if should_expand {
        expand(&mut value, scope)?;
    }
    Ok(value)
}

#[derive(Clone, Copy)]
enum Scope {
    Config { should_expand: bool },
    Github,
    Literal,
}

impl Scope {
    fn child(self, key: &str) -> Self {
        let Self::Config { should_expand } = self else {
            return self;
        };
        // Only preview variable provider names. The expansion pass visits
        // children before reporting errors in keys or coalescing them.
        if key == "github"
            || (should_expand
                && key.contains("${")
                && expand_string(key).is_ok_and(|s| s == "github"))
        {
            Self::Github
        } else {
            Self::Literal
        }
    }

    fn check_key(self, map: &Map<String, Value>, key: &str) -> Result<(), &'static str> {
        if matches!(self, Self::Github) && map.contains_key(key) {
            return Err("Duplicate github key");
        }
        Ok(())
    }
}

fn parse_value(json: &str, scope: Scope) -> serde_json::Result<Value> {
    if json.contains("$serde_json::private::")
        || json.contains("\\u")
        || (matches!(scope, Scope::Config { .. })
            && (json.contains("\"github\"") || json.contains("${")))
    {
        parse_literal(json.trim_start_matches([' ', '\n', '\r', '\t']), 0, scope)
    } else {
        serde_json::from_str(json)
    }
}

fn parse_literal(json: &str, depth: usize, scope: Scope) -> serde_json::Result<Value> {
    // Match serde_json's default limit for nested containers.
    if depth >= 127 && json.starts_with(['{', '[']) {
        return Err(serde::de::Error::custom(
            "JSON nesting exceeds 127 containers",
        ));
    }
    if json.starts_with('{') {
        let mut deserializer = serde_json::Deserializer::from_str(json);
        let value = deserializer.deserialize_map(ReadObject { depth, scope })?;
        deserializer.end()?;
        Ok(value)
    } else if json.starts_with('[') {
        serde_json::from_str::<Vec<&RawValue>>(json)?
            .into_iter()
            .map(|value| parse_literal(value.get(), depth + 1, scope))
            .collect::<Result<_, _>>()
            .map(Value::Array)
    } else {
        serde_json::from_str(json)
    }
}

/// Keep opaque settings out of `serde_json`'s `Value` visitor, which treats
/// private marker keys as type tags even when deserializing an existing tree.
pub(super) struct LiteralValue(pub(super) Value);

impl<'de> Deserialize<'de> for LiteralValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        parse_value(raw.get(), Scope::Literal)
            .map(Self)
            .map_err(serde::de::Error::custom)
    }
}

struct ReadObject {
    depth: usize,
    scope: Scope,
}

impl<'de> Visitor<'de> for ReadObject {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "a JSON object at nesting depth {}", self.depth)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Self::Value, A::Error> {
        let mut map = Map::new();
        while let Some((key, raw)) = entries.next_entry::<String, &RawValue>()? {
            let scope = self.scope.child(&key);
            scope
                .check_key(&map, &key)
                .map_err(serde::de::Error::custom)?;
            let value = parse_literal(raw.get(), self.depth + 1, scope)
                .map_err(serde::de::Error::custom)?;
            drop(map.insert(key, value));
        }
        Ok(Value::Object(map))
    }
}

/// Mask line comments without moving any token's byte offset.
pub(super) fn mask_comments(text: &str) -> String {
    let mut chars = text.chars().peekable();
    let mut result = String::with_capacity(text.len());
    let mut quoted = false;
    while let Some(c) = chars.next() {
        if !quoted && c == '/' && chars.peek() == Some(&'/') {
            result.push(' ');
            while let Some(c) = chars.next_if(|c| !matches!(c, '\r' | '\n')) {
                result.extend(std::iter::repeat_n(' ', c.len_utf8()));
            }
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

fn expand(value: &mut Value, scope: Scope) -> Result<(), String> {
    match value {
        Value::Object(map) => {
            for (key, mut child) in std::mem::take(map) {
                let scope = scope.child(&key);
                expand(&mut child, scope)?;
                let expanded = expand_string(&key)?;
                scope.check_key(map, &expanded)?;
                drop(map.insert(expanded, child));
            }
        }
        Value::Array(array) => array
            .iter_mut()
            .try_for_each(|child| expand(child, scope))?,
        Value::String(s) => *s = expand_string(s)?,
        _ => {}
    }
    Ok(())
}

pub(super) fn expand_string(mut text: &str) -> Result<String, String> {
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
