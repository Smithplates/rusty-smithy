use serde_json::Value;

use super::{Ids, check, drop_field, filter_object, rewrite::flag, shapes, string_set, visit};

struct Rule {
    allow: Ids,
    deny: Ids,
}

impl Rule {
    fn parse(args: &Value, prefix: &str) -> Result<Self, String> {
        let read = |suffix: &str| {
            let key = format!("{prefix}{suffix}List");
            args.get(&key)
                .map_or_else(|| Ok(Ids::new()), |list| string_set(list, &key))
        };
        let allow = read("Allow")?;
        let deny = read("Deny")?;
        if !allow.is_empty() && !deny.is_empty() {
            return Err(format!(
                "cannot set both {prefix}AllowList values and {prefix}DenyList values"
            ));
        }
        Ok(Self { allow, deny })
    }

    fn is_allowed(&self, value: &Value) -> bool {
        let key = value.as_str().unwrap_or_default();
        (self.allow.is_empty() || self.allow.contains(key)) && !self.deny.contains(key)
    }
}

pub(super) fn filter(model: &mut Value, args: &Value) -> Result<(), String> {
    check(
        args,
        &[
            "eventIdAllowList",
            "eventIdDenyList",
            "namespaceAllowList",
            "namespaceDenyList",
            "removeReasons",
            "removeUnused",
        ],
    )?;
    let events = Rule::parse(args, "eventId")?;
    let namespaces = Rule::parse(args, "namespace")?;
    if flag(args, "removeUnused")? {
        return Err("unsupported removeUnused: requires original validation events".into());
    }
    let reasons = flag(args, "removeReasons")?;
    visit(shapes(model)?, |shape| {
        filter_object(shape, "traits", |key, value| {
            if key == "smithy.api#suppress"
                && let Some(ids) = value.as_array_mut()
            {
                ids.retain(|id| events.is_allowed(id));
                return !ids.is_empty();
            }
            true
        });
    });
    filter_object(model, "metadata", |key, value| {
        if key == "suppressions"
            && let Some(entries) = value.as_array_mut()
        {
            entries.retain_mut(|entry| {
                if reasons {
                    drop_field(entry, "reason");
                }
                events.is_allowed(&entry["id"]) && namespaces.is_allowed(&entry["namespace"])
            });
            return !entries.is_empty();
        }
        true
    });
    Ok(())
}
