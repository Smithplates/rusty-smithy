//! `smithy-run-v1` inventory of a self-contained projected Smithy 2.0 JSON AST.
//!
//! ```sh
//! cargo build --locked -p rusty-smithy-cli --example rusty-smithy-report
//! printf '{}\n' > settings.json
//! target/debug/examples/rusty-smithy-report --settings settings.json --output out < model.json
//! ```
//!
//! `model-report.json` contains `shapeCounts` by Smithy type and sorted absolute
//! shape IDs in `services` and `operations`. Members and trait applications
//! do not count as shapes. The report includes operations outside services.
//! Validation uses a temporary input file inside `--output` and runs no plugins.
//! Use a fresh output directory; an existing report will cause an error.

use std::collections::BTreeMap;
use std::error::Error;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf, absolute};
use std::process::ExitCode;

use clap::Parser;
use rusty_smithy_build::{
    BuildConfig, SmithyBuild, check_output_directory_path, check_output_name_collisions,
    parse_json_value,
};
use serde::Serialize;
use tempfile::NamedTempFile;

const REPORT: &str = "model-report.json";

/// Inventory a projected Smithy 2.0 JSON AST from stdin.
#[derive(Parser)]
#[command(name = "rusty-smithy-report", version)]
struct Options {
    /// JSON file containing the empty object `{}`.
    #[arg(long, value_name = "FILE")]
    settings: PathBuf,
    /// Fresh directory for model-report.json.
    #[arg(long, value_name = "DIR")]
    output: PathBuf,
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct Inventory {
    shape_counts: BTreeMap<&'static str, usize>,
    services: Vec<String>,
    operations: Vec<String>,
}

fn inventory(input: &str, output: &Path) -> Result<Inventory, Box<dyn Error>> {
    // The validator takes paths. Give it only stdin, never a project configuration.
    let mut source = tempfile::Builder::new()
        .suffix(".json")
        .tempfile_in(output)?;
    source.write_all(input.as_bytes())?;
    let build = SmithyBuild::new(BuildConfig {
        sources: vec![source.path().to_owned()],
        output_directory: Some(output.join("build")),
        ..BuildConfig::default()
    });
    let validated = build.validate();
    source.close()?;
    let (model, _) = validated?;

    let mut report = Inventory::default();
    for (id, shape) in model.shapes {
        let kind = shape.keyword();
        *report.shape_counts.entry(kind).or_default() += 1;
        match kind {
            "service" => report.services.push(id),
            "operation" => report.operations.push(id),
            _ => {}
        }
    }
    Ok(report)
}

fn run(options: &Options, stdin: impl Read) -> Result<(), Box<dyn Error>> {
    let settings = fs::read_to_string(&options.settings)?;
    if parse_json_value(&settings)? != serde_json::json!({}) {
        return Err("settings must be an empty JSON object".into());
    }
    let input = io::read_to_string(stdin)?;
    let model = parse_json_value(&input)?;
    if model["smithy"] != "2.0" || !model["shapes"].is_object() {
        return Err("expected a Smithy 2.0 JSON AST with a shapes object".into());
    }
    drop(model);

    let output = check_output_directory_path(&absolute(&options.output)?)?;
    check_output_name_collisions(&output, |key| (key == REPORT).then_some(REPORT))?;
    if !output.try_exists()? {
        fs::create_dir(&output)?;
    }
    let report = inventory(&input, &output)?;
    let mut file = NamedTempFile::new_in(&output)?;
    serde_json::to_writer_pretty(&mut file, &report)?;
    file.write_all(b"\n")?;
    drop(file.persist_noclobber(output.join(REPORT))?);
    Ok(())
}

fn main() -> ExitCode {
    if let Err(error) = run(&Options::parse(), io::stdin().lock()) {
        eprintln!("rusty-smithy-report: {error}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use test_case::test_case;

    const EMPTY: &str = r#"{"smithy":"2.0","shapes":{}}"#;

    fn options(root: &Path, settings: &str) -> Options {
        let root = root.canonicalize().unwrap();
        let path = root.join("settings.json");
        fs::write(&path, settings).unwrap();
        Options {
            settings: path,
            output: root.join("out"),
        }
    }

    #[test]
    fn counts_shapes_and_sorts_absolute_ids() {
        let dir = tempfile::tempdir().unwrap();
        let args = options(dir.path(), "{}");
        let input = r#"{"smithy":"2.0","shapes":{
            "z#Tools":{"type":"service","version":"1","operations":[{"target":"z#Read"}]},
            "z#Read":{"type":"operation"},
            "a#Node":{"type":"structure","members":{"next":{"target":"a#Node"}}},
            "a#Read":{"type":"operation"},
            "a#Tools":{"type":"service","version":"2"}
        }}"#;
        run(&args, input.as_bytes()).unwrap();
        assert_eq!(fs::read_dir(&args.output).unwrap().count(), 1);
        let expected = json!({
            "shapeCounts": {"operation": 2, "service": 2, "structure": 1},
            "services": ["a#Tools", "z#Tools"],
            "operations": ["a#Read", "z#Read"]
        });
        assert_eq!(
            fs::read_to_string(args.output.join(REPORT)).unwrap(),
            format!("{expected:#}\n")
        );
    }

    #[test]
    fn empty_projection_has_no_prelude_shapes() {
        let dir = tempfile::tempdir().unwrap();
        let args = options(dir.path(), "{}");
        run(&args, EMPTY.as_bytes()).unwrap();
        let report = fs::read_to_string(args.output.join(REPORT)).unwrap();
        assert_eq!(
            parse_json_value(&report).unwrap(),
            json!({"shapeCounts": {}, "services": [], "operations": []})
        );
    }

    #[test_case("{", "EOF"; "malformed JSON")]
    #[test_case(r#"{"smithy":"2.1","shapes":{}}"#, "Smithy 2.0"; "wrong version")]
    #[test_case(r#"{"smithy":"2.0"}"#, "shapes object"; "missing shapes")]
    #[test_case(r#"{"smithy":"2.0","shapes":[]}"#, "shapes object"; "shapes array")]
    #[test_case(r#"{"smithy":"2.0","shapes":{"X":{"type":"string"}}}"#, "expected absolute shape ID"; "relative ID")]
    #[test_case(r#"{"smithy":"2.0","shapes":{"a#X":{"type":"bogus"}}}"#, "unsupported shape type"; "unknown type")]
    #[test_case(r#"{"smithy":"2.0","shapes":{"a#X":{"type":"string"},"a#X":{"type":"string"}}}"#, "duplicate key"; "duplicate shape")]
    #[test_case(r#"{"smithy":"2.0","shapes":{"a#X":{"type":"operation","input":{"target":"a#Missing"}}}}"#, "a#Missing"; "unresolved input")]
    fn rejects_invalid_models_without_leaving_files(input: &str, reason: &str) {
        let dir = tempfile::tempdir().unwrap();
        let args = options(dir.path(), "{}");
        fs::create_dir(&args.output).unwrap();
        let error = run(&args, input.as_bytes()).unwrap_err();
        assert!(error.to_string().contains(reason), "{error}");
        assert_eq!(fs::read_dir(args.output).unwrap().count(), 0);
    }

    #[test_case(r#"{"providers":{}}"#; "nested providers")]
    #[test_case(r#"{"output":"elsewhere"}"#; "custom filename")]
    #[test_case("[]"; "array")]
    #[test_case("null"; "null")]
    fn rejects_settings_before_writing(settings: &str) {
        let dir = tempfile::tempdir().unwrap();
        let args = options(dir.path(), settings);
        let error = run(&args, EMPTY.as_bytes()).unwrap_err();
        assert_eq!(error.to_string(), "settings must be an empty JSON object");
        assert!(!args.output.exists());
    }

    #[test]
    fn does_not_create_missing_parents_outside_output() {
        let dir = tempfile::tempdir().unwrap();
        let mut args = options(dir.path(), "{}");
        args.output.push("nested");
        assert!(run(&args, EMPTY.as_bytes()).is_err());
        assert!(!dir.path().join("out").exists());
    }

    #[cfg(unix)]
    #[test_case(true; "output directory")]
    #[test_case(false; "report file")]
    fn refuses_links(link_directory: bool) {
        let dir = tempfile::tempdir().unwrap();
        let args = options(dir.path(), "{}");
        let outside = tempfile::tempdir().unwrap();
        if link_directory {
            std::os::unix::fs::symlink(outside.path(), &args.output).unwrap();
        } else {
            fs::create_dir(&args.output).unwrap();
            std::os::unix::fs::symlink(outside.path().join(REPORT), args.output.join(REPORT))
                .unwrap();
        }
        assert!(run(&args, EMPTY.as_bytes()).is_err());
        assert_eq!(fs::read_dir(outside.path()).unwrap().count(), 0);
    }
}
