use std::fs::{self, Permissions};
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::Barrier;
use std::thread;

use tempfile::tempdir;
use test_case::test_case;

use super::read_config_sources;
use super::{ConfigSources, EditSnapshot, FetchSnapshot, NAME};
use crate::Lock;
use crate::storage::directory;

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

#[test]
fn publishes_a_config_with_a_non_stage_edit_prefix() {
    let root = tempdir().unwrap();
    let paths = [root.path().join(".rusty-smithy-edit-config.toml")];
    fs::write(&paths[0], b"config").unwrap();

    EditSnapshot::read(&paths)
        .unwrap()
        .publish(0, b"edited", &lock(1), || Ok(()))
        .unwrap();
    assert_eq!(fs::read(&paths[0]).unwrap(), b"edited");
    assert_eq!(Lock::load(root.path()).unwrap(), lock(1));
}

#[test]
fn config_read_holds_shared_locks_on_link_and_target_directories() {
    let root = tempdir().unwrap();
    let target = tempdir().unwrap();
    let config = target.path().join("config");
    fs::write(&config, b"config").unwrap();
    let alias = root.path().join("alias");
    symlink(&config, &alias).unwrap();
    let alias_dir = directory(root.path(), false).unwrap();
    let target_dir = directory(target.path(), false).unwrap();
    let paths = [alias];
    ConfigSources::resolve(&paths)
        .with_sources(None, |_, sources| {
            assert!(alias_dir.try_lock().is_err());
            assert!(target_dir.try_lock().is_err());
            alias_dir.try_lock_shared().unwrap();
            alias_dir.unlock().unwrap();
            assert_eq!(sources.next().unwrap().1.unwrap(), "config");
            Ok(())
        })
        .unwrap();
    alias_dir.try_lock().unwrap();
    target_dir.try_lock().unwrap();
}

#[test_case(false; "approved addition")]
#[test_case(true; "manual addition with stale empty lock")]
fn fetch_holds_project_and_layer_locks_together_before_removal(manual: bool) {
    let root = tempdir().unwrap();
    let layer = tempdir().unwrap();
    let paths = [root.path().join("base"), layer.path().join("config")];
    fs::write(&paths[0], "").unwrap();
    fs::write(&paths[1], "").unwrap();
    let empty = Lock::<u8> {
        schema_version: 1,
        packages: std::collections::BTreeMap::new(),
    };
    empty.write(root.path(), None).unwrap();
    let added = lock(2);
    if manual {
        fs::write(&paths[1], b"added").unwrap();
    } else {
        EditSnapshot::read(&paths)
            .unwrap()
            .publish(1, b"added", &added, || Ok(()))
            .unwrap();
    }

    // A stream does not contribute its parent to the config directory locks.
    let stream = root.path().join("stream");
    symlink("/dev/null", &stream).unwrap();
    let inputs = [stream, paths[1].clone()];
    let project_dir = directory(root.path(), false).unwrap();
    let layer_dir = directory(layer.path(), false).unwrap();
    let (previous, snapshot) =
        Lock::load_with_config_sources(root.path(), &inputs, |previous, sources| {
            let previous = previous.unwrap();
            assert_eq!(&previous, if manual { &empty } else { &added });
            assert!(project_dir.try_lock().is_err());
            assert!(layer_dir.try_lock().is_err());
            assert_eq!(sources.next().unwrap().1.unwrap(), "");
            assert_eq!(sources.next().unwrap().1.unwrap(), "added");
            Ok(previous)
        })
        .unwrap();

    if manual {
        // Another fetch repairs the stale lock before the approved removal
        // restores exactly the lock bytes seen by the first fetch.
        added.write(root.path(), Some(&empty)).unwrap();
    }
    EditSnapshot::read(&paths)
        .unwrap()
        .publish(1, b"", &empty, || Ok(()))
        .unwrap();
    let error = snapshot.publish(&added, Some(&previous)).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
    empty.require_locked(root.path()).unwrap();
}

fn initial_fetch<'a>(project: &'a Path, paths: &'a [PathBuf], expected: &str) -> FetchSnapshot<'a> {
    let (text, snapshot) =
        Lock::<u8>::load_with_config_sources(project, paths, |prior, sources| {
            assert_eq!(prior.unwrap_err().kind(), std::io::ErrorKind::NotFound);
            Ok(sources.next().unwrap().1.unwrap())
        })
        .unwrap();
    assert_eq!(text, expected);
    snapshot
}

#[test_case(|_, file| fs::write(file, "changed").unwrap(), "stale"; "in place change")]
#[test_case(|_, file| {
    fs::rename(file, file.with_file_name("old")).unwrap();
    fs::write(file, "config").unwrap();
}, "stale"; "same bytes on new inode")]
#[test_case(|alias, file| {
    let other = file.with_file_name("other");
    fs::hard_link(file, &other).unwrap();
    fs::remove_file(alias).unwrap();
    symlink(other, alias).unwrap();
}, "stale"; "retargeted link to same inode")]
#[test_case(|_, file| fs::write(file.with_file_name(".rusty-smithy-edit-marker"), "").unwrap(),
    "plugin recover-edit"; "pending edit on target directory")]
fn fetch_rechecks_named_layers_before_creating_a_lock(change: fn(&Path, &Path), expected: &str) {
    let project = tempdir().unwrap();
    let layer = tempdir().unwrap();
    let file = layer.path().join("config");
    let paths = [project.path().join("alias")];
    fs::write(&file, "config").unwrap();
    symlink(&file, &paths[0]).unwrap();
    let snapshot = initial_fetch(project.path(), &paths, "config");

    change(&paths[0], &file);
    let error = snapshot.publish(&lock(1), None).unwrap_err();
    assert!(error.to_string().contains(expected), "{error}");
    assert!(!project.path().join(NAME).exists());
}

#[test_case(false; "missing lock")]
#[test_case(true; "identical concurrent writer")]
fn fetch_publishes_without_reopening_a_stream(concurrent: bool) {
    let root = tempdir().unwrap();
    let paths = [root.path().join("stream")];
    symlink("/dev/null", &paths[0]).unwrap();
    let snapshot = initial_fetch(root.path(), &paths, "");
    fs::remove_file(&paths[0]).unwrap();
    if concurrent {
        lock(1).write(root.path(), None).unwrap();
    }
    snapshot.publish(&lock(1), None).unwrap();
    lock(1).require_locked(root.path()).unwrap();
}

#[test]
fn config_read_keeps_the_resolved_target_when_a_symlink_changes() {
    let root = tempdir().unwrap();
    let clean = tempdir().unwrap();
    let pending = tempdir().unwrap();
    let clean_config = clean.path().join("config");
    let pending_config = pending.path().join("config");
    fs::write(&clean_config, "committed").unwrap();
    fs::write(&pending_config, "tentative").unwrap();
    fs::write(pending.path().join(".rusty-smithy-edit-marker"), "").unwrap();
    let paths = [root.path().join("alias")];
    symlink(&clean_config, &paths[0]).unwrap();
    let mut sources = ConfigSources::resolve(&paths);

    fs::remove_file(&paths[0]).unwrap();
    symlink(&pending_config, &paths[0]).unwrap();

    sources
        .with_sources(None, |_, sources| {
            assert_eq!(sources.next().unwrap().1.unwrap(), "committed");
            Ok(())
        })
        .unwrap();
    let error = read_config_sources(&paths).unwrap_err();
    assert!(error.contains("plugin recover-edit"));
}

#[test]
fn config_read_accepts_an_anonymous_pipe() {
    use std::io::{Write, pipe};
    use std::os::fd::AsRawFd;

    let (reader, mut writer) = pipe().unwrap();
    writer.write_all(b"config").unwrap();
    drop(writer);
    let paths = [PathBuf::from(format!(
        "/proc/self/fd/{}",
        reader.as_raw_fd()
    ))];

    assert_eq!(read_config_sources(&paths).unwrap(), ["config"]);
}

#[test]
fn config_read_rejects_a_retargeted_stream() {
    use std::os::fd::AsRawFd;

    let root = tempdir().unwrap();
    let paths = [root.path().join("stream")];
    let (reader, writer) = std::io::pipe().unwrap();
    drop(writer);
    symlink(format!("/proc/self/fd/{}", reader.as_raw_fd()), &paths[0]).unwrap();
    let mut sources = ConfigSources::resolve(&paths);

    fs::remove_file(&paths[0]).unwrap();
    symlink("/dev/null", &paths[0]).unwrap();
    let error = sources
        .with_sources(None, |_, sources| {
            Ok(sources.next().unwrap().1.unwrap_err())
        })
        .unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[test_case(false; "unlinked regular file")]
#[test_case(true; "linked regular file")]
fn config_read_requires_a_canonical_target_if_links_remain(keep_link: bool) {
    use std::os::fd::AsRawFd;

    let root = tempdir().unwrap();
    let config = root.path().join("config");
    fs::write(&config, b"config").unwrap();
    let reader = fs::File::open(&config).unwrap();
    if keep_link {
        fs::hard_link(&config, root.path().join("linked-config")).unwrap();
    }
    fs::remove_file(&config).unwrap();
    let paths = [PathBuf::from(format!(
        "/proc/self/fd/{}",
        reader.as_raw_fd()
    ))];

    let result = read_config_sources(&paths);
    if keep_link {
        assert!(result.unwrap_err().contains("No such file or directory"));
    } else {
        assert_eq!(result.unwrap(), ["config"]);
    }
}

#[test]
fn config_read_rejects_a_missing_named_file() {
    let root = tempdir().unwrap();
    let paths = [root.path().join("config")];
    fs::write(&paths[0], b"config").unwrap();
    fs::remove_file(&paths[0]).unwrap();

    let error = read_config_sources(&paths).unwrap_err();
    assert!(error.contains("No such file or directory"));
}

#[test]
fn config_read_rejects_a_search_only_parent() {
    if rustix::process::geteuid().is_root() {
        return;
    }
    let root = tempdir().unwrap();
    let paths = [root.path().join("config")];
    fs::write(&paths[0], b"config").unwrap();
    let original = root.path().metadata().unwrap().permissions();
    fs::set_permissions(root.path(), Permissions::from_mode(0o100)).unwrap();
    let result = read_config_sources(&paths);
    let bytes = fs::read(&paths[0]);
    fs::set_permissions(root.path(), original).unwrap();
    assert_eq!(bytes.unwrap(), b"config");
    assert!(result.unwrap_err().contains("Permission denied"));
}

#[test]
fn config_read_locks_a_symlinked_parent_below_a_search_only_ancestor() {
    let root = tempdir().unwrap();
    let child = root.path().join("child");
    fs::create_dir(&child).unwrap();
    fs::write(child.join("config"), b"config").unwrap();
    let alias = root.path().join("alias");
    symlink(&child, &alias).unwrap();
    let dir = directory(&child, false).unwrap();
    let paths = [alias.join("config")];
    let original = root.path().metadata().unwrap().permissions();
    fs::set_permissions(root.path(), Permissions::from_mode(0o100)).unwrap();
    let result = ConfigSources::resolve(&paths).with_sources(None, |_, sources| {
        assert!(dir.try_lock().is_err());
        Ok(sources.next().unwrap().1)
    });
    fs::set_permissions(root.path(), original).unwrap();
    assert_eq!(result.unwrap().unwrap(), "config");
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

#[test_case("config.json/"; "trailing slash")]
#[test_case("config.json/."; "trailing dot component")]
fn refuses_directory_syntax_on_config_file(name: &str) {
    let root = tempdir().unwrap();
    let config = root.path().join("config.json");
    fs::write(&config, b"config").unwrap();
    let paths = [root.path().join(name)];

    assert_eq!(
        fs::read(&paths[0]).unwrap_err().kind(),
        std::io::ErrorKind::NotADirectory
    );
    assert_eq!(
        EditSnapshot::read(&paths).unwrap_err().kind(),
        std::io::ErrorKind::InvalidInput
    );
    assert_eq!(fs::read(config).unwrap(), b"config");
}
