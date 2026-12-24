//! Generate Rust or TypeScript types from the benchmark's Smithy JSON AST.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::{env, fs, io};

use anyhow::{Context, Result, bail, ensure};
use rusty_smithy_ast::is_valid_identifier;
use serde_json::Value;

#[derive(Clone, Copy)]
enum Language {
    Rust,
    TypeScript,
}

fn main() -> Result<()> {
    let mut args = env::args_os().skip(1);
    let (language, path) = match args.next().as_deref() {
        Some(arg) if arg == "rust" => (Language::Rust, "types.rs"),
        Some(arg) if arg == "typescript" => (Language::TypeScript, "types.ts"),
        _ => bail!("usage: smithy-benchmark-types <rust|typescript> [--capture]"),
    };
    let model = if let Some(flag) = args.next() {
        ensure!(
            flag == "--capture" && args.next().is_none(),
            "expected --capture"
        );
        let input = io::read_to_string(io::stdin().lock())?;
        fs::write("stdin.json", &input)?;
        serde_json::from_str(&input)?
    } else {
        serde_json::from_reader(io::stdin().lock())?
    };
    fs::write(path, generate(&model, language)?).with_context(|| format!("writing {path}"))
}

// Workspace builds can enable serde_json's preserve_order feature.
fn sorted_entries(value: &Value) -> Result<BTreeMap<&String, &Value>> {
    Ok(value
        .as_object()
        .context("expected an object")?
        .iter()
        .collect())
}

fn generate(model: &Value, language: Language) -> Result<String> {
    ensure!(
        matches!(model["smithy"].as_str(), Some("2" | "2.0" | "2.1")),
        "expected Smithy 2 JSON AST"
    );
    let mut output = String::new();
    for (id, shape) in sorted_entries(&model["shapes"]).context("invalid shapes")? {
        let Some(name) = id.strip_prefix("benchmark.example#") else {
            continue;
        };
        match shape["type"].as_str() {
            Some("service" | "operation") => continue,
            Some("structure") => {}
            _ => bail!("unsupported shape {id}"),
        }
        ensure!(is_valid_identifier(name), "invalid structure name {id}");
        check_fields(shape, &["type", "members", "traits"]).with_context(|| id.clone())?;
        let members = sorted_entries(&shape["members"]).with_context(|| format!("{id} members"))?;
        ensure!(!members.is_empty(), "empty structure {id}");

        if !output.is_empty() {
            output.push('\n');
        }
        match language {
            Language::Rust => writeln!(output, "pub struct {name} {{")?,
            Language::TypeScript => writeln!(output, "export interface {name} {{")?,
        }
        for (field, member) in members {
            ensure!(is_valid_identifier(field), "invalid member {id}${field}");
            ensure!(
                member["target"] == "smithy.api#String",
                "expected String at {id}${field}"
            );
            let required = is_required(member).with_context(|| format!("{id}${field}"))?;
            match (language, required) {
                (Language::Rust, true) => writeln!(output, "    pub {field}: String,")?,
                (Language::Rust, false) => writeln!(output, "    pub {field}: Option<String>,")?,
                (Language::TypeScript, true) => writeln!(output, "    {field}: string;")?,
                (Language::TypeScript, false) => writeln!(output, "    {field}?: string;")?,
            }
        }
        output.push_str("}\n");
    }
    ensure!(!output.is_empty(), "no benchmark.example structures");
    Ok(output)
}

fn check_fields(node: &Value, allowed: &[&str]) -> Result<()> {
    for key in node.as_object().context("expected an object")?.keys() {
        ensure!(allowed.contains(&key.as_str()), "unsupported field {key}");
    }
    if let Some(traits) = node.get("traits") {
        ensure!(traits.is_object(), "expected a traits object");
    }
    Ok(())
}

fn is_required(member: &Value) -> Result<bool> {
    check_fields(member, &["target", "traits"])?;
    let Some(marker) = member["traits"].get("smithy.api#required") else {
        return Ok(false);
    };
    ensure!(
        marker.as_object().is_some_and(serde_json::Map::is_empty),
        "invalid @required"
    );
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use test_case::test_case;

    #[test_case(Language::Rust,
        "pub struct GetItemInput {\n    pub id: String,\n}\n\n\
         pub struct GetItemOutput {\n    pub name: String,\n    pub note: Option<String>,\n}\n";
        "Rust types")]
    #[test_case(Language::TypeScript,
        "export interface GetItemInput {\n    id: string;\n}\n\n\
         export interface GetItemOutput {\n    name: string;\n    note?: string;\n}\n";
        "TypeScript types")]
    fn generates_sorted_fixture_types(language: Language, expected: &str) -> Result<()> {
        let model = json!({"smithy": "2.0", "shapes": {
            "benchmark.example.extra#Other": {"type": "structure"},
            "benchmark.example#Catalog": {"type": "service"},
            "benchmark.example#GetItem": {"type": "operation"},
            "benchmark.example#GetItemOutput": {"type": "structure", "members": {
                "note": {"target": "smithy.api#String"},
                "name": {"target": "smithy.api#String", "traits": {"smithy.api#required": {}}}
            }},
            "benchmark.example#GetItemInput": {"type": "structure", "members": {
                "id": {"target": "smithy.api#String", "traits": {
                    "smithy.api#httpLabel": {}, "smithy.api#required": {}
                }}
            }}
        }});
        assert_eq!(generate(&model, language)?, expected);
        Ok(())
    }

    #[test_case(&json!({}), "no benchmark.example structures"; "empty model")]
    #[test_case(&json!({"benchmark.example#Extra": {"type": "structure"}}),
        "Extra members"; "missing members")]
    #[test_case(&json!({"benchmark.example#Extra": {"type": "structure", "mixins": []}}),
        "unsupported field mixins"; "unsupported mixins")]
    #[test_case(&json!({"benchmark.example#Extra": {"type": "structure", "members": {
        "count": {"target": "smithy.api#Integer"}
    }}}), "expected String at benchmark.example#Extra$count"; "unsupported target")]
    #[test_case(&json!({"benchmark.example#Extra": {"type": "structure", "members": {
        "text": {"target": "smithy.api#String", "traits": {"smithy.api#required": false}}
    }}}), "invalid @required"; "malformed required trait")]
    fn rejects_invalid_shapes(shapes: &Value, message: &str) {
        let model = json!({"smithy": "2.0", "shapes": shapes});
        let error = generate(&model, Language::Rust).unwrap_err();
        assert!(format!("{error:#}").contains(message), "{error:#}");
    }
}
