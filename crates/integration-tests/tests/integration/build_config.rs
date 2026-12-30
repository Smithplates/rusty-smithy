use std::{fs, path::PathBuf};

use rusty_smithy_build::BuildConfig;
use serde_json::{Value, json};
use tempfile::TempDir;
use test_case::test_case;

fn config_file(dir: &TempDir, name: &str, mut settings: Value) -> PathBuf {
    let path = dir.path().join(name);
    settings["version"] = json!("1.0");
    fs::write(&path, settings.to_string()).unwrap();
    path
}

#[test]
fn merges_provider_requests_without_resolving_or_serializing_them() {
    let dir = tempfile::tempdir().unwrap();
    let first = config_file(
        &dir,
        "first.json",
        json!({
            "imports": ["local"],
            "maven": {"dependencies":["a:b:1"],"repositories":[{"url":"https://example.org","httpCredentials":"secret"}]},
            "github": {
                "dependencies":["Owner/Repo:v1.2.3"],
                "repositories":[{"id":"team","repository":"Team/Catalog"}]
            }
        }),
    );
    let second = config_file(
        &dir,
        "second.json",
        json!({
            "maven":{"dependencies":["x:y:2"],"repositories":[{"url":"file:///local"}]},
            "github":{
                "dependencies":["owner/REPO:v1.2.3","A/B:rust-v0.1.0"],
                "repositories":[
                    {"id":"team","repository":"team/catalog","ref":"main"},
                    {"id":"alpha","repository":"a/catalog","ref":"release/Stable"}
                ]
            }
        }),
    );
    let (config, requests) = BuildConfig::load_with_requests(&[first, second]).unwrap();
    assert_eq!(config.imports, [dir.path().join("local")]);
    let serialized = serde_json::to_value(config).unwrap();
    assert!(serialized.get("github").is_none() && serialized.get("maven").is_none());
    assert!(!format!("{requests:?}").contains("secret"));
    assert_eq!(requests.maven.dependencies, ["a:b:1", "x:y:2"]);
    assert_eq!(requests.maven.repositories[0]["httpCredentials"], "secret");
    assert_eq!(requests.maven.repositories[1]["url"], "file:///local");
    let github = requests.github;
    assert_eq!(github.dependencies.len(), 2);
    assert_eq!(github.dependencies[0].repository, "Owner/Repo");
    assert_eq!(github.dependencies[0].tag, "v1.2.3");
    assert_eq!(github.dependencies[1].tag, "rust-v0.1.0");
    let registries = github.repositories.unwrap();
    assert_eq!(registries.len(), 2);
    assert_eq!(registries[0].id, "team");
    assert_eq!(registries[0].repository, "Team/Catalog");
    assert_eq!(registries[0].git_ref, "main");
    assert_eq!(registries[1].id, "alpha");
    assert_eq!(registries[1].git_ref, "release/Stable");
}

#[test_case(&json!({}), None; "official default")]
#[test_case(&json!({"dependencies":[],"repositories":[]}), Some(0); "no registries")]
#[test_case(&json!({"repositories":[{"id":"team","repository":"team/catalog"}]}), Some(1); "custom only")]
fn registries_alone_do_not_require_resolution(github: &Value, count: Option<usize>) {
    let dir = tempfile::tempdir().unwrap();
    let file = config_file(&dir, "config.json", json!({"github":github}));
    let paths = &[file];
    let (config, requests) = BuildConfig::load_with_requests(paths).unwrap();
    assert_eq!(requests.github.repositories.as_ref().map(Vec::len), count);
    let build =
        BuildConfig::load_with_resolver(paths, |_| panic!("unexpected resolution")).unwrap();
    assert_eq!(build.imports, config.imports);
}

#[test]
fn resolves_only_maven_imports_after_merging() {
    let dir = tempfile::tempdir().unwrap();
    let first = config_file(&dir, "a.json", json!({"maven":{"dependencies":["a:b:1"]}}));
    let second = config_file(
        &dir,
        "b.json",
        json!({
            "imports":["local"], "maven":{"dependencies":["x:y:2"]}, "github":{"dependencies":[]}
        }),
    );
    let jar = dir.path().join("resolved.jar");
    let build = BuildConfig::load_with_resolver(&[first, second], |request| {
        assert_eq!(request.dependencies, ["a:b:1", "x:y:2"]);
        Ok(vec![jar.clone()])
    })
    .unwrap();
    assert_eq!(build.imports, [dir.path().join("local"), jar]);
}

#[test_case(r#""github":{"dependencies":["a/b:v1"]},"github":{}"#; "provider")]
#[test_case(r#""github":{"dependencies":["a/b:v1"],"dependencies":[]}"#; "dependencies")]
#[test_case(r#""github":{"repositories":[],"repositories":[]}"#; "repositories")]
#[test_case(r#""github":{"repositories":[{"id":"team","repository":"secret","repo\u0073itory":"a/catalog"}]}"#; "escaped registry field")]
#[test_case(r#""github":{"secret":true,"secret":false}"#; "redacted unknown key")]
fn rejects_duplicate_github_keys_before_maven(fields: &str) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    fs::write(
        &path,
        format!(r#"{{"version":"1","maven":{{"dependencies":["a:b:1"]}},{fields}}}"#),
    )
    .unwrap();
    let error = BuildConfig::load_with_resolver(&[path], |_| panic!("unexpected Maven resolution"))
        .unwrap_err();
    assert!(error.contains("Duplicate github key"), "{error}");
    assert!(!error.contains("secret"));
}

#[test]
fn preserves_opaque_duplicates_outside_github() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("config.json");
    fs::write(&path, r#"{
        "version":"1","github":{},
        "maven":{"dependencies":[],"dependencies":["a:b:1"],"repositories":[{"github":1,"github":2}]},
        "plugins":{"github":{"dependencies":"${RUSTY_SMITHY_UNKNOWN_ENV_098623}","dependencies":2}}
    }"#).unwrap();
    let (config, requests) = BuildConfig::load_with_requests(&[path]).unwrap();
    assert_eq!(requests.maven.dependencies, ["a:b:1"]);
    assert_eq!(requests.maven.repositories[0]["github"], 2);
    assert_eq!(config.plugins["github"]["dependencies"], 2);
}

#[test_case(&json!({}), "GitHub dependencies are unresolved"; "unresolved GitHub")]
#[test_case(&json!({"dependencies":["A/B:V1"]}), "conflicting GitHub release tags"; "case sensitive tags")]
#[test_case(&json!({"dependencies":["a/b:v2"]}), "conflicting GitHub release tags"; "different tags")]
#[test_case(&json!({"dependencies":["a/b:latest"]}), "exact GitHub release tag"; "invalid later file")]
#[test_case(&json!({"repositories":[{"id":"Team","repository":"a/catalog"}]}), "conflicting GitHub registry IDs"; "case ambiguous registry")]
#[test_case(&json!({"repositories":[{"id":"team","repository":"b/catalog"}]}), "conflicting GitHub registry IDs"; "different catalog")]
#[test_case(&json!({"repositories":[{"id":"team","repository":"a/catalog","ref":"MAIN"}]}), "conflicting GitHub registry IDs"; "different ref")]
fn rejects_mixed_requests_before_maven(github: &Value, reason: &str) {
    let dir = tempfile::tempdir().unwrap();
    let first = config_file(
        &dir,
        "a.json",
        json!({
            "maven":{"dependencies":["a:b:1"]},
            "github":{"dependencies":["a/b:v1"],"repositories":[{"id":"team","repository":"a/catalog"}]}
        }),
    );
    let second = config_file(&dir, "b.json", json!({"github":github}));
    let error = BuildConfig::load_with_resolver(&[first, second], |_| {
        panic!("unexpected Maven resolution")
    })
    .unwrap_err();
    assert!(error.contains(reason), "{error}");
}
