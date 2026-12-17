use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeSet;

use super::{Model, Schema, ValidationCache, Value, is_valid_number, parse_timestamp};
use crate::metadata::compare_values;

struct ItemKey<'a>(Cow<'a, Value>);

impl Ord for ItemKey<'_> {
    fn cmp(&self, other: &Self) -> Ordering {
        compare_values(&self.0, &other.0)
    }
}

impl PartialOrd for ItemKey<'_> {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl PartialEq for ItemKey<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.cmp(other).is_eq()
    }
}

impl Eq for ItemKey<'_> {}

impl Model {
    pub(super) fn duplicate_item<'a>(
        &'a self,
        cache: &mut ValidationCache<'a>,
        shape: &Schema<'a>,
        items: &[Value],
    ) -> Option<usize> {
        let member = cache.member(shape, "member")?;
        let target = self.schema(&member.target)?;
        let mut seen = BTreeSet::new();
        items.iter().position(|item| {
            let value = if matches!(
                target.kind,
                "bigInteger"
                    | "bigDecimal"
                    | "blob"
                    | "timestamp"
                    | "list"
                    | "map"
                    | "structure"
                    | "union"
            ) {
                let mut key = item.clone();
                self.normalize_item(cache, &target, &mut key);
                Cow::Owned(key)
            } else {
                Cow::Borrowed(item)
            };
            !seen.insert(ItemKey(value))
        })
    }

    // Normalize alternate representations only for equality, leaving the model untouched.
    fn normalize_item<'a>(
        &'a self,
        cache: &mut ValidationCache<'a>,
        shape: &Schema<'a>,
        item: &mut Value,
    ) {
        match (shape.kind, item) {
            ("bigInteger" | "bigDecimal" | "timestamp", value) => {
                normalize_number(shape.kind, value);
            }
            ("blob", Value::String(text)) => normalize_blob(text),
            ("list", Value::Array(items)) => {
                if let Some(member) = cache.member(shape, "member")
                    && let Some(schema) = self.schema(&member.target)
                {
                    for item in items {
                        self.normalize_item(cache, &schema, item);
                    }
                }
            }
            ("map", Value::Object(entries)) => {
                if let Some(member) = cache.member(shape, "value")
                    && let Some(schema) = self.schema(&member.target)
                {
                    for item in entries.values_mut() {
                        self.normalize_item(cache, &schema, item);
                    }
                }
            }
            ("structure", Value::Object(entries)) => {
                for member in shape.members {
                    if let Some(item) = entries.get_mut(&member.name)
                        && let Some(schema) = self.schema(&member.target)
                    {
                        self.normalize_item(cache, &schema, item);
                    }
                }
            }
            ("union", Value::Object(entries)) => {
                for (name, item) in entries {
                    if let Some(member) = cache.member(shape, name)
                        && let Some(schema) = self.schema(&member.target)
                    {
                        self.normalize_item(cache, &schema, item);
                    }
                }
            }
            _ => {}
        }
    }
}

fn normalize_number(kind: &str, value: &mut Value) {
    if let Value::String(text) = value {
        if kind == "timestamp" {
            if let Some(key) = timestamp_key(text) {
                *value = key;
            }
        } else if is_valid_number(text) {
            *value = Value::Number(std::mem::take(text));
        }
    }
    if let Value::Number(text) = value
        && kind != "bigInteger"
        && !text.contains(['.', 'e', 'E'])
    {
        text.push_str("e0");
    }
}

fn timestamp_key(text: &str) -> Option<Value> {
    let date = parse_timestamp(text)?;
    let seconds = date.timestamp();
    // Keep all accepted fractional digits; the parsed date only carries nanoseconds.
    let fraction = text
        .trim_end_matches(['Z', 'z'])
        .split_once('.')
        .map_or("", |(_, digits)| digits.trim_end_matches('0'));
    if date.timestamp_subsec_nanos() >= 1_000_000_000 {
        // Epoch values cannot represent the intervening leap second.
        return Some(Value::String(format!("{seconds}:60.{fraction}")));
    }
    if fraction.is_empty() {
        return Some(Value::Number(format!("{seconds}e0")));
    }
    if seconds >= 0 {
        return Some(Value::Number(format!("{seconds}.{fraction}")));
    }
    // Convert a negative floor second plus a positive fraction to signed decimal.
    let last = fraction.len() - 1;
    let complement: String = fraction
        .bytes()
        .enumerate()
        .map(|(i, digit)| char::from(b'9' - (digit - b'0') + u8::from(i == last)))
        .collect();
    Some(Value::Number(format!("-{}.{complement}", -seconds - 1)))
}

fn normalize_blob(text: &mut String) {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    text.truncate(text.trim_end_matches('=').len());
    let unused_mask = match text.len() % 4 {
        2 => 0b1111,
        3 => 0b0011,
        _ => return,
    };
    if let Some(index) = alphabet
        .iter()
        .position(|b| Some(b) == text.as_bytes().last())
    {
        let _ = text.pop();
        text.push(char::from(alphabet[index & !unused_mask]));
    }
}
