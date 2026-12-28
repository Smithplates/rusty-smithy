use std::collections::BTreeSet;
use std::fs::{self, Metadata};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

pub(super) fn check_name(name: &str) -> Result<(), String> {
    if rusty_smithy_build_config::is_name(name) {
        Ok(())
    } else {
        Err(format!("invalid build name `{name}`"))
    }
}

/// Whether a single output component avoids nonportable characters and Windows device names.
#[must_use]
pub fn is_portable_output_name(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or_default().trim_end();
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !name.chars().any(char::is_control)
        && !rusty_smithy_build_config::is_github_device_name(stem)
        // Staged files can also use Unicode, unlike the registry's ASCII IDs.
        && !stem.strip_suffix(['¹', '²', '³']).is_some_and(|port| {
            port.eq_ignore_ascii_case("com") || port.eq_ignore_ascii_case("lpt")
        })
}

/// Compare output components without case or trailing Win32 dots and spaces.
#[must_use]
pub fn output_name_key(name: &str) -> String {
    name.trim_end_matches(['.', ' ']).to_lowercase()
}

/// Whether metadata from a non-following lookup describes a plain directory.
#[must_use]
pub fn is_output_directory(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false; // Reparse point, including directory junctions.
        }
    }
    metadata.is_dir()
}

/// Check an absolute output path from the root down and resolve its `..` components.
///
/// # Errors
/// Rejects existing non-directories, links and lookup failures. Missing directories are allowed.
pub fn check_output_directory_path(path: &Path) -> io::Result<PathBuf> {
    let mut directory = PathBuf::new();
    for component in path.components() {
        if component == Component::ParentDir {
            // Resolve this even if the preceding directory has yet to be created.
            let _ = directory.pop();
            continue;
        }
        directory.push(component);
        if !matches!(component, Component::RootDir | Component::Normal(_)) {
            continue;
        }
        match directory.symlink_metadata() {
            Ok(metadata) if is_output_directory(&metadata) => {}
            Ok(_) => {
                return Err(io::Error::other(format!(
                    "output collision or link: {}",
                    directory.display()
                )));
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    Ok(directory)
}

/// Check a directory for sibling spellings that collide with the requested output names.
///
/// The lookup takes a normalized key and returns the requested spelling, if any.
/// The caller must check the directory path for links before scanning it.
///
/// # Errors
/// Returns collisions and directory read failures. A missing directory has no siblings.
pub fn check_output_name_collisions<'a>(
    path: &Path,
    name_for_key: impl Fn(&str) -> Option<&'a str>,
) -> io::Result<()> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let existing = entry?.file_name();
        if let Some(existing) = existing.to_str()
            && let Some(name) = name_for_key(&output_name_key(existing))
            && name != existing
        {
            return Err(io::Error::other(format!(
                "output collision: {} conflicts with existing `{existing}`",
                path.join(name).display()
            )));
        }
    }
    Ok(())
}

/// A plugin's output directory and the files written through this API.
#[derive(Debug)]
pub struct FileManifest {
    base: PathBuf,
    files: BTreeSet<PathBuf>,
}

fn create_directory(path: &Path) -> Result<(), String> {
    if let Ok(metadata) = path.symlink_metadata() {
        if metadata.is_dir() {
            return Ok(());
        }
        if metadata.is_symlink() {
            return Err(format!("refusing symlink in output: {}", path.display()));
        }
    }
    fs::create_dir_all(path).map_err(|e| format!("{}: {e}", path.display()))
}

impl FileManifest {
    pub(super) fn new(output: &Path, projection: &str, artifact: &str) -> Result<Self, String> {
        // Check each prefix before descending; checking only the full path
        // would let create_dir_all follow a symlink in an ancestor.
        let mut prefix = PathBuf::new();
        for component in output.components() {
            prefix.push(component);
            if matches!(component, Component::Normal(_)) {
                create_directory(&prefix)?;
            }
        }
        let directory = output.join(projection);
        create_directory(&directory)?;
        let base = directory.join(artifact);
        if base.is_symlink() {
            return Err(format!("refusing symlink in output: {}", base.display()));
        }
        Ok(Self {
            base,
            files: BTreeSet::new(),
        })
    }

    /// Absolute directory for this artifact.
    #[must_use]
    pub fn base_dir(&self) -> &Path {
        &self.base
    }

    /// Files written by this manifest in the current build.
    #[must_use]
    pub fn files(&self) -> &BTreeSet<PathBuf> {
        &self.files
    }

    pub(super) fn into_files(self) -> BTreeSet<PathBuf> {
        self.files
    }

    /// Record a file written by an external provider, relative to this manifest.
    ///
    /// # Errors
    /// Rejects paths outside the manifest directory.
    pub fn add_file(&mut self, path: &Path) -> Result<(), String> {
        check_relative(path)?;
        let _ = self.files.insert(self.base.join(path));
        Ok(())
    }

    /// Write a relative file, creating its parent directories.
    ///
    /// # Errors
    /// Rejects absolute paths, parent traversal, symlinks and I/O failures.
    pub fn write(
        &mut self,
        path: impl AsRef<Path>,
        contents: impl AsRef<[u8]>,
    ) -> Result<(), String> {
        let path = path.as_ref();
        check_relative(path)?;
        let mut target = self.base.clone();
        for part in path.components() {
            create_directory(&target)?;
            target.push(part);
        }
        if target.is_symlink() {
            return Err(format!("refusing symlink in output: {}", target.display()));
        }
        let parent = target.parent().ok_or("missing artifact directory")?;
        let error = |e: io::Error| format!("{}: {e}", target.display());
        let mut file = tempfile::NamedTempFile::new_in(parent).map_err(error)?;
        file.write_all(contents.as_ref()).map_err(error)?;
        drop(file.persist(&target).map_err(|e| error(e.error))?);
        let _ = self.files.insert(target);
        Ok(())
    }
}

fn check_relative(path: &Path) -> Result<(), String> {
    if path.as_os_str().is_empty()
        || path
            .components()
            .any(|c| !matches!(c, Component::Normal(_)))
    {
        return Err(format!("invalid artifact path: {}", path.display()));
    }
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::FileManifest;

    #[test]
    fn rejects_symlink_parent_of_missing_output() {
        let root = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let linked_parent = root.path().canonicalize().unwrap().join("linked-parent");
        std::os::unix::fs::symlink(destination.path(), &linked_parent).unwrap();

        let error = FileManifest::new(&linked_parent.join("out"), "source", "model").unwrap_err();
        assert_eq!(
            error,
            format!("refusing symlink in output: {}", linked_parent.display())
        );
        assert!(!destination.path().join("out").exists());
    }
}
