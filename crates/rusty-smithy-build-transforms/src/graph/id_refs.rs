use std::collections::HashMap;

use rusty_smithy_interpreter::{MetadataValue, Model, prelude};
use serde_json::Value;

use crate::{Ids, has_trait};

const ID_REF: &str = "smithy.api#idRef";

pub(super) fn collect(model: &Model) -> Result<HashMap<String, Ids>, String> {
    let schemas = Schemas {
        model,
        prelude: &prelude::json_shapes()?,
    };
    let mut edges: HashMap<String, Ids> = HashMap::new();
    for (site, traits) in &model.traits {
        for (id, value) in traits {
            if model.is_trait(id) {
                schemas.visit(id, value, &mut |target| {
                    let source = site.split_once('$').map_or(site.as_str(), |(root, _)| root);
                    let _ = edges
                        .entry(source.to_owned())
                        .or_default()
                        .insert(target.to_owned());
                });
            }
        }
    }
    Ok(edges)
}

struct Schemas<'a> {
    model: &'a Model,
    prelude: &'a Value,
}

impl Schemas<'_> {
    fn has_id_ref(&self, id: &str) -> bool {
        self.model
            .traits
            .get(id)
            .is_some_and(|traits| traits.contains_key(ID_REF))
            || has_trait(&self.prelude[id], ID_REF)
    }

    fn visit(&self, id: &str, value: &MetadataValue, add: &mut impl FnMut(&str)) {
        if self.has_id_ref(id) {
            if let MetadataValue::String(target) = value {
                self.add_existing(target, add);
            }
            return;
        }
        if let Some(shape) = self.model.shapes.get(id) {
            for member in shape.members() {
                let member_id = format!("{id}${}", member.name);
                self.visit_member(
                    shape.keyword(),
                    &member.name,
                    &member.target,
                    self.has_id_ref(&member_id),
                    value,
                    add,
                );
            }
        } else if let Some(shape) = prelude::lookup(id) {
            let definition = &self.prelude[id];
            for member in shape.members {
                let reference = if matches!(shape.kind, "map" | "list") {
                    &definition[member.name]
                } else {
                    &definition["members"][member.name]
                };
                self.visit_member(
                    shape.kind,
                    member.name,
                    member.target,
                    has_trait(reference, ID_REF),
                    value,
                    add,
                );
            }
        }
    }

    fn visit_member(
        &self,
        kind: &str,
        name: &str,
        target: &str,
        is_id_ref: bool,
        value: &MetadataValue,
        add: &mut impl FnMut(&str),
    ) {
        let mut visit = |value: &MetadataValue| {
            if is_id_ref {
                if let MetadataValue::String(target) = value {
                    self.add_existing(target, add);
                }
            } else {
                self.visit(target, value, add);
            }
        };
        match (kind, name, value) {
            ("list" | "set", _, MetadataValue::Array(items)) => {
                items.iter().for_each(visit);
            }
            ("map", "key", MetadataValue::Object(entries)) => {
                if is_id_ref || self.has_id_ref(target) {
                    for key in entries.keys() {
                        self.add_existing(key, add);
                    }
                }
            }
            ("map", "value", MetadataValue::Object(entries)) => {
                entries.values().for_each(visit);
            }
            ("structure" | "union", _, MetadataValue::Object(fields)) => {
                if let Some(value) = fields.get(name) {
                    visit(value);
                }
            }
            _ => {}
        }
    }

    fn add_existing(&self, id: &str, add: &mut impl FnMut(&str)) {
        let (root, member) = id
            .split_once('$')
            .map_or((id, None), |(root, member)| (root, Some(member)));
        if self.model.shapes.get(root).is_some_and(|shape| {
            member.is_none_or(|name| shape.members().iter().any(|field| field.name == name))
        }) {
            add(root);
        }
    }
}
