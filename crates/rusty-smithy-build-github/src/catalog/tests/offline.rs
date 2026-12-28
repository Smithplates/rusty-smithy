use test_case::test_case;

use super::*;

fn cache() -> (tempfile::TempDir, CatalogCache) {
    let temp = tempfile::tempdir().unwrap();
    let cache = CatalogCache::new(temp.path().join("catalog")).unwrap();
    (temp, cache)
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

#[test_case("default",DEFAULT,"DB",false; "ref case")]
#[test_case("Default",DEFAULT,"db",false; "id case")]
#[test_case("default","other/catalog","db",false; "repository change")]
#[test_case("default",&DEFAULT.to_ascii_lowercase(),"db",true; "repository case")]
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
    std::fs::write(blob, vec![b' '; record.raw.len()]).unwrap();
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
