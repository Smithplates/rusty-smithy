//! Offline contracts exercised through the stock CLI and its private caches.
#![cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]

mod github_fixture;
mod github_maven;
#[path = "github_fixture/edit_tests.rs"]
mod plugin_edits;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use rusty_smithy_dependency_cache::Lock;
use serde_json::{Value, json};
use test_case::test_case;

use github_fixture::{
    BLOCKING_EXECUTABLE, COMMIT, CONFIG, COORDINATE, EXECUTABLE, LOCK, PROJECT_MODEL, Project,
    RELEASE_MODEL, TRUST, blob, failure, success,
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
fn plan_identifies_delegated_providers_and_binds_their_settings() {
    let mut project = Project::new(&["smithplates", "report"]);
    project.config["projections"]["public"]["plugins"] = json!({
        "smithplates::artifacts": {
            "providers": {"report": {"output":"cli", "settings": {"service":"example#A"}}}
        }
    });
    project.save();
    let _lock = project.fetch();
    let selection = ["--projection", "public", "--plugin", "artifacts"];
    let plan = project.run("plan", &selection);
    success(&plan);
    assert!(
        String::from_utf8_lossy(&plan.stderr)
            .contains("projection public: artifact artifacts: provider \"report\"")
    );
    let digest = String::from_utf8(plan.stdout).unwrap();
    project.config["projections"]["public"]["plugins"]["smithplates::artifacts"]["providers"]["report"]
        ["settings"]["service"] = json!("example#B");
    project.save();
    let args = [
        selection.as_slice(),
        &["--locked", "--approve-plan", digest.trim()],
    ]
    .concat();
    failure(&project.run("build", &args), "approval");
    assert!(!project.root.join("started").exists());
    assert!(!project.root.join("out").exists());
}

#[test]
fn plan_reports_only_effective_providers_for_the_selected_projection_and_artifact() {
    let mut project = Project::new(&["smithplates", "report"]);
    let settings =
        |name: &str| json!({"providers": {name: {"output": "inventory", "settings": {}}}});
    project.config["plugins"]["smithplates::bundle"] = settings("overridden");
    project.config["projections"]["public"]["plugins"]["smithplates::bundle"] = settings("report");
    project.config["projections"]["public"]["plugins"]["smithplates::other"] =
        settings("other-artifact");
    project.config["projections"]["draft"]["plugins"]["smithplates::bundle"] =
        settings("other-projection");
    project.save();
    let _lock = project.fetch();

    let selection = ["--projection", "public", "--plugin", "bundle"];
    let plan = project.run("plan", &selection);
    success(&plan);
    let summary = String::from_utf8(plan.stderr).unwrap();
    assert_eq!(
        summary
            .lines()
            .filter(|line| line.starts_with("projection "))
            .collect::<Vec<_>>(),
        ["projection public: artifact bundle: provider \"report\""]
    );
    project.idle();
    let digest = String::from_utf8(plan.stdout).unwrap();
    let args = [
        selection.as_slice(),
        &["--locked", "--approve-plan", digest.trim()],
    ]
    .concat();
    success(&project.run("build", &args));
    assert_eq!(
        fs::read_to_string(project.root.join("started")).unwrap(),
        "report\nbundle\n"
    );
}

#[test_case(&["smithplates", "report"], &json!({"missing":{"output":"inventory","settings":{}}}), "unknown or unregistered provider `missing`"; "undeclared provider")]
#[test_case(&["smithplates", "report"], &json!({"report":{"output":"../inventory","settings":{}}}), "providers.report.output must be a portable directory name"; "invalid provider output")]
#[test_case(&["smithplates", "report"], &json!({}), "providers must be a nonempty object keyed by plugin ID"; "empty provider map")]
#[test_case(&["report"], &json!({"report":{"output":"inventory","settings":{}}}), "provider dispatch requires a registered smithplates release"; "missing dispatcher")]
fn plan_rejects_invalid_selected_provider_sets_before_printing_a_digest(
    installed: &[&str],
    providers: &Value,
    diagnostic: &str,
) {
    let mut project = Project::new(installed);
    project.config["projections"]["public"]["plugins"]["smithplates::bundle"] =
        json!({"providers": providers});
    project.save();
    let _lock = project.fetch();
    let plan = project.run("plan", &["--projection", "public", "--plugin", "bundle"]);
    failure(&plan, diagnostic);
    let stderr = String::from_utf8(plan.stderr).unwrap();
    assert_eq!(
        stderr,
        format!("projection public: artifact bundle: {diagnostic}\n")
    );
    assert_eq!(plan.stdout, Vec::<u8>::new());
    project.idle();
}

#[test_case(&["smithplates", "report"], &json!({"sql":{"templateDirectory":"views"}}), &[]; "legacy providers language")]
#[test_case(&["report"], &json!({"opaque":null}), &["--classpath", "trusted-java"]; "Java plugin")]
fn plan_leaves_non_dispatch_provider_settings_opaque(
    installed: &[&str],
    providers: &Value,
    options: &[&str],
) {
    let mut project = Project::new(installed);
    project.config["projections"]["public"]["plugins"]["smithplates::bundle"] =
        json!({"providers": providers});
    project.save();
    let _lock = project.fetch();
    let args = [
        &["--projection", "public", "--plugin", "bundle"][..],
        options,
    ]
    .concat();
    let plan = project.run("plan", &args);
    success(&plan);
    let summary = String::from_utf8(plan.stderr).unwrap();
    assert!(!summary.lines().any(|line| line.starts_with("projection ")));
    project.idle();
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
fn omitted_registry_ref_requires_main_trust_and_a_fresh_pin() {
    let mut project = Project::new(&["report"]);
    project.config["github"]["repositories"] =
        json!([{"id":"fixture","repository":"example/catalog"}]);
    project.save();
    let stale_trust = project
        .command("fetch")
        .args(["--trust-registry", "fixture=example/catalog@db"])
        .output()
        .unwrap();
    failure(
        &stale_trust,
        "--trust-registry fixture=example/catalog@main",
    );

    let expected = project.fetch();
    let current = Lock::<Value>::load(&project.root).unwrap();
    let mut old = current.clone();
    let source = &mut old.packages.get_mut(COORDINATE).unwrap()["review"]["source"];
    assert_eq!(source["gitRef"], "main");
    source["gitRef"] = json!("db");
    old.write(&project.root, Some(&current)).unwrap();
    failure(
        &project.run("fetch", &["--locked"]),
        "current registry evidence differs from rusty-smithy.lock",
    );
    success(&project.run("fetch", &["--update"]));
    assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), expected);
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
    assert_eq!(marker, "client\nserver\n");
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
fn release_staging_is_outside_model_discovery(root: &str, executable: &str) {
    let mut project = Project::with_executable(&["report"], false, (executable, EXECUTABLE));
    let models = project.cache.with_file_name("models");
    let scratch = models.join("scratch");
    fs::create_dir_all(&scratch).unwrap();
    let alias = project.root.join("model-root");
    symlink(&models, &alias).unwrap();
    if root == "source" {
        fs::rename(
            project.root.join("model.smithy"),
            models.join("model.smithy"),
        )
        .unwrap();
        project.config["sources"] = json!(["model-root"]);
    } else {
        fs::write(
            models.join("projected.smithy"),
            "$version: \"2.0\"\nnamespace projected\nstring Imported\n",
        )
        .unwrap();
        project.config["projections"]["public"]["imports"] = json!(["model-root"]);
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
fn output_tmpdir_falls_back_and_configured_output_imports_are_rejected() {
    let mut project = Project::new(&["report"]);
    let output = project.cache.with_file_name("output");
    project.config["outputDirectory"] = json!(output);
    project.save();
    drop(project.fetch());
    let digest = project.plan(&[]);
    let scratch = output.join("scratch");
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
        success(&result);
    }
    assert_eq!(fs::read_dir(scratch).unwrap().count(), 0);

    let import = output.join("local.jar");
    fs::rename(project.root.join("local.jar"), &import).unwrap();
    project.config["imports"] = json!([import]);
    project.save();
    failure(
        &project.run("validate", &[]),
        "local.jar is inside the build output directory",
    );
}

#[test]
fn staging_does_not_open_unused_projection_imports() {
    let mut project = Project::new(&["report"]);
    symlink("loop", project.root.join("loop")).unwrap();
    project.config["projections"]["unused"] = json!({"imports":["loop/models"]});
    project.save();
    drop(project.fetch());
    success(&project.run("validate", &[]));

    let digest = project.plan(&["--projection", "public"]);
    success(&project.run(
        "build",
        &[
            "--projection",
            "public",
            "--locked",
            "--approve-plan",
            &digest,
        ],
    ));
}

#[test]
fn staging_reports_when_no_temporary_directory_is_safe() {
    let mut project = Project::new(&["report"]);
    project.config["sources"] = json!(["/"]);
    project.save();
    drop(project.fetch());

    let output = project.run("validate", &[]);
    failure(&output, "cannot stage GitHub releases");
    failure(&output, "narrow the model roots or set TMPDIR");
    project.idle();
}

#[test_case(false, "models/scratch"; "same roots")]
#[test_case(true, "models/scratch"; "different config roots")]
#[test_case(false, "../scratch"; "safe tmpdir")]
#[test_case(false, "../missing"; "missing tmpdir")]
fn concurrent_approved_builds_keep_release_and_provider_files_out_of_sources(
    narrow: bool,
    tmpdir: &str,
) {
    let mut project =
        Project::with_executable(&["report"], false, ("report-linux", BLOCKING_EXECUTABLE));
    let models = project.root.join("models");
    let public = models.join("public");
    let scratch = project.root.join(tmpdir);
    fs::create_dir_all(&public).unwrap();
    if !scratch.ends_with("missing") {
        fs::create_dir(&scratch).unwrap();
    }
    fs::rename(
        project.root.join("model.smithy"),
        public.join("model.smithy"),
    )
    .unwrap();
    project.config["sources"] = json!(["models"]);
    project.save();
    drop(project.fetch());

    let first_config = if narrow {
        project.config["sources"] = json!(["models/public"]);
        fs::write(
            project.root.join("narrow.json"),
            serde_json::to_vec(&project.config).unwrap(),
        )
        .unwrap();
        "narrow.json"
    } else {
        CONFIG
    };
    let (provider_path, manifest) = concurrent_approved_sources(&project, first_config, &scratch);
    assert!(!provider_path.starts_with(project.root.canonicalize().unwrap()));
    if scratch.ends_with("../scratch") {
        assert!(provider_path.starts_with(scratch.canonicalize().unwrap()));
    } else if let Ok(scratch) = scratch.canonicalize() {
        assert!(!provider_path.starts_with(scratch));
    }
    assert_eq!(manifest, "public/model.smithy\n");
    if scratch.exists() {
        assert_eq!(fs::read_dir(scratch).unwrap().count(), 0);
    }
}

#[test]
fn concurrent_approved_build_skips_staging_in_its_external_model_root() {
    let mut project =
        Project::with_executable(&["report"], false, ("report-linux", BLOCKING_EXECUTABLE));
    let external = project.cache.with_file_name("external-models");
    let scratch = external.join("scratch");
    fs::create_dir_all(&scratch).unwrap();
    let _ = fs::copy(project.root.join(CONFIG), project.root.join("first.json")).unwrap();
    project.config["sources"] = json!(["model.smithy", external]);
    project.save();
    drop(project.fetch());

    let (provider_path, manifest) = concurrent_approved_sources(&project, "first.json", &scratch);
    assert!(provider_path.starts_with(scratch.canonicalize().unwrap()));
    assert_eq!(manifest, "model.smithy\n");
    assert_eq!(fs::read_dir(scratch).unwrap().count(), 0);
}

fn concurrent_approved_sources(
    project: &Project,
    first_config: &str,
    scratch: &Path,
) -> (PathBuf, String) {
    let first_args = [
        "--config",
        first_config,
        "--output",
        "out-one",
        "--plugin",
        "client",
    ];
    let second_args = [
        "--output",
        "out-two",
        "--projection",
        "source",
        "--plugin",
        "sources",
    ];
    let first_plan = project.plan_with_executable(&first_args, BLOCKING_EXECUTABLE);
    let second_plan = project.plan_with_executable(&second_args, BLOCKING_EXECUTABLE);
    let build = |plan: &str, args: &[&str]| {
        let mut command = project.command("build");
        let _ = command
            .env("TMPDIR", scratch)
            .args([
                "--trust-registry",
                TRUST,
                "--locked",
                "--approve-plan",
                plan,
            ])
            .args(args)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        command
    };
    let mut first = build(&first_plan, &first_args).spawn().unwrap();
    let ready = project.root.join("ready");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready.is_file()
        && Instant::now() < deadline
        && first.try_wait().is_ok_and(|status| status.is_none())
    {
        thread::sleep(Duration::from_millis(10));
    }
    // Release and reap the blocked provider before asserting any results.
    let provider_path = fs::read_to_string(ready);
    let second = provider_path
        .as_ref()
        .ok()
        .map(|_| build(&second_plan, &second_args).output());
    let proceed = fs::write(project.root.join("proceed"), "");
    let first = first.wait_with_output().unwrap();
    success(&first);
    proceed.unwrap();
    success(&second.unwrap().unwrap());
    let manifest =
        fs::read_to_string(project.root.join("out-two/source/sources/manifest")).unwrap();
    (PathBuf::from(provider_path.unwrap().trim()), manifest)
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
