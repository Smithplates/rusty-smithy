use std::collections::HashMap;
use std::os::unix::fs::symlink;
use std::sync::Barrier;
use std::{fs, thread};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tempfile::tempdir;
use test_case::test_case;

use super::Lock;
use crate::{Blob, Digest};

const FILE: &str = "rusty-smithy.lock";

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Evidence {
    asset: String,
    asset_id: u64,
    url: String,
    #[serde(flatten)]
    blob: Blob,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Dependency {
    repository: String,
    tag: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
struct Pin {
    registry_commit: String,
    repository_id: u64,
    release_id: u64,
    version: String,
    metadata: Evidence,
    model: Evidence,
    plugin: String,
    protocol: String,
    args: Vec<String>,
    targets: HashMap<String, Evidence>,
    dependencies: Vec<Dependency>,
}

fn fixture(commit: &str) -> Lock<Pin> {
    let release = |repo: &str, id: u8, dependencies| {
        let asset = |name: &str, number: u8| {
            let asset_id = u64::from(id + number);
            let sha256: Digest = format!("{asset_id:02x}").repeat(32).parse().unwrap();
            Evidence {
                asset: name.into(),
                asset_id,
                url: format!(
                    "https://api.github.com/repos/example/{repo}/releases/assets/{asset_id}"
                ),
                blob: Blob {
                    sha256,
                    size: 100 + asset_id,
                },
            }
        };
        Pin {
            registry_commit: commit.repeat(40),
            repository_id: id.into(),
            release_id: 100 + u64::from(id),
            version: "1.2.3".into(),
            metadata: asset("rusty-smithy.json", 1),
            model: asset("traits.smithy", 4),
            plugin: "report".into(),
            protocol: "smithy-run-v1".into(),
            args: vec!["--settings".into(), "{settings}".into(), "{output}".into()],
            targets: HashMap::from([
                ("x86_64-unknown-linux-gnu".into(), asset("report-linux", 2)),
                ("aarch64-apple-darwin".into(), asset("report-mac", 3)),
            ]),
            dependencies,
        }
    };
    let base = Dependency {
        repository: "example/base".into(),
        tag: "v1".into(),
    };
    Lock {
        schema_version: 1,
        packages: [
            ("example/tools:v1".into(), release("tools", 20, vec![base])),
            ("example/base:v1".into(), release("base", 10, vec![])),
        ]
        .into(),
    }
}

#[test]
fn round_trips_releases_with_recursively_sorted_pretty_json() {
    let dir = tempdir().unwrap();
    let project = dir.path();
    let lock = fixture("a");
    let mut expected = serde_json::json!({"schemaVersion": 1, "packages": lock.packages});
    expected.sort_all_objects();
    lock.write(project, None).unwrap();
    let text = fs::read_to_string(project.join(FILE)).unwrap();
    assert_eq!(text, format!("{expected:#}\n"));
    assert!(text.find("aarch64-").unwrap() < text.find("x86_64-").unwrap());
    let loaded = Lock::<Pin>::load(project).unwrap();
    assert_eq!(loaded, lock);
    loaded.require_locked(project).unwrap();
    fixture("a").write(project, Some(&loaded)).unwrap();
    assert_eq!(fs::read_to_string(project.join(FILE)).unwrap(), text);
}

#[test_case(125, true; "125 arrays fit inside the lock")]
#[test_case(126, false; "126 arrays preserve the previous lock")]
fn nested_pin_replacement(depth: usize, should_succeed: bool) {
    let dir = tempdir().unwrap();
    let project = dir.path();
    let old = Lock {
        schema_version: 1,
        packages: [].into(),
    };
    old.write(project, None).unwrap();
    let original = fs::read(project.join(FILE)).unwrap();

    let json = format!("{}null{}", "[".repeat(depth), "]".repeat(depth));
    let pin: Value = serde_json::from_str(&json).unwrap();
    assert_eq!(pin.to_string(), json);
    let next = Lock {
        schema_version: 1,
        packages: [("example/tools:v1".into(), pin)].into(),
    };
    let result = next.write(project, Some(&old));
    let expected = if should_succeed {
        result.unwrap();
        next
    } else {
        assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidData);
        assert_eq!(fs::read(project.join(FILE)).unwrap(), original);
        old
    };
    expected.require_locked(project).unwrap();
    assert_eq!(Lock::<Value>::load(project).unwrap(), expected);
}

#[test]
fn locked_mode_rejects_matching_bytes_that_cannot_be_loaded() {
    let dir = tempdir().unwrap();
    let lock = Lock {
        schema_version: 1,
        packages: [(
            "example/tools:v1".into(),
            (0..126).fold(Value::Null, |v, _| Value::Array(vec![v])),
        )]
        .into(),
    };
    fs::write(dir.path().join(FILE), lock.encode().unwrap()).unwrap();
    assert!(lock.require_locked(dir.path()).is_err());
}

#[test]
fn missing_lock_stays_missing_when_required() {
    let dir = tempdir().unwrap();
    let lock = fixture("a");
    assert!(lock.require_locked(dir.path()).is_err());
    assert!(lock.write(dir.path(), Some(&lock)).is_err());
    assert!(!dir.path().join(FILE).try_exists().unwrap());
}

#[test]
fn stale_checks_and_writes_preserve_current_bytes() {
    let dir = tempdir().unwrap();
    let project = dir.path();
    let old = fixture("a");
    let current = fixture("b");
    old.write(project, None).unwrap();
    current.write(project, Some(&old)).unwrap();
    let bytes = fs::read(project.join(FILE)).unwrap();
    assert!(old.require_locked(project).is_err());
    assert_eq!(
        current.write(project, None).unwrap_err().kind(),
        std::io::ErrorKind::AlreadyExists
    );
    assert_eq!(
        current.write(project, Some(&old)).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
    assert_eq!(fs::read(project.join(FILE)).unwrap(), bytes);
}

#[test_case(false; "create conflict")]
#[test_case(true; "replacement conflict")]
fn identical_lock_must_be_canonical(warm: bool) {
    let dir = tempdir().unwrap();
    let previous = fixture("a");
    let next = fixture("b");
    let mut bytes = next.encode().unwrap();
    bytes.push(b'\n');
    let path = dir.path().join(FILE);
    fs::write(&path, &bytes).unwrap();
    assert!(
        next.write_or_require_locked(dir.path(), warm.then_some(&previous))
            .is_err()
    );
    assert_eq!(fs::read(&path).unwrap(), bytes);
}

#[test]
fn invalid_previous_lock_is_not_a_conflict_even_if_next_is_current() {
    let dir = tempdir().unwrap();
    let next = fixture("b");
    next.write(dir.path(), None).unwrap();
    let mut previous = fixture("a");
    previous.schema_version = 2;
    let error = next
        .write_or_require_locked(dir.path(), Some(&previous))
        .unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn rejects_symlink_to_valid_lock_without_replacing_it() {
    let dir = tempdir().unwrap();
    let project = dir.path();
    let path = project.join(FILE);
    let target = project.join("original");
    let lock = fixture("a");
    lock.write(project, None).unwrap();
    fs::rename(&path, &target).unwrap();
    let original = fs::read(&target).unwrap();
    symlink(&target, &path).unwrap();
    assert!(Lock::<Pin>::load(project).is_err());
    assert!(lock.require_locked(project).is_err());
    assert!(fixture("b").write(project, Some(&lock)).is_err());
    assert_eq!(fs::read_link(path).unwrap(), target);
    assert_eq!(fs::read(target).unwrap(), original);
}

#[test]
fn only_one_writer_can_replace_the_same_previous_lock() {
    let dir = tempdir().unwrap();
    let previous = fixture("a");
    previous.write(dir.path(), None).unwrap();
    let start = Barrier::new(2);
    let replace = |next: &Lock<Pin>| {
        let _ = start.wait();
        next.write(dir.path(), Some(&previous)).is_ok()
    };
    let left = fixture("b");
    let right = fixture("c");
    let won = thread::scope(|scope| {
        let writer = scope.spawn(|| replace(&left));
        let other = replace(&right);
        (writer.join().unwrap(), other)
    });
    assert_ne!(won.0, won.1);
    let winner = if won.0 { left } else { right };
    assert_eq!(Lock::<Pin>::load(dir.path()).unwrap(), winner);
}

#[test_case("  \"packages\": {},\n  \"schemaVersion\": 2"; "unsupported version")]
#[test_case("  \"packages\": {},\n  \"packages\": {},\n  \"schemaVersion\": 1"; "duplicate key")]
#[test_case("  \"schemaVersion\": 1,\n  \"packages\": {}"; "unsorted keys")]
fn rejects_invalid_lock(fields: &str) {
    let dir = tempdir().unwrap();
    fs::write(dir.path().join(FILE), format!("{{\n{fields}\n}}\n")).unwrap();
    assert!(Lock::<Pin>::load(dir.path()).is_err());
}
