//! Preserve object boundaries and reject duplicates even in ignored GitHub fields.
use std::fmt;

use icu_properties::{
    CodePointMapData,
    props::{GeneralCategory, GeneralCategoryGroup},
};
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{self, DeserializeOwned, MapAccess, SeqAccess, Visitor},
};
use serde_json::Value;

pub(crate) struct Unique(pub(crate) Value);

impl<'de> Deserialize<'de> for Unique {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(JsonVisitor).map(Self)
    }
}

struct JsonVisitor;

impl<'de> Visitor<'de> for JsonVisitor {
    type Value = Value;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("JSON with unique keys and nonnegative integer numbers")
    }

    fn visit_unit<E>(self) -> Result<Value, E> {
        Ok(Value::Null)
    }
    fn visit_bool<E>(self, value: bool) -> Result<Value, E> {
        Ok(Value::Bool(value))
    }
    fn visit_u64<E>(self, value: u64) -> Result<Value, E> {
        Ok(value.into())
    }
    fn visit_str<E>(self, value: &str) -> Result<Value, E> {
        Ok(value.into())
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Value, A::Error> {
        let mut items = Vec::new();
        while let Some(Unique(item)) = seq.next_element()? {
            items.push(item);
        }
        Ok(Value::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Value, A::Error> {
        let mut object = serde_json::Map::new();
        while let Some((key, Unique(value))) = map.next_entry::<String, Unique>()? {
            // Workspace feature unification can enable serde_json's number marker.
            if key.starts_with("$serde_json::private::") || object.insert(key, value).is_some() {
                return Err(de::Error::custom("duplicate or reserved JSON key"));
            }
        }
        Ok(Value::Object(object))
    }
}

pub(crate) fn parse(raw: &[u8]) -> Result<Value, String> {
    serde_json::from_slice::<Unique>(raw)
        .map(|v| v.0)
        .map_err(|e| e.to_string())
}

pub(crate) fn printable(value: &Value) -> bool {
    let categories = CodePointMapData::<GeneralCategory>::new();
    let text = |s: &str| {
        s.chars().all(|c| {
            let category = categories.get(c);
            c == ' '
                || !(GeneralCategoryGroup::Other.contains(category)
                    || GeneralCategoryGroup::Separator.contains(category))
        })
    };
    match value {
        Value::String(s) => text(s),
        Value::Array(items) => items.iter().all(printable),
        Value::Object(entries) => entries.iter().all(|(k, v)| text(k) && printable(v)),
        _ => true,
    }
}

pub(crate) fn document<T: DeserializeOwned + Serialize>(
    raw: &[u8],
    limit: u64,
) -> Result<T, String> {
    if raw.len() as u64 > limit {
        return Err("document exceeds size limit".into());
    }
    let value = parse(raw)?;
    if !printable(&value) {
        return Err("non-printable document text".into());
    }
    let record = T::deserialize(&value).map_err(|e| e.to_string())?;
    // Serde otherwise accepts positional arrays for objects and null for absent fields.
    if serde_json::to_value(&record).map_err(|e| e.to_string())? != value {
        return Err("incorrect document shape".into());
    }
    Ok(record)
}
