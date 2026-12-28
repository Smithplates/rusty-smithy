use std::collections::BTreeSet;
use std::fs::{self, Permissions};
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::PathBuf;
use std::process::Command;
use std::sync::Barrier;
use std::{env, thread};

use rustix::fs::Mode;
use tempfile::TempDir;
use test_case::test_case;

use super::{Blob, Cache};
use crate::Lock;

const DATA: &[u8] = b"abc";
const HASH: &str = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";

fn blob() -> Blob {
    Blob {
        sha256: HASH.parse().unwrap(),
        size: 3,
    }
}

fn setup() -> (TempDir, Cache, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("cache");
    let cache = Cache::new(&root).unwrap();
    (temp, cache, root.join(HASH))
}

#[test_case(0o277; "owner write masked")]
#[test_case(0o477; "owner read masked")]
fn publishes_private_files_under_restrictive_umask(mask: u32) {
    const PROJECT: &str = "RUSTY_SMITHY_UMASK_TEST_PROJECT";
    let lock = Lock {
        schema_version: 1,
        packages: [("example:v1".to_owned(), blob())].into(),
    };

    // Only change the process-wide umask in a child running this case alone.
    if let Some(project) = env::var_os(PROJECT) {
        let project = PathBuf::from(project);
        let cache = Cache::new(project.join("cache")).unwrap();
        let _ = rustix::process::umask(Mode::from_raw_mode(mask));
        cache.put_verified(blob(), DATA).unwrap();
        lock.write(&project, None).unwrap();

        let root = project.join("new");
        assert_eq!(
            Cache::new(&root).unwrap_err().kind(),
            ErrorKind::PermissionDenied
        );
        fs::remove_dir(root).unwrap();
        let copy = cache.materialize(blob(), "model", false);
        assert_eq!(copy.unwrap_err().kind(), ErrorKind::PermissionDenied);
        return;
    }

    let (project, cache, object) = setup();
    let temp = tempfile::tempdir_in(project.path()).unwrap();
    let child = Command::new(env::current_exe().unwrap())
        .arg("--exact")
        .arg(thread::current().name().unwrap())
        .env(PROJECT, project.path())
        .env("TMPDIR", temp.path())
        .output()
        .unwrap();
    assert!(child.status.success(), "{child:?}");
    assert_eq!(temp.path().read_dir().unwrap().count(), 0);
    let path = project.path().join("rusty-smithy.lock");
    assert_eq!(object.metadata().unwrap().mode() & 0o7777, 0o600);
    assert_eq!(path.metadata().unwrap().mode() & 0o7777, 0o600);
    let snapshot = cache.open_verified(blob()).unwrap();
    assert_eq!(io::read_to_string(snapshot).unwrap(), "abc");
    assert_eq!(Lock::load(project.path()).unwrap(), lock);
}

#[test_case(b"ab", ErrorKind::UnexpectedEof; "short download")]
#[test_case(b"abcd", ErrorKind::InvalidData; "oversized download")]
#[test_case(b"xyz", ErrorKind::InvalidData; "wrong digest")]
fn rejects_bad_download(input: &[u8], kind: ErrorKind) {
    let (_dir, cache, path) = setup();
    assert_eq!(cache.put_verified(blob(), input).unwrap_err().kind(), kind);
    assert!(!path.exists());
    assert_eq!(
        cache.open_verified(blob()).unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[test]
fn concurrent_writers_publish_one_private_object() {
    let (_dir, cache, path) = setup();
    let start = Barrier::new(8);
    thread::scope(|scope| {
        for _ in 0..8 {
            let _writer = scope.spawn(|| {
                let _ = start.wait();
                cache.put_verified(blob(), DATA).unwrap();
                assert_eq!(
                    io::read_to_string(cache.open_verified(blob()).unwrap()).unwrap(),
                    "abc"
                );
            });
        }
    });
    assert_eq!(cache.root.read_dir().unwrap().count(), 1);
    assert_eq!(
        cache.root.metadata().unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o600);
}

#[test]
fn prune_skips_active_download_and_recovers_abandoned_bytes() {
    struct Interrupted<'a>(&'a Cache);
    impl Read for Interrupted<'_> {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            assert_eq!(
                self.0.prune(&BTreeSet::new()).unwrap_err().kind(),
                ErrorKind::WouldBlock
            );
            Err(io::Error::other("disconnected"))
        }
    }

    let (_dir, cache, path) = setup();
    cache.put_verified(blob(), DATA).unwrap();
    let other = Cache::new(&cache.root).unwrap();
    let input = b"a".as_slice().chain(Interrupted(&other));
    assert_eq!(
        cache.put_verified(blob(), input).unwrap_err().kind(),
        ErrorKind::Other
    );
    assert_eq!(fs::read(&path).unwrap(), DATA);
    assert_eq!(cache.root.read_dir().unwrap().count(), 1);

    let abandoned = cache.root.join(".download-0123456789abcdef");
    let unrelated = cache.root.join(".download-notes");
    fs::write(&abandoned, b"a").unwrap();
    fs::write(&unrelated, b"keep").unwrap();
    assert_eq!(cache.prune(&BTreeSet::from([blob().sha256])).unwrap(), 1);
    assert!(!abandoned.exists());
    assert!(path.exists());
    assert_eq!(cache.prune(&BTreeSet::new()).unwrap(), 1);
    assert!(unrelated.exists());
    assert!(!path.exists());
    cache.put_verified(blob(), DATA).unwrap();
    assert_eq!(fs::read(path).unwrap(), DATA);
}

#[test_case(b"abd"; "same length corruption")]
#[test_case(b"a"; "truncated entry")]
#[test_case(b"abcd"; "extended entry")]
fn revalidates_every_read(tampered: &[u8]) {
    let (_dir, cache, path) = setup();
    cache.put_verified(blob(), DATA).unwrap();
    let snapshot = cache.open_verified(blob()).unwrap();
    fs::write(&path, tampered).unwrap();
    assert!(cache.check_verified(blob()).is_err());
    assert!(cache.open_verified(blob()).is_err());
    assert!(cache.materialize(blob(), "tool", true).is_err());
    assert_eq!(io::read_to_string(snapshot).unwrap(), "abc");
    cache.put_verified(blob(), DATA).unwrap();
    assert_eq!(fs::read(path).unwrap(), DATA);
}

#[test]
fn verifies_without_a_snapshot_directory() {
    const ROOT: &str = "RUSTY_SMITHY_VERIFY_TEST_CACHE";
    if let Some(root) = env::var_os(ROOT) {
        let cache = Cache::open(root).unwrap();
        assert_eq!(
            cache.open_verified(blob()).unwrap_err().kind(),
            ErrorKind::NotFound
        );
        cache.check_verified(blob()).unwrap();
        return;
    }

    let (temp, cache, _) = setup();
    cache.put_verified(blob(), DATA).unwrap();
    let child = Command::new(env::current_exe().unwrap())
        .arg("--exact")
        .arg(thread::current().name().unwrap())
        .env(ROOT, &cache.root)
        .env("TMPDIR", temp.path().join("absent"))
        .output()
        .unwrap();
    assert!(child.status.success(), "{child:?}");
}

#[test_case("models.jar", false; "jar")]
#[test_case("traits.smithy", false; "idl")]
#[test_case("model.json", false; "json ast")]
#[test_case("tool-linux", true; "executable")]
fn materializes_private_copy_until_drop(name: &str, executable: bool) {
    let (_dir, cache, object) = setup();
    cache.put_verified(blob(), DATA).unwrap();
    let copy = cache.materialize(blob(), name, executable).unwrap();
    let path = copy.path().to_owned();
    assert_eq!(path.file_name().unwrap(), name);
    assert_eq!(
        path.parent()
            .unwrap()
            .metadata()
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    assert_eq!(
        path.metadata().unwrap().permissions().mode() & 0o777,
        if executable { 0o500 } else { 0o400 }
    );
    fs::write(object, b"bad").unwrap();
    assert_eq!(cache.prune(&BTreeSet::new()).unwrap(), 1);
    assert_eq!(fs::read(&path).unwrap(), DATA);
    drop(copy);
    assert!(!path.parent().unwrap().exists());
}

#[test_case("../tool"; "traversal")]
#[test_case("/tool"; "absolute")]
#[test_case("a/b"; "nested")]
#[test_case("a\\b"; "backslash")]
fn rejects_unsafe_names(name: &str) {
    let (_dir, cache, _) = setup();
    assert_eq!(
        cache.materialize(blob(), name, true).unwrap_err().kind(),
        ErrorKind::InvalidInput
    );
}

#[test]
fn refuses_symlink_entries_and_ancestors() {
    let (dir, cache, path) = setup();
    let target = dir.path().join("target");
    fs::write(&target, DATA).unwrap();
    symlink(&target, &path).unwrap();
    assert!(cache.open_verified(blob()).is_err());
    assert!(cache.put_verified(blob(), DATA).is_err());
    assert_eq!(cache.prune(&BTreeSet::new()).unwrap(), 0);
    assert!(path.is_symlink());
    assert_eq!(fs::read(target).unwrap(), DATA);

    let moved = dir.path().join("moved");
    fs::rename(&cache.root, &moved).unwrap();
    symlink(moved, &cache.root).unwrap();
    assert!(cache.prune(&BTreeSet::new()).is_err());
    assert!(Cache::new(cache.root.join("subdir")).is_err());
}

#[test]
fn rejects_relaxed_permissions() {
    let (_dir, cache, path) = setup();
    cache.put_verified(blob(), DATA).unwrap();
    fs::set_permissions(path, Permissions::from_mode(0o644)).unwrap();
    assert_eq!(
        cache.open_verified(blob()).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
    fs::set_permissions(&cache.root, Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        Cache::new(&cache.root).unwrap_err().kind(),
        ErrorKind::PermissionDenied
    );
}
