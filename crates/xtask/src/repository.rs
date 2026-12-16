//! Discover candidates from the working tree and map Git hunks to functions.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, ensure};
use serde::Serialize;

use crate::extract::extract_functions;

#[derive(Serialize)]
pub(super) struct Entry {
    path: String,
    line: usize,
    symbol: String,
    #[serde(skip)]
    pub(super) code: String,
    #[serde(skip)]
    pub(super) changed: bool,
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{} {}", self.path, self.line, self.symbol)
    }
}

fn git_bytes(args: &[&str]) -> Result<Vec<u8>> {
    let output = Command::new("git").args(args).output()?;
    ensure!(
        output.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output.stdout)
}

fn git(args: &[&str]) -> Result<String> {
    String::from_utf8(git_bytes(args)?).context("expected UTF-8 Git output")
}

pub(super) fn collect_functions(base: Option<&str>) -> Result<Vec<Entry>> {
    let root = git(&["rev-parse", "--show-toplevel"])?;
    std::env::set_current_dir(root.trim_end_matches('\n'))?;
    let ancestor = base
        .map(|rev| git(&["merge-base", "HEAD", rev]))
        .transpose()?;
    let tracked = git(&["ls-files", "-z", "--", "*.rs"])?;
    let modified = ancestor
        .as_ref()
        .map(|rev| {
            git(&[
                "diff",
                "--name-only",
                "-z",
                "--no-renames",
                rev.trim(),
                "--",
                "*.rs",
            ])
        })
        .transpose()?
        .unwrap_or_default();
    let modified: BTreeSet<_> = modified.split_terminator('\0').collect();
    let untracked = git(&[
        "ls-files",
        "-z",
        "--others",
        "--exclude-standard",
        "--",
        "*.rs",
    ])?;
    let new_files: BTreeSet<_> = untracked.split_terminator('\0').collect();
    let mut paths = new_files.clone();
    paths.extend(tracked.split_terminator('\0'));
    let mut entries = Vec::new();
    for path in paths {
        if !is_regular_file(Path::new("."), Path::new(path))
            .with_context(|| format!("checking {path}"))?
        {
            continue;
        }
        let source = fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
        let functions =
            extract_functions(&source).map_err(|err| anyhow::anyhow!("{path}: {err}"))?;
        let all_changed = base.is_none() || new_files.contains(path);
        let ranges = if let Some(rev) = &ancestor
            && modified.contains(path)
        {
            let diff = git_bytes(&[
                "--literal-pathspecs",
                "diff",
                "--text",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--no-renames",
                "-U0",
                rev.trim(),
                "--",
                path,
            ])?;
            // The patch can include non-UTF-8 historical content; hunk ranges are ASCII.
            changed_ranges(&String::from_utf8_lossy(&diff))?
        } else {
            Vec::new()
        };
        for function in functions {
            let changed = all_changed
                || ranges
                    .iter()
                    .any(|&(start, end)| function.start <= end && start <= function.end);
            entries.push(Entry {
                path: path.to_owned(),
                line: function.start,
                symbol: function.name,
                code: function.code,
                changed,
            });
        }
    }
    Ok(entries)
}

fn is_regular_file(root: &Path, path: &Path) -> std::io::Result<bool> {
    let mut prefix = root.to_path_buf();
    let mut components = path.components().peekable();
    while let Some(component) = components.next() {
        prefix.push(component);
        match fs::symlink_metadata(&prefix) {
            Ok(metadata) if components.peek().is_none() => return Ok(metadata.is_file()),
            Ok(metadata) if metadata.is_dir() => {}
            Ok(_) => return Ok(false),
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                return Ok(false);
            }
            Err(err) => return Err(err),
        }
    }
    Ok(false)
}

fn changed_ranges(diff: &str) -> Result<Vec<(usize, usize)>> {
    let mut ranges = Vec::new();
    for header in diff.lines().filter(|line| line.starts_with("@@ ")) {
        let range = header
            .split_whitespace()
            .nth(2)
            .and_then(|field| field.strip_prefix('+'))
            .context("invalid Git hunk")?;
        let (line, count) = range.split_once(',').unwrap_or((range, "1"));
        let line: usize = line.parse()?;
        let count: usize = count.parse()?;
        // A deletion sits between line N and N+1. Only a function spanning both changed.
        ranges.push(if count == 0 {
            (line + 1, line)
        } else {
            (line, line + count - 1)
        });
    }
    Ok(ranges)
}

#[cfg(test)]
mod tests {
    use super::changed_ranges;

    #[cfg(unix)]
    #[test]
    fn requires_regular_file_and_real_parent_directories() {
        use std::fs;
        use std::os::unix::fs::symlink;
        use std::path::Path;
        use std::time::{SystemTime, UNIX_EPOCH};

        let timestamp = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
        let root = std::env::temp_dir().join(format!(
            "xtask-{}-{}",
            std::process::id(),
            timestamp.as_nanos()
        ));
        fs::create_dir(&root).unwrap();
        fs::create_dir_all(root.join("real/nested")).unwrap();
        fs::write(root.join("real/nested/file.rs"), "").unwrap();
        symlink("real", root.join("linked")).unwrap();

        let cases = [
            ("real/nested/file.rs", true),
            ("linked/nested/file.rs", false),
            ("linked", false),
            ("real/nested", false),
            ("real/missing.rs", false),
            ("real/nested/file.rs/child.rs", false),
        ];
        let actual = cases.map(|(path, _)| super::is_regular_file(&root, Path::new(path)));
        fs::remove_dir_all(root).unwrap();
        for ((path, expected), actual) in cases.into_iter().zip(actual) {
            assert_eq!(actual.unwrap(), expected, "{path}");
        }
    }

    #[test]
    fn maps_new_side_of_zero_context_hunks() {
        for (header, expected) in [
            ("@@ -2 +4 @@ fn old()", (4, 4)),
            ("@@ -0,0 +1,3 @@", (1, 3)),
            ("@@ -4,2 +3,0 @@", (4, 3)),
        ] {
            assert_eq!(changed_ranges(header).unwrap(), [expected], "{header}");
        }
    }
}
