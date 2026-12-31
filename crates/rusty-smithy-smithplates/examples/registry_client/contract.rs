//! The resolver can send one Accept header and read either strict JSON or a bounded blob.

use serde_json::{Value, json};

const NAMESPACE: &str = "rusty.smithy.github";
// Input structures and extra labels used by the resolver's client.rs.
const OPERATIONS: [(&str, &str, Option<&str>); 6] = [
    ("GetRepository", "GetRepositoryInput", None),
    ("GetReference", "GetReferenceInput", Some("reference")),
    ("GetTag", "GetObjectInput", Some("sha")),
    ("GetCommit", "GetObjectInput", Some("sha")),
    ("GetTree", "GetObjectInput", Some("sha")),
    ("GetBlob", "GetBlobInput", Some("sha")),
];

pub(super) fn validate_output_selection(settings: &Value) -> Result<(), String> {
    // The provider folds feature names before applying service and tag selectors.
    let rust = &settings["rust"];
    let http = &rust["http"];
    validate_keys(settings, super::PROVIDER, &["rust"])?;
    validate_keys(rust, "rust", &["http"])?;
    validate_keys(http, "rust.http", &["rootNamespace", "client", "outputs"])?;
    if http["client"] != json!({"bindingsOnly": true}) {
        return Err(
            r#"registry bindings require the built-in rust.http.client {"bindingsOnly":true}"#
                .into(),
        );
    }
    let outputs = http["outputs"]
        .as_array()
        .ok_or("missing rust.http.outputs")?;
    for (index, output) in outputs.iter().enumerate() {
        validate_keys(
            output,
            &format!("rust.http.outputs[{index}]"),
            &["sourceOutputDir", "testOutputDir"],
        )?;
    }
    Ok(())
}

fn validate_keys(value: &Value, path: &str, allowed: &[&str]) -> Result<(), String> {
    let fields = value
        .as_object()
        .ok_or_else(|| format!("{path} must be an object"))?;
    if let Some(key) = fields.keys().find(|key| !allowed.contains(&key.as_str())) {
        return Err(format!(
            "unsupported registry setting {path}.{key}; expected {}",
            allowed.join(", ")
        ));
    }
    Ok(())
}

pub(super) fn validate(model: &Value) -> Result<(), String> {
    let shapes = &model["shapes"];
    // Smithplates skips mixin services and resolves inherited bindings during generation.
    for (id, shape) in shapes.as_object().ok_or("missing registry shapes")? {
        if shape.get("mixins").is_some() || shape["traits"].get("smithy.api#mixin").is_some() {
            return Err(format!(
                "{id}: registry projection requires flattenAndRemoveMixins"
            ));
        }
    }
    let service = &shapes[format!("{NAMESPACE}#Repository")];
    if service["type"] != "service" {
        return Err("Repository must be a service".into());
    }
    if service["traits"]
        .get("smithplates.codegen.http#httpService")
        .is_none()
    {
        return Err("Repository requires smithplates.codegen.http#httpService".into());
    }
    let operations = service["operations"]
        .as_array()
        .ok_or("missing Repository operations")?;
    if operations.len() != OPERATIONS.len()
        || service["resources"]
            .as_array()
            .is_some_and(|r| !r.is_empty())
    {
        return Err("expected six registry operations".into());
    }
    for (name, input_name, extra_label) in OPERATIONS {
        let id = format!("{NAMESPACE}#{name}");
        if !operations.iter().any(|op| op["target"] == id) {
            return Err(format!("missing registry operation {name}"));
        }
        let operation = &shapes[&id];
        let http = &operation["traits"]["smithy.api#http"];
        if http["method"] != "GET" || http.get("code").is_some_and(|code| code != 200) {
            return Err(format!("{name} requires GET with HTTP 200"));
        }
        let uri = http["uri"].as_str().ok_or("missing registry URI")?;
        if name == "GetReference" {
            if !uri.split('/').any(|label| label == "{reference+}") {
                return Err("GetReference must use {reference+} as a greedy URI label".into());
            }
        } else if uri.contains("+}") {
            return Err(format!("{name} does not support greedy URI labels"));
        }
        let input_id = format!("{NAMESPACE}#{input_name}");
        let input = &shapes[&input_id];
        if operation["input"]["target"] != input_id || input["type"] != "structure" {
            return Err(format!("{name} requires input structure {input_id}"));
        }
        validate_input(name, input, extra_label)?;
        let output_id = operation["output"]["target"]
            .as_str()
            .ok_or_else(|| format!("missing {name} output"))?;
        validate_output(name, &shapes[output_id])?;
    }
    Ok(())
}

fn validate_input(name: &str, input: &Value, extra_label: Option<&str>) -> Result<(), String> {
    if input["traits"]
        .get("smithplates.codegen.http#httpStaticHeader")
        .is_some()
    {
        return Err(format!("{name}: unsupported static request header"));
    }
    let members = input["members"]
        .as_object()
        .ok_or("missing input members")?;
    let accept = members
        .get("accept")
        .ok_or_else(|| format!("{name} requires Accept"))?;
    let traits = &accept["traits"];
    if traits["smithy.api#httpHeader"] != "Accept"
        || accept["target"] != "smithy.api#String"
        || traits["smithy.api#default"]
            .as_str()
            .is_none_or(|s| s.trim().is_empty())
    {
        return Err(format!("{name} requires a string default for Accept"));
    }
    if traits.get("smithy.api#required").is_some() {
        return Err(format!("{name} requires optional Accept"));
    }
    let labels = ["owner", "repo"];
    for (field, member) in members {
        if field == "accept" {
            continue;
        }
        let traits = &member["traits"];
        if (!labels.contains(&field.as_str()) && extra_label != Some(field.as_str()))
            || traits.get("smithy.api#httpHeader").is_some()
            || traits.get("smithy.api#httpLabel").is_none()
            || traits.get("smithy.api#required").is_none()
            || member["target"] != "smithy.api#String"
        {
            return Err(format!("unsupported input binding: {name}${field}"));
        }
    }
    if let Some(field) = labels
        .into_iter()
        .chain(extra_label)
        .find(|field| !members.contains_key(*field))
    {
        return Err(format!("missing input binding: {name}${field}"));
    }
    Ok(())
}

fn validate_output(name: &str, output: &Value) -> Result<(), String> {
    let members = output["members"]
        .as_object()
        .ok_or("missing output members")?;
    let expected = if name == "GetBlob" {
        "smithy.api#Blob"
    } else {
        "smithy.api#Document"
    };
    if members.len() != 1
        || !members.values().any(|member| {
            member["target"] == expected
                && member["traits"].get("smithy.api#required").is_some()
                && member["traits"].get("smithy.api#httpPayload").is_some()
        })
    {
        return Err(format!(
            "{name} requires one required {expected} @httpPayload"
        ));
    }
    Ok(())
}
