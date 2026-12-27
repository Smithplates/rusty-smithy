use std::collections::BTreeSet;
use std::fs;
use std::io::Write;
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
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !name.is_empty()
        && !name.ends_with(['.', ' '])
        && !name.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        && !name.chars().any(char::is_control)
        && !matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        && !matches!(
            stem.strip_suffix(|digit| matches!(digit, '1'..='9' | '¹' | '²' | '³')),
            Some("COM" | "LPT")
        )
}

/// Compare output components without case or trailing Win32 dots and spaces.
#[must_use]
pub fn output_name_key(name: &str) -> String {
    name.trim_end_matches(['.', ' ']).to_lowercase()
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
        let error = |e: std::io::Error| format!("{}: {e}", target.display());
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
