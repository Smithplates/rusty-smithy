//! Offline contracts exercised through the stock CLI and its private caches.
#![cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]

mod github_fixture;
mod github_maven;

use std::fs;
use std::process::{Child, Command, Stdio};

use rusty_smithy_dependency_cache::Lock;
use serde_json::{Value, json};
use test_case::test_case;

use github_fixture::{
    COMMIT, CONFIG, COORDINATE, EXECUTABLE, LOCK, PROJECT_MODEL, Project, RELEASE_MODEL, TRUST,
    blob, failure, success,
};

fn start_fetch(project: &Project, config: &str) -> Child {
    project
        .command("fetch")
        .args(["--trust-registry", TRUST, "--config", config])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

#[test]
fn cache_under_checkout_is_rejected_before_creating_state() {
    let mut project = Project::new(&["report"]);
    project.cache = project.root.join("private");
    failure(
        &project.run("fetch", &[]),
        "cache directory must be outside the project",
    );
    assert!(!project.cache.exists());
    assert!(!project.root.join(LOCK).exists());
    project.idle();
}

#[test]
fn offline_fetch_creates_one_canonical_lock_under_concurrency() {
    let project = Project::new(&["report"]);
    let lock = project.root.join(LOCK);
    failure(
        &project.command("fetch").output().unwrap(),
        "--trust-registry",
    );
    assert!(!lock.exists());
    fs::remove_file(project.blob_path(EXECUTABLE)).unwrap();
    let missing = project.run("fetch", &[]);
    failure(&missing, "offline release cache miss");
    failure(&missing, "report-linux");
    assert!(!lock.exists());
    project.idle();
    project.seed_blob(EXECUTABLE);

    let children: Vec<_> = (0..4).map(|_| start_fetch(&project, CONFIG)).collect();
    for child in children {
        success(&child.wait_with_output().unwrap());
    }
    project.idle();
    let raced = fs::read(&lock).unwrap();
    let pin: Value = serde_json::from_slice(&raced).unwrap();
    assert_eq!(pin["schemaVersion"], 1);
    assert_eq!(
        pin["packages"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        [COORDINATE]
    );
    let entry = &pin["packages"][COORDINATE];
    assert_eq!(entry["position"], 0);
    assert_eq!(entry["review"]["source"]["commit"], COMMIT);
    assert_eq!(
        entry["review"]["record"],
        project.reviewed_record.to_string()
    );
    assert_eq!(
        entry["pin"]["metadata"]["sha256"],
        blob(&project.metadata).sha256.to_string()
    );
    fs::remove_file(&lock).unwrap();
    assert_eq!(project.fetch(), raced);
}

#[test]
fn concurrent_offline_fetches_with_distinct_pins_publish_only_one_lock() {
    const EMPTY: &str = "alternate.json";
    let project = Project::new(&["report"]);
    let lock = project.root.join(LOCK);
    fs::write(project.root.join(EMPTY), r#"{"version":"1.0"}"#).unwrap();

    let reviewed = project.fetch();
    fs::remove_file(&lock).unwrap();
    success(&project.run("fetch", &["--config", EMPTY]));
    let empty = fs::read(&lock).unwrap();
    assert_ne!(reviewed, empty);
    fs::remove_file(&lock).unwrap();

    let reviewed_writer = start_fetch(&project, CONFIG);
    let empty_writer = start_fetch(&project, EMPTY);
    let reviewed_result = reviewed_writer.wait_with_output().unwrap();
    let empty_result = empty_writer.wait_with_output().unwrap();
    assert_ne!(
        reviewed_result.status.success(),
        empty_result.status.success(),
        "{reviewed_result:?}\n{empty_result:?}"
    );
    let (winner, loser) = if reviewed_result.status.success() {
        (reviewed, empty_result)
    } else {
        (empty, reviewed_result)
    };
    failure(&loser, LOCK);
    assert_eq!(fs::read(&lock).unwrap(), winner);
    project.idle();
}

#[test]
fn approved_build_replays_two_aliases_in_a_fresh_checkout() {
    let mut project = Project::with_publishers(&["report"], true);
    let no_lock = project.run("build", &["--locked", "--approve-plan", &"0".repeat(64)]);
    failure(&no_lock, "lock");
    assert!(!project.root.join(LOCK).exists());
    project.idle();

    let lock = project.fetch();
    let filters = ["--projection", "public"];
    let digest = project.plan(&filters);
    failure(
        &project.run("build", &["--locked", "--projection", "public"]),
        "--approve-plan",
    );
    project.idle();
    failure(
        &project.run(
            "build",
            &[
                "--locked",
                "--projection",
                "public",
                "--approve-plan",
                &"0".repeat(64),
            ],
        ),
        "approval",
    );
    project.idle();
    let first_checkout = project.root.clone();
    project.copy_checkout();
    assert_eq!(project.plan(&filters), digest);
    success(&project.run(
        "build",
        &[
            "--locked",
            "--projection",
            "public",
            "--approve-plan",
            &digest,
        ],
    ));

    for (alias, role) in [("client", "caller"), ("server", "handler")] {
        let output = project.root.join("out/public").join(alias);
        let settings: Value =
            serde_json::from_slice(&fs::read(output.join("settings.json")).unwrap()).unwrap();
        assert_eq!(settings, json!({"role":role}));
        let model: Value =
            serde_json::from_slice(&fs::read(output.join("model.json")).unwrap()).unwrap();
        let shapes = model["shapes"].as_object().unwrap();
        for id in [
            "project#Visible",
            "release#Payload",
            "library#Shared",
            "local#Imported",
        ] {
            assert!(shapes.contains_key(id), "missing {id} in {model}");
        }
        assert!(!shapes.contains_key("project#Hidden"), "{model}");
    }
    let sources: Value = serde_json::from_slice(
        &fs::read(project.root.join("out/public/inputs/model.json")).unwrap(),
    )
    .unwrap();
    let source_ids = sources["shapes"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str);
    assert!(source_ids.eq(["project#Visible"]));
    let marker = fs::read_to_string(project.root.join("started")).unwrap();
    let mut invocations: Vec<_> = marker.lines().collect();
    invocations.sort_unstable();
    assert_eq!(invocations, ["client", "server"]);
    assert!(!first_checkout.join("started").exists());
    assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), lock);
}

#[test]
fn reviewed_replay_does_not_create_unregistered_receipts() {
    let project = Project::new(&["report"]);
    let receipts = project.cache.join("github/unregistered");
    assert!(!receipts.exists());
    let lock = project.fetch();
    assert!(!receipts.exists());
    success(&project.run("fetch", &["--locked"]));
    success(&project.run("validate", &[]));
    let digest = project.plan(&[]);
    success(&project.run("build", &["--locked", "--approve-plan", &digest]));
    assert!(!receipts.exists());
    assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), lock);
}

#[test]
fn plan_verifies_payload_larger_than_the_file_size_limit() {
    let payload = vec![b'x'; 32 * 1024];
    let project = Project::with_executable(&["report"], false, ("report-linux", &payload));
    drop(project.fetch());
    // Allow a manifest snapshot but disallow a snapshot of the selected executable.
    assert!(project.metadata.len() < 4 * 1024);
    let plan = Command::new("/bin/sh")
        .current_dir(&project.root)
        .env_clear()
        .args([
            "-ec",
            "ulimit -c 0; ulimit -f 8; exec \"$@\"",
            "plan",
            env!("CARGO_BIN_EXE_rusty-smithy"),
            "--cache-dir",
        ])
        .arg(&project.cache)
        .args(["plan", "--trust-registry", TRUST])
        .output()
        .unwrap();
    success(&plan);
    assert_eq!(plan.stdout.len(), 65);
    project.idle();
}

#[test_case("source", "report-linux"; "model remains an import under source root")]
#[test_case("source", "report.json"; "executable is ignored under source root")]
#[test_case("projection", "report.smithy"; "IDL named executable is ignored under projection import root")]
#[test_case("projection", "report.jar"; "executable is ignored under projection import root")]
fn release_staging_is_excluded_from_model_discovery(root: &str, executable: &str) {
    let mut project = Project::with_executable(&["report"], false, (executable, EXECUTABLE));
    let models = project.root.join("models");
    let scratch = models.join("scratch");
    fs::create_dir_all(&scratch).unwrap();
    if root == "source" {
        fs::rename(
            project.root.join("model.smithy"),
            models.join("model.smithy"),
        )
        .unwrap();
        project.config["sources"] = json!(["models"]);
    } else {
        fs::write(
            models.join("projected.smithy"),
            "$version: \"2.0\"\nnamespace projected\nstring Imported\n",
        )
        .unwrap();
        project.config["projections"]["public"]["imports"] = json!(["models"]);
    }
    project.save();
    drop(project.fetch());
    let digest = project.plan(&[]);
    let run = |action, args: &[&str]| {
        project
            .command(action)
            .args(["--trust-registry", TRUST])
            .args(args)
            .env("TMPDIR", &scratch)
            .output()
            .unwrap()
    };

    success(&run("validate", &[]));
    success(&run("build", &["--locked", "--approve-plan", &digest]));
    let inputs = project.root.join("out/public/inputs");
    let sources: Value =
        serde_json::from_slice(&fs::read(inputs.join("model.json")).unwrap()).unwrap();
    assert!(sources["shapes"]["release#Payload"].is_null(), "{sources}");
    let model: Value = serde_json::from_slice(
        &fs::read(project.root.join("out/public/client/model.json")).unwrap(),
    )
    .unwrap();
    assert!(model["shapes"]["release#Payload"].is_object(), "{model}");
    assert!(model["shapes"]["local#Imported"].is_object(), "{model}");
    if root == "projection" {
        assert!(model["shapes"]["projected#Imported"].is_object(), "{model}");
    }
    assert_eq!(fs::read_dir(scratch).unwrap().count(), 0);
}

#[test]
fn existing_output_directory_cannot_supply_staging_or_project_imports() {
    let mut project = Project::new(&["report"]);
    drop(project.fetch());
    let digest = project.plan(&[]);
    let scratch = project.root.join("out/scratch");
    fs::create_dir_all(&scratch).unwrap();
    for (action, args) in [
        ("validate", &[][..]),
        (
            "build",
            &["--locked", "--approve-plan", digest.as_str()][..],
        ),
    ] {
        let result = project
            .command(action)
            .args(["--trust-registry", TRUST])
            .args(args)
            .env("TMPDIR", &scratch)
            .output()
            .unwrap();
        failure(&result, "is inside the build output directory");
        failure(&result, "model staging directory");
    }
    assert_eq!(fs::read_dir(scratch).unwrap().count(), 0);
    assert!(!project.root.join("started").exists());
    assert!(!project.root.join("out/public").exists());

    fs::rename(
        project.root.join("local.jar"),
        project.root.join("out/local.jar"),
    )
    .unwrap();
    project.config["imports"] = json!(["out/local.jar"]);
    project.save();
    failure(
        &project.run("validate", &[]),
        "local.jar is inside the build output directory",
    );
}

#[test]
fn index_only_withdrawal_blocks_locked_replay() {
    let project = Project::new(&["report"]);
    let lock = project.fetch();
    let digest = project.plan(&[]);
    project.withdraw_from_index();

    for (action, extra) in [
        ("validate", &[][..]),
        ("plan", &[][..]),
        (
            "build",
            &[
                "--locked",
                "--approve-plan",
                digest.as_str(),
                "--allow-unregistered",
                COORDINATE,
            ][..],
        ),
    ] {
        let output = project.run(action, extra);
        failure(&output, "registry withdrew this release");
        assert!(output.stdout.is_empty(), "{output:?}");
        project.idle();
        assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), lock);
    }
}

#[test]
fn invalid_projection_skips_approved_executables() {
    let mut project = Project::new(&["report"]);
    fs::write(
        project.root.join("model.smithy"),
        PROJECT_MODEL.replace("    released:", "    @required\n    released:"),
    )
    .unwrap();
    project.config["projections"]["public"]["transforms"] = json!([
        {"name":"changeTypes","args":{"shapeTypes":{"project#Visible":"union"}}}
    ]);
    project.config["projections"]["public"]["plugins"]["build-info"] = json!({});
    project.save();
    let lock = project.fetch();
    let digest = project.plan(&["--projection", "public"]);
    let output = project.run(
        "build",
        &[
            "--locked",
            "--projection",
            "public",
            "--approve-plan",
            &digest,
        ],
    );
    failure(&output, "invalid projected model");
    assert!(!project.root.join("started").exists());
    let artifacts = project.root.join("out/public");
    assert!(!artifacts.join("client/model.json").exists());
    assert!(!artifacts.join("server/model.json").exists());
    let info: Value = serde_json::from_slice(
        &fs::read(artifacts.join("build-info/smithy-build-info.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(info["validationEvents"][0]["severity"], "ERROR");
    assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), lock);
}

#[test_case(false; "reviewed models and local jar without an executable")]
#[test_case(true; "corrupt model without an executable")]
fn validate_replays_model_imports(corrupt_model: bool) {
    let project = Project::new(&["report"]);
    let lock = project.fetch();
    fs::remove_file(project.blob_path(EXECUTABLE)).unwrap();
    if corrupt_model {
        project.corrupt_blob(RELEASE_MODEL);
    }
    let output = project.run("validate", &[]);
    if corrupt_model {
        failure(&output, "SHA-256 mismatch");
    } else {
        success(&output);
    }
    project.idle();
    assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), lock);
}

#[test]
fn forged_review_digest_cannot_authorize_a_lock() {
    let project = Project::new(&["report"]);
    drop(project.fetch());
    let previous = Lock::<Value>::load(&project.root).unwrap();
    let mut forged = previous.clone();
    forged.packages.get_mut(COORDINATE).unwrap()["review"]["record"] = json!("0".repeat(64));
    forged.write(&project.root, Some(&previous)).unwrap();
    let saved = fs::read(project.root.join(LOCK)).unwrap();

    let plan = project.run("plan", &[]);
    assert!(plan.stdout.is_empty(), "{plan:?}");
    failure(&plan, "historical review disagrees with the lock");
    failure(
        &project.run("fetch", &[]),
        "historical review disagrees with the lock",
    );
    project.idle();
    assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), saved);
}

#[test_case("executable"; "corrupt executable")]
#[test_case("model"; "corrupt model")]
#[test_case("metadata"; "corrupt manifest")]
fn corrupt_release_blob_fails_before_execution(kind: &str) {
    let project = Project::new(&["report"]);
    let lock = project.fetch();
    let digest = project.plan(&[]);
    let raw = match kind {
        "executable" => EXECUTABLE,
        "model" => RELEASE_MODEL,
        "metadata" => &project.metadata,
        _ => unreachable!(),
    };
    project.corrupt_blob(raw);
    failure(
        &project.run("build", &["--locked", "--approve-plan", &digest]),
        "SHA-256 mismatch",
    );
    project.idle();
    assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), lock);
}

#[test]
fn checked_registration_rejects_a_builtin_name_before_execution() {
    let project = Project::new(&["report", "run"]);
    let lock = project.fetch();
    let digest = project.plan(&[]);
    let output = project.run("build", &["--locked", "--approve-plan", &digest]);
    failure(&output, "duplicate plugin `run`");
    failure(&output, "built-in");
    project.idle();
    assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), lock);
}

#[test_case("alias"; "alias drift")]
#[test_case("transform"; "transform drift")]
#[test_case("output"; "output drift")]
#[test_case("filter"; "plugin filter drift")]
fn approved_build_rejects_plan_drift(change: &str) {
    let mut project = Project::new(&["report"]);
    let lock = project.fetch();
    let digest = project.plan(&[]);
    let projection = &mut project.config["projections"]["public"];
    let extra = match change {
        "alias" => {
            projection["plugins"] = json!({"report::another":{"role":"caller"}});
            &[][..]
        }
        "transform" => {
            projection["transforms"] = json!([]);
            &[][..]
        }
        "output" => &["--output", "other"][..],
        "filter" => &["--plugin", "client"][..],
        _ => unreachable!(),
    };
    project.save();
    assert_ne!(project.plan(extra), digest);
    let mut args = vec!["--locked", "--approve-plan", &digest];
    args.extend_from_slice(extra);
    failure(&project.run("build", &args), "approval");
    project.idle();
    assert!(!project.root.join("other").exists());
    assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), lock);
}

#[test]
fn approval_covers_expanded_settings_without_printing_them() {
    let mut project = Project::new(&["report"]);
    project.config["projections"]["public"]["plugins"]["report::client"]["role"] =
        json!("${TEST_ROLE}");
    project.save();
    let secret = "expanded-role-must-not-be-printed";
    let run = |action, role, args: &[&str]| {
        project
            .command(action)
            .args(["--trust-registry", TRUST])
            .args(args)
            .env("TEST_ROLE", role)
            .output()
            .unwrap()
    };
    success(&run("fetch", secret, &[]));
    let planned = run("plan", secret, &[]);
    success(&planned);
    let digest = std::str::from_utf8(&planned.stdout).unwrap().trim();
    let build = run("build", "different-role", &["--approve-plan", digest]);
    failure(&build, "approval");
    for stderr in [&planned.stderr, &build.stderr] {
        assert!(!String::from_utf8_lossy(stderr).contains(secret));
    }
    project.idle();
}

#[test]
fn explicit_plan_approval_is_enforced_after_all_github_dependencies_are_removed() {
    let mut project = Project::new(&["report"]);
    drop(project.fetch());
    let digest = project.plan(&[]);
    drop(project.config.as_object_mut().unwrap().remove("github"));
    project.config["projections"]["public"]["plugins"] = json!({
        "run::local":{"command":["/bin/sh","-c","printf ran > \"$SMITHY_ROOT_DIR/started\""]}
    });
    fs::write(
        project.root.join("model.smithy"),
        "$version: \"2.0\"\nnamespace project\nstring Visible\n",
    )
    .unwrap();
    project.save();
    fs::remove_file(project.root.join(LOCK)).unwrap();
    let output = project
        .command("build")
        .args(["--approve-plan", &digest])
        .output()
        .unwrap();
    failure(&output, "approval");
    project.idle();

    success(&project.command("fetch").output().unwrap());
    let lock = fs::read(project.root.join(LOCK)).unwrap();
    let build = |args: &[&str]| project.command("build").args(args).output().unwrap();
    failure(&build(&["--locked"]), "--approve-plan");
    project.idle();

    let plan = project.command("plan").output().unwrap();
    success(&plan);
    let approval = std::str::from_utf8(&plan.stdout).unwrap().trim();
    success(&build(&["--locked", "--approve-plan", approval]));
    let marker = project.root.join("started");
    assert_eq!(fs::read_to_string(&marker).unwrap(), "ran");
    assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), lock);

    fs::remove_file(&marker).unwrap();
    fs::remove_file(project.root.join(LOCK)).unwrap();
    success(&project.online_command("build").output().unwrap());
    assert_eq!(fs::read_to_string(&marker).unwrap(), "ran");
    assert!(!project.root.join(LOCK).exists());
}
