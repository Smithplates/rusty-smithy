use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Error, ErrorKind};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};

use rustix::fs::{CWD, Mode, OFlags, fchmod, mkdirat, open, openat};
use rustix::io::Errno;
use tempfile::NamedTempFile;

// A child can hold a duplicate descriptor between fork and exec, delaying
// release of the lock if we rely on close alone.
pub(super) struct UnlockOnDrop<'a>(pub(super) &'a File);

impl Drop for UnlockOnDrop<'_> {
    fn drop(&mut self) {
        drop(self.0.unlock());
    }
}

// Walk by descriptor so a renamed ancestor can't redirect a later operation.
pub(super) fn directory(path: &Path, create: bool) -> io::Result<File> {
    let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let walk_flags = flags | OFlags::PATH;
    let (start, relative) = match path.strip_prefix("/") {
        Ok(rest) => ("/", rest),
        Err(_) => (".", path),
    };
    let mut dir = open(start, walk_flags, Mode::empty())?;
    for component in relative.components() {
        let name = component.as_os_str();
        let next = openat(&dir, name, walk_flags, Mode::empty());
        dir = if create && matches!(next, Err(Errno::NOENT)) {
            match mkdirat(&dir, name, Mode::RWXU) {
                Ok(()) | Err(Errno::EXIST) => {}
                Err(error) => return Err(error.into()),
            }
            openat(&dir, name, walk_flags, Mode::empty())?
        } else {
            next?
        };
    }
    // Only the final directory needs a readable descriptor for locks and fsync.
    Ok(openat(&dir, ".", flags, Mode::empty())?.into())
}

// Keep `dir` open through all tempfile and std::fs operations on this path.
pub(super) fn anchored(dir: &File) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()))
}

pub(super) fn regular_file(path: &Path) -> io::Result<File> {
    open_regular_file(CWD, path)
}

pub(super) fn regular_file_at(dir: &File, name: &OsStr) -> io::Result<File> {
    open_regular_file(dir, name)
}

fn open_regular_file(
    dir: impl std::os::fd::AsFd,
    path: impl rustix::path::Arg,
) -> io::Result<File> {
    let flags = OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK | OFlags::NOCTTY;
    let file = File::from(openat(dir, path, flags, Mode::empty())?);
    if !file.metadata()?.is_file() {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "expected a regular file",
        ));
    }
    Ok(file)
}

pub(super) fn publish(dir: &File, staged: NamedTempFile, path: &Path) -> io::Result<()> {
    // The creation mask can strip owner permissions from the staging file.
    fchmod(staged.as_file(), Mode::RUSR | Mode::WUSR)?;
    staged.as_file().sync_all()?;
    drop(staged.persist(path).map_err(|error| error.error)?);
    dir.sync_all()
}

#[cfg(test)]
mod tests {
    use std::fs::{self, Permissions};
    use std::os::unix::fs::PermissionsExt;

    use super::{UnlockOnDrop, directory};

    #[test]
    fn opens_directory_below_search_only_ancestor() {
        let temp = tempfile::tempdir().unwrap();
        let child = temp.path().join("child");
        fs::create_dir(&child).unwrap();
        let original = temp.path().metadata().unwrap().permissions();
        fs::set_permissions(temp.path(), Permissions::from_mode(0o100)).unwrap();
        let result = directory(&child, false);
        fs::set_permissions(temp.path(), original).unwrap();

        let dir = result.unwrap();
        dir.try_lock().unwrap();
        dir.sync_all().unwrap();
    }

    #[test]
    fn releases_lock_while_inherited_descriptor_is_open() {
        let temp = tempfile::tempdir().unwrap();
        let inherited = {
            let dir = directory(temp.path(), false).unwrap();
            dir.lock_shared().unwrap();
            let _lock = UnlockOnDrop(&dir);
            dir.try_clone().unwrap()
        };
        let other = directory(temp.path(), false).unwrap();
        other.try_lock().unwrap();
        drop(inherited);
    }
}
