use std::collections::BTreeMap;
use std::fs::{self, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use rusty_smithy_build::FileManifest;

const MAX_BYTES: u64 = 128 * 1024 * 1024;
const MAX_ENTRIES: usize = 16_384;

pub(super) fn is_portable(name: &str) -> bool {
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

fn is_directory(metadata: &Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if metadata.file_attributes() & 0x400 != 0 {
            return false; // Reparse point, including directory junctions.
        }
    }
    metadata.is_dir()
}

fn check_destination(path: &Path, directory: bool) -> io::Result<()> {
    let metadata = match path.symlink_metadata() {
        Ok(metadata) => metadata,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    if !directory {
        check_file(path, &metadata)
    } else if is_directory(&metadata) {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "output collision or link: {}",
            path.display()
        )))
    }
}

fn check_destination_names(path: &Path, staged: &BTreeMap<String, String>) -> io::Result<()> {
    let entries = match fs::read_dir(path) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    for entry in entries {
        let existing = entry?.file_name();
        if let Some(existing) = existing.to_str()
            && let Some(name) = staged.get(&existing.to_lowercase())
            && name != existing
        {
            return Err(io::Error::other(format!(
                "output collision: {} differs in case from {existing}",
                path.join(name).display()
            )));
        }
    }
    Ok(())
}

fn collect(stage: &Path, base: &Path) -> io::Result<BTreeMap<PathBuf, Vec<u8>>> {
    // Recheck roots after the provider has exited, before descending into either tree.
    for prefix in base.ancestors() {
        check_destination(prefix, true)?;
    }
    // Check the artifact and projection names as well as the staged paths below them.
    for directory in base.ancestors().take(2) {
        if let Some(parent) = directory.parent()
            && let Some(name) = directory.file_name().and_then(|name| name.to_str())
        {
            check_destination_names(
                parent,
                &BTreeMap::from([(name.to_lowercase(), name.into())]),
            )?;
        }
    }
    if !is_directory(&stage.symlink_metadata()?) {
        return Err(io::Error::other("invalid staging directory or link"));
    }
    let mut remaining = MAX_BYTES;
    let mut count = 0;
    let mut files = BTreeMap::new();
    let mut pending = vec![PathBuf::new()];
    while let Some(directory) = pending.pop() {
        let mut names = BTreeMap::new();
        for entry in fs::read_dir(stage.join(&directory))? {
            let entry = entry?;
            count += 1;
            if count > MAX_ENTRIES {
                return Err(io::Error::other("too many staged entries"));
            }
            let name = entry
                .file_name()
                .into_string()
                .map_err(|_| io::Error::other("non-UTF-8 output path"))?;
            if !is_portable(&name) {
                return Err(io::Error::other(format!("invalid output path: {name}")));
            }
            let relative = directory.join(&name);
            if let Some(previous) = names.insert(name.to_lowercase(), name) {
                return Err(io::Error::other(format!("output collision: {previous}")));
            }
            let metadata = entry.metadata()?;
            let destination = base.join(&relative);
            if is_directory(&metadata) {
                check_destination(&destination, true)?;
                pending.push(relative);
            } else {
                let path = entry.path();
                check_file(&path, &metadata)?;
                check_destination(&destination, false)?;
                let mut bytes = Vec::new();
                let _ = fs::File::open(path)?
                    .take(remaining + 1)
                    .read_to_end(&mut bytes)?;
                remaining = remaining
                    .checked_sub(bytes.len() as u64)
                    .ok_or_else(|| io::Error::other("staged output exceeds 128 MiB"))?;
                drop(files.insert(relative, bytes));
            }
        }
        if !names.is_empty() {
            check_destination_names(&base.join(directory), &names)?;
        }
    }
    Ok(files)
}

pub(super) fn publish(
    stage: &Path,
    settings: Option<&Path>,
    manifest: &mut FileManifest,
) -> Result<(), String> {
    let private = stage.parent().ok_or("missing staging parent")?;
    check_destination(private, true).map_err(|e| e.to_string())?;
    for entry in fs::read_dir(private).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path != stage && Some(path.as_path()) != settings {
            return Err(format!(
                "output outside staging directory: {}",
                path.display()
            ));
        }
    }
    let files = collect(stage, manifest.base_dir()).map_err(|e| e.to_string())?;
    for (relative, bytes) in files {
        manifest.write(relative, bytes)?;
    }
    Ok(())
}
