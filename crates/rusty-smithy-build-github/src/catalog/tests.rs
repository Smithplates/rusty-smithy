use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, Cursor};

use serde_json::{Value, json};
use sha1::{Digest as _, Sha1};
use test_case::test_case;

use super::*;
use crate::{HeaderMap, Response, Status};

const DEFAULT: &str = "Jacoby6000/rusty-smithy-plugin-registry";
const NAMES: &[u8] = include_bytes!("../../fixtures/catalog/plugin_list_index.txt");
const ROWS: &str = include_str!("../../fixtures/catalog/search-index.json");
const TOOLS: &str = include_str!("../../fixtures/catalog/packages/example/tools.json");
const CHECKS: &[u8] = include_bytes!("../../fixtures/catalog/packages/other/checks.json");
const FIRST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SECOND: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

#[derive(Default)]
struct Git {
    json: BTreeMap<String, Value>,
    blobs: BTreeMap<String, Vec<u8>>,
    calls: RefCell<Vec<String>>,
}

impl Git {
    fn catalog(
        &mut self,
        repo: &str,
        id: u64,
        commit: &str,
        names: &[u8],
        rows: &str,
        tools: &str,
    ) {
        let root = format!("https://api.github.com/repos/{repo}");
        let mut file = |name: &str, bytes: &[u8]| {
            let sha = hex::encode(Sha1::digest(
                [format!("blob {}\0", bytes.len()).as_bytes(), bytes].concat(),
            ));
            drop(
                self.blobs
                    .insert(format!("{root}/git/blobs/{sha}"), bytes.to_vec()),
            );
            json!({"path":name,"mode":"100644","type":"blob","sha":sha,"size":bytes.len()})
        };
        let hash = |sha: &str| {
            if commit == FIRST {
                sha.repeat(40)
            } else {
                format!("2{}", sha.repeat(39))
            }
        };
        let directory = |name: &str, sha: &str| json!({"path":name,"mode":"040000","type":"tree","sha":hash(sha)});
        let tree = |sha: &str, entries: Value| {
            (
                format!("{root}/git/trees/{}", hash(sha)),
                json!({"sha":hash(sha),"truncated":false,"tree":entries}),
            )
        };
        let mut db = vec![file(LIST, names), file(SEARCH, rows.as_bytes())];
        if let Some(key) = std::str::from_utf8(names).unwrap().lines().next() {
            let (owner, name) = key.split_once('/').unwrap();
            db.push(directory("packages", "e"));
            self.json.extend([
                tree("e", json!([directory(owner, "f"), directory("other", "1")])),
                tree(
                    "f",
                    json!([file(&format!("{name}.json"), tools.as_bytes())]),
                ),
                tree("1", json!([file("checks.json", CHECKS)])),
            ]);
        }
        self.json.extend([
            (root.clone(), json!({"full_name":repo,"id":id})),
            (
                format!("{root}/git/ref/heads/db"),
                json!({"ref":"refs/heads/db","object":{"type":"commit","sha":commit}}),
            ),
            (
                format!("{root}/git/commits/{commit}"),
                json!({"sha":commit,"tree":{"sha":hash("c")}}),
            ),
            tree("c", json!([directory("plugin_db", "d")])),
            tree("d", Value::Array(db)),
        ]);
    }

    fn standard() -> Self {
        let mut git = Self::default();
        git.catalog(DEFAULT, 42, FIRST, NAMES, ROWS, TOOLS);
        git
    }
}

impl Transport for Git {
    fn get(&self, url: &str, accept: &str) -> Result<Response, String> {
        self.calls.borrow_mut().push(url.to_owned());
        let raw = if let Some(value) = self.json.get(url) {
            assert_eq!(accept, "application/vnd.github+json");
            serde_json::to_vec(value).unwrap()
        } else if let Some(bytes) = self.blobs.get(url) {
            assert_eq!(accept, "application/vnd.github.raw+json");
            bytes.clone()
        } else {
            panic!("unexpected request: {url}");
        };
        Ok(Response {
            status: 200,
            headers: HeaderMap::new(),
            body: Box::new(Cursor::new(raw)),
        })
    }
}

fn registry(id: &str, repository: &str, git_ref: &str) -> GitHubRegistry {
    GitHubRegistry {
        id: id.into(),
        repository: repository.into(),
        git_ref: git_ref.into(),
    }
}

fn config(repositories: Vec<GitHubRegistry>) -> GitHubConfig {
    GitHubConfig {
        repositories: Some(repositories),
        ..GitHubConfig::default()
    }
}

#[test]
fn default_pins_one_commit_for_both_publishers() {
    let git = Git::standard();
    let catalog = Catalog::online(&GitHubConfig::default(), &git).unwrap();
    assert!(!catalog.is_offline());
    let snapshot = &catalog.snapshots()[0];
    assert_eq!(snapshot.releases.len(), 3);
    assert_eq!(snapshot.source.commit, FIRST);
    assert_eq!(snapshot.source.repository_id, 42);
    assert!(
        !git.calls
            .borrow()
            .iter()
            .any(|url| url.ends_with(&"e".repeat(40)))
    );
    let record = catalog.package("EXAMPLE/tools", None).unwrap().unwrap();
    assert_eq!(record.source, snapshot.source);
    assert_eq!(record.raw, TOOLS.as_bytes());
    let withdrawn = record.package.release("tools-v1.2.3").unwrap();
    assert_eq!(withdrawn.status(), Status::Withdrawn);
    assert_eq!(withdrawn.advisory(), Some("Use tools-v1.2.4."));
    assert!(record.package.release("Tools-v1.2.3").is_none());
    assert_eq!(
        catalog.package("other/checks", None).unwrap().unwrap().raw,
        CHECKS
    );
    assert_eq!(
        git.calls
            .borrow()
            .iter()
            .filter(|url| url.contains("/git/ref/"))
            .count(),
        1
    );
}

#[test]
fn empty_replacement_disables_default_without_io() {
    let git = Git::default();
    let catalog = Catalog::online(&config(vec![]), &git).unwrap();
    assert!(catalog.snapshots().is_empty());
    assert!(catalog.package("other/checks", None).unwrap().is_none());
}

#[test]
fn empty_catalog_allows_a_zero_byte_list() {
    let mut git = Git::default();
    git.catalog(
        DEFAULT,
        42,
        FIRST,
        b"",
        r#"{"schemaVersion":1,"releases":[]}"#,
        TOOLS,
    );
    let catalog = Catalog::online(&GitHubConfig::default(), &git).unwrap();
    assert_eq!(catalog.snapshots()[0].releases, []);
}

#[test_case(false; "duplicate name")]
#[test_case(true; "renamed with same numeric id")]
fn ambiguous_registries_require_selection(renamed: bool) {
    let mut git = Git::default();
    git.catalog("team/catalog", 1, FIRST, NAMES, ROWS, TOOLS);
    let names = if renamed {
        &b"example/new\nother/checks\n"[..]
    } else {
        NAMES
    };
    let canonical = if renamed {
        "Example/New"
    } else {
        "Example/Tools"
    };
    let rows = ROWS.replace("Example/Tools", canonical);
    let tools = TOOLS.replace("Example/Tools", canonical);
    git.catalog("team/second", 2, SECOND, names, &rows, &tools);
    let cfg = config(vec![
        registry("A", "team/catalog", "db"),
        registry("B", "team/second", "db"),
    ]);
    let catalog = Catalog::online(&cfg, &git).unwrap();
    assert!(
        catalog
            .package("example/tools", None)
            .unwrap_err()
            .contains("ambiguous")
    );
    assert!(catalog.repository_by_id(100, None).is_err());
    assert_eq!(
        catalog
            .package("example/tools", Some("A"))
            .unwrap()
            .unwrap()
            .source
            .id,
        "A"
    );
    assert!(catalog.package("example/tools", Some("a")).is_err());
    let second = catalog.package(canonical, Some("B")).unwrap().unwrap();
    assert_eq!(second.package.repository_id, 100);
    assert_eq!(second.raw, tools.as_bytes());
    if renamed {
        assert!(
            catalog
                .package("example/tools", Some("B"))
                .unwrap()
                .is_none()
        );
        assert_eq!(
            catalog.repository_by_id(100, Some("B")).unwrap(),
            Some("Example/New")
        );
    }
}

#[test]
fn numeric_lookup_rejects_different_ids_for_one_name() {
    let mut git = Git::standard();
    git.catalog(
        "team/catalog",
        2,
        SECOND,
        NAMES,
        &ROWS.replace(": 100,", ": 101,"),
        &TOOLS.replace(": 100,", ": 101,"),
    );
    let cfg = config(vec![
        registry("a", DEFAULT, "db"),
        registry("b", "team/catalog", "db"),
    ]);
    let catalog = Catalog::online(&cfg, &git).unwrap();
    assert!(
        catalog
            .repository_by_id(100, None)
            .unwrap_err()
            .contains("ambiguous")
    );
    assert_eq!(
        catalog.repository_by_id(100, Some("a")).unwrap(),
        Some("Example/Tools")
    );
    assert_eq!(
        catalog.repository_by_id(101, Some("b")).unwrap(),
        Some("Example/Tools")
    );
}

#[test_case("refs/tags/A+B","tags/A%2BB","refs/tags/A+B"; "explicit tag")]
#[test_case("refs/heads/A/db","heads/A/db","refs/heads/A/db"; "explicit branch")]
#[test_case("A/db","heads/A/db","refs/heads/A/db"; "bare branch")]
fn exact_ref(requested: &str, endpoint: &str, reference: &str) {
    let mut git = Git::standard();
    drop(git.json.insert(
        format!("https://api.github.com/repos/{DEFAULT}/git/ref/{endpoint}"),
        json!({"ref":reference,"object":{"type":"commit","sha":FIRST}}),
    ));
    let cfg = config(vec![registry("team", DEFAULT, requested)]);
    assert_eq!(
        Catalog::online(&cfg, &git).unwrap().snapshots()[0]
            .source
            .git_ref,
        requested
    );
}

#[test]
fn full_commit_skips_ref_lookup() {
    let git = Git::standard();
    let cfg = config(vec![registry("team", DEFAULT, FIRST)]);
    let catalog = Catalog::online(&cfg, &git).unwrap();
    assert_eq!(catalog.snapshots()[0].source.commit, FIRST);
    assert!(
        !git.calls
            .borrow()
            .iter()
            .any(|url| url.contains("/git/ref/"))
    );
}

#[test_case("tree","/tree/0/path",json!("gone"),"plugin_list_index.txt"; "missing listing")]
#[test_case("tree","/tree/1/path",json!("gone"),"search-index.json"; "missing search")]
#[test_case("tree","/tree/0/size",json!(MAX_JSON+1),"blob size"; "oversized list")]
#[test_case("tree","/tree/1/mode",json!("120000"),"regular"; "symlink")]
#[test_case("tree","/truncated",json!(true),"incomplete"; "truncated tree")]
#[test_case("repo","/full_name",json!("new/catalog"),"identity"; "registry rename")]
#[test_case("ref","/ref",json!("refs/heads/DB"),"unexpected Git ref"; "case mismatch")]
fn invalid_snapshot(kind: &str, path: &str, value: Value, message: &str) {
    let mut git = Git::standard();
    let root = format!("https://api.github.com/repos/{DEFAULT}");
    let url = match kind {
        "tree" => format!("{root}/git/trees/{}", "d".repeat(40)),
        "ref" => format!("{root}/git/ref/heads/db"),
        _ => root,
    };
    *git.json.get_mut(&url).unwrap().pointer_mut(path).unwrap() = value;
    let error = Catalog::online(&GitHubConfig::default(), &git).unwrap_err();
    assert!(error.contains(message), "{error}");
}

#[test]
fn throttling_never_falls_back() {
    struct Throttled;
    impl Transport for Throttled {
        fn get(&self, _: &str, _: &str) -> Result<Response, String> {
            Ok(Response {
                status: 429,
                headers: HeaderMap::new(),
                body: Box::new(io::empty()),
            })
        }
    }
    assert!(
        Catalog::online(&GitHubConfig::default(), &Throttled)
            .unwrap_err()
            .contains("HTTP 429")
    );
}

#[test_case("/1/repositoryId",json!(7); "changed identity")]
#[test_case("/2/repositoryId",json!(100); "duplicate identity")]
#[test_case("/1/repository",json!("example/tools"); "inconsistent spelling")]
#[test_case("/1/tag",json!("tools-v1.2.4"); "duplicate tag")]
#[test_case("/1/version",json!("1.2.4"); "duplicate version")]
#[test_case("/0/tag",json!("tools-v1.2.2"); "release order")]
#[test_case("/2/keywords",json!(["style","checks"]); "unsorted terms")]
#[test_case("/0/plugins/report",json!(["bad"]); "invalid target")]
#[test_case("/0/minimumCliVersion",Value::Null; "null optional")]
#[test_case("/0/args",json!([]); "executable field")]
fn invalid_search(path: &str, value: Value) {
    let mut rows: Value = serde_json::from_str(ROWS).unwrap();
    let (parent, name) = path.rsplit_once('/').unwrap();
    rows["releases"].pointer_mut(parent).unwrap()[name] = value;
    assert!(search::indexes(NAMES, &serde_json::to_vec(&rows).unwrap()).is_err());
}

#[test]
fn rejects_duplicate_search_keys() {
    let rows = ROWS.replacen(
        "\"schemaVersion\": 1",
        "\"schemaVersion\": 1, \"schemaVersion\": 1",
        1,
    );
    assert!(
        search::indexes(NAMES, rows.as_bytes())
            .unwrap_err()
            .contains("duplicate")
    );
}

#[test_case("example/tools\nother/checks"; "missing final lf")]
#[test_case("Example/tools\nother/checks\n"; "uppercase")]
#[test_case("other/checks\nexample/tools\n"; "wrong order")]
#[test_case("example/tools\n"; "incomplete")]
fn list_must_agree(names: &str) {
    assert!(search::indexes(names.as_bytes(), ROWS.as_bytes()).is_err());
}

#[test_case("/repositoryId",json!(4); "identity")]
#[test_case("/releases/0/manifest/description",json!("Different"); "description")]
#[test_case("/releases/1/status",json!("active"); "withdrawal")]
#[test_case("/releases/0/manifest/languages",json!(["go"]); "language")]
#[test_case("/releases/0/assets/0/sha256",json!("a".repeat(64)); "evidence")]
fn package_must_match_entire_projection(path: &str, value: Value) {
    let rows = search::indexes(NAMES, ROWS.as_bytes()).unwrap();
    let mut package: Value = serde_json::from_str(TOOLS).unwrap();
    *package.pointer_mut(path).unwrap() = value;
    assert!(search::package(&serde_json::to_vec(&package).unwrap(), &rows[..2]).is_err());
}

#[test_case("/releases"; "release order")]
#[test_case("/releases/0/assets"; "asset order")]
fn generated_package_requires_canonical_order(path: &str) {
    let rows = search::indexes(NAMES, ROWS.as_bytes()).unwrap();
    let mut package: Value = serde_json::from_str(TOOLS).unwrap();
    package
        .pointer_mut(path)
        .unwrap()
        .as_array_mut()
        .unwrap()
        .reverse();
    assert!(search::package(&serde_json::to_vec(&package).unwrap(), &rows[..2]).is_err());
}

#[cfg(target_os = "linux")]
mod offline;
