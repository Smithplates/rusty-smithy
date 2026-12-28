use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Error, ErrorKind, Write};
use std::os::unix::ffi::OsStrExt;

use rustix::fs::{
    AtFlags, Gid, Mode, RenameFlags, Uid, XattrFlags, fchmod, fchown, fgetxattr, fgetxattr_query,
    fremovexattr, fsetxattr, readlinkat, renameat_with, statat, symlinkat, unlinkat,
};
use rustix::io::Errno;
use serde::{Deserialize, Serialize};
use tempfile::{Builder, NamedTempFile};

use super::{EditSnapshot, FileMetadata, Fingerprint, Inputs, Stamp, Target, read_file};
use crate::EDIT_FILE_PREFIX;
use crate::lock::{MAX_BYTES, NAME};
use crate::storage::{anchored, regular_file};

const JOURNAL: &str = ".rusty-smithy-edit-journal";
const MARKER: &str = ".rusty-smithy-edit-marker";
const STAGE_SUFFIX_LEN: usize = 16;
const ACCESS_ACL: &str = "system.posix_acl_access";
// Earlier records cannot verify the ACLs of the files they track.
const JOURNAL_VERSION: u32 = 2;

pub(super) fn is_reserved(name: &OsStr) -> bool {
    name == NAME || name == JOURNAL || name == MARKER || is_stage_name(name)
}

fn is_stage_name(name: &OsStr) -> bool {
    name.as_bytes()
        .strip_prefix(EDIT_FILE_PREFIX.as_bytes())
        .is_some_and(|suffix| {
            suffix.len() == STAGE_SUFFIX_LEN && suffix.iter().all(u8::is_ascii_alphanumeric)
        })
}

fn pending() -> Error {
    Error::new(
        ErrorKind::InvalidData,
        "interrupted plugin edit; run plugin recover-edit with the original ordered config inputs",
    )
}

pub(crate) fn require_no_edit(dir: &File) -> io::Result<()> {
    for name in [JOURNAL, MARKER] {
        match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
            Err(Errno::NOENT) => {}
            Err(error) => return Err(error.into()),
            Ok(_) => return Err(pending()),
        }
    }
    Ok(())
}

fn interference() -> Error {
    Error::new(
        ErrorKind::InvalidData,
        "edit journal or files changed during transaction",
    )
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
enum Phase {
    Pending,
    Committed,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Journal {
    version: u32,
    inputs: Vec<Target>,
    destination: usize,
    config: Pair,
    lock: Pair,
    phase: Phase,
}

impl Journal {
    pub(super) fn begin(
        inputs: &Inputs,
        snapshot: &EditSnapshot,
        destination: usize,
        config: &[u8],
        lock: &[u8],
    ) -> io::Result<Self> {
        let target = &inputs.configs[destination];
        let config_dir = inputs.dir(target);
        let original = &snapshot.config_stamps[destination];
        let (mut staged_config, config) = Pair::stage(
            config_dir,
            &target.name,
            config,
            Some((&snapshot.configs[destination], original)),
        )?;
        let (mut staged_lock, lock) = Pair::stage(
            inputs.first_dir(),
            &inputs.lock.name,
            lock,
            snapshot
                .lock
                .as_ref()
                .map(|image| (image.bytes.as_slice(), &image.stamp)),
        )?;
        snapshot.recheck(inputs)?;
        let journal = Self {
            version: JOURNAL_VERSION,
            inputs: inputs.configs.clone(),
            destination,
            config,
            lock,
            phase: Phase::Pending,
        };
        let staged = journal.stage_journal(inputs)?;
        drop(
            staged
                .persist_noclobber(anchored(inputs.first_dir()).join(JOURNAL))
                .map_err(|error| error.error)?,
        );

        // Once the record is visible, only the journal can remove its stages.
        staged_config.disable_cleanup(true);
        staged_lock.disable_cleanup(true);
        inputs.first_dir().sync_all()?;
        if let Some(dir) = journal.marker_dir(inputs) {
            // An atomic, no-clobber marker uses the unique config stage as its token.
            symlinkat(&journal.config.stage, dir, MARKER)?;
            dir.sync_all()?;
        }
        Ok(journal)
    }

    pub(super) fn publish(mut self, inputs: &Inputs, snapshot: &EditSnapshot) -> io::Result<()> {
        let committed = match self.apply(inputs, snapshot) {
            Ok(staged) => staged,
            Err(error) => return Err(self.rollback_after(inputs, &error)),
        };
        if let Err(error) = committed.persist(anchored(inputs.first_dir()).join(JOURNAL)) {
            return Err(self.rollback_after(inputs, &error.error));
        }
        self.phase = Phase::Committed;
        // A failed sync after replacing the record leaves cleanup to recovery.
        // Both public files were already synced before the commit record.
        inputs
            .first_dir()
            .sync_all()
            .and_then(|()| self.finish(inputs))
            .map_err(|error| {
                Error::new(
                    error.kind(),
                    format!("both edit files published; journal cleanup incomplete: {error}"),
                )
            })
    }

    fn apply(&mut self, inputs: &Inputs, snapshot: &EditSnapshot) -> io::Result<NamedTempFile> {
        self.check_record(inputs)?;
        if self.marker_dir(inputs).is_some() && !self.has_marker(inputs)? {
            return Err(interference());
        }
        snapshot.recheck(inputs)?;
        let [config, lock] = self.files(inputs);
        config.apply()?;
        lock.apply()?;
        if config.state(Phase::Pending)? != State::Published
            || lock.state(Phase::Pending)? != State::Published
        {
            return Err(interference());
        }
        inputs.check_paths(&snapshot.paths)?;
        for index in 0..inputs.configs.len() {
            if index != self.destination {
                snapshot.check_config(inputs, index)?;
            }
        }
        self.check_record(inputs)?;
        self.phase = Phase::Committed;
        let result = self.stage_journal(inputs);
        self.phase = Phase::Pending;
        result
    }

    pub(super) fn recover(inputs: &Inputs) -> io::Result<()> {
        if let Some(journal) = Self::read(inputs)? {
            journal.finish(inputs)
        } else {
            inputs.require_no_edit()
        }
    }

    fn rollback_after(&self, inputs: &Inputs, failure: &Error) -> Error {
        match self.finish(inputs) {
            Ok(()) => Error::new(failure.kind(), failure.to_string()),
            Err(rollback) => Error::new(
                failure.kind(),
                format!("{failure}; edit recovery required: {rollback}"),
            ),
        }
    }

    fn finish(&self, inputs: &Inputs) -> io::Result<()> {
        self.check_record(inputs)?;
        let has_marker = self.has_marker(inputs)?;
        let files = self.files(inputs);
        // Validate both pairs before any recovery mutation.
        for tracked in &files {
            let state = tracked.state(self.phase)?;
            // A missing marker can mean setup or cleanup was interrupted.
            if !has_marker
                && self.marker_dir(inputs).is_some()
                && self.phase == Phase::Pending
                && state == State::Published
            {
                return Err(interference());
            }
        }
        for tracked in files.iter().rev() {
            tracked.finish(self.phase)?;
        }
        self.check_record(inputs)?;
        if let Some(dir) = self.marker_dir(inputs) {
            if has_marker {
                if !self.has_marker(inputs)? {
                    return Err(interference());
                }
                unlinkat(dir, MARKER, AtFlags::empty())?;
            }
            // Make removal (including a prior attempt's unlink) durable before
            // deleting the primary journal.
            dir.sync_all()?;
        }
        unlinkat(inputs.first_dir(), JOURNAL, AtFlags::empty())?;
        inputs.first_dir().sync_all()
    }

    fn marker_dir<'a>(&self, inputs: &'a Inputs) -> Option<&'a File> {
        let target = &inputs.configs[self.destination];
        (target.directory != inputs.lock.directory).then(|| inputs.dir(target))
    }

    fn has_marker(&self, inputs: &Inputs) -> io::Result<bool> {
        let Some(dir) = self.marker_dir(inputs) else {
            return Ok(false);
        };
        match readlinkat(dir, MARKER, Vec::new()) {
            Ok(token) if token.as_bytes() == self.config.stage.as_bytes() => Ok(true),
            Err(Errno::NOENT) => Ok(false),
            Ok(_) | Err(Errno::INVAL) => Err(interference()),
            Err(error) => Err(error.into()),
        }
    }

    fn files<'a>(&'a self, inputs: &'a Inputs) -> [Tracked<'a>; 2] {
        let target = &inputs.configs[self.destination];
        [
            Tracked {
                dir: inputs.dir(target),
                target: &target.name,
                pair: &self.config,
                limit: None,
            },
            Tracked {
                dir: inputs.first_dir(),
                target: &inputs.lock.name,
                pair: &self.lock,
                limit: Some(MAX_BYTES),
            },
        ]
    }

    fn read(inputs: &Inputs) -> io::Result<Option<Self>> {
        let Some(image) = read_file(inputs.first_dir(), OsStr::new(JOURNAL), Some(MAX_BYTES))?
        else {
            return Ok(None);
        };
        let metadata = &image.stamp.metadata;
        if image.bytes.len() > MAX_BYTES
            || metadata.mode != 0o600
            || metadata.uid != rustix::process::geteuid().as_raw()
        {
            return Err(interference());
        }
        let record: Self = serde_json::from_slice(&image.bytes)?;
        if record.version != JOURNAL_VERSION
            || record.inputs != inputs.configs
            || record.destination >= inputs.configs.len()
            || record.config.before.is_none()
            || !record.config.is_valid()
            || !record.lock.is_valid()
            || record.config.stage == record.lock.stage
        {
            return Err(interference());
        }
        Ok(Some(record))
    }

    fn check_record(&self, inputs: &Inputs) -> io::Result<()> {
        if Self::read(inputs)?.as_ref() != Some(self) {
            return Err(interference());
        }
        Ok(())
    }

    fn stage_journal(&self, inputs: &Inputs) -> io::Result<NamedTempFile> {
        let mut staged = temp_file(inputs.first_dir())?;
        let bytes = serde_json::to_vec(self)?;
        if bytes.len() > MAX_BYTES {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "edit journal exceeds 16 MiB",
            ));
        }
        staged.write_all(&bytes)?;
        fchmod(staged.as_file(), Mode::RUSR | Mode::WUSR)?;
        staged.as_file().sync_all()?;
        Ok(staged)
    }
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Pair {
    stage: OsString,
    before: Option<Fingerprint>,
    after: Fingerprint,
}

impl Pair {
    fn stage(
        dir: &File,
        name: &OsStr,
        bytes: &[u8],
        original: Option<(&[u8], &Stamp)>,
    ) -> io::Result<(NamedTempFile, Self)> {
        let mut staged = temp_file(dir)?;
        staged.write_all(bytes)?;
        let file = staged.as_file();
        let mode = original.map_or(0o600, |(_, stamp)| stamp.metadata.mode);
        if let Some((_, stamp)) = original {
            let source = regular_file(&anchored(dir).join(name))?;
            if Stamp::read(&source)? != *stamp {
                return Err(interference());
            }
            // The exchanged-out file is the rollback copy.
            source.sync_all()?;
            preserve_permissions(file, stamp)?;
        } else {
            fchmod(file, Mode::from_bits_truncate(mode))?;
        }
        file.sync_all()?;
        dir.sync_all()?;
        let stamp = Stamp::read(file)?;
        if stamp.metadata.mode != mode {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "cannot preserve edit file mode",
            ));
        }
        if original.is_some_and(|(_, original)| stamp.access_acl != original.access_acl) {
            return Err(Error::new(
                ErrorKind::PermissionDenied,
                "cannot preserve edit file access ACL",
            ));
        }
        let pair = Self {
            stage: staged.path().file_name().ok_or_else(interference)?.into(),
            before: original.map(|(old, stamp)| Fingerprint::new(old, stamp)),
            after: Fingerprint::new(bytes, &stamp),
        };
        Ok((staged, pair))
    }

    fn is_valid(&self) -> bool {
        is_stage_name(&self.stage)
            && self
                .before
                .as_ref()
                .is_none_or(|before| before.metadata.identity != self.after.metadata.identity)
    }
}

fn preserve_permissions(file: &File, original: &Stamp) -> io::Result<()> {
    // Close access before changing owners, and replace any inherited ACL
    // before widening the mode to the original file's permissions.
    fchmod(file, Mode::empty())?;
    preserve_owner(file, &original.metadata)?;
    if read_access_acl(file)? != original.access_acl {
        match original.access_acl.as_deref() {
            Some(acl) => fsetxattr(file, ACCESS_ACL, acl, XattrFlags::empty())?,
            None => fremovexattr(file, ACCESS_ACL)?,
        }
    }
    Ok(fchmod(
        file,
        Mode::from_bits_truncate(original.metadata.mode),
    )?)
}

pub(super) fn read_access_acl(file: &File) -> io::Result<Option<Vec<u8>>> {
    let len = match fgetxattr_query(file, ACCESS_ACL) {
        Ok(len) => len,
        // An unsupported Linux ACL namespace cannot have an access ACL.
        Err(Errno::NODATA | Errno::NOTSUP) => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let mut acl = vec![0; len];
    let len = fgetxattr(file, ACCESS_ACL, acl.as_mut_slice())?;
    acl.truncate(len);
    Ok(Some(acl))
}

fn preserve_owner(file: &File, original: &FileMetadata) -> io::Result<()> {
    let staged = Stamp::read(file)?.metadata;
    let uid = (original.uid != staged.uid).then(|| Uid::from_raw(original.uid));
    let gid = (original.gid != staged.gid).then(|| Gid::from_raw(original.gid));
    if uid.is_some() || gid.is_some() {
        fchown(file, uid, gid)?;
    }
    Ok(())
}

fn temp_file(dir: &File) -> io::Result<NamedTempFile> {
    Builder::new()
        .prefix(EDIT_FILE_PREFIX)
        .rand_bytes(STAGE_SUFFIX_LEN)
        .tempfile_in(anchored(dir))
}

#[derive(Debug, Eq, PartialEq)]
enum State {
    Ready,
    Published,
    Clean,
}

struct Tracked<'a> {
    dir: &'a File,
    target: &'a OsStr,
    pair: &'a Pair,
    limit: Option<usize>,
}

impl Tracked<'_> {
    fn state(&self, phase: Phase) -> io::Result<State> {
        let current = Fingerprint::read(self.dir, self.target, self.limit)?;
        let staged = Fingerprint::read(self.dir, &self.pair.stage, self.limit)?;
        let before = self.pair.before.as_ref();
        let after = Some(&self.pair.after);
        match (phase, current.as_ref(), staged.as_ref()) {
            (Phase::Pending, live, temp) if live == before && temp == after => Ok(State::Ready),
            (Phase::Pending, live, None) if live == before => Ok(State::Clean),
            (Phase::Pending | Phase::Committed, live, temp) if live == after && temp == before => {
                Ok(State::Published)
            }
            (Phase::Committed, live, None) if live == after => Ok(State::Clean),
            _ => Err(interference()),
        }
    }

    fn apply(&self) -> io::Result<()> {
        if self.state(Phase::Pending)? != State::Ready {
            return Err(interference());
        }
        self.rename(&self.pair.stage, self.target)?;
        match self.state(Phase::Pending) {
            Ok(State::Published) => Ok(()),
            result => {
                self.restore_displaced()?;
                Err(result.err().unwrap_or_else(interference))
            }
        }
    }

    // If an external writer won between validation and exchange, the displaced
    // entry is still at the staging name. Put it back if our file is still live.
    fn restore_displaced(&self) -> io::Result<()> {
        if self.pair.before.is_some()
            && Fingerprint::read(self.dir, self.target, self.limit)?.as_ref()
                == Some(&self.pair.after)
            && statat(self.dir, &self.pair.stage, AtFlags::SYMLINK_NOFOLLOW).is_ok()
        {
            self.rename(self.target, &self.pair.stage)?;
        }
        Ok(())
    }

    fn finish(&self, phase: Phase) -> io::Result<()> {
        let current = self.state(phase)?;
        if phase == Phase::Pending && current == State::Published {
            self.rename(self.target, &self.pair.stage)?;
        }
        match self.state(phase)? {
            State::Ready => unlinkat(self.dir, &self.pair.stage, AtFlags::empty())?,
            State::Published if phase == Phase::Committed && self.pair.before.is_some() => {
                unlinkat(self.dir, &self.pair.stage, AtFlags::empty())?;
            }
            State::Published if phase == Phase::Pending => return Err(interference()),
            State::Clean | State::Published => {}
        }
        self.dir.sync_all()
    }

    fn rename(&self, source: &OsStr, target: &OsStr) -> io::Result<()> {
        let flags = if self.pair.before.is_some() {
            RenameFlags::EXCHANGE
        } else {
            RenameFlags::NOREPLACE
        };
        renameat_with(self.dir, source, self.dir, target, flags)?;
        self.dir.sync_all()
    }
}

#[cfg(test)]
mod tests {
    use std::fs::{self, File};
    use std::io::ErrorKind;
    use std::os::unix::fs::{MetadataExt, symlink};
    use std::path::PathBuf;

    use rustix::fs::{XattrFlags, fgetxattr, fremovexattr, fsetxattr};
    use rustix::io::Errno;
    use tempfile::{TempDir, tempdir};
    use test_case::test_case;

    use super::{
        ACCESS_ACL, EditSnapshot, Inputs, JOURNAL, Journal, MARKER, Phase, State, anchored,
        temp_file,
    };
    use crate::edit::tests::lock;
    use crate::lock::NAME;
    use crate::{Lock, with_config_read};

    #[test_case(NAME; "lock")]
    #[test_case(JOURNAL; "journal")]
    #[test_case(MARKER; "marker")]
    #[test_case(".rusty-smithy-edit-0123456789AbCdEf"; "stage")]
    fn rejects_reserved_config_names(name: &str) {
        let root = tempdir().unwrap();
        let paths = [root.path().join(name)];
        fs::write(&paths[0], b"config").unwrap();
        assert_eq!(
            EditSnapshot::read(&paths).unwrap_err().kind(),
            ErrorKind::InvalidInput
        );
    }

    struct Fixture {
        paths: [PathBuf; 2],
        root: TempDir,
        snapshot: EditSnapshot,
        inputs: Inputs,
    }

    impl Fixture {
        fn new(has_lock: bool) -> Self {
            let root = tempdir().unwrap();
            let later = root.path().join("later");
            fs::create_dir(&later).unwrap();
            let paths = [root.path().join("config"), later.join("layer")];
            fs::write(&paths[0], b"first").unwrap();
            fs::write(&paths[1], b"second").unwrap();
            if has_lock {
                lock(1).write(root.path(), None).unwrap();
            }
            let snapshot = EditSnapshot::read(&paths).unwrap();
            let inputs = Inputs::open(&paths).unwrap();
            Self {
                paths,
                root,
                snapshot,
                inputs,
            }
        }

        fn begin(&self) -> Journal {
            let next = lock(2).encode().unwrap();
            Journal::begin(&self.inputs, &self.snapshot, 1, b"edited", &next).unwrap()
        }

        fn assert_no_artifacts(&self, has_lock: bool) {
            assert_eq!(
                self.root.path().read_dir().unwrap().count(),
                2 + usize::from(has_lock)
            );
            assert_eq!(
                self.paths[1].parent().unwrap().read_dir().unwrap().count(),
                1
            );
        }
    }

    #[test_case(true; "config has an access ACL and lock has none")]
    #[test_case(false; "lock has an access ACL and config has none")]
    fn publication_preserves_access_acls(config_has_acl: bool) {
        let fixture = Fixture::new(true);
        let lock_path = fixture.root.path().join(NAME);
        let (extended, plain) = if config_has_acl {
            (&fixture.paths[1], &lock_path)
        } else {
            (&lock_path, &fixture.paths[1])
        };
        let access = ACCESS_ACL;
        let acl = named_user_acl(0o4);
        let extended_file = File::open(extended).unwrap();
        match fsetxattr(&extended_file, access, &acl, XattrFlags::empty()) {
            Err(Errno::NOTSUP) => {
                eprintln!("test filesystem does not support POSIX ACLs");
                return;
            }
            result => result.unwrap(),
        }
        match fremovexattr(File::open(plain).unwrap(), access) {
            Err(Errno::NODATA) => {}
            result => result.unwrap(),
        }
        let plain_dir = File::open(plain.parent().unwrap()).unwrap();
        fsetxattr(
            &plain_dir,
            "system.posix_acl_default",
            &acl,
            XattrFlags::empty(),
        )
        .unwrap();
        let mut actual = [0; 64];
        let probe = temp_file(&plain_dir).unwrap();
        assert!(fgetxattr(probe.as_file(), access, &mut actual[..]).is_ok());
        drop(probe);

        let modes = [extended, plain].map(|path| fs::metadata(path).unwrap().permissions());
        EditSnapshot::read(&fixture.paths)
            .unwrap()
            .publish(1, b"edited", &lock(2), || Ok(()))
            .unwrap();

        let len = fgetxattr(File::open(extended).unwrap(), access, &mut actual[..]).unwrap();
        assert_eq!(&actual[..len], acl);
        assert_eq!(
            fgetxattr(File::open(plain).unwrap(), access, &mut actual[..]),
            Err(Errno::NODATA)
        );
        assert_eq!(
            [extended, plain].map(|path| fs::metadata(path).unwrap().permissions()),
            modes
        );
    }

    fn named_user_acl(permissions: u16) -> Vec<u8> {
        // Linux xattr ABI: version, then (tag, permissions, ID) entries.
        let mut acl = 2_u32.to_le_bytes().to_vec();
        let undefined = u32::MAX;
        let user = rustix::process::geteuid().as_raw();
        for (tag, permissions, id) in [
            (0x01_u16, 0o6_u16, undefined), // owner
            (0x02, permissions, user),      // named user
            (0x04, 0o0, undefined),         // owning group
            (0x10, 0o4, undefined),         // mask
            (0x20, 0o0, undefined),         // other
        ] {
            acl.extend(tag.to_le_bytes());
            acl.extend(permissions.to_le_bytes());
            acl.extend(id.to_le_bytes());
        }
        acl
    }

    #[test_case(false; "lock absent before an interrupted publication")]
    #[test_case(true; "lock present before an interrupted publication")]
    fn unfinished_pair_is_hidden_and_restored(has_lock: bool) {
        let fixture = Fixture::new(has_lock);
        {
            let _locks = fixture.inputs.lock(true).unwrap();
            let journal = fixture.begin();
            let [config, lock] = journal.files(&fixture.inputs);
            config.apply().unwrap();
            lock.apply().unwrap();
        }
        let project = fixture.root.path();
        assert!(
            Lock::<u8>::load(project)
                .unwrap_err()
                .to_string()
                .contains("plugin recover-edit")
        );
        assert!(lock(2).require_locked(project).is_err());
        assert!(lock(3).write(project, Some(&lock(2))).is_err());
        assert!(EditSnapshot::read(&fixture.paths).is_err());
        assert!(EditSnapshot::recover(&fixture.paths[..1]).is_err());
        let secondary = &fixture.paths[1..];
        assert!(EditSnapshot::read(secondary).is_err());
        assert!(EditSnapshot::recover(secondary).is_err());
        assert!(with_config_read::<()>(secondary, || panic!("pending destination read")).is_err());
        let outside = tempdir().unwrap();
        let alias = outside.path().join("alias");
        symlink(&fixture.paths[1], &alias).unwrap();
        assert!(
            with_config_read::<()>(&[alias], || panic!("pending symlink target read")).is_err()
        );
        assert_eq!(fs::read(&fixture.paths[1]).unwrap(), b"edited");

        EditSnapshot::recover(&fixture.paths).unwrap();
        EditSnapshot::recover(&fixture.paths).unwrap();
        assert_eq!(fs::read(&fixture.paths[1]).unwrap(), b"second");
        if has_lock {
            assert_eq!(Lock::load(project).unwrap(), lock(1));
        } else {
            assert!(!project.join(NAME).exists());
        }
        fixture.assert_no_artifacts(has_lock);
    }

    #[test_case(false; "interrupted before marker creation")]
    #[test_case(true; "interrupted after rollback removed marker")]
    fn recovers_primary_journal_without_destination_marker(after_rollback: bool) {
        let fixture = Fixture::new(true);
        {
            let _locks = fixture.inputs.lock(true).unwrap();
            let journal = fixture.begin();
            if after_rollback {
                let [config, lock] = journal.files(&fixture.inputs);
                config.apply().unwrap();
                lock.apply().unwrap();
                lock.finish(Phase::Pending).unwrap();
                config.finish(Phase::Pending).unwrap();
            }
            fs::remove_file(fixture.paths[1].with_file_name(MARKER)).unwrap();
        }
        EditSnapshot::recover(&fixture.paths).unwrap();
        assert_eq!(fs::read(&fixture.paths[1]).unwrap(), b"second");
        assert_eq!(Lock::load(fixture.root.path()).unwrap(), lock(1));
        fixture.assert_no_artifacts(true);
    }

    #[test]
    fn leaves_an_unrelated_destination_marker_in_place() {
        let fixture = Fixture::new(false);
        let marker = fixture.paths[1].with_file_name(MARKER);
        fs::write(&marker, b"external").unwrap();
        {
            let _locks = fixture.inputs.lock(true).unwrap();
            let next = lock(2).encode().unwrap();
            assert!(
                Journal::begin(&fixture.inputs, &fixture.snapshot, 1, b"edited", &next).is_err()
            );
        }
        assert!(EditSnapshot::recover(&fixture.paths).is_err());
        assert_eq!(fs::read(&marker).unwrap(), b"external");
        fs::remove_file(marker).unwrap();
        EditSnapshot::recover(&fixture.paths).unwrap();
        fixture.assert_no_artifacts(false);
    }

    #[test]
    fn failed_second_publication_restores_the_first() {
        let fixture = Fixture::new(false);
        {
            let _locks = fixture.inputs.lock(true).unwrap();
            let journal = fixture.begin();
            fs::remove_file(fixture.root.path().join(&journal.lock.stage)).unwrap();
            assert!(journal.publish(&fixture.inputs, &fixture.snapshot).is_err());
        }
        assert_eq!(fs::read(&fixture.paths[1]).unwrap(), b"second");
        assert!(!fixture.root.path().join(NAME).exists());
        fixture.assert_no_artifacts(false);
    }

    #[test]
    fn returns_a_racing_writer_to_the_public_name_after_exchange() {
        let fixture = Fixture::new(false);
        let _locks = fixture.inputs.lock(true).unwrap();
        let journal = fixture.begin();
        let [config, _lock] = journal.files(&fixture.inputs);
        assert_eq!(config.state(Phase::Pending).unwrap(), State::Ready);

        let external = fixture.paths[1].with_file_name("external");
        fs::write(&external, b"external edit").unwrap();
        fs::rename(external, &fixture.paths[1]).unwrap();
        config.rename(&config.pair.stage, config.target).unwrap();
        assert!(config.state(Phase::Pending).is_err());

        config.restore_displaced().unwrap();
        assert_eq!(fs::read(&fixture.paths[1]).unwrap(), b"external edit");
        assert_eq!(
            fs::read(anchored(config.dir).join(&config.pair.stage)).unwrap(),
            b"edited"
        );
    }

    #[test]
    fn committed_pair_survives_interrupted_cleanup() {
        let fixture = Fixture::new(true);
        {
            let _locks = fixture.inputs.lock(true).unwrap();
            let mut journal = fixture.begin();
            let staged = journal.apply(&fixture.inputs, &fixture.snapshot).unwrap();
            let project = fixture.inputs.first_dir();
            drop(staged.persist(anchored(project).join(JOURNAL)).unwrap());
            project.sync_all().unwrap();
            fs::remove_file(fixture.root.path().join(&journal.lock.stage)).unwrap();
        }
        EditSnapshot::recover(&fixture.paths).unwrap();
        assert_eq!(fs::read(&fixture.paths[1]).unwrap(), b"edited");
        assert_eq!(Lock::load(fixture.root.path()).unwrap(), lock(2));
        fixture.assert_no_artifacts(true);
    }

    #[test]
    fn recovery_preserves_interfering_files_and_the_other_half() {
        let fixture = Fixture::new(true);
        {
            let _locks = fixture.inputs.lock(true).unwrap();
            let journal = fixture.begin();
            let [config, lock] = journal.files(&fixture.inputs);
            config.apply().unwrap();
            lock.apply().unwrap();
        }
        fs::write(&fixture.paths[1], b"external edit").unwrap();
        assert!(EditSnapshot::recover(&fixture.paths).is_err());
        assert_eq!(fs::read(&fixture.paths[1]).unwrap(), b"external edit");
        assert_eq!(
            fs::read(fixture.root.path().join(NAME)).unwrap(),
            lock(2).encode().unwrap()
        );
        assert!(fixture.root.path().join(JOURNAL).exists());
    }

    #[test_case(false; "published replacement")]
    #[test_case(true; "staged original")]
    fn recovery_rejects_acl_only_changes(change_stage: bool) {
        let mut fixture = Fixture::new(true);
        let config_path = &fixture.paths[1];
        let original_acl = named_user_acl(0o4);
        match fsetxattr(
            File::open(config_path).unwrap(),
            ACCESS_ACL,
            &original_acl,
            XattrFlags::empty(),
        ) {
            Err(Errno::NOTSUP) => {
                eprintln!("test filesystem does not support POSIX ACLs");
                return;
            }
            result => result.unwrap(),
        }
        fixture.snapshot = EditSnapshot::read(&fixture.paths).unwrap();
        let staged_path = {
            let _locks = fixture.inputs.lock(true).unwrap();
            let journal = fixture.begin();
            let [config, lock] = journal.files(&fixture.inputs);
            config.apply().unwrap();
            lock.apply().unwrap();
            config_path.with_file_name(&journal.config.stage)
        };

        let changed = if change_stage {
            &staged_path
        } else {
            config_path
        };
        let file = File::open(changed).unwrap();
        let before = file.metadata().unwrap();
        let changed_acl = named_user_acl(0o0);
        fsetxattr(&file, ACCESS_ACL, &changed_acl, XattrFlags::empty()).unwrap();
        let after = changed.metadata().unwrap();
        assert_eq!(before.ino(), after.ino());
        assert_eq!(before.mode(), after.mode());
        assert_eq!(before.modified().unwrap(), after.modified().unwrap());

        assert!(EditSnapshot::recover(&fixture.paths).is_err());
        assert_eq!(fs::read(config_path).unwrap(), b"edited");
        assert_eq!(fs::read(staged_path).unwrap(), b"second");
        assert_eq!(
            fs::read(fixture.root.path().join(NAME)).unwrap(),
            lock(2).encode().unwrap()
        );
        assert!(fixture.root.path().join(JOURNAL).exists());

        fsetxattr(&file, ACCESS_ACL, &original_acl, XattrFlags::empty()).unwrap();
        EditSnapshot::recover(&fixture.paths).unwrap();
        fixture.assert_no_artifacts(true);
    }
}
