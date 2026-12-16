//! Discover candidates from the working tree and map Git hunks to functions.

use std::collections::BTreeSet;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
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
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.is_file() => {}
            Ok(_) => continue,
            Err(err) if matches!(err.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
                continue;
            }
            Err(err) => return Err(err).with_context(|| format!("checking {path}")),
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
