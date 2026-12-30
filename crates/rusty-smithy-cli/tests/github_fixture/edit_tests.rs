use std::fs::{self, File};
use std::io::{Seek as _, Write as _};
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::{Command, Output, Stdio};

use serde_json::Value;
use test_case::test_case;

use super::github_fixture::{
    CONFIG, COORDINATE, EXECUTABLE, LOCK, Project, SECOND_TRUST, TRUST, blob, failure, success,
};

const BASE: &str = r#"{
  // Do not rewrite Maven credentials, comments or unrelated settings.
  "version": "1.0",
  "maven": {"repositories": [{"url": "https://example.invalid/maven"}]},
  "github": {"repositories": [{"id":"fixture","repository":"example/catalog","ref":"main"}]},
  "plugins": {"run::custom": {"opaque": {"$serde_json::private::Number": 1.000000000000000000000007}, "scope": "${EDIT_TEST_SCOPE}"}}
}
"#;
const LAYER: &str = r#"{
  "version":"1.0",
  "github": {
    "repositories": [{"id":"second","repository":"other/catalog","ref":"main"}],
    "dependencies": [
      // owned by this layer
    ]
  }
}
"#;
const OVERLAY: &str = "layers/edit.json";

fn edit(project: &Project, layers: &[&str], args: &[&str]) -> Output {
    edit_command(project, layers, args).output().unwrap()
}

fn edit_command(project: &Project, layers: &[&str], args: &[&str]) -> Command {
    let mut command = project.command("plugin");
    for layer in layers {
        let _ = command.args(["-c", layer]);
    }
    let _ = command.env("EDIT_TEST_SCOPE", "opaque").args(args).args([
        "--offline",
        "--trust-registry",
        TRUST,
    ]);
    command
}

fn digest(output: &Output) -> &str {
    success(output);
    let digest = std::str::from_utf8(&output.stdout)
        .unwrap()
        .strip_suffix('\n')
        .unwrap();
    assert_eq!(digest.len(), 64);
    assert!(
        digest
            .parse::<rusty_smithy_dependency_cache::Digest>()
            .is_ok()
    );
    digest
}

#[test_case("smithy-build.json/", false; "trailing slash")]
#[test_case("smithy-build.json/.", false; "trailing dot component")]
#[test_case("./smithy-build.json", true; "leading dot component")]
fn edit_config_requires_a_filename(path: &str, valid: bool) {
    let project = Project::new(&["report"]);
    fs::write(project.root.join(CONFIG), BASE).unwrap();
    let args = ["add", COORDINATE, "--edit-config", path];
    let preview = edit(&project, &[CONFIG], &args);
    if valid {
        success(&preview);
    } else {
        failure(&preview, "--edit-config requires a config filename");
    }
}

#[test]
fn layered_edits_preserve_text_and_modes_and_do_not_execute() {
    let project = Project::new(&["report"]);
    project.seed_second_registry();
    let base = project.root.join(CONFIG);
    let layer = project.root.join(OVERLAY);
    let lock = project.root.join(LOCK);
    let layers = [CONFIG, OVERLAY];
    fs::create_dir_all(layer.parent().unwrap()).unwrap();
    fs::write(&base, BASE).unwrap();
    fs::write(&layer, LAYER).unwrap();
    fs::set_permissions(&layer, fs::Permissions::from_mode(0o640)).unwrap();
    failure(
        &edit(&project, &layers, &["add", COORDINATE]),
        "--edit-config",
    );
    let add = [
        "add",
        COORDINATE,
        "--edit-config",
        OVERLAY,
        "--trust-registry",
        SECOND_TRUST,
    ];
    let preview = edit(&project, &layers, &add);
    let approval = digest(&preview);
    let summary = String::from_utf8_lossy(&preview.stderr);
    for detail in [
        OVERLAY,
        "example/catalog@main",
        "traits.smithy",
        "report",
        &blob(EXECUTABLE).sha256.to_string(),
    ] {
        assert!(summary.contains(detail), "{summary}");
    }
    assert!(!summary.contains("scope"));
    assert_eq!(fs::read_to_string(&layer).unwrap(), LAYER);
    assert!(!lock.exists());
    let apply = |operation: &[&str], digest: &str| {
        let args = [operation, &["--approve-edit", digest]].concat();
        edit(&project, &layers, &args)
    };
    failure(&apply(&add, &"0".repeat(64)), "approval does not match");
    assert!(!lock.exists());
    success(&apply(&add, approval));
    let added = fs::read_to_string(&layer).unwrap();
    assert_eq!(added.replace(&format!("\"{COORDINATE}\""), ""), LAYER);
    assert_eq!(
        fs::metadata(&layer).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert!(!layer.parent().unwrap().join(LOCK).exists());
    fs::set_permissions(&lock, fs::Permissions::from_mode(0o640)).unwrap();
    let pinned = fs::read(&lock).unwrap();
    success(&apply(&add, digest(&edit(&project, &layers, &add))));
    assert_eq!(fs::read(&lock).unwrap(), pinned);
    assert_eq!(fs::read_to_string(&layer).unwrap(), added);

    let remove = [
        "remove",
        "EXAMPLE/tools",
        "--edit-config",
        OVERLAY,
        "--trust-registry",
        SECOND_TRUST,
    ];
    success(&apply(&remove, digest(&edit(&project, &layers, &remove))));
    let absent = fs::read(&lock).unwrap();
    assert!(
        serde_json::from_slice::<Value>(&absent).unwrap()["packages"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    success(&apply(&remove, digest(&edit(&project, &layers, &remove))));
    assert_eq!(fs::read(&lock).unwrap(), absent);
    assert_eq!(
        fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
        0o640
    );
    assert_eq!(fs::read_to_string(&layer).unwrap(), LAYER);
    assert_eq!(fs::read_to_string(&base).unwrap(), BASE);
    project.idle();
}

#[test]
fn locked_fetch_reports_a_missing_lock_before_reading_invalid_config() {
    let project = Project::new(&["report"]);
    fs::write(project.root.join(CONFIG), "invalid").unwrap();
    failure(
        &project.run("fetch", &["--locked"]),
        &format!(
            "missing {}: run rusty-smithy fetch first",
            project.root.join(LOCK).display()
        ),
    );
    assert!(!project.root.join(LOCK).exists());
}

#[test]
fn approved_edit_and_fetch_update_share_the_project_lock() {
    let mut project = Project::new(&["report"]);
    project.config["projections"]["public"]["plugins"] = serde_json::json!({"sources::inputs": {}});
    project.save();
    let prior = project.fetch();
    let remove = ["remove", "example/tools"];
    let preview = edit(&project, &[CONFIG], &remove);
    let approval = digest(&preview);
    let args = [remove.as_slice(), &["--approve-edit", approval]].concat();
    let dir = File::open(&project.root).unwrap();
    dir.lock_shared().unwrap();
    let fetching = project
        .command("fetch")
        .args(["--trust-registry", TRUST, "--update"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let editing = edit_command(&project, &[CONFIG], &args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    dir.unlock().unwrap();
    let fetched = fetching.wait_with_output().unwrap();
    let edited = editing.wait_with_output().unwrap();
    let config: Value =
        serde_json::from_slice(&fs::read(project.root.join(CONFIG)).unwrap()).unwrap();
    let lock = fs::read(project.root.join(LOCK)).unwrap();
    if edited.status.success() {
        if !fetched.status.success() {
            failure(&fetched, "stale edit inputs");
        }
        assert_eq!(config["github"]["dependencies"], serde_json::json!([]));
        assert_eq!(
            serde_json::from_slice::<Value>(&lock).unwrap()["packages"],
            serde_json::json!({})
        );
    } else {
        failure(&edited, "stale edit inputs");
        success(&fetched);
        assert_eq!(config, project.config);
        assert_eq!(lock, prior);
    }
    project.idle();
}

#[test]
fn removing_an_absent_dependency_does_not_create_a_lock() {
    let project = Project::new(&["report"]);
    fs::write(project.root.join(CONFIG), BASE).unwrap();
    let remove = ["remove", "example/tools"];
    let preview = edit(&project, &[CONFIG], &remove);
    let args = [remove.as_slice(), &["--approve-edit", digest(&preview)]].concat();
    success(&edit(&project, &[CONFIG], &args));
    assert_eq!(fs::read_to_string(project.root.join(CONFIG)).unwrap(), BASE);
    assert!(!project.root.join(LOCK).exists());
}

#[test_case(false; "changed config")]
#[test_case(true; "cache miss")]
fn failed_approval_keeps_the_old_files(cache_miss: bool) {
    let project = Project::new(&["report"]);
    let config = project.root.join(CONFIG);
    fs::write(&config, BASE).unwrap();
    let add = ["add", COORDINATE];
    let preview = edit(&project, &[CONFIG], &add);
    let approval = digest(&preview);
    let updated = if cache_miss {
        fs::remove_file(project.blob_path(EXECUTABLE)).unwrap();
        BASE.to_owned()
    } else {
        let updated = format!("{BASE}// Changed after preview\n");
        fs::write(&config, &updated).unwrap();
        updated
    };
    let args = [add.as_slice(), &["--approve-edit", approval]].concat();
    failure(
        &edit(&project, &[CONFIG], &args),
        if cache_miss {
            "offline release cache miss"
        } else {
            "approval does not match"
        },
    );
    assert_eq!(fs::read_to_string(config).unwrap(), updated);
    assert!(!project.root.join(LOCK).exists());
    project.idle();
}

#[test]
fn removing_a_withdrawn_release_still_checks_dangling_projection_aliases() {
    let mut project = Project::new(&["report"]);
    let previous = project.fetch();
    project.withdraw_from_index();
    fs::remove_file(project.blob_path(EXECUTABLE)).unwrap();
    let remove = ["remove", "example/tools"];
    failure(&edit(&project, &[CONFIG], &remove), "still referenced");
    assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), previous);

    project.config["projections"]["public"]["plugins"] = serde_json::json!({"sources::inputs": {}});
    project.save();
    let preview = edit(&project, &[CONFIG], &remove);
    success(&edit(
        &project,
        &[CONFIG],
        &[
            "remove",
            "example/tools",
            "--approve-edit",
            digest(&preview),
        ],
    ));
    project.idle();
}

#[test]
fn removal_preserves_the_verified_retained_pin_and_reorders_its_position() {
    let mut project = Project::with_publishers(&["report"], true);
    project.config["projections"]["public"]["plugins"] = serde_json::json!({"sources::inputs": {}});
    project.save();
    let previous: Value = serde_json::from_slice(&project.fetch()).unwrap();
    let remove = ["remove", "example/tools"];
    let preview = edit(&project, &[CONFIG], &remove);
    let args = [remove.as_slice(), &["--approve-edit", digest(&preview)]].concat();
    success(&edit(&project, &[CONFIG], &args));
    let next: Value = serde_json::from_slice(&fs::read(project.root.join(LOCK)).unwrap()).unwrap();
    let mut retained = previous["packages"]["other/checks:v1.0.0"].clone();
    retained["position"] = 0.into();
    assert_eq!(
        next["packages"],
        serde_json::json!({"other/checks:v1.0.0": retained})
    );
    project.idle();
}

#[test]
fn replacement_requires_opt_in_and_can_keep_aliases_of_a_withdrawn_provider() {
    let project = Project::new(&["report"]);
    let prior = project.fetch();
    project.seed_replacement();
    let coordinate = "example/tools:v2.0.0";
    failure(
        &edit(&project, &[CONFIG], &["add", coordinate]),
        "--replace",
    );
    assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), prior);
    let replace = ["add", coordinate, "--replace"];
    let preview = edit(&project, &[CONFIG], &replace);
    let args = [replace.as_slice(), &["--approve-edit", digest(&preview)]].concat();
    success(&edit(&project, &[CONFIG], &args));
    let raw = fs::read(project.root.join(LOCK)).unwrap();
    let lock: Value = serde_json::from_slice(&raw).unwrap();
    assert_eq!(lock["packages"][coordinate]["pin"]["releaseId"], 400);
    assert!(lock["packages"].get(COORDINATE).is_none());
    let changed: Value =
        serde_json::from_slice(&fs::read(project.root.join(CONFIG)).unwrap()).unwrap();
    assert_eq!(changed["projections"], project.config["projections"]);
    project.idle();
}

#[test_case(true; "symlinked config")]
#[test_case(false; "symlinked config directory")]
fn native_validation_can_read_through_a_config_symlink(link_file: bool) {
    let root = tempfile::tempdir().unwrap();
    let real = root.path().join("real");
    let alias = root.path().join("alias");
    fs::create_dir(&real).unwrap();
    let name = "build.conf";
    fs::write(real.join(name), r#"{"version":"1.0"}"#).unwrap();
    let config = if link_file {
        symlink(real.join(name), &alias).unwrap();
        alias
    } else {
        symlink(real, &alias).unwrap();
        alias.join(name)
    };
    let output = Command::new(env!("CARGO_BIN_EXE_rusty-smithy"))
        .args(["validate", "-c"])
        .arg(config)
        .output()
        .unwrap();
    success(&output);
}

#[test]
fn native_validation_can_read_a_piped_config() {
    let mut child = Command::new(env!("CARGO_BIN_EXE_rusty-smithy"))
        .args(["validate", "-c", "/dev/stdin"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(br#"{"version":"1.0"}"#)
        .unwrap();
    success(&child.wait_with_output().unwrap());
}

#[test]
fn native_validation_can_read_an_anonymous_config_file() {
    let mut config = tempfile::tempfile().unwrap();
    config.write_all(br#"{"version":"1.0"}"#).unwrap();
    config.rewind().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rusty-smithy"))
        .args(["validate", "-c", "/dev/stdin"])
        .stdin(config)
        .output()
        .unwrap();
    success(&output);
}
