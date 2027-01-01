use std::cell::RefCell;

use serde_json::{Value, json};
use test_case::test_case;

use super::*;
use crate::{HeaderMap, Response, Status};

#[path = "../../fixtures/catalog/responses.rs"]
mod responses;
use responses::{CHECKS, CatalogFiles, CatalogResponses, FIRST, NAMES, ROWS, SECOND, TOOLS};

const DEFAULT: &str = "Smithplates/rusty-smithy-plugin-registry";

#[derive(Default)]
struct Git {
    responses: CatalogResponses,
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
        self.responses.add_catalog(
            repo,
            id,
            commit,
            &CatalogFiles {
                names,
                rows: rows.as_bytes(),
                tools: tools.as_bytes(),
                checks: CHECKS,
            },
        );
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
        self.responses.get(url, accept)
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
    assert_eq!(snapshot.source.id, "default");
    assert_eq!(snapshot.source.repository, DEFAULT);
    assert_eq!(snapshot.source.git_ref, "main");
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
fn rejects_registry_replacement_during_refresh() {
    struct Replaced(Git, Git);

    impl Transport for Replaced {
        fn get(&self, url: &str, accept: &str) -> Result<Response, String> {
            if self.0.calls.borrow().is_empty() {
                self.0.get(url, accept)
            } else {
                self.1.get(url, accept)
            }
        }
    }

    let mut replacement = Git::default();
    replacement.catalog(DEFAULT, 43, FIRST, NAMES, ROWS, TOOLS);
    let git = Replaced(Git::standard(), replacement);
    let error = Catalog::online(&GitHubConfig::default(), &git).unwrap_err();
    assert!(
        error.ends_with("registry identity changed during refresh"),
        "{error}"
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
        registry("A", "team/catalog", "main"),
        registry("B", "team/second", "main"),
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
        registry("a", DEFAULT, "main"),
        registry("b", "team/catalog", "main"),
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
    drop(git.responses.json.insert(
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

#[test_case(SECOND, None; "peels slash separated tag with plus signs")]
#[test_case(FIRST, Some("unexpected annotated tag SHA"); "rejects wrong tag sha")]
fn exact_annotated_ref(tag_sha: &str, error: Option<&str>) {
    let mut git = Git::standard();
    let root = format!("https://api.github.com/repos/{DEFAULT}");
    let reference = "refs/tags/A+B/C+D";
    git.responses.json.extend([
        (
            format!("{root}/git/ref/tags/A%2BB/C%2BD"),
            json!({"ref":reference,"object":{"type":"tag","sha":SECOND}}),
        ),
        (
            format!("{root}/git/tags/{SECOND}"),
            json!({"sha":tag_sha,"object":{"type":"commit","sha":FIRST}}),
        ),
    ]);
    let cfg = config(vec![registry("team", DEFAULT, reference)]);
    let catalog = Catalog::online(&cfg, &git);
    if let Some(error) = error {
        assert_eq!(
            catalog.unwrap_err(),
            format!("registry team ({DEFAULT}@{reference}): {error}")
        );
    } else {
        assert_eq!(catalog.unwrap().snapshots()[0].source.commit, FIRST);
    }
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
#[test_case("tree","/sha",json!(SECOND),"unexpected Git tree"; "wrong tree sha")]
#[test_case("commit","/sha",json!(SECOND),"unexpected commit SHA"; "wrong commit sha")]
#[test_case("repo","/full_name",json!("new/catalog"),"identity"; "registry rename")]
#[test_case("ref","/ref",json!("refs/heads/MAIN"),"unexpected Git ref"; "case mismatch")]
fn invalid_snapshot(kind: &str, path: &str, value: Value, message: &str) {
    let mut git = Git::standard();
    let root = format!("https://api.github.com/repos/{DEFAULT}");
    let url = match kind {
        "tree" => format!("{root}/git/trees/{}", "d".repeat(40)),
        "commit" => format!("{root}/git/commits/{FIRST}"),
        "ref" => format!("{root}/git/ref/heads/main"),
        _ => root,
    };
    *git.responses
        .json
        .get_mut(&url)
        .unwrap()
        .pointer_mut(path)
        .unwrap() = value;
    let error = Catalog::online(&GitHubConfig::default(), &git).unwrap_err();
    assert!(error.contains(message), "{error}");
}

#[test_case(429, b"", "HTTP 429"; "throttling never falls back")]
#[test_case(200, br#"{"id":1,"id":2}"#, "invalid GitHub JSON"; "duplicate repository id")]
fn rejects_repository_response(status: u16, body: &'static [u8], message: &str) {
    struct Reply(u16, &'static [u8]);
    impl Transport for Reply {
        fn get(&self, _: &str, _: &str) -> Result<Response, String> {
            Ok(Response {
                status: self.0,
                headers: HeaderMap::new(),
                body: Box::new(self.1),
            })
        }
    }
    assert!(
        Catalog::online(&GitHubConfig::default(), &Reply(status, body))
            .unwrap_err()
            .contains(message)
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

#[test_case("1.2.4", 0; "one plugin at tagged commit")]
#[test_case("1.2.3", 1; "two plugins with uploaded manifest")]
fn exact_version_selects_reviewed_docs(version: &str, index: usize) {
    let rows = ROWS
        .replacen("tools-v1.2.4", "build-2", 1)
        .replacen("tools-v1.2.3", "build-1", 1);
    let mut package: Value = serde_json::from_str(TOOLS).unwrap();
    let current = &mut package["releases"][0];
    current["tag"] = json!("build-2");
    current["manifest"]["plugins"][0]["docsDir"] = json!("docs/report/");
    current["metadata"] = json!({"commit": SECOND});
    crate::tests::refresh_manifest_digest(current);
    current["docs"] = json!({
        "sourceCommit": SECOND,
        "plugins": {"report": {"files": [{"path":"index.md","size":2,"sha256":"b".repeat(64)}]}}
    });
    let previous = &mut package["releases"][1];
    previous["tag"] = json!("build-1");
    previous["manifest"]["plugins"][0]["docsDir"] = json!("guides/report");
    previous["manifest"]["plugins"][1]["docsDir"] = json!("guides/check");
    crate::tests::refresh_manifest_digest(previous);
    let inventory = json!({"files": [{"path":"index.md","size":1,"sha256":"a".repeat(64)}]});
    previous["docs"] = json!({
        "sourceCommit": FIRST,
        "plugins": {"report": inventory, "check-service": inventory}
    });
    let mut git = Git::default();
    git.catalog(DEFAULT, 42, FIRST, NAMES, &rows, &package.to_string());
    let catalog = Catalog::online(&GitHubConfig::default(), &git).unwrap();
    let record = catalog.package("example/tools", None).unwrap().unwrap();
    let release = record.package.release_by_version(version).unwrap();
    let expected = &package["releases"][index];
    assert_eq!(expected["tag"], release.pin().tag);
    assert_eq!(
        expected["docs"],
        serde_json::to_value(release.docs().unwrap()).unwrap()
    );
    release
        .pin()
        .validate_metadata(&serde_json::to_vec(&expected["manifest"]).unwrap())
        .unwrap();
    assert!(
        record
            .package
            .release_by_version(&release.pin().tag)
            .is_none()
    );
    assert!(record.package.release_by_version("1.2").is_none());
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
