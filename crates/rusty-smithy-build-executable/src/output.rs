use std::collections::BTreeMap;
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use rusty_smithy_build::{
    check_output_directory_path, check_output_name_collisions, is_output_directory,
    is_portable_output_name, output_name_key,
};

const MAX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 16_384;
const MAX_PROVIDER_DEPTH: usize = 128;

pub(super) type Files = BTreeMap<PathBuf, Vec<u8>>;

/// Share one limit across the whole set of provider inputs to Smithplates.
#[derive(Default)]
pub(super) struct Budget {
    bytes: u64,
    entries: usize,
}

impl Budget {
    pub(super) fn count_entry(&mut self) -> io::Result<()> {
        self.entries += 1;
        if self.entries > MAX_ENTRIES {
            return Err(io::Error::other("too many staged entries"));
        }
        Ok(())
    }

    fn read(&mut self, path: &Path, metadata: &Metadata) -> io::Result<Vec<u8>> {
        check_file(path, metadata)?;
        let remaining = MAX_BYTES - self.bytes;
        let too_large = || io::Error::other("staged output exceeds 128 MiB");
        if metadata.len() > remaining {
            return Err(too_large());
        }
        let mut bytes = Vec::new();
        let _ = fs::File::open(path)?
            .take(remaining + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > remaining {
            return Err(too_large());
        }
        self.bytes += bytes.len() as u64;
        Ok(bytes)
    }
}

fn check_file(path: &Path, metadata: &Metadata) -> io::Result<()> {
    let invalid = || {
        io::Error::other(format!(
            "output collision, link or special file: {}",
            path.display()
        ))
    };
    if !metadata.is_file() {
        return Err(invalid());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.nlink() != 1 {
            return Err(invalid());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return Err(invalid());
        }
        let file = fs::File::open(path)?;
        if winapi_util::file::information(&file)?.number_of_links() != 1 {
            return Err(invalid());
        }
    }
    #[cfg(any(unix, windows))]
    {
        Ok(())
    }
    #[cfg(not(any(unix, windows)))]
    Err(io::Error::other(format!(
        "cannot check links: {}",
        path.display()
    )))
}

pub(super) fn destination_exists(path: &Path, directory: bool) -> io::Result<bool> {
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if !directory {
        check_file(path, &metadata)?;
    } else if !is_output_directory(&metadata) {
        return Err(io::Error::other(format!(
            "output collision or link: {}",
            path.display()
        )));
    }
    Ok(true)
}

fn check_base(base: &Path) -> io::Result<PathBuf> {
    let base = check_output_directory_path(base)?;
    // Check the artifact and projection names as well as the staged paths below them.
    for directory in base.ancestors().take(2) {
        if let Some(parent) = directory.parent()
            && let Some(name) = directory.file_name().and_then(|name| name.to_str())
        {
            let key = output_name_key(name);
            check_output_name_collisions(parent, |existing| (existing == key).then_some(name))?;
        }
    }
    Ok(base)
}

fn check_stage(stage: &Path, settings: Option<&Path>) -> io::Result<()> {
    let private = stage
        .parent()
        .ok_or_else(|| io::Error::other("missing staging parent"))?;
    let _ = destination_exists(private, true)?;
    for entry in fs::read_dir(private)? {
        let path = entry?.path();
        if path != stage && Some(path.as_path()) != settings {
            return Err(io::Error::other(format!(
                "output outside staging directory: {}",
                path.display()
            )));
        }
    }
    if !is_output_directory(&stage.symlink_metadata()?) {
        return Err(io::Error::other("invalid staging directory or link"));
    }
    Ok(())
}

/// Recheck roots after exit. Only the final invocation has a public destination.
pub(super) fn collect(
    stage: &Path,
    settings: Option<&Path>,
    destination: Option<&Path>,
    budget: &mut Budget,
) -> io::Result<Files> {
    check_stage(stage, settings)?;
    let base = destination.map(check_base).transpose()?;
    let mut files = BTreeMap::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(directory) = pending.pop() {
        let mut names = BTreeMap::new();
        for entry in fs::read_dir(stage.join(&directory))? {
            let entry = entry?;
            budget.count_entry()?;
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| io::Error::other("non-UTF-8 output path"))?;
            if !is_portable_output_name(&name) {
                return Err(io::Error::other(format!("invalid output path: {name}")));
            }
            let relative = directory.join(&name);
            if let Some(previous) = names.insert(output_name_key(&name), name) {
                return Err(io::Error::other(format!("output collision: {previous}")));
            }
            let metadata = entry.metadata()?;
            let is_directory = is_output_directory(&metadata);
            if let Some(base) = &base {
                let _ = destination_exists(&base.join(&relative), is_directory)?;
            }
            if is_directory {
                // Match the depth limit of the Smithplates staged file reader.
                if base.is_none() && relative.components().count() > MAX_PROVIDER_DEPTH {
                    return Err(io::Error::other("provider directory nesting exceeds 128"));
                }
                pending.push(relative);
            } else {
                let bytes = budget.read(&entry.path(), &metadata)?;
                drop(files.insert(relative, bytes));
            }
        }
        if let Some(base) = &base
            && !names.is_empty()
        {
            check_output_name_collisions(&base.join(directory), |key| {
                names.get(key).map(String::as_str)
            })?;
        }
    }
    Ok(files)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{Budget, MAX_BYTES, MAX_ENTRIES, collect};
    use test_case::test_case;

    #[test_case(MAX_BYTES - 1, 0, "128 MiB"; "total file data")]
    #[test_case(0, MAX_ENTRIES - 1, "too many staged entries"; "total entries")]
    fn applies_remaining_budget_across_trees(bytes: u64, entries: usize, expected: &str) {
        let mut budget = Budget { bytes, entries };
        let tree = || {
            let scratch = tempfile::tempdir().unwrap();
            let stage = scratch.path().join("output");
            fs::create_dir(&stage).unwrap();
            fs::write(stage.join("file"), b"x").unwrap();
            scratch
        };
        let first = tree();
        let second = tree();
        let files = collect(&first.path().join("output"), None, None, &mut budget).unwrap();
        assert_eq!(files.len(), 1);
        let error = collect(&second.path().join("output"), None, None, &mut budget).unwrap_err();
        assert!(error.to_string().contains(expected), "{error}");
    }
}
