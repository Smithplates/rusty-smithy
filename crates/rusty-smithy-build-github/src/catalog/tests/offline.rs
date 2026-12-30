use std::sync::Barrier;
use std::{fs, thread};

use test_case::test_case;

use super::*;

fn cache() -> (tempfile::TempDir, CatalogCache) {
    let temp = tempfile::tempdir().unwrap();
    let cache = CatalogCache::new(temp.path().join("catalog")).unwrap();
    (temp, cache)
}

struct AtRef<'a, F> {
    git: &'a Git,
    action: F,
}

impl<F: Fn()> Transport for AtRef<'_, F> {
    fn get(&self, url: &str, accept: &str) -> Result<Response, String> {
        // Refresh has already read the previous pointer when it resolves the ref.
        if url.ends_with("/git/ref/heads/main") {
            (self.action)();
        }
        self.git.get(url, accept)
    }
}

const THIRD: &str = "cccccccccccccccccccccccccccccccccccccccc";
const EMPTY_ROWS: &str = r#"{"schemaVersion":1,"releases":[]}"#;

#[test_case(false, SECOND; "cold identical writers")]
#[test_case(false, THIRD; "cold divergent writers")]
#[test_case(true, SECOND; "warm identical writers")]
#[test_case(true, THIRD; "warm divergent writers")]
fn concurrent_refresh(warm: bool, right_commit: &str) {
    let (temp, cache) = cache();
    let cfg = GitHubConfig::default();
    if warm {
        let mut empty = Git::default();
        empty.catalog(DEFAULT, 42, FIRST, b"", EMPTY_ROWS, TOOLS);
        assert_eq!(
            cache.refresh(&cfg, &empty).unwrap().snapshots()[0].releases,
            []
        );
    }

    let both_read = Barrier::new(2);
    let refresh = |commit| {
        let cache = CatalogCache::new(temp.path().join("catalog")).unwrap();
        let mut git = Git::default();
        git.catalog(DEFAULT, 42, commit, NAMES, ROWS, TOOLS);
        let transport = AtRef {
            git: &git,
            action: || {
                let _ = both_read.wait();
            },
        };
        cache.refresh(&cfg, &transport).map(|catalog| {
            let picked = &catalog.snapshots()[0];
            assert_eq!(picked.source.commit, commit);
            (picked.source.clone(), picked.releases.clone())
        })
    };
    let outcomes = thread::scope(|scope| {
        let left = scope.spawn(|| refresh(SECOND));
        let right = refresh(right_commit);
        [left.join().unwrap(), right]
    });
    assert_eq!(
        outcomes.iter().filter(|result| result.is_ok()).count(),
        1 + usize::from(right_commit == SECOND),
        "{outcomes:?}"
    );
    let offline = cache.offline(&cfg).unwrap();
    let picked = &offline.snapshots()[0];
    for (source, releases) in outcomes.into_iter().flatten() {
        assert_eq!(picked.source, source);
        assert_eq!(picked.releases, releases);
    }
}

#[test]
fn invalid_pointer_file_during_refresh_is_a_storage_error() {
    let (temp, cache) = cache();
    let cfg = GitHubConfig::default();
    let git = Git::standard();
    let transport = AtRef {
        git: &git,
        action: || {
            let pointer_dir = fs::read_dir(temp.path().join("catalog"))
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            fs::create_dir(pointer_dir.join("rusty-smithy.lock")).unwrap();
        },
    };
    let error = cache.refresh(&cfg, &transport).unwrap_err();
    assert!(
        error.ends_with("registry cache: expected a regular file"),
        "{error}"
    );
    assert!(cache.offline(&cfg).is_err());
}

#[test]
fn ref_movement_retains_only_authenticated_history() {
    let (_temp, cache) = cache();
    let cfg = GitHubConfig::default();
    assert!(cache.offline(&cfg).unwrap_err().contains("cache miss"));
    let first = Git::standard();
    let old = cache.refresh(&cfg, &first).unwrap();
    let pin = &old.snapshots()[0].source;
    let mut moved = Git::default();
    let rows = ROWS.replacen("\"active\"", "\"withdrawn\"", 1);
    let tools = TOOLS.replacen(
        "\"active\"",
        "\"withdrawn\", \"advisory\": \"Do not install.\"",
        1,
    );
    moved.catalog(DEFAULT, 42, SECOND, NAMES, &rows, &tools);
    let latest = cache.refresh(&cfg, &moved).unwrap();
    assert_eq!(latest.snapshots()[0].source.commit, SECOND);
    let old_record = old.package("example/tools", None).unwrap().unwrap();
    assert_eq!(old_record.source, *pin);
    assert_eq!(old_record.package.releases[0].status(), Status::Active);
    let offline = cache.offline(&cfg).unwrap();
    assert!(offline.is_offline());
    assert_eq!(offline.snapshots()[0].source.commit, SECOND);
    let miss = offline.package("example/tools", None).unwrap_err();
    assert!(
        miss.contains("plugin_db/packages/example/tools.json") && miss.contains(SECOND),
        "{miss}"
    );
    let pinned = cache.pinned(&cfg, pin).unwrap();
    assert_eq!(
        pinned.package("Example/Tools", None).unwrap().unwrap().raw,
        old_record.raw
    );
    let current = latest.package("example/tools", None).unwrap().unwrap();
    assert_eq!(current.package.releases[0].status(), Status::Withdrawn);
    assert!(
        cache
            .refresh(&cfg, &first)
            .unwrap_err()
            .contains("known withdrawal")
    );
    let replay = cache
        .offline(&cfg)
        .unwrap()
        .package("example/tools", None)
        .unwrap()
        .unwrap();
    assert_eq!(replay.source.commit, SECOND);
    assert_eq!(replay.raw, tools.as_bytes());
}

#[test_case("default",DEFAULT,"MAIN",false; "ref case")]
#[test_case("Default",DEFAULT,"main",false; "id case")]
#[test_case("default","other/catalog","main",false; "repository change")]
#[test_case("default",&DEFAULT.to_ascii_lowercase(),"main",true; "repository case")]
fn cache_scope(id: &str, repo: &str, git_ref: &str, accepted: bool) {
    let (_temp, cache) = cache();
    let source = cache
        .refresh(&GitHubConfig::default(), &Git::standard())
        .unwrap()
        .snapshots()[0]
        .source
        .clone();
    let cfg = config(vec![registry(id, repo, git_ref)]);
    assert_eq!(cache.offline(&cfg).is_ok(), accepted);
    assert_eq!(cache.pinned(&cfg, &source).is_ok(), accepted);
}

#[test_case(42, b""; "inconsistent listing")]
#[test_case(98,NAMES; "registry id replacement")]
fn failed_refresh_preserves_previous_pointer(id: u64, names: &[u8]) {
    let (_temp, cache) = cache();
    let cfg = GitHubConfig::default();
    drop(cache.refresh(&cfg, &Git::standard()).unwrap());
    let mut changed = Git::default();
    changed.catalog(DEFAULT, id, SECOND, names, ROWS, TOOLS);
    assert!(cache.refresh(&cfg, &changed).is_err());
    assert_eq!(
        cache.offline(&cfg).unwrap().snapshots()[0].source.commit,
        FIRST
    );
}

#[test]
fn altered_bytes_and_forged_pins_fail_locally() {
    let (temp, cache) = cache();
    let cfg = GitHubConfig::default();
    let record = cache
        .refresh(&cfg, &Git::standard())
        .unwrap()
        .package("example/tools", None)
        .unwrap()
        .unwrap();
    let mut forged = record.source.clone();
    forged.repository_id += 1;
    assert!(cache.pinned(&cfg, &forged).is_err());
    let blob = temp
        .path()
        .join("catalog")
        .join(crate::records::digest(&record.raw));
    fs::write(blob, vec![b' '; record.raw.len()]).unwrap();
    let error = cache
        .pinned(&cfg, &record.source)
        .unwrap()
        .package("example/tools", None)
        .unwrap_err();
    assert!(
        error.contains("SHA-256") && error.contains(FIRST),
        "{error}"
    );
}
