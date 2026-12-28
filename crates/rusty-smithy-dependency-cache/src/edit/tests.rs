use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::sync::Barrier;
use std::thread;

use tempfile::tempdir;
use test_case::test_case;

use super::{EditSnapshot, NAME};
use crate::Lock;

pub(super) fn lock(pin: u8) -> Lock<u8> {
    Lock {
        schema_version: 1,
        packages: [("example/provider:v1".to_owned(), pin)].into(),
    }
}

#[test]
fn publishes_to_a_later_directory_and_preserves_both_modes() {
    let root = tempdir().unwrap();
    let later = root.path().join("layer");
    fs::create_dir(&later).unwrap();
    let paths = [root.path().join("config"), later.join("config")];
    fs::write(&paths[0], b"first").unwrap();
    fs::write(&paths[1], b"second").unwrap();
    let lock_path = root.path().join(NAME);
    lock(1).write(root.path(), None).unwrap();
    fs::set_permissions(&paths[1], Permissions::from_mode(0o640)).unwrap();
    fs::set_permissions(&lock_path, Permissions::from_mode(0o644)).unwrap();
    let snapshot = EditSnapshot::read(&paths).unwrap();
    assert_eq!(snapshot.paths(), paths);
    assert_eq!(snapshot.configs(), [b"first".to_vec(), b"second".to_vec()]);
    assert_eq!(snapshot.config_modes().nth(1), Some(0o640));
    assert_eq!(snapshot.lock_mode(), Some(0o644));
    assert_eq!(
        snapshot.lock_bytes(),
        Some(lock(1).encode().unwrap().as_slice())
    );
    snapshot.publish(1, b"edited", &lock(2), || Ok(())).unwrap();
    assert_eq!(fs::read(&paths[0]).unwrap(), b"first");
    assert_eq!(fs::read(&paths[1]).unwrap(), b"edited");
    assert_eq!(Lock::load(root.path()).unwrap(), lock(2));
    assert!(!later.join(NAME).exists());
    assert_eq!(fs::metadata(&paths[1]).unwrap().mode() & 0o7777, 0o640);
    assert_eq!(fs::metadata(lock_path).unwrap().mode() & 0o7777, 0o644);
    assert_eq!(root.path().read_dir().unwrap().count(), 3);
    assert_eq!(later.read_dir().unwrap().count(), 1);
}

#[test_case(false; "missing lock")]
#[test_case(true; "existing lock")]
fn no_op_verifies_and_preserves_files(has_lock: bool) {
    let root = tempdir().unwrap();
    let paths = [root.path().join("config")];
    fs::write(&paths[0], b"config").unwrap();
    if has_lock {
        lock(1).write(root.path(), None).unwrap();
    }
    let snapshot = EditSnapshot::read(&paths).unwrap();
    let inode = fs::metadata(&paths[0]).unwrap().ino();
    let mut verified = false;
    snapshot
        .publish(0, b"config", &lock(2), || {
            verified = true;
            Ok(())
        })
        .unwrap();
    assert!(verified);
    assert_eq!(fs::metadata(&paths[0]).unwrap().ino(), inode);
    assert_eq!(root.path().join(NAME).exists(), has_lock);
    if has_lock {
        assert_eq!(Lock::load(root.path()).unwrap(), lock(1));
    }
}

#[test_case(false; "config bytes")]
#[test_case(true; "config mode with same bytes")]
fn rejects_a_stale_secondary_input(mode_only: bool) {
    let root = tempdir().unwrap();
    let paths = [root.path().join("config"), root.path().join("layer")];
    fs::write(&paths[0], b"first").unwrap();
    fs::write(&paths[1], b"second").unwrap();
    let snapshot = EditSnapshot::read(&paths).unwrap();
    let error = snapshot
        .publish(0, b"edited", &lock(2), || {
            if mode_only {
                fs::set_permissions(&paths[1], Permissions::from_mode(0o400)).unwrap();
            } else {
                fs::write(&paths[1], b"changed").unwrap();
            }
            Ok(())
        })
        .unwrap_err();
    assert!(error.contains("stale"));
    assert_eq!(fs::read(&paths[0]).unwrap(), b"first");
    assert!(!root.path().join(NAME).exists());
}

#[test]
fn concurrent_edits_compare_the_same_original_pair() {
    let root = tempdir().unwrap();
    let paths = [root.path().join("config")];
    fs::write(&paths[0], b"config").unwrap();
    let snapshot = EditSnapshot::read(&paths).unwrap();
    let barrier = Barrier::new(2);
    let apply = |pin| {
        let _ = barrier.wait();
        snapshot.publish(0, &[pin], &lock(pin), || Ok(())).is_ok()
    };
    let won = thread::scope(|scope| {
        let writer = scope.spawn(|| apply(1));
        let other = apply(2);
        (writer.join().unwrap(), other)
    });
    assert_ne!(won.0, won.1);
    let pin = if won.0 { 1 } else { 2 };
    assert_eq!(fs::read(&paths[0]).unwrap(), [pin]);
    assert_eq!(Lock::load(root.path()).unwrap(), lock(pin));
}

#[test]
fn refuses_changed_prior_lock_before_verification() {
    let root = tempdir().unwrap();
    let paths = [root.path().join("config")];
    fs::write(&paths[0], b"config").unwrap();
    lock(1).write(root.path(), None).unwrap();
    let snapshot = EditSnapshot::read(&paths).unwrap();
    lock(2).write(root.path(), Some(&lock(1))).unwrap();
    let error = snapshot
        .publish(0, b"edited", &lock(3), || panic!("stale snapshot"))
        .unwrap_err();
    assert!(error.contains("stale"));
    assert_eq!(fs::read(&paths[0]).unwrap(), b"config");
    assert_eq!(Lock::load(root.path()).unwrap(), lock(2));
}

#[test_case(true; "symbolic link")]
#[test_case(false; "hard link")]
fn refuses_aliased_inputs_before_writing(symbolic: bool) {
    let root = tempdir().unwrap();
    let paths = [root.path().join("config"), root.path().join("layer")];
    fs::write(&paths[0], b"config").unwrap();
    if symbolic {
        symlink(&paths[0], &paths[1]).unwrap();
    } else {
        fs::hard_link(&paths[0], &paths[1]).unwrap();
    }
    assert!(EditSnapshot::read(&paths).is_err());
}
