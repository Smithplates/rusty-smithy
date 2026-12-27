//! Local standalone executable providers through the public build API.

#![cfg(unix)]

use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

use rusty_smithy_ast as _;
use rusty_smithy_build::{
    BuildConfig, ProjectionConfig, SmithyBuild, TransformConfig, parse_json_value,
};
use rusty_smithy_build_executable::{ExecutableInput, ExecutablePlugin};
use rusty_smithy_interpreter as _;
use rusty_smithy_parser as _;
use rusty_smithy_serialization as _;
use rusty_smithy_smithplates as _;
use serde_json::{Value, json};
use test_case::test_case;

const MODEL: &str = r#"$version: "2.0"
metadata integer = 123456789012345678901234567890
metadata decimal = 1.12345678901234567890123456789
namespace example
string Retained
blob Removed
"#;

fn build_config(root: &Path) -> BuildConfig {
    let source = root.join("model.smithy");
    fs::write(&source, MODEL).unwrap();
    BuildConfig {
        sources: vec![source],
        output_directory: Some(root.join("out")),
        projections: [("projected".into(), ProjectionConfig::default())].into(),
        ..BuildConfig::default()
    }
}

fn fixture(name: &str, args: &[&str]) -> ExecutableInput {
    let script = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/fixtures/executable/example-tools.py"
    );
    ExecutableInput {
        name: name.into(),
        protocol: "smithy-run-v1".into(),
        args: args.iter().map(|arg| (*arg).to_owned()).collect(),
        before: Vec::new(),
        after: Vec::new(),
        executable: script.into(),
    }
}

#[test]
fn aliases_receive_the_effective_projection() {
    const CHILD: &str = "SMITHY_EXECUTABLE_ALIAS_TEST_CHILD";
    if env::var_os(CHILD).is_none() {
        let result = Command::new(env::current_exe().unwrap())
            .args(["--exact", "aliases_receive_the_effective_projection"])
            .env(CHILD, "1")
            .env("GH_TOKEN", "fixture-gh-token")
            .env("GITHUB_TOKEN", "fixture-github-token")
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&result.stdout);
        let stderr = String::from_utf8_lossy(&result.stderr);
        assert!(
            result.status.success() && stdout.contains("1 passed"),
            "{stdout}\n{stderr}"
        );
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let log = root.path().join("order");
    let log_arg = log.to_str().unwrap();
    let mut config = build_config(root.path());
    config.plugins = [
        ("report::client".into(), json!({"fromGlobal": true})),
        ("report::server".into(), json!({"target": "server"})),
        ("z-init::start".into(), json!({})),
        ("a-finish::finish".into(), json!({})),
    ]
    .into();
    let projection = config.projections.get_mut("projected").unwrap();
    let client =
        parse_json_value(r#"{"target":"client","limit":123456789012345678901234567890}"#).unwrap();
    drop(
        projection
            .plugins
            .insert("report::client".into(), client.clone()),
    );
    projection.transforms.push(TransformConfig {
        name: "excludeShapesBySelector".into(),
        args: json!({"selector":"blob"}),
    });

    let literal = "$HOME; *.txt 'two words'";
    let mut report = fixture(
        "report",
        &["report", log_arg, "{output}", literal, "{settings}"],
    );
    report.before.push("a-finish::finish".into());
    report.after.push("z-init::start".into());
    let mut build = SmithyBuild::new(config);
    build.register_plugin(ExecutablePlugin::new(report).unwrap());
    build.register_plugin(ExecutablePlugin::new(fixture("z-init", &["mark", log_arg])).unwrap());
    build.register_plugin(ExecutablePlugin::new(fixture("a-finish", &["mark", log_arg])).unwrap());
    let result = build.build().unwrap();

    assert_eq!(
        fs::read_to_string(log).unwrap(),
        "start\nclient\nserver\nfinish\n"
    );
    let mut staging = Vec::new();
    for (alias, settings) in [("client", client), ("server", json!({"target":"server"}))] {
        let path = root
            .path()
            .join("out/projected")
            .join(alias)
            .join("nested/report.json");
        assert_eq!(result.artifacts["projected"][alias], [path.clone()].into());
        let report: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_projected_model(report["model"].as_str().unwrap());
        assert_eq!(
            parse_json_value(report["settings"].as_str().unwrap()).unwrap(),
            settings
        );
        assert_eq!(report["literal"], literal);
        assert_eq!(report["root"], json!(env::current_dir().unwrap()));
        assert_eq!(report["projection"], "projected");
        assert_eq!(report["artifact"], alias);
        assert_eq!(report["prelude"], "false");
        assert_eq!(report["inherited"], json!([]));
        assert_eq!(report["cwd"], report["output"]);
        assert_eq!(report["pluginDir"], report["output"]);
        let cwd = PathBuf::from(report["cwd"].as_str().unwrap());
        let settings = Path::new(report["settingsPath"].as_str().unwrap());
        assert_cleaned(&cwd);
        assert_cleaned(settings);
        staging.push(cwd);
        assert!(result.warnings.iter().any(|warning| {
            warning.contains(&format!("report::{alias}")) && warning.contains("fixture warning")
        }));
    }
    assert_ne!(staging[0], staging[1]);
}

fn assert_projected_model(document: &str) {
    let model = parse_json_value(document).unwrap();
    assert_eq!(model["shapes"]["example#Retained"]["type"], "string");
    assert!(model["shapes"].get("example#Removed").is_none());
    assert!(model["shapes"].get("smithy.api#String").is_none());
    assert_eq!(
        model["metadata"]["integer"].to_string(),
        "123456789012345678901234567890"
    );
    assert_eq!(
        model["metadata"]["decimal"].to_string(),
        "1.12345678901234567890123456789"
    );
}

#[test]
fn publishes_from_the_working_directory_without_placeholders() {
    let root = tempfile::tempdir().unwrap();
    let result = single_provider(root.path(), &["implicit"]).build().unwrap();
    let path = root.path().join("out/projected/check/a-valid.txt");
    assert_eq!(
        result.artifacts["projected"]["check"],
        [path.clone()].into()
    );
    let model = parse_json_value(&fs::read_to_string(path).unwrap()).unwrap();
    assert_eq!(model["shapes"]["example#Retained"]["type"], "string");
}

#[test_case("exit", "fixture failure"; "nonzero status")]
#[test_case("staged-file-link", "z-link"; "staged file symlink")]
#[test_case("staged-directory-link", "z-link"; "staged directory symlink")]
#[test_case("staged-hard-link", "link"; "staged hard link")]
#[test_case("backslash", "escape.txt"; "backslash traversal")]
#[test_case("parent", "outside staging"; "parent traversal")]
#[test_case("fifo", "special file"; "named pipe")]
#[test_case("collision", "case.txt"; "case collision")]
fn rejects_invalid_staged_output(mode: &str, diagnostic: &str) {
    let root = tempfile::tempdir().unwrap();
    assert_rejected_output(root.path(), &[mode], diagnostic);
}

#[test_case("Report.txt", "report.txt"; "file name")]
#[test_case("nested/Report.txt", "nested/report.txt"; "nested file name")]
#[test_case("nested/Reports/new.txt", "nested/reports/old.txt"; "nested directory name")]
fn rejects_case_colliding_destination(staged: &str, existing: &str) {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("out/projected/check").join(existing);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "original").unwrap();

    assert_rejected_output(root.path(), &["named", staged], "output collision");
    assert_eq!(fs::read_to_string(path).unwrap(), "original");
}

#[test_case("Projected", "client"; "artifact directory")]
#[test_case("projected", "Client"; "projection directory")]
fn rejects_case_colliding_output_roots(projection: &str, artifact: &str) {
    let root = tempfile::tempdir().unwrap();
    let mut config = build_config(root.path());
    config.projections.clear();
    for (projection, artifact) in [("Projected", "Client"), (projection, artifact)] {
        let settings = config.projections.entry(projection.into()).or_default();
        drop(
            settings
                .plugins
                .insert(format!("report::{artifact}"), json!({})),
        );
    }
    let log = root.path().join("order");
    let mut build = SmithyBuild::new(config);
    build.register_plugin(
        ExecutablePlugin::new(fixture(
            "report",
            &[
                "report",
                log.to_str().unwrap(),
                "{output}",
                "",
                "{settings}",
            ],
        ))
        .unwrap(),
    );

    let error = build.build().unwrap_err();
    assert!(
        error.contains(&format!("plugin report::{artifact}")),
        "{error}"
    );
    assert!(error.contains("differs in case"), "{error}");
    let report = fs::read(root.path().join("out/Projected/Client/nested/report.json")).unwrap();
    let report: Value = serde_json::from_slice(&report).unwrap();
    assert_eq!(report["projection"], "Projected");
    assert_eq!(report["artifact"], "Client");
}

#[test_case("COM¹.txt"; "com superscript one")]
#[test_case("com².TXT"; "com superscript two")]
#[test_case("COM³.txt"; "com superscript three")]
#[test_case("LPT¹.txt"; "lpt superscript one")]
#[test_case("LPT².txt"; "lpt superscript two")]
#[test_case("lpt³.TXT"; "lpt superscript three")]
fn rejects_superscript_device_name(staged: &str) {
    let root = tempfile::tempdir().unwrap();
    assert_rejected_output(root.path(), &["named", staged], "invalid output path");
}

#[test]
fn replaces_exact_destination_on_rebuild() {
    let root = tempfile::tempdir().unwrap();
    let name = "Reports/COM⁴.txt";
    let build = single_provider(root.path(), &["named", name]);
    let artifact = root.path().join("out/projected/check");
    let path = artifact.join(name);
    drop(build.build().unwrap());
    let original = fs::read(&path).unwrap();
    fs::write(&path, "stale").unwrap();

    let result = build.build().unwrap();
    assert_eq!(fs::read(&path).unwrap(), original);
    assert!(result.artifacts["projected"]["check"].contains(&path));
}

#[test]
fn rejects_linked_destination_before_publishing_other_files() {
    let root = tempfile::tempdir().unwrap();
    let artifact = root.path().join("out/projected/check");
    let external = root.path().join("external");
    fs::create_dir_all(&artifact).unwrap();
    fs::create_dir(&external).unwrap();
    fs::write(external.join("untouched.txt"), "original").unwrap();
    symlink(&external, artifact.join("z-linked")).unwrap();

    assert_rejected_output(root.path(), &["destination-link"], "z-linked");
    assert_eq!(
        fs::read_to_string(external.join("untouched.txt")).unwrap(),
        "original"
    );
}

fn single_provider(root: &Path, args: &[&str]) -> SmithyBuild {
    let mut config = build_config(root);
    config.plugins = [("provider::check".into(), json!({}))].into();
    let mut build = SmithyBuild::new(config);
    build.register_plugin(ExecutablePlugin::new(fixture("provider", args)).unwrap());
    build
}

fn assert_rejected_output(root: &Path, args: &[&str], diagnostic: &str) {
    let trace = root.join("trace.json");
    let args = [args, &[trace.to_str().unwrap(), "{settings}"]].concat();
    let error = single_provider(root, &args).build().unwrap_err();
    assert!(error.contains("provider::check"), "{error}");
    assert!(error.to_ascii_lowercase().contains(diagnostic), "{error}");
    let paths: [PathBuf; 2] =
        serde_json::from_slice(&fs::read(trace).expect("fixture finished staging files")).unwrap();
    for path in paths {
        assert_cleaned(&path);
    }
    assert!(!root.join("out/projected/check/a-valid.txt").exists());
}

fn assert_cleaned(path: &Path) {
    assert!(path.is_absolute(), "{}", path.display());
    assert!(!path.exists(), "{} was not cleaned up", path.display());
}
