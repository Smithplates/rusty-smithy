use rusty_smithy_interpreter::{MetadataValue, Model, ResolvedShape, Traits, prelude};
use serde_json::{Value, json};

pub(super) fn report(model: &Model, is_source: impl Fn(&str) -> bool) -> Value {
    let mut report = serde_json::Map::new();
    for (id, shape) in &model.shapes {
        let ResolvedShape::Structure(members) = shape else {
            continue;
        };
        if members.is_empty() || !is_source(id) {
            continue;
        }
        let is_input = model
            .traits
            .get(id)
            .is_some_and(|traits| traits.contains_key("smithy.api#input"));
        let empty = Traits::new();
        let entries = members.iter().map(|member| {
            let member_id = format!("{id}${}", member.name);
            let traits = model.traits.get(&member_id).unwrap_or(&empty);
            let entry = member_report(model, &member.target, traits, is_input);
            (member.name.clone(), entry)
        });
        drop(report.insert(id.clone(), Value::Object(entries.collect())));
    }
    Value::Object(report)
}

fn member_report(model: &Model, target: &str, traits: &Traits, is_input: bool) -> Value {
    let kind = model
        .shapes
        .get(target)
        .map(ResolvedShape::keyword)
        .or_else(|| prelude::lookup(target).map(|shape| shape.kind));
    let default = traits.get("smithy.api#default");
    let server = !traits.contains_key("smithy.api#required")
        && matches!(default, None | Some(MetadataValue::Null));
    let client_optional = traits.contains_key("smithy.api#clientOptional");
    let client = is_input || client_optional || server;
    let added_default = traits.contains_key("smithy.api#addedDefault");
    let can_box = matches!(
        kind,
        Some("boolean" | "byte" | "short" | "integer" | "intEnum" | "long" | "float" | "double")
    );
    let zero = can_box && is_scalar_zero(kind, default);
    let no_input = client_optional || added_default || !zero;

    // Java's loader synthesizes @box on both root shapes and structure members.
    let root = model.traits.get(target);
    let root_default = root.and_then(|traits| traits.get("smithy.api#default"));
    let boxed = traits.contains_key("smithy.api#box")
        || root.is_some_and(|traits| traits.contains_key("smithy.api#box"))
        || (can_box
            && !target.starts_with("smithy.api#Primitive")
            && !is_scalar_zero(kind, root_default))
        || (can_box && !zero && (added_default || default == Some(&MetadataValue::Null)));

    json!({
        "v1": kind.is_some() && no_input,
        "v1-via-box": boxed,
        "v2-client": client,
        "v2-client-careful": client || matches!(kind, Some("structure" | "union")),
        "v2-client-zero-value": is_input || no_input,
        "v2-client-zero-value-no-input": no_input,
        "v2-server": server,
    })
}

fn is_scalar_zero(kind: Option<&str>, default: Option<&MetadataValue>) -> bool {
    match default {
        Some(MetadataValue::Boolean(false)) => kind == Some("boolean"),
        Some(MetadataValue::Number(number)) if kind != Some("boolean") => {
            // Compare the significand exactly, without underflow on small nonzero values.
            number
                .bytes()
                .take_while(|b| !matches!(b, b'e' | b'E'))
                .all(|b| matches!(b, b'-' | b'.' | b'0'))
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::report;
    use rusty_smithy_interpreter::assemble;
    use rusty_smithy_parser::parse_document;
    use serde_json::json;
    use test_case::test_case;

    #[test_case("", "value: Integer = 0", [false, true, false, false, false, false]; "boxed target with zero member")]
    #[test_case("", "value: Counter = 0", [false; 6]; "unboxed custom target")]
    #[test_case("", "value: Counter = null", [true; 6]; "null overrides unboxed target")]
    #[test_case("@input", "value: Boolean = false", [false, true, true, true, true, false]; "input honors false only without input mode")]
    #[test_case("", "@required value: Empty", [true, false, false, true, true, false]; "careful client permits absent structure")]
    #[test_case("", "@clientOptional @required value: String", [true, false, true, true, true, false]; "server ignores client optional")]
    #[test_case("", "@addedDefault value: Integer = 0", [true, true, false, false, true, false]; "added zero default")]
    #[test_case("", "value: BigInteger = 0", [true, false, false, false, true, false]; "big integers have no v1 zero")]
    fn structure_member(annotation: &str, member: &str, expected: [bool; 6]) {
        let source = format!(
            r#"$version: "2.0"
            namespace example
            @default(0) integer Counter
            structure Empty {{}}
            structure Imported {{ other: String }}
            {annotation}
            structure Example {{
                {member}
            }}
        "#
        );
        let document = parse_document(&source).unwrap();
        let model = assemble(&[("example.smithy", &document)]).unwrap();
        let [v1, boxed, client, careful, zero, server] = expected;
        assert_eq!(
            report(&model, |id| id != "example#Imported"),
            json!({
                "example#Example": {"value": {
                    "v1": v1,
                    "v1-via-box": boxed,
                    "v2-client": client,
                    "v2-client-careful": careful,
                    "v2-client-zero-value": zero,
                    "v2-client-zero-value-no-input": v1,
                    "v2-server": server,
                }}
            })
        );
    }
}
