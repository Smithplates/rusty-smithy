use std::os::unix::fs::symlink;

use rusty_smithy_build_config::BuildConfig;
use test_case::test_case;

use super::*;
use crate::catalog::{LIBRARY_MODEL, asset, blob, search_row};

const GENERATOR: &[u8] = b"non-runnable test generator";
const PROVIDER: &[u8] = b"non-runnable test provider";
const OTHER_TARGET: &[u8] = &[b'x'; 16 * 1024 + 1];
const SMITHPLATES: &str = "plugin_db/packages/smithplates/smithplates.json";
const TOOLS: &str = "plugin_db/packages/smithplates/tools.json";

fn stage(parent: &Path) -> Options {
    stage_with_tags(parent, DEFAULT_TAG, DEFAULT_TAG)
}

fn stage_with_tags(parent: &Path, generator_tag: &str, prerequisite_tag: &str) -> Options {
    let root = parent.join("rehearsal");
    let db = root.join("plugin_db");
    fs::create_dir_all(db.join("packages/smithplates")).unwrap();
    let mut rows = Vec::new();
    for (repo, id, tag, name, bytes) in [
        (
            "Smithplates/Core",
            301,
            DEFAULT_TAG,
            "Traits.smithy",
            LIBRARY_MODEL,
        ),
        (
            "Smithplates/Smithplates",
            409,
            generator_tag,
            "smithplates",
            GENERATOR,
        ),
        ("Smithplates/Tools", 517, DEFAULT_TAG, "generate", PROVIDER),
    ] {
        let dir = root.join("releases").join(repo);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(name), bytes).unwrap();
        let mut manifest = json!({
            "schemaVersion": 1, "name": repo, "authors": ["Fixture author"],
            "description": "Local rehearsal.", "version": "0.1.0"
        });
        let file = asset(repo, name, id + 8000, bytes);
        let declaration = json!({"asset": name, "sha256": file.sha256});
        let mut assets = vec![file];
        if name.ends_with(".smithy") {
            manifest["models"] = json!([declaration]);
        } else {
            let mut targets = json!({(crate::HOST): declaration});
            if name == "generate" {
                let other = asset(repo, "generate-mac", id + 9000, OTHER_TARGET);
                fs::write(dir.join(&other.asset), OTHER_TARGET).unwrap();
                manifest["dependencies"] = json!([
                    {"repository": "Smithplates/Core", "tag": DEFAULT_TAG},
                    {"repository": "Smithplates/Smithplates", "tag": prerequisite_tag}
                ]);
                targets["aarch64-apple-darwin"] =
                    json!({"asset": other.asset, "sha256": other.sha256});
                assets.push(other);
            }
            manifest["plugins"] = json!([{
                "name": name, "protocol": "smithy-run-v1", "args": [], "targets": targets
            }]);
        }
        let raw = serde_json::to_vec_pretty(&manifest).unwrap();
        fs::write(dir.join(METADATA), &raw).unwrap();
        let mut row = search_row(repo, id, &serde_json::from_slice(&raw).unwrap());
        row.tag = tag.into();
        row.published_at = "2026-05-03T12:00:00Z".into();
        let package = json!({
            "schemaVersion": 1, "repository": repo, "repositoryId": id, "releases": [{
                "tag": tag, "status": "active", "releaseId": id + 1200, "publishedAt": row.published_at,
                "metadata": asset(repo, METADATA, id + 7000, &raw), "manifest": manifest, "assets": assets
            }]
        });
        let path = db.join(format!("packages/{}.json", repo.to_ascii_lowercase()));
        fs::write(path, serde_json::to_vec_pretty(&package).unwrap()).unwrap();
        rows.push(row);
    }
    fs::write(
        db.join(LIST),
        "smithplates/core\nsmithplates/smithplates\nsmithplates/tools\n",
    )
    .unwrap();
    fs::write(
        db.join(SEARCH),
        json!({"schemaVersion": 1, "releases": rows}).to_string(),
    )
    .unwrap();
    Options {
        cache_dir: parent.join("private"),
        root,
    }
}

#[test_case("v0.1.0"; "legacy synthetic releases")]
#[test_case("rust-v0.1.0"; "rust distribution with exact prerequisite")]
fn reported_config_replays_exact_reviews_and_host_files_without_the_rehearsal(tag: &str) {
    let temp = tempfile::tempdir().unwrap();
    let options = stage_with_tags(temp.path(), tag, tag);
    let report = options.prepare().unwrap();
    assert_eq!(report["trust_registry"], "fixture=example/catalog@main");
    assert!(report.get("advisories").is_none());
    assert_eq!(
        report["github"]["dependencies"],
        json!([
            "Smithplates/Core:v0.1.0",
            format!("Smithplates/Smithplates:{tag}"),
            "Smithplates/Tools:v0.1.0"
        ])
    );
    assert!(!options.root.join("rusty-smithy.lock").exists());
    assert!(!options.cache_dir.join("github/unregistered").exists());
    let package = fs::read(options.root.join(TOOLS)).unwrap();
    fs::remove_dir_all(&options.root).unwrap();

    let config = json!({"version":"1.0", "github":report["github"]}).to_string();
    let (_, requests) =
        BuildConfig::load_with_request_sources(&[(Path::new("smithy-build.json"), &config)])
            .unwrap();
    let store = ReleaseStore::new(&options.cache_dir).unwrap();
    let lock = store
        .resolve(
            &requests.github,
            None,
            None,
            ResolutionMode::PreferCached,
            &[],
        )
        .unwrap();
    let generator = &lock.packages[&format!("smithplates/smithplates:{tag}")];
    assert_eq!(generator.pin.tag, tag);
    let tools = &lock.packages["smithplates/tools:v0.1.0"];
    let prerequisite = &tools.pin.manifest.dependencies.as_ref().unwrap()[1];
    assert_eq!(prerequisite.repository, generator.pin.repository);
    assert_eq!(prerequisite.tag, generator.pin.tag);
    let review = tools.review.as_ref().unwrap();
    assert_eq!(review.record, blob(&package).sha256);
    assert_eq!(review.source.repository, "example/catalog");
    assert_eq!(review.source.git_ref, "main");
    assert_eq!(
        &tools.pin,
        parse_package(&package)
            .unwrap()
            .release(DEFAULT_TAG)
            .unwrap()
            .pin()
    );
    assert_eq!(
        store.cache.read_verified(blob(GENERATOR), 1024).unwrap(),
        GENERATOR
    );
    assert_eq!(
        store.cache.read_verified(blob(PROVIDER), 1024).unwrap(),
        PROVIDER
    );
    assert_eq!(
        store
            .cache
            .read_verified(blob(LIBRARY_MODEL), 1024)
            .unwrap(),
        LIBRARY_MODEL
    );
    assert_eq!(
        store
            .cache
            .check_verified(blob(OTHER_TARGET))
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::NotFound
    );
}

#[test_case("Core/Traits.smithy"; "model")]
#[test_case("Tools/generate"; "host executable")]
#[test_case("Tools/generate-mac"; "other target executable")]
#[test_case("Tools/rusty-smithy.json"; "uploaded metadata")]
fn rejects_replaced_bytes_even_with_a_warm_cache(file: &str) {
    let temp = tempfile::tempdir().unwrap();
    let options = stage(temp.path());
    drop(options.prepare().unwrap());
    let path = options.root.join("releases/Smithplates").join(file);
    let mut raw = fs::read(&path).unwrap();
    *raw.last_mut().unwrap() ^= 1;
    fs::write(&path, raw).unwrap();
    let error = options.prepare().unwrap_err();
    assert_eq!(
        error,
        format!("staged size or SHA-256 mismatch: {}", path.display())
    );
}

#[test_case("plugin_db"; "catalog root")]
#[test_case("plugin_db/packages"; "packages")]
#[test_case("plugin_db/packages/smithplates"; "catalog owner")]
#[test_case(TOOLS; "package record")]
#[test_case("releases"; "release root")]
#[test_case("releases/Smithplates"; "release owner")]
#[test_case("releases/Smithplates/Tools"; "release repository")]
#[test_case("releases/Smithplates/Tools/generate"; "asset")]
fn rejects_symlinks_below_the_rehearsal_root(relative: &str) {
    let temp = tempfile::tempdir().unwrap();
    let options = stage(temp.path());
    let path = options.root.join(relative);
    let target = temp.path().join("moved");
    fs::rename(&path, &target).unwrap();
    symlink(target, &path).unwrap();
    assert_eq!(
        options.prepare().unwrap_err(),
        format!("unexpected rehearsal symlink: {}", path.display())
    );
    assert!(!options.cache_dir.exists());
}

#[test_case("active", "v0.1.0"; "optional advisory")]
#[test_case("deprecated", "rust-v0.1.0"; "rust distribution deprecation")]
fn reports_registry_advisories_with_the_exact_release(status: &str, tag: &str) {
    let temp = tempfile::tempdir().unwrap();
    let options = stage_with_tags(temp.path(), tag, tag);
    let path = options.root.join(SMITHPLATES);
    let mut package: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    package["releases"][0]["status"] = json!(status);
    package["releases"][0]["advisory"] = json!("Use the successor package.");
    fs::write(path, package.to_string()).unwrap();
    let search = options.root.join("plugin_db").join(SEARCH);
    let mut index: Value = serde_json::from_slice(&fs::read(&search).unwrap()).unwrap();
    index["releases"][1]["status"] = json!(status);
    fs::write(search, index.to_string()).unwrap();
    assert_eq!(
        options.prepare().unwrap()["advisories"],
        json!([{
            "repository": "Smithplates/Smithplates", "tag": tag,
            "status": status, "advisory": "Use the successor package."
        }])
    );
}

#[test]
fn an_unencodable_lock_prevents_a_success_report() {
    let mut lock = crate::release_lock::empty_lock();
    lock.schema_version = 2;
    let error = Fixture::default().report(&lock).unwrap_err();
    assert_eq!(
        error,
        "cannot encode rusty-smithy.lock: unsupported lock schema"
    );
}

#[test_case("name", "Stale", "registry package and search index disagree"; "stale search row")]
#[test_case("status", "withdrawn", "registry withdrew this release"; "withdrawn tag")]
fn honors_the_supplied_search_index(field: &str, value: &str, reason: &str) {
    let temp = tempfile::tempdir().unwrap();
    let options = stage(temp.path());
    let path = options.root.join("plugin_db").join(SEARCH);
    let mut index: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    index["releases"][0][field] = json!(value);
    fs::write(path, index.to_string()).unwrap();
    let error = options.prepare().unwrap_err();
    assert!(error.contains(reason), "{error}");
}

#[test]
fn a_staged_but_unlisted_prerequisite_is_never_added() {
    let temp = tempfile::tempdir().unwrap();
    let options = stage(temp.path());
    let db = options.root.join("plugin_db");
    fs::write(
        db.join(LIST),
        "smithplates/smithplates\nsmithplates/tools\n",
    )
    .unwrap();
    let mut index: Value = serde_json::from_slice(&fs::read(db.join(SEARCH)).unwrap()).unwrap();
    drop(index["releases"].as_array_mut().unwrap().remove(0));
    fs::write(db.join(SEARCH), index.to_string()).unwrap();
    let error = options.prepare().unwrap_err();
    assert!(
        error.contains("undeclared prerequisite Smithplates/Core:v0.1.0"),
        "{error}"
    );
}

#[test_case("rust-v0.1.0", "v0.1.0"; "missing rust prefix")]
#[test_case("v0.1.0", "rust-v0.1.0"; "unexpected rust prefix")]
fn rejects_wrong_generator_prerequisite(generator_tag: &str, prerequisite_tag: &str) {
    let temp = tempfile::tempdir().unwrap();
    let options = stage_with_tags(temp.path(), generator_tag, prerequisite_tag);
    assert_eq!(
        options.prepare().unwrap_err(),
        format!(
            "smithplates/tools:v0.1.0: undeclared prerequisite Smithplates/Smithplates:{prerequisite_tag}"
        )
    );
}

#[test_case(TOOLS, "/tag", json!("v0.2.0"), "expected tag v0.1.0"; "other tag")]
#[test_case(TOOLS, "/tag", json!("rust-v0.1.0"), "expected tag v0.1.0"; "rust tag on another repository")]
#[test_case(SMITHPLATES, "/tag", json!("rust-v0.2.0"), "expected tag v0.1.0 or rust-v0.1.0"; "other rust tag")]
#[test_case(SMITHPLATES, "/manifest/version", json!("0.2.0"), "expected version 0.1.0"; "wrong rust version")]
#[test_case(TOOLS, "/manifest/version", json!("0.2.0"), "expected version 0.1.0"; "wrong provider version")]
#[test_case(TOOLS, "/metadata", json!({"commit":"a".repeat(40),"size":12,"sha256":"b".repeat(64)}),
    "expected uploaded rusty-smithy.json"; "tagged metadata")]
fn rejects_other_release_layouts(record: &str, field: &str, value: Value, reason: &str) {
    let temp = tempfile::tempdir().unwrap();
    let options = stage_with_tags(temp.path(), "rust-v0.1.0", "rust-v0.1.0");
    let path = options.root.join(record);
    let mut package: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    *package["releases"][0].pointer_mut(field).unwrap() = value;
    fs::write(path, package.to_string()).unwrap();
    let error = options.prepare().unwrap_err();
    assert!(error.contains(reason), "{error}");
    assert!(!options.cache_dir.exists());
}

#[test_case("", "empty rehearsal package list"; "empty catalog")]
#[test_case("smithplates/../other\n", "expected a lowercase smithplates/repo"; "unsafe package path")]
fn rejects_invalid_lists_before_cache_creation(list: &str, reason: &str) {
    let temp = tempfile::tempdir().unwrap();
    let options = stage(temp.path());
    fs::write(options.root.join("plugin_db").join(LIST), list).unwrap();
    let error = options.prepare().unwrap_err();
    assert!(error.contains(reason), "{error}");
    assert!(!options.cache_dir.exists());
}
