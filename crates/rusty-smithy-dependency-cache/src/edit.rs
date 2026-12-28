use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{File, Metadata};
use std::io::{self, Error, ErrorKind, Read};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, Mode, OFlags, open, statat};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest as _, Sha256};

use crate::lock::{MAX_BYTES, NAME, check_size};
use crate::storage::{UnlockOnDrop, anchored, directory, regular_file};
use crate::{Digest, Lock};

mod journal;

pub(super) use journal::require_no_edit;
use journal::{Journal, read_access_acl};

/// Read config text in caller order under shared edit locks.
///
/// For regular files, the input path's parent and any named symlink target's
/// parent are locked. They need read and search permission; their ancestors
/// need only search permission.
///
/// # Errors
/// Fails if an input cannot be statted, a required directory cannot be opened,
/// locked or checked, an edit is pending, or the input cannot be read as UTF-8.
pub fn read_config_sources(paths: &[PathBuf]) -> Result<Vec<String>, String> {
    ConfigSources::resolve(paths)?.read()
}

struct ConfigSources<'a> {
    sources: Vec<(&'a Path, ConfigSource)>,
    directories: BTreeMap<Identity, File>,
}

enum ConfigSource {
    Named(Target),
    Descriptor(File),
}

impl<'a> ConfigSources<'a> {
    fn resolve(paths: &'a [PathBuf]) -> Result<Self, String> {
        let mut directories = BTreeMap::new();
        let sources = paths
            .iter()
            .map(|path| {
                let source = resolve_config_source(path, &mut directories)
                    .map_err(|error| format!("{}: {error}", path.display()))?;
                Ok((path.as_path(), source))
            })
            .collect::<Result<_, String>>()?;
        Ok(Self {
            sources,
            directories,
        })
    }

    fn lock(&self) -> io::Result<Vec<UnlockOnDrop<'_>>> {
        let locks = lock_directories(self.directories.values(), false)?;
        for dir in self.directories.values() {
            require_no_edit(dir)?;
        }
        Ok(locks)
    }

    fn read(&self) -> Result<Vec<String>, String> {
        let _locks = self.lock().map_err(|error| error.to_string())?;
        self.sources
            .iter()
            .map(|(path, source)| {
                self.read_source(source)
                    .map_err(|error| format!("{}: {error}", path.display()))
            })
            .collect()
    }

    fn read_source(&self, source: &ConfigSource) -> io::Result<String> {
        let mut file = match source {
            ConfigSource::Named(target) => {
                regular_file(&anchored(&self.directories[&target.directory]).join(&target.name))?
            }
            ConfigSource::Descriptor(descriptor) => {
                // Reopen the pinned stream in blocking mode without resolving its input path again.
                let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOCTTY;
                let file = File::from(open(anchored(descriptor), flags, Mode::empty())?);
                let metadata = file.metadata()?;
                if metadata.is_file() && metadata.nlink() != 0 {
                    return Err(stale());
                }
                file
            }
        };
        let mut text = String::new();
        let _ = file.read_to_string(&mut text)?;
        Ok(text)
    }
}

fn resolve_config_source(
    path: &Path,
    directories: &mut BTreeMap<Identity, File>,
) -> io::Result<ConfigSource> {
    let metadata = path.metadata()?;
    let flags = OFlags::PATH | OFlags::CLOEXEC;
    if !metadata.is_file() {
        let descriptor = File::from(open(path, flags, Mode::empty())?);
        if descriptor.metadata()?.is_file() {
            return Err(stale());
        }
        return Ok(ConfigSource::Descriptor(descriptor));
    }
    let input = add_read_parent(path, directories)?;
    let dir = &directories[&input.directory];
    let entry = statat(dir, &input.name, AtFlags::SYMLINK_NOFOLLOW)?;
    if rustix::fs::FileType::from_raw_mode(entry.st_mode) != rustix::fs::FileType::Symlink {
        return Ok(ConfigSource::Named(input));
    }
    // Resolve the link from its pinned parent; open the target name only after locking.
    let path = anchored(dir).join(&input.name);
    match path.canonicalize() {
        Ok(target) => Ok(ConfigSource::Named(add_read_parent(&target, directories)?)),
        Err(error) if error.kind() == ErrorKind::NotFound && metadata.nlink() == 0 => {
            let descriptor = File::from(open(path, flags, Mode::empty())?);
            let actual = descriptor.metadata()?;
            if actual.nlink() == 0 && Identity::from(&actual) == Identity::from(&metadata) {
                Ok(ConfigSource::Descriptor(descriptor))
            } else {
                Err(error)
            }
        }
        Err(error) => Err(error),
    }
}

fn add_read_parent(path: &Path, directories: &mut BTreeMap<Identity, File>) -> io::Result<Target> {
    let name = path
        .file_name()
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "expected a config filename"))?;
    let parent = path.parent().filter(|path| !path.as_os_str().is_empty());
    let flags = OFlags::DIRECTORY | OFlags::CLOEXEC;
    let parent = File::from(open(
        parent.unwrap_or_else(|| Path::new(".")),
        flags,
        Mode::empty(),
    )?);
    let directory = Identity::from(&parent.metadata()?);
    let _ = directories.entry(directory).or_insert(parent);
    Ok(Target {
        directory,
        name: name.into(),
    })
}

fn lock_directories<'a>(
    directories: impl Iterator<Item = &'a File>,
    exclusive: bool,
) -> io::Result<Vec<UnlockOnDrop<'a>>> {
    let mut locks = Vec::with_capacity(directories.size_hint().0);
    for dir in directories {
        if exclusive {
            dir.lock()?;
        } else {
            dir.lock_shared()?;
        }
        locks.push(UnlockOnDrop(dir));
    }
    Ok(locks)
}

/// Ordered config inputs and the prior lock from one read-only preview.
pub struct EditSnapshot {
    paths: Vec<PathBuf>,
    inputs: Vec<Target>,
    configs: Vec<Vec<u8>>,
    config_stamps: Vec<Stamp>,
    lock: Option<Image>,
}

impl fmt::Debug for EditSnapshot {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EditSnapshot")
            .field("paths", &self.paths)
            .finish_non_exhaustive()
    }
}

impl EditSnapshot {
    /// Read the configs in caller order, with the lock beside the first input.
    ///
    /// # Errors
    /// Fails for missing, changing or aliased inputs, symlinks, an oversized lock,
    /// or an interrupted edit awaiting explicit recovery.
    pub fn read(paths: &[PathBuf]) -> io::Result<Self> {
        let inputs = Inputs::open(paths)?;
        let _locks = inputs.lock(false)?;
        inputs.require_no_edit()?;
        let mut seen = BTreeSet::new();
        let (configs, config_stamps) = inputs
            .configs
            .iter()
            .map(|target| inputs.read_config(target))
            .map(|result| {
                let image = result?;
                check_identity(&mut seen, &image)?;
                Ok((image.bytes, image.stamp))
            })
            .collect::<io::Result<Vec<_>>>()?
            .into_iter()
            .unzip();
        let lock = inputs.read_lock()?;
        if let Some(image) = &lock {
            check_identity(&mut seen, image)?;
        }
        inputs.check_paths(paths)?;
        Ok(Self {
            paths: paths.to_vec(),
            inputs: inputs.configs.clone(),
            configs,
            config_stamps,
            lock,
        })
    }

    /// Original config bytes in input order.
    #[must_use]
    pub fn configs(&self) -> &[Vec<u8>] {
        &self.configs
    }

    /// Original lock bytes, if present.
    #[must_use]
    pub fn lock_bytes(&self) -> Option<&[u8]> {
        self.lock.as_ref().map(|image| image.bytes.as_slice())
    }

    /// Original config permission bits in input order.
    pub fn config_modes(&self) -> impl ExactSizeIterator<Item = u32> + '_ {
        self.config_stamps.iter().map(|stamp| stamp.metadata.mode)
    }

    /// Original lock permission bits, if present.
    #[must_use]
    pub fn lock_mode(&self) -> Option<u32> {
        self.lock.as_ref().map(|image| image.stamp.metadata.mode)
    }

    /// Publish an approved config and its canonical lock as a recoverable edit.
    /// `verify` runs under the directory locks and must not reacquire them.
    ///
    /// # Errors
    /// Fails for stale inputs, invalid locks, failed verification or storage
    /// failures. Interrupted edits require explicit recovery.
    pub fn publish<T: Serialize + DeserializeOwned>(
        &self,
        destination: usize,
        staged_config: &[u8],
        lock: &Lock<T>,
        verify: impl FnOnce() -> Result<(), String>,
    ) -> Result<(), String> {
        let storage_error = |error: Error| error.to_string();
        let original = self
            .configs
            .get(destination)
            .ok_or("unknown edit destination")?;
        let next = lock.encode().map_err(storage_error)?;
        drop(Lock::<T>::decode(&next).map_err(storage_error)?);
        let inputs = Inputs::open(&self.paths).map_err(storage_error)?;
        let _locks = inputs.lock(true).map_err(storage_error)?;
        inputs.require_no_edit().map_err(storage_error)?;
        self.recheck(&inputs).map_err(storage_error)?;
        verify()?;
        self.recheck(&inputs).map_err(storage_error)?;
        if original == staged_config {
            return Ok(());
        }
        Journal::begin(&inputs, self, destination, staged_config, &next)
            .map_err(storage_error)?
            .publish(&inputs, self)
            .map_err(storage_error)
    }

    /// Recover an interrupted edit using its original ordered config paths.
    /// Rolls back edits interrupted before commit and finishes committed cleanup.
    ///
    /// # Errors
    /// Fails if the journal, paths or files no longer match the recorded edit,
    /// or if a filesystem operation fails.
    pub fn recover(paths: &[PathBuf]) -> io::Result<()> {
        let inputs = Inputs::open(paths)?;
        let _locks = inputs.lock(true)?;
        inputs.check_paths(paths)?;
        Journal::recover(&inputs)
    }

    fn recheck(&self, inputs: &Inputs) -> io::Result<()> {
        if self.inputs != inputs.configs {
            return Err(stale());
        }
        inputs.check_paths(&self.paths)?;
        for index in 0..self.inputs.len() {
            self.check_config(inputs, index)?;
        }
        if inputs.read_lock()? != self.lock {
            return Err(stale());
        }
        Ok(())
    }

    fn check_config(&self, inputs: &Inputs, index: usize) -> io::Result<()> {
        let image = inputs.read_config(&self.inputs[index])?;
        if image.stamp != self.config_stamps[index] || image.bytes != self.configs[index] {
            return Err(stale());
        }
        Ok(())
    }
}

fn stale() -> Error {
    Error::new(ErrorKind::InvalidData, "stale edit inputs")
}

fn check_identity(seen: &mut BTreeSet<Identity>, image: &Image) -> io::Result<()> {
    if !seen.insert(image.stamp.metadata.identity) {
        return Err(Error::new(ErrorKind::InvalidData, "aliased edit file"));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
struct Identity {
    device: u64,
    inode: u64,
}

impl From<&Metadata> for Identity {
    fn from(metadata: &Metadata) -> Self {
        Self {
            device: metadata.dev(),
            inode: metadata.ino(),
        }
    }
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
struct Target {
    directory: Identity,
    name: OsString,
}

struct Inputs {
    configs: Vec<Target>,
    directories: BTreeMap<Identity, File>,
    lock: Target,
}

impl Inputs {
    fn open(paths: &[PathBuf]) -> io::Result<Self> {
        let mut directories = BTreeMap::new();
        let mut configs = Vec::with_capacity(paths.len());
        let mut seen = BTreeSet::new();
        for path in paths {
            let (target, dir) = Self::open_parent(path)?;
            if journal::is_reserved(&target.name) || !seen.insert(target.clone()) {
                return Err(Error::new(
                    ErrorKind::InvalidInput,
                    "reserved or aliased config path",
                ));
            }
            let _ = directories.entry(target.directory).or_insert(dir);
            configs.push(target);
        }
        let first = configs
            .first()
            .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "no config inputs"))?;
        let lock = Target {
            directory: first.directory,
            name: NAME.into(),
        };
        Ok(Self {
            configs,
            directories,
            lock,
        })
    }

    fn open_parent(path: &Path) -> io::Result<(Target, File)> {
        let spelling = path.as_os_str().as_encoded_bytes();
        if spelling.ends_with(b"/") || spelling.ends_with(b"/.") {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "expected a config filename without trailing directory syntax",
            ));
        }
        let name = path
            .file_name()
            .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "expected a config filename"))?;
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let dir = directory(parent, false)?;
        let target = Target {
            directory: Identity::from(&dir.metadata()?),
            name: name.into(),
        };
        Ok((target, dir))
    }

    fn lock(&self, exclusive: bool) -> io::Result<Vec<UnlockOnDrop<'_>>> {
        lock_directories(self.directories.values(), exclusive)
    }

    fn require_no_edit(&self) -> io::Result<()> {
        for dir in self.directories.values() {
            require_no_edit(dir)?;
        }
        Ok(())
    }

    fn check_paths(&self, paths: &[PathBuf]) -> io::Result<()> {
        for (path, expected) in paths.iter().zip(&self.configs) {
            if Self::open_parent(path)?.0 != *expected {
                return Err(stale());
            }
        }
        Ok(())
    }

    fn first_dir(&self) -> &File {
        self.dir(&self.lock)
    }

    fn dir(&self, target: &Target) -> &File {
        &self.directories[&target.directory]
    }

    fn read_config(&self, target: &Target) -> io::Result<Image> {
        read_file(self.dir(target), &target.name, None)?
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "config input is missing"))
    }

    fn read_lock(&self) -> io::Result<Option<Image>> {
        let result = read_file(self.first_dir(), &self.lock.name, Some(MAX_BYTES))?;
        if let Some(image) = &result {
            check_size(&image.bytes)?;
        }
        Ok(result)
    }
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct FileMetadata {
    identity: Identity,
    mode: u32,
    uid: u32,
    gid: u32,
    size: u64,
    modified: (i64, i64),
}

#[derive(Debug, Eq, PartialEq)]
struct Stamp {
    metadata: FileMetadata,
    changed: (i64, i64),
    access_acl: Option<Vec<u8>>,
}

impl Stamp {
    fn read(file: &File) -> io::Result<Self> {
        let metadata = file.metadata()?;
        if metadata.nlink() != 1 {
            return Err(Error::new(ErrorKind::InvalidData, "aliased edit file"));
        }
        Ok(Self {
            metadata: FileMetadata {
                identity: Identity::from(&metadata),
                mode: metadata.mode() & 0o7777,
                uid: metadata.uid(),
                gid: metadata.gid(),
                size: metadata.size(),
                modified: (metadata.mtime(), metadata.mtime_nsec()),
            },
            changed: (metadata.ctime(), metadata.ctime_nsec()),
            access_acl: read_access_acl(file)?,
        })
    }
}

#[derive(Eq, PartialEq)]
struct Image {
    bytes: Vec<u8>,
    stamp: Stamp,
}

fn read_file(dir: &File, name: &OsStr, limit: Option<usize>) -> io::Result<Option<Image>> {
    let mut file = match regular_file(&anchored(dir).join(name)) {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let stamp = Stamp::read(&file)?;
    let mut bytes = Vec::new();
    let _ = match limit {
        Some(max) => (&mut file).take(max as u64 + 1).read_to_end(&mut bytes)?,
        None => file.read_to_end(&mut bytes)?,
    };
    let entry = statat(dir, name, AtFlags::SYMLINK_NOFOLLOW)?;
    if Stamp::read(&file)? != stamp
        || entry.st_ino != stamp.metadata.identity.inode
        || entry.st_dev != stamp.metadata.identity.device
        || entry.st_nlink != 1
    {
        return Err(stale());
    }
    Ok(Some(Image { bytes, stamp }))
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
struct Fingerprint {
    metadata: FileMetadata,
    digest: Digest,
    access_acl: Option<Digest>,
}

impl Fingerprint {
    fn new(bytes: &[u8], stamp: &Stamp) -> Self {
        Self {
            metadata: stamp.metadata.clone(),
            digest: Digest(Sha256::digest(bytes).into()),
            access_acl: stamp
                .access_acl
                .as_deref()
                .map(|acl| Digest(Sha256::digest(acl).into())),
        }
    }

    fn read(dir: &File, name: &OsStr, limit: Option<usize>) -> io::Result<Option<Self>> {
        Ok(read_file(dir, name, limit)?.map(|image| Self::new(&image.bytes, &image.stamp)))
    }
}

#[cfg(test)]
mod tests;
