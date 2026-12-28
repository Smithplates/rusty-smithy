use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs::{File, Metadata};
use std::io::{self, Error, ErrorKind, Read};
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::{AtFlags, CWD, FileType, Mode, OFlags, open, openat, readlinkat, statat};
use rustix::io::Errno;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest as _, Sha256};

use crate::lock::{MAX_BYTES, NAME, check_size};
use crate::storage::{UnlockOnDrop, anchored, directory, regular_file_at};
use crate::{Digest, Lock};

mod journal;

pub(super) use journal::require_no_edit;
use journal::{Journal, read_access_acl};

#[cfg(test)]
fn read_config_sources(paths: &[PathBuf]) -> Result<Vec<String>, String> {
    with_config_sources(paths, |sources| {
        sources
            .map(|(path, text)| text.map_err(|error| format!("{}: {error}", path.display())))
            .collect()
    })
}

/// Consume config sources lazily in caller order under shared edit locks.
///
/// Named regular files and their resolved symlink targets are bound to their
/// parent directories before the callback runs. The callback must not reacquire
/// locks on those directories. Streams are opened lazily and checked against
/// their pinned identities.
///
/// # Errors
/// Fails if a directory cannot be locked or the callback returns an error.
/// Input resolution and read errors are returned as iterator items.
pub fn with_config_sources<'a, T>(
    paths: &'a [PathBuf],
    consume: impl FnOnce(&mut dyn Iterator<Item = (&'a Path, io::Result<String>)>) -> Result<T, String>,
) -> Result<T, String> {
    ConfigSources::resolve(paths).with_sources(None, |_, sources| consume(sources))
}

impl<T: Serialize + DeserializeOwned> Lock<T> {
    /// Read the project lock and consume ordered config sources under one set
    /// of shared directory locks, including the project even for streamed input.
    /// The callback must not reacquire these locks. The returned snapshot
    /// releases the locks before resolution and rechecks named inputs on publish.
    ///
    /// # Errors
    /// Fails on directory locking or callback errors. The callback receives the
    /// result of the lock read (including a missing lock) before reading sources.
    pub fn load_with_config_sources<'a, R>(
        project: &'a Path,
        paths: &'a [PathBuf],
        consume: impl FnOnce(
            io::Result<Self>,
            &mut dyn Iterator<Item = (&'a Path, io::Result<String>)>,
        ) -> Result<R, String>,
    ) -> Result<(R, FetchSnapshot<'a>), String> {
        let mut configs = ConfigSources::resolve(paths);
        let dir = directory(project, false)
            .and_then(|dir| remember_directory(dir, &mut configs.directories));
        let project_id = dir.as_ref().ok().copied();
        let mut named = Vec::new();
        let result = configs.with_sources(Some(&mut named), |directories, sources| {
            let previous = dir.and_then(|id| Self::load_guarded(&directories[&id]));
            consume(previous, sources)
        })?;
        let snapshot = FetchSnapshot {
            project,
            project_id: project_id.ok_or("missing project directory")?,
            directories: configs.directories,
            named,
        };
        Ok((result, snapshot))
    }
}

/// Named config inputs read alongside a project lock. Streams are consumed once.
#[derive(Debug)]
pub struct FetchSnapshot<'a> {
    project: &'a Path,
    project_id: Identity,
    directories: BTreeMap<Identity, File>,
    named: Vec<NamedConfig<'a>>,
}

#[derive(Debug)]
struct NamedConfig<'a> {
    path: &'a Path,
    alias_directory: Option<Identity>,
    target: Target,
    identity: Identity,
    digest: Digest,
}

impl FetchSnapshot<'_> {
    /// Publish with the same comparison as [`Lock::write_or_require_locked`]
    /// while holding the project and config directory locks together.
    ///
    /// # Errors
    /// Fails on changed inputs, pending edits, lock conflicts or storage errors.
    pub fn publish<T: Serialize + DeserializeOwned>(
        self,
        next: &Lock<T>,
        previous: Option<&Lock<T>>,
    ) -> io::Result<()> {
        let bytes = next.validated_bytes()?;
        let _locks = lock_directories(self.directories.values(), true)?;
        for dir in self.directories.values() {
            require_no_edit(dir)?;
        }
        if Identity::from(&directory(self.project, false)?.metadata()?) != self.project_id {
            return Err(stale());
        }
        for config in self.named {
            // Check the original spelling, including links, before reading the
            // pinned target. Never open a replacement stream for reading.
            let source = resolve_config_source(config.path, &mut BTreeMap::new())?;
            if source.alias_directory != config.alias_directory
                || !matches!(source.input, ConfigInput::Named(target) if target == config.target)
            {
                return Err(stale());
            }
            let dir = &self.directories[&config.target.directory];
            let file = regular_file_at(dir, &config.target.name)?;
            if Identity::from(&file.metadata()?) != config.identity
                || Digest(Sha256::digest(io::read_to_string(file)?).into()) != config.digest
            {
                return Err(stale());
            }
        }
        Lock::write_guarded(&self.directories[&self.project_id], &bytes, previous, true)
    }
}

struct ConfigSources<'a> {
    sources: Vec<(&'a Path, io::Result<ConfigSource>)>,
    directories: BTreeMap<Identity, File>,
}

struct ConfigSource {
    alias_directory: Option<Identity>,
    input: ConfigInput,
}

enum ConfigInput {
    Named(Target),
    Stream(File),
    Unlinked(File),
}

impl<'a> ConfigSources<'a> {
    fn resolve(paths: &'a [PathBuf]) -> Self {
        let mut directories = BTreeMap::new();
        let sources = paths
            .iter()
            .map(|path| {
                (
                    path.as_path(),
                    resolve_config_source(path, &mut directories),
                )
            })
            .collect();
        Self {
            sources,
            directories,
        }
    }

    fn with_sources<T>(
        &mut self,
        mut capture: Option<&mut Vec<NamedConfig<'a>>>,
        consume: impl FnOnce(
            &BTreeMap<Identity, File>,
            &mut dyn Iterator<Item = (&'a Path, io::Result<String>)>,
        ) -> Result<T, String>,
    ) -> Result<T, String> {
        let Self {
            sources,
            directories,
        } = self;
        let _locks =
            lock_directories(directories.values(), false).map_err(|error| error.to_string())?;
        let mut sources = sources.drain(..).map(|(path, source)| {
            (
                path,
                source.and_then(|source| {
                    Self::read_source(directories, path, source, capture.as_deref_mut())
                }),
            )
        });
        consume(directories, &mut sources)
    }

    fn read_source(
        directories: &BTreeMap<Identity, File>,
        path: &'a Path,
        source: ConfigSource,
        capture: Option<&mut Vec<NamedConfig<'a>>>,
    ) -> io::Result<String> {
        if let Some(alias) = source.alias_directory {
            require_no_edit(&directories[&alias])?;
        }
        let flags = OFlags::RDONLY | OFlags::CLOEXEC | OFlags::NOCTTY;
        let file = match &source.input {
            ConfigInput::Named(target) => {
                let dir = &directories[&target.directory];
                require_no_edit(dir)?;
                regular_file_at(dir, &target.name)?
            }
            ConfigInput::Stream(descriptor) => {
                let file = File::from(open(path, flags, Mode::empty())?);
                if Identity::from(&file.metadata()?) != Identity::from(&descriptor.metadata()?) {
                    return Err(stale());
                }
                file
            }
            ConfigInput::Unlinked(descriptor) => {
                let file = File::from(open(anchored(descriptor), flags, Mode::empty())?);
                if file.metadata()?.nlink() != 0 {
                    return Err(stale());
                }
                file
            }
        };
        let text = io::read_to_string(&file)?;
        if let (Some(named), ConfigInput::Named(target)) = (capture, source.input) {
            named.push(NamedConfig {
                path,
                alias_directory: source.alias_directory,
                target,
                identity: Identity::from(&file.metadata()?),
                digest: Digest(Sha256::digest(&text).into()),
            });
        }
        Ok(text)
    }
}

fn resolve_config_source(
    path: &Path,
    directories: &mut BTreeMap<Identity, File>,
) -> io::Result<ConfigSource> {
    let metadata = path.metadata()?;
    let expected = Identity::from(&metadata);
    let flags = OFlags::PATH | OFlags::CLOEXEC;
    if !metadata.is_file() {
        let descriptor = File::from(open(path, flags, Mode::empty())?);
        let actual = descriptor.metadata()?;
        if actual.is_file() || Identity::from(&actual) != expected {
            return Err(stale());
        }
        return Ok(ConfigSource {
            alias_directory: None,
            input: ConfigInput::Stream(descriptor),
        });
    }
    let (parent, name) = open_config_parent(CWD, path, OFlags::empty())?;
    let input = remember_config_parent(parent, name, directories)?;
    let dir = &directories[&input.directory];
    let entry = statat(dir, &input.name, AtFlags::SYMLINK_NOFOLLOW)?;
    if FileType::from_raw_mode(entry.st_mode) != FileType::Symlink {
        return Ok(ConfigSource {
            alias_directory: None,
            input: ConfigInput::Named(input),
        });
    }
    let resolved = if metadata.nlink() == 0 {
        // A procfs link to an unlinked regular file has no target basename.
        let descriptor = File::from(openat(dir, &input.name, flags, Mode::empty())?);
        let actual = descriptor.metadata()?;
        if actual.nlink() != 0 || Identity::from(&actual) != expected {
            return Err(stale());
        }
        ConfigInput::Unlinked(descriptor)
    } else {
        let (parent, name) = resolve_config_link(dir, &input.name, expected)?;
        ConfigInput::Named(remember_config_parent(parent, &name, directories)?)
    };
    Ok(ConfigSource {
        alias_directory: Some(input.directory),
        input: resolved,
    })
}

// Resolve each terminal link from its pinned parent. Only the input and final
// target parents need readable descriptors for locks.
fn resolve_config_link(
    dir: &File,
    name: &OsStr,
    expected: Identity,
) -> io::Result<(File, OsString)> {
    let mut parent = dir.try_clone()?;
    let mut link = readlinkat(&parent, name, Vec::new())?;
    for _ in 0..40 {
        let path = Path::new(OsStr::from_bytes(link.to_bytes()));
        let (next, name) = open_config_parent(&parent, path, OFlags::PATH)?;
        let entry = statat(&next, name, AtFlags::SYMLINK_NOFOLLOW)?;
        if FileType::from_raw_mode(entry.st_mode) != FileType::Symlink {
            if entry.st_dev != expected.device || entry.st_ino != expected.inode {
                return Err(stale());
            }
            let flags = OFlags::DIRECTORY | OFlags::CLOEXEC;
            return Ok((
                openat(&next, ".", flags, Mode::empty())?.into(),
                name.into(),
            ));
        }
        link = readlinkat(&next, name, Vec::new())?;
        parent = next;
    }
    Err(Errno::LOOP.into())
}

fn open_config_parent(dir: impl AsFd, path: &Path, flags: OFlags) -> io::Result<(File, &OsStr)> {
    let name = path
        .file_name()
        .ok_or_else(|| Error::new(ErrorKind::InvalidInput, "expected a config filename"))?;
    let parent = path.parent().filter(|path| !path.as_os_str().is_empty());
    let flags = flags | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let parent = File::from(openat(
        dir,
        parent.unwrap_or_else(|| Path::new(".")),
        flags,
        Mode::empty(),
    )?);
    Ok((parent, name))
}

fn remember_config_parent(
    parent: File,
    name: &OsStr,
    directories: &mut BTreeMap<Identity, File>,
) -> io::Result<Target> {
    Ok(Target {
        directory: remember_directory(parent, directories)?,
        name: name.into(),
    })
}

fn remember_directory(
    dir: File,
    directories: &mut BTreeMap<Identity, File>,
) -> io::Result<Identity> {
    let id = Identity::from(&dir.metadata()?);
    let _ = directories.entry(id).or_insert(dir);
    Ok(id)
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
        let next = lock.validated_bytes().map_err(storage_error)?;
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
    /// Preserves subsequent edits in a separate config directory once unmarked.
    ///
    /// # Errors
    /// Fails if the journal, paths or protected files no longer match the recorded edit,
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
    let mut file = match regular_file_at(dir, name) {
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
