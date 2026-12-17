use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::BTreeSet;

use super::{Model, Schema, Value, defaults, is_valid_number};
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
    pub(super) fn duplicate_item(&self, shape: &Schema<'_>, items: &[Value]) -> Option<usize> {
        let member = shape.members.first()?;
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
                self.normalize_item(&target, &mut key);
                Cow::Owned(key)
            } else {
                Cow::Borrowed(item)
            };
            !seen.insert(ItemKey(value))
        })
    }

    // Normalize alternate representations only for equality, leaving the model untouched.
    fn normalize_item(&self, shape: &Schema<'_>, item: &mut Value) {
        match (shape.kind, item) {
            ("bigInteger" | "bigDecimal" | "timestamp", value) => {
                normalize_number(shape.kind, value);
            }
            ("blob", Value::String(text)) => normalize_blob(text),
            ("list", Value::Array(items)) => {
                if let Some(member) = shape.members.first()
                    && let Some(schema) = self.schema(&member.target)
                {
                    for item in items {
                        self.normalize_item(&schema, item);
                    }
                }
            }
            ("map", Value::Object(entries)) => {
                if let Some(member) = shape.members.iter().find(|m| m.name == "value")
                    && let Some(schema) = self.schema(&member.target)
                {
                    for item in entries.values_mut() {
                        self.normalize_item(&schema, item);
                    }
                }
            }
            ("structure" | "union", Value::Object(entries)) => {
                for member in shape.members {
                    if let Some(item) = entries.get_mut(&member.name)
                        && let Some(schema) = self.schema(&member.target)
                    {
                        self.normalize_item(&schema, item);
                    }
                }
            }
            _ => {}
        }
    }
}

fn normalize_number(kind: &str, value: &mut Value) {
    if let Value::String(text) = value {
        let number = if kind == "timestamp" {
            let Some(date) = defaults::parse_timestamp(text) else {
                return;
            };
            let nanos = i128::from(date.timestamp()) * 1_000_000_000
                + i128::from(date.timestamp_subsec_nanos());
            format!("{nanos}e-9")
        } else if is_valid_number(text) {
            std::mem::take(text)
        } else {
            return;
        };
        *value = Value::Number(number);
    }
    if let Value::Number(text) = value
        && kind != "bigInteger"
        && !text.contains(['.', 'e', 'E'])
    {
        text.push_str("e0");
    }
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
