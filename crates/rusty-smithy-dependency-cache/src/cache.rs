use std::collections::BTreeSet;
use std::fs::{self, File, Metadata, Permissions};
use std::io::{self, Error, ErrorKind, Read, Seek, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use sha2::{Digest as _, Sha256};
use tempfile::{Builder, TempDir};

use crate::storage::{UnlockOnDrop, anchored, directory, publish, regular_file};
use crate::{Blob, Digest};

const STAGING: &str = ".download-";
const RANDOM_CHARS: usize = 16;

/// A dedicated, owner-only directory of raw blobs. No resolver or transport.
#[derive(Debug)]
pub struct Cache {
    root: PathBuf,
}

/// Private verified copy. Keep this guard until imports or execution finish.
#[derive(Debug)]
pub struct Materialized {
    path: PathBuf,
    _directory: TempDir,
}

impl Materialized {
    /// Path to the copy, removed along with its directory on drop.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.path.as_path()
    }
}

fn check_private(meta: &Metadata, mode: u32) -> io::Result<()> {
    if meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o7777 != mode
        // A concurrent verified replacement can unlink an already-open object.
        || (meta.is_file() && meta.nlink() > 1)
    {
        return Err(Error::new(
            ErrorKind::PermissionDenied,
            "insecure cache permissions or links",
        ));
    }
    Ok(())
}

fn object(path: &Path) -> io::Result<File> {
    let file = regular_file(path)?;
    check_private(&file.metadata()?, 0o600)?;
    Ok(file)
}

fn copy_verified(blob: Blob, mut source: impl Read, mut output: impl Write) -> io::Result<()> {
    let mut hash = Sha256::new();
    let mut remaining = blob.size;
    let mut buffer = [0; 8192];
    while remaining != 0 {
        let count = usize::try_from(remaining)
            .unwrap_or(usize::MAX)
            .min(buffer.len());
        let chunk = &mut buffer[..count];
        source.read_exact(chunk)?;
        hash.update(&*chunk);
        output.write_all(chunk)?;
        remaining -= count as u64;
    }
    if io::copy(&mut source.take(1), &mut io::sink())? != 0 {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "artifact exceeds pinned size",
        ));
    }
    if Digest(hash.finalize().into()) != blob.sha256 {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "artifact SHA-256 mismatch",
        ));
    }
    Ok(())
}

impl Cache {
    /// Create or check a dedicated cache root, including missing parents.
    ///
    /// # Errors
    /// Rejects symlinks, foreign ownership, modes other than 0700 and I/O errors.
    pub fn new(root: impl AsRef<Path>) -> io::Result<Self> {
        Self::from_root(root.as_ref(), true)
    }

    /// Open an existing dedicated cache root without creating directories.
    ///
    /// # Errors
    /// Rejects missing or insecure paths and I/O errors.
    pub fn open(root: impl AsRef<Path>) -> io::Result<Self> {
        Self::from_root(root.as_ref(), false)
    }

    fn from_root(root: &Path, create: bool) -> io::Result<Self> {
        let cache = Self {
            root: std::path::absolute(root)?,
        };
        drop(cache.open_root(create)?);
        Ok(cache)
    }

    fn open_root(&self, create: bool) -> io::Result<File> {
        let dir = directory(&self.root, create)?;
        check_private(&dir.metadata()?, 0o700)?;
        Ok(dir)
    }

    /// Publish only after checking the entire stream against `blob`.
    /// The reader must not block waiting for an exclusive cache lock.
    ///
    /// # Errors
    /// Rejects mismatched bytes, unsafe entries and I/O failures.
    pub fn put_verified(&self, blob: Blob, input: impl Read) -> io::Result<()> {
        let dir = self.open_root(false)?;
        dir.lock_shared()?;
        let _lock = UnlockOnDrop(&dir);
        let root = anchored(&dir);
        let path = root.join(blob.sha256.to_string());
        match object(&path) {
            Ok(_) => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        let mut staged = Builder::new()
            .prefix(STAGING)
            .rand_bytes(RANDOM_CHARS)
            .tempfile_in(root)?;
        copy_verified(blob, input, &mut staged)?;
        publish(&dir, staged, &path)
    }

    fn copy_object(&self, blob: Blob, output: impl Write) -> io::Result<()> {
        let dir = self.open_root(false)?;
        dir.lock_shared()?;
        let _lock = UnlockOnDrop(&dir);
        let file = object(&anchored(&dir).join(blob.sha256.to_string()))?;
        copy_verified(blob, file, output)
    }

    /// Check the object's pinned size and digest without retaining a copy.
    ///
    /// # Errors
    /// Fails locally for missing, unsafe, corrupt or unreadable objects.
    pub fn check_verified(&self, blob: Blob) -> io::Result<()> {
        self.copy_object(blob, io::sink())
    }

    /// Return a rewound, anonymous snapshot independent of the mutable cache.
    ///
    /// # Errors
    /// Fails locally for missing, unsafe, corrupt or unreadable objects.
    pub fn open_verified(&self, blob: Blob) -> io::Result<File> {
        let mut file = tempfile::tempfile()?;
        self.copy_object(blob, &mut file)?;
        file.rewind()?;
        Ok(file)
    }

    /// Read a small verified object without writing a temporary file.
    ///
    /// # Errors
    /// Rejects objects larger than `limit`, missing or invalid objects, and I/O failures.
    pub fn read_verified(&self, blob: Blob, limit: u64) -> io::Result<Vec<u8>> {
        if blob.size > limit {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "artifact exceeds size limit",
            ));
        }
        let mut bytes = Vec::new();
        self.copy_object(blob, &mut bytes)?;
        Ok(bytes)
    }

    /// Copy an asset under its original flat filename in a private directory.
    /// Set `executable` only after separately authorizing execution.
    ///
    /// # Errors
    /// Rejects unsafe names, invalid objects, temporary directories without
    /// mode 0700 and filesystem failures.
    pub fn materialize(
        &self,
        blob: Blob,
        name: &str,
        executable: bool,
    ) -> io::Result<Materialized> {
        self.materialize_in(blob, name, executable, &std::env::temp_dir())
    }

    /// Materialize a private verified copy below the caller's staging directory.
    ///
    /// # Errors
    /// Returns the same errors as [`Self::materialize`], using the specified directory.
    pub fn materialize_in(
        &self,
        blob: Blob,
        name: &str,
        executable: bool,
        staging: &Path,
    ) -> io::Result<Materialized> {
        if !name.starts_with(|c: char| c.is_ascii_alphanumeric())
            || name.ends_with('.')
            || !name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
        {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "invalid release filename",
            ));
        }
        let dir = Builder::new()
            .permissions(Permissions::from_mode(0o700))
            .tempdir_in(std::path::absolute(staging)?)?;
        if let Err(error) = check_private(&dir.path().symlink_metadata()?, 0o700) {
            // TempDir cannot enumerate files for cleanup if the umask removed owner read.
            fs::remove_dir(dir.keep())?;
            return Err(error);
        }
        let path = dir.path().join(name);
        let mut file = File::options()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?;
        self.copy_object(blob, &mut file)?;
        file.set_permissions(Permissions::from_mode(if executable {
            0o500
        } else {
            0o400
        }))?;
        Ok(Materialized {
            path,
            _directory: dir,
        })
    }

    /// Remove unretained objects and abandoned downloads. Skip other files.
    ///
    /// # Errors
    /// Returns `WouldBlock` while another operation holds the directory lock.
    /// Filesystem errors can leave a partially pruned cache.
    pub fn prune(&self, keep: &BTreeSet<Digest>) -> io::Result<usize> {
        let dir = self.open_root(false)?;
        dir.try_lock()?;
        let _lock = UnlockOnDrop(&dir);
        let mut removed = 0;
        for entry in fs::read_dir(anchored(&dir))? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let discard = name
                .parse::<Digest>()
                .is_ok_and(|digest| !keep.contains(&digest))
                || name.strip_prefix(STAGING).is_some_and(|s| {
                    s.len() == RANDOM_CHARS && s.bytes().all(|b| b.is_ascii_alphanumeric())
                });
            if discard && entry.file_type()?.is_file() {
                fs::remove_file(entry.path())?;
                removed += 1;
            }
        }
        Ok(removed)
    }
}

#[cfg(test)]
mod tests;
