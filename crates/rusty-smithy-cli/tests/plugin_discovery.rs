//! Exercise metadata discovery through the CLI with verified offline metadata.

#![cfg(target_os = "linux")]

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::fs;
use std::io::Cursor;
use std::os::unix::fs::PermissionsExt as _;
use std::process::{Command, Output};

use rusty_smithy_build_config::{GitHubConfig, GitHubRegistry};
use rusty_smithy_build_github::catalog::CatalogCache;
use rusty_smithy_build_github::{HeaderMap, Response, Transport};
use serde_json::{Value, json};
use sha1::{Digest as _, Sha1};
use test_case::test_case;

const NAMES: &str =
    include_str!("../../rusty-smithy-build-github/fixtures/catalog/plugin_list_index.txt");
const ROWS: &str =
    include_str!("../../rusty-smithy-build-github/fixtures/catalog/search-index.json");
const TOOLS: &str =
    include_str!("../../rusty-smithy-build-github/fixtures/catalog/packages/example/tools.json");
const CHECKS: &str =
    include_str!("../../rusty-smithy-build-github/fixtures/catalog/packages/other/checks.json");
const FIRST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SECOND: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
const LINUX: &str = "x86_64-unknown-linux-gnu";
const ARM: &str = "aarch64-unknown-linux-gnu";
const UNSUPPORTED: &str = "x86_64-pc-windows-msvc";
const NOTES: &str = "Adds reporting for service conventions.";

#[derive(Clone, Copy)]
enum Layout {
    Original,
    Renamed,
    ModelOnly,
}

#[derive(Clone, Copy)]
struct Registry {
    id: &'static str,
    repository: &'static str,
    repository_id: u64,
    commit: &'static str,
    layout: Layout,
}

const DEFAULT: Registry = Registry {
    id: "default",
    repository: "Jacoby6000/rusty-smithy-plugin-registry",
    repository_id: 42,
    commit: FIRST,
    layout: Layout::Original,
};
const TEAM: Registry = Registry {
    id: "Team",
    repository: "team/catalog",
    repository_id: 43,
    commit: SECOND,
    layout: Layout::Original,
};

#[derive(Default)]
struct FixtureTransport(BTreeMap<String, (&'static str, Vec<u8>)>);

impl FixtureTransport {
    fn json(&mut self, url: String, body: &Value) {
        assert!(
            self.0
                .insert(
                    url,
                    ("application/vnd.github+json", body.to_string().into_bytes())
                )
                .is_none()
        );
    }

    fn tree(&mut self, root: &str, digit: char, entries: &[Value]) -> String {
        let sha = digit.to_string().repeat(40);
        self.json(
            format!("{root}/git/trees/{sha}"),
            &json!({"sha": sha, "truncated": false, "tree": entries}),
        );
        sha
    }

    fn blob(&mut self, root: &str, path: &str, bytes: &[u8]) -> Value {
        let mut hash = Sha1::new();
        hash.update(format!("blob {}\0", bytes.len()));
        hash.update(bytes);
        let mut sha = String::new();
        for byte in hash.finalize() {
            write!(sha, "{byte:02x}").unwrap();
        }
        assert!(
            self.0
                .insert(
                    format!("{root}/git/blobs/{sha}"),
                    ("application/vnd.github.raw+json", bytes.to_vec())
                )
                .is_none()
        );
        json!({"path": path, "mode": "100644", "type": "blob", "sha": sha, "size": bytes.len()})
    }

    fn add_registry(&mut self, registry: Registry) {
        let root = format!("https://api.github.com/repos/{}", registry.repository);
        let commit = registry.commit;
        let mut names = NAMES.to_owned();
        let mut rows = ROWS.to_owned();
        let mut tools: Value = serde_json::from_str(TOOLS).unwrap();
        let mut checks: Value = serde_json::from_str(CHECKS).unwrap();
        tools["releases"][0]["releaseNotes"] = json!(NOTES);

        let tools_file = match registry.layout {
            Layout::Original => "tools.json",
            Layout::Renamed => {
                names = names.replace("example/tools", "example/new");
                rows = rows.replace("Example/Tools", "Example/New");
                tools = serde_json::from_str(
                    &tools.to_string().replace("Example/Tools", "Example/New"),
                )
                .unwrap();
                "new.json"
            }
            Layout::ModelOnly => {
                let mut index: Value = serde_json::from_str(&rows).unwrap();
                index["releases"][2]["plugins"] = json!({});
                index["releases"][2]["minimumCliVersion"] = json!("999.0.0");
                rows = index.to_string();

                let release = &mut checks["releases"][0];
                let manifest = release["manifest"].as_object_mut().unwrap();
                assert!(manifest.remove("plugins").is_some());
                assert!(
                    manifest
                        .insert("minimumCliVersion".into(), json!("999.0.0"))
                        .is_some()
                );
                let assets = release["assets"].as_array_mut().unwrap();
                assets.retain(|asset| asset["asset"] == "traits.smithy");
                "tools.json"
            }
        };

        let tools = self.blob(&root, tools_file, tools.to_string().as_bytes());
        let checks = self.blob(&root, "checks.json", checks.to_string().as_bytes());
        let example = self.tree(&root, 'f', &[tools]);
        let other = self.tree(&root, '1', &[checks]);
        let packages = self.tree(
            &root,
            'e',
            &[directory("example", &example), directory("other", &other)],
        );
        let names = self.blob(&root, "plugin_list_index.txt", names.as_bytes());
        let rows = self.blob(&root, "search-index.json", rows.as_bytes());
        let db = self.tree(&root, 'd', &[names, rows, directory("packages", &packages)]);
        let tree = self.tree(&root, 'c', &[directory("plugin_db", &db)]);
        self.json(
            format!("{root}/git/commits/{commit}"),
            &json!({"sha": commit, "tree": {"sha": tree}}),
        );
        self.json(
            format!("{root}/git/ref/heads/db"),
            &json!({"ref": "refs/heads/db", "object": {"type": "commit", "sha": commit}}),
        );
        self.json(
            root,
            &json!({"full_name": registry.repository, "id": registry.repository_id}),
        );
    }
}

fn directory(path: &str, sha: &str) -> Value {
    json!({"path": path, "mode": "040000", "type": "tree", "sha": sha})
}

impl Transport for FixtureTransport {
    fn get(&self, url: &str, accept: &str) -> Result<Response, String> {
        let (expected, bytes) = self
            .0
            .get(url)
            .unwrap_or_else(|| panic!("unexpected request: {url}"));
        assert_eq!(accept, *expected);
        Ok(Response {
            status: 200,
            headers: HeaderMap::new(),
            body: Box::new(Cursor::new(bytes.clone())),
        })
    }
}

struct Fixture {
    project: tempfile::TempDir,
    cache: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            project: tempfile::tempdir().unwrap(),
            cache: tempfile::tempdir().unwrap(),
        }
    }

    fn warm(&self, registries: &[Registry], packages: &[(&str, &str)]) {
        let mut transport = FixtureTransport::default();
        let repositories = registries
            .iter()
            .map(|&registry| {
                transport.add_registry(registry);
                GitHubRegistry {
                    id: registry.id.into(),
                    repository: registry.repository.into(),
                    git_ref: "db".into(),
                }
            })
            .collect();
        let config = GitHubConfig {
            repositories: Some(repositories),
            ..GitHubConfig::default()
        };
        let cache = CatalogCache::new(self.cache.path().join("github/catalog")).unwrap();
        let catalog = cache.refresh(&config, &transport).unwrap();
        for &(registry, package) in packages {
            drop(catalog.package(package, Some(registry)).unwrap().unwrap());
        }
    }

    fn write_config(&self, path: &str, registries: &[Registry]) -> String {
        let repositories: Vec<_> = registries
            .iter()
            .map(|r| json!({"id": r.id, "repository": r.repository}))
            .collect();
        let config = json!({
            "version": "1.0",
            "sources": ["missing.smithy"],
            "plugins": {"report": {}},
            "maven": {"dependencies": ["example:model:1.0"]},
            "github": {"dependencies": ["missing/source:v1"], "repositories": repositories}
        })
        .to_string();
        fs::write(self.project.path().join(path), &config).unwrap();
        config
    }

    fn run(&self, arguments: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_rusty-smithy"))
            .current_dir(self.project.path())
            .env("PATH", self.cache.path())
            .arg("--cache-dir")
            .arg(self.cache.path())
            .arg("plugin")
            .args(arguments)
            .output()
            .unwrap()
    }
}

fn assert_exit(output: &Output, code: i32) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn read_json(output: &Output, platform: Option<&str>) -> Value {
    assert_exit(output, 0);
    let document: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(document["offline"], true);
    assert_eq!(document["cliVersion"], env!("CARGO_PKG_VERSION"));
    assert_eq!(document["platform"], json!(platform));
    assert!(document["registries"].is_array(), "{document}");
    document
}

#[test]
fn list_uses_default_cached_indexes_and_preserves_every_release() {
    let fixture = Fixture::new();
    fixture.warm(&[DEFAULT], &[]);
    let document = read_json(&fixture.run(&["--offline", "--json", "list"]), None);
    assert_eq!(document["registries"][0]["id"], "default");
    assert_eq!(document["registries"][0]["commit"], FIRST);
    let index: Value = serde_json::from_str(ROWS).unwrap();
    let expected: Vec<_> = index["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            json!({
                "registry": "default",
                "release": row,
                "compatibility": {"cliCompatible": true, "platformSupported": null}
            })
        })
        .collect();
    assert_eq!(document["releases"], json!(expected));
    assert!(
        fs::read_dir(fixture.project.path())
            .unwrap()
            .next()
            .is_none()
    );
}

#[test_case("EXAMPLE/TOOLS", "Example/Tools", 2; "first repository ID")]
#[test_case("other/checks", "Other/Checks", 1; "second repository ID")]
#[test_case("a. publisher", "Example/Tools", 2; "first author")]
#[test_case("B. Publisher", "Other/Checks", 1; "second author")]
#[test_case("service conventions", "Example/Tools", 2; "first description")]
#[test_case("rust conventions", "Other/Checks", 1; "second description")]
fn searches_unrelated_publishers(needle: &str, repository: &str, count: usize) {
    let fixture = Fixture::new();
    fixture.warm(&[DEFAULT], &[]);
    let document = read_json(
        &fixture.run(&["search", needle, "--offline", "--json"]),
        None,
    );
    let releases = document["releases"].as_array().unwrap();
    assert_eq!(releases.len(), count, "{document}");
    assert!(
        releases
            .iter()
            .all(|row| row["release"]["repository"] == repository),
        "{document}"
    );
}

#[test_case(
    &["list", "--keyword", "reports", "--language", "python", "--platform", LINUX],
    &["tools-v1.2.4", "tools-v1.2.3"], Some(LINUX), Some(true);
    "list combines filters and all providers support target"
)]
#[test_case(
    &["search", "pYtHoN", "--keyword", "reports", "--language", "python", "--platform", ARM],
    &["tools-v1.2.4", "tools-v1.2.3"], Some(ARM), Some(false);
    "search retains releases advertising target for only one provider"
)]
#[test_case(
    &["search", "check-service", "--language", "python"],
    &["tools-v1.2.4", "tools-v1.2.3"], None, None;
    "search matches a base plugin ID"
)]
#[test_case(
    &["search", "Python", "--keyword", "reports", "--language", "rust"],
    &[], None, None;
    "language excludes matching query and keyword"
)]
#[test_case(
    &["search", "Python", "--keyword", "style", "--language", "python"],
    &[], None, None;
    "keyword excludes matching query and language"
)]
#[test_case(
    &["search", "no such release", "--keyword", "reports", "--language", "python"],
    &[], None, None;
    "query excludes matching keyword and language"
)]
#[test_case(
    &["list", "--platform", UNSUPPORTED], &[], Some(UNSUPPORTED), None;
    "unsupported target filters out executable releases"
)]
fn filters_release_rows(
    args: &[&str],
    tags: &[&str],
    platform: Option<&str>,
    platform_supported: Option<bool>,
) {
    let fixture = Fixture::new();
    fixture.warm(&[DEFAULT], &[]);
    let mut arguments = args.to_vec();
    arguments.extend(["--offline", "--json"]);
    let document = read_json(&fixture.run(&arguments), platform);
    let releases = document["releases"].as_array().unwrap();
    assert_eq!(releases.len(), tags.len(), "{document}");
    for (row, tag) in releases.iter().zip(tags) {
        assert_eq!(row["registry"], "default");
        assert_eq!(row["release"]["repository"], "Example/Tools");
        assert_eq!(row["release"]["tag"], *tag);
        assert_eq!(row["compatibility"]["cliCompatible"], true);
        assert_eq!(
            row["compatibility"]["platformSupported"],
            json!(platform_supported)
        );
    }
}

#[test_case("info", ARM, false; "info checks all executable providers")]
#[test_case("versions", LINUX, true; "versions reports supported target")]
#[test_case("versions", UNSUPPORTED, false; "versions retains unsupported releases")]
fn details_include_full_release_evidence(verb: &str, platform: &str, supported: bool) {
    let fixture = Fixture::new();
    fixture.warm(&[DEFAULT], &[("default", "example/tools")]);
    let document = read_json(
        &fixture.run(&[
            verb,
            "EXAMPLE/tools",
            "--offline",
            "--platform",
            platform,
            "--json",
        ]),
        Some(platform),
    );
    assert_eq!(document["repository"], "Example/Tools");
    assert_eq!(document["repositoryId"], 100);
    assert_eq!(document["registry"], "default");
    let releases = document["releases"].as_array().unwrap();
    let fixture_package = rusty_smithy_build_github::parse_package(TOOLS.as_bytes()).unwrap();
    assert_eq!(releases.len(), fixture_package.releases.len());
    for (entry, release) in releases.iter().zip(&fixture_package.releases) {
        assert_eq!(entry["release"], json!(release.pin()));
        assert_eq!(entry["status"], json!(release.status()));
        assert_eq!(entry["advisory"], json!(release.advisory()));
        assert_eq!(entry["compatibility"]["cliCompatible"], true);
        assert_eq!(entry["compatibility"]["platformSupported"], supported);
    }
    assert_eq!(releases[0]["releaseNotes"], NOTES);
}

#[test]
fn model_only_release_matches_an_unadvertised_target_and_reports_cli_incompatibility() {
    let fixture = Fixture::new();
    fixture.warm(
        &[Registry {
            layout: Layout::ModelOnly,
            ..DEFAULT
        }],
        &[("default", "other/checks")],
    );
    let listed = read_json(
        &fixture.run(&["list", "--platform", UNSUPPORTED, "--offline", "--json"]),
        Some(UNSUPPORTED),
    );
    let details = read_json(
        &fixture.run(&[
            "info",
            "other/checks",
            "--platform",
            UNSUPPORTED,
            "--offline",
            "--json",
        ]),
        Some(UNSUPPORTED),
    );
    assert_eq!(listed["releases"].as_array().unwrap().len(), 1);
    assert_eq!(
        listed["releases"][0]["release"]["repository"],
        "Other/Checks"
    );
    for document in [&listed, &details] {
        assert_eq!(
            document["releases"][0]["compatibility"]["cliCompatible"],
            false
        );
        assert_eq!(
            document["releases"][0]["compatibility"]["platformSupported"],
            true
        );
    }
}

#[test_case(Layout::Original; "same name")]
#[test_case(Layout::Renamed; "same stable repository id")]
fn ambiguity_requires_a_registry_selection(layout: Layout) {
    let fixture = Fixture::new();
    let registries = [DEFAULT, Registry { layout, ..TEAM }];
    fixture.warm(&registries, &[("default", "example/tools")]);
    drop(fixture.write_config("discovery.json", &registries));
    let ambiguous = fixture.run(&[
        "--offline",
        "--config",
        "discovery.json",
        "info",
        "example/tools",
    ]);
    assert_exit(&ambiguous, 1);
    let stderr = String::from_utf8_lossy(&ambiguous.stderr);
    for text in ["ambiguous", "default", "Team"] {
        assert!(stderr.contains(text), "{stderr}");
    }

    let selected = read_json(
        &fixture.run(&[
            "--config",
            "discovery.json",
            "info",
            "example/tools",
            "--registry",
            "default",
            "--json",
            "--offline",
        ]),
        None,
    );
    assert_eq!(selected["registry"], "default");
    assert_eq!(selected["releases"].as_array().unwrap().len(), 2);
}

#[test]
fn explicit_config_selects_registry_without_resolving_dependencies_or_running_tools() {
    let fixture = Fixture::new();
    let registries = [DEFAULT, TEAM];
    fixture.warm(&registries, &[]);
    let config = fixture.write_config("discovery.json", &registries);
    for tool in ["java", "javac", "mvn"] {
        let path = fixture.cache.path().join(tool);
        fs::write(&path, "#!/bin/sh\n: > unexpected-execution\nexit 1\n").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    let document = read_json(
        &fixture.run(&[
            "--config",
            "discovery.json",
            "--offline",
            "search",
            "conventions",
            "--language",
            "rust",
            "--keyword",
            "style",
            "--registry",
            "Team",
            "--json",
        ]),
        None,
    );
    let releases = document["releases"].as_array().unwrap();
    assert_eq!(releases.len(), 1);
    assert_eq!(
        document["registries"],
        json!([{"id": "Team", "repository": "team/catalog", "repositoryId": 43, "gitRef": "db", "commit": SECOND}])
    );
    assert_eq!(releases[0]["registry"], "Team");
    assert_eq!(releases[0]["release"]["repository"], "Other/Checks");
    let files: Vec<_> = fs::read_dir(fixture.project.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(files, ["discovery.json"]);
    assert_eq!(
        fs::read_to_string(fixture.project.path().join("discovery.json")).unwrap(),
        config
    );
}

#[test]
fn repeated_config_flags_merge_registries_in_file_order() {
    let fixture = Fixture::new();
    fixture.warm(&[TEAM, DEFAULT], &[]);
    drop(fixture.write_config("team.json", &[TEAM]));
    drop(fixture.write_config("default.json", &[DEFAULT]));
    let document = read_json(
        &fixture.run(&[
            "--config",
            "team.json",
            "--config",
            "default.json",
            "list",
            "--offline",
            "--json",
        ]),
        None,
    );
    let registries = document["registries"].as_array().unwrap();
    assert_eq!(registries.len(), 2);
    assert_eq!(registries[0]["id"], "Team");
    assert_eq!(registries[1]["id"], "default");
    let releases = document["releases"].as_array().unwrap();
    assert_eq!(releases.len(), 6);
    assert_eq!(releases[0]["registry"], "Team");
    assert_eq!(releases[3]["registry"], "default");
}

#[test_case(&["info", "missing/source"], "missing/source"; "missing package")]
#[test_case(&["list", "--registry", "Default"], "registry"; "registry IDs are case-sensitive")]
fn invalid_discovery_exits_one(args: &[&str], diagnostic: &str) {
    let fixture = Fixture::new();
    fixture.warm(&[DEFAULT], &[]);
    let mut arguments = vec!["--offline", "--json"];
    arguments.extend(args);
    let output = fixture.run(&arguments);
    assert_exit(&output, 1);
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(diagnostic), "{stderr}");
}

#[test]
fn missing_indexes_exit_one_in_offline_mode() {
    let fixture = Fixture::new();
    let output = fixture.run(&["--offline", "--json", "list"]);
    assert_exit(&output, 1);
    assert!(output.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("cache miss") && stderr.contains("default"),
        "{stderr}"
    );
}

#[test]
fn offline_discovery_refuses_an_older_cached_package_record() {
    let fixture = Fixture::new();
    fixture.warm(&[DEFAULT], &[("default", "example/tools")]);
    fixture.warm(
        &[Registry {
            commit: SECOND,
            ..DEFAULT
        }],
        &[],
    );
    let listed = read_json(&fixture.run(&["--offline", "--json", "list"]), None);
    assert_eq!(listed["registries"][0]["commit"], SECOND);
    let missing = fixture.run(&["versions", "example/tools", "--offline", "--json"]);
    assert_exit(&missing, 1);
    assert!(missing.stdout.is_empty());
    let stderr = String::from_utf8_lossy(&missing.stderr);
    for text in ["cache miss", "packages/example/tools.json", SECOND] {
        assert!(stderr.contains(text), "{stderr}");
    }
}

#[test]
fn human_details_show_provenance_plugins_and_withdrawal() {
    let fixture = Fixture::new();
    fixture.warm(&[DEFAULT], &[("default", "example/tools")]);
    let output = fixture.run(&["--offline", "info", "example/tools", "--platform", ARM]);
    assert_exit(&output, 0);
    let stdout = String::from_utf8_lossy(&output.stdout);
    for text in [
        "Example/Tools",
        "default",
        "tools-v1.2.4",
        "tools-v1.2.3",
        "withdrawn",
        "Use tools-v1.2.4.",
        "check-service",
        ARM,
        "unsupported platform",
        "traits.smithy",
        "SHA-256",
        FIRST,
        NOTES,
    ] {
        assert!(stdout.contains(text), "{stdout}");
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stdout.contains("stale") || stderr.contains("stale"),
        "{stdout}\n{stderr}"
    );
}
