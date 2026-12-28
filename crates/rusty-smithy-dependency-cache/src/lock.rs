use std::collections::BTreeMap;
use std::io::{self, Error, ErrorKind, Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use tempfile::NamedTempFile;

use crate::edit::require_no_edit;
use crate::storage::{UnlockOnDrop, anchored, directory, publish, regular_file};

pub(super) const NAME: &str = "rusty-smithy.lock";
pub(super) const MAX_BYTES: usize = 16 * 1024 * 1024;

/// Exact package coordinates and provider-defined pins. Contains no consent.
/// Pins must round-trip through JSON. Providers validate their own semantics.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Lock<T> {
    /// Only version 1 can be loaded or written.
    pub schema_version: u32,
    /// Pins keyed by exact coordinate.
    pub packages: BTreeMap<String, T>,
}

fn read_bytes(path: &Path) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let _ = regular_file(path)?
        .take(MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    check_size(&bytes)?;
    Ok(bytes)
}

pub(super) fn check_size(bytes: &[u8]) -> io::Result<()> {
    if bytes.len() > MAX_BYTES {
        return Err(Error::new(ErrorKind::InvalidData, "lock exceeds 16 MiB"));
    }
    Ok(())
}

fn check_bytes(expected: &[u8], current: &[u8]) -> io::Result<()> {
    if expected != current {
        return Err(Error::new(
            ErrorKind::InvalidData,
            "stale or noncanonical lock",
        ));
    }
    Ok(())
}

impl<T: Serialize> Lock<T> {
    /// Encode canonical v1 JSON.
    ///
    /// # Errors
    /// Fails for an unsupported schema, an unserializable pin or an oversized lock.
    pub fn encode(&self) -> io::Result<Vec<u8>> {
        if self.schema_version != 1 {
            return Err(Error::new(
                ErrorKind::InvalidData,
                "unsupported lock schema",
            ));
        }
        let mut json = serde_json::to_value(self)?;
        json.sort_all_objects();
        let mut bytes = serde_json::to_vec_pretty(&json)?;
        bytes.push(b'\n');
        check_size(&bytes)?;
        Ok(bytes)
    }
}

impl<T: Serialize + DeserializeOwned> Lock<T> {
    /// Decode only canonical v1 JSON.
    ///
    /// # Errors
    /// Fails for malformed, oversized or noncanonical input.
    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        check_size(bytes)?;
        let lock: Self = serde_json::from_slice(bytes)?;
        check_bytes(&lock.encode()?, bytes)?;
        Ok(lock)
    }

    /// Check the exact expected pins without writing, resolving or fetching.
    ///
    /// # Errors
    /// Fails for missing, stale, noncanonical or inaccessible locks.
    pub fn require_locked(&self, project: &Path) -> io::Result<()> {
        let dir = directory(project, false)?;
        dir.lock_shared()?;
        let _lock = UnlockOnDrop(&dir);
        require_no_edit(&dir)?;
        let bytes = read_bytes(&anchored(&dir).join(NAME))?;
        check_bytes(&self.encode()?, &bytes)?;
        drop(Self::decode(&bytes)?);
        Ok(())
    }

    /// Atomically replace `previous` or create a missing lock with `None`.
    /// Writers serialize on the project directory across file replacement.
    ///
    /// # Errors
    /// Fails for stale input, locks that cannot round-trip as canonical v1 JSON,
    /// or filesystem errors.
    pub fn write(&self, project: &Path, previous: Option<&Self>) -> io::Result<()> {
        self.write_lock(project, previous, false)
    }

    /// Compare and swap as in [`Self::write`], also accepting a lost comparison
    /// if a fresh read finds these exact canonical bytes already published.
    ///
    /// # Errors
    /// Fails if the current lock differs after a lost comparison or if lock
    /// validation or a filesystem operation fails.
    pub fn write_or_require_locked(
        &self,
        project: &Path,
        previous: Option<&Self>,
    ) -> io::Result<()> {
        self.write_lock(project, previous, true)
    }

    fn write_lock(
        &self,
        project: &Path,
        previous: Option<&Self>,
        accept_identical: bool,
    ) -> io::Result<()> {
        let bytes = self.validated_bytes()?;
        let dir = directory(project, false)?;
        dir.lock()?;
        let _lock = UnlockOnDrop(&dir);
        require_no_edit(&dir)?;
        Self::write_guarded(&dir, &bytes, previous, accept_identical)
    }

    pub(super) fn validated_bytes(&self) -> io::Result<Vec<u8>> {
        let bytes = self.encode()?;
        drop(Self::decode(&bytes)?);
        Ok(bytes)
    }

    // Caller holds the exclusive directory lock and has checked for pending edits.
    pub(super) fn write_guarded(
        dir: &std::fs::File,
        bytes: &[u8],
        previous: Option<&Self>,
        accept_identical: bool,
    ) -> io::Result<()> {
        let parent = anchored(dir);
        let path = parent.join(NAME);
        let comparison = match (previous, read_bytes(&path)) {
            (Some(old), Ok(current)) => check_bytes(&old.encode()?, &current),
            (None, Err(error)) if error.kind() == ErrorKind::NotFound => Ok(()),
            (_, Err(error)) => return Err(error),
            (None, Ok(_)) => Err(Error::new(ErrorKind::AlreadyExists, "lock exists")),
        };
        if let Err(conflict) = comparison {
            return if accept_identical {
                // The proposed bytes have already passed canonical validation.
                check_bytes(bytes, &read_bytes(&path)?)
            } else {
                Err(conflict)
            };
        }
        let mut staged = NamedTempFile::new_in(parent)?;
        staged.write_all(bytes)?;
        publish(dir, staged, &path)
    }

    /// Read `rusty-smithy.lock` from the project directory without changing it.
    ///
    /// # Errors
    /// Requires canonical v1 JSON (including nested key order and final LF).
    /// Re-encoding rejects duplicate keys and fields silently discarded by a pin.
    pub fn load(project: &Path) -> io::Result<Self> {
        let dir = directory(project, false)?;
        dir.lock_shared()?;
        let _lock = UnlockOnDrop(&dir);
        Self::load_guarded(&dir)
    }

    pub(super) fn load_guarded(dir: &std::fs::File) -> io::Result<Self> {
        require_no_edit(dir)?;
        Self::decode(&read_bytes(&anchored(dir).join(NAME))?)
    }
}

#[cfg(test)]
mod tests;
