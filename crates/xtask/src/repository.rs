//! Discover candidates from the working tree and compare functions with their merge-base source.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, ensure};

use crate::extract::extract_functions;

use crate::symbol::Entry;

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
    std::env::set_current_dir(root.strip_suffix('\n').unwrap_or(&root))?;
    let ancestor = base
        .map(|rev| git(&["merge-base", "HEAD", rev]))
        .transpose()?;
    let tracked = git_bytes(&["ls-files", "-z", "--", "*.rs"])?;
    let untracked = git_bytes(&[
        "ls-files",
        "-z",
        "--others",
        "--exclude-standard",
        "--",
        "*.rs",
    ])?;
    let new_files: BTreeSet<_> = fields(&untracked).collect();
    let mut paths = new_files.clone();
    paths.extend(fields(&tracked));
    // Git status can hide worktree edits normalized by clean filters or EOL rules.
    let historical = ancestor
        .as_deref()
        .map(|rev| rust_blobs(rev.trim()))
        .transpose()?
        .unwrap_or_default();
    let mut entries = Vec::new();
    for raw in paths {
        let Ok(path) = str::from_utf8(raw) else {
            eprintln!("Skipping non-UTF-8 Git path: {}", raw.escape_ascii());
            continue;
        };
        if !is_regular_file(Path::new("."), Path::new(path))
            .with_context(|| format!("checking {path}"))?
        {
            continue;
        }
        let source = fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
        let functions =
            extract_functions(&source).map_err(|err| anyhow::anyhow!("{path}: {err}"))?;
        let blob = if !new_files.contains(raw)
            && let Some(oid) = historical.get(raw)
        {
            git_bytes(&["cat-file", "blob", oid])?
        } else {
            Vec::new()
        };
        let identical = blob == source.as_bytes();
        let mut previous = if identical || blob.is_empty() {
            BTreeMap::new()
        } else {
            source_counts(&blob)
        };
        for function in functions {
            let changed = !identical && !take_match(&mut previous, &function.code);
            entries.push(Entry::new(path, function, changed));
        }
    }
    Ok(entries)
}

fn rust_blobs(rev: &str) -> Result<BTreeMap<Vec<u8>, String>> {
    let tree = git_bytes(&["ls-tree", "-r", "-z", rev])?;
    regular_rust_blobs(&tree)
}

fn regular_rust_blobs(tree: &[u8]) -> Result<BTreeMap<Vec<u8>, String>> {
    let mut blobs = BTreeMap::new();
    for record in fields(tree) {
        let mut parts = record.splitn(2, |&byte| byte == b'\t');
        let header = parts.next().context("missing Git tree header")?;
        let path = parts.next().context("missing Git tree path")?;
        if path.ends_with(b".rs")
            && let Some(oid) = header
                .strip_prefix(b"100644 blob ")
                .or_else(|| header.strip_prefix(b"100755 blob "))
        {
            drop(blobs.insert(path.to_vec(), str::from_utf8(oid)?.to_owned()));
        }
    }
    Ok(blobs)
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

fn fields(output: &[u8]) -> impl Iterator<Item = &[u8]> {
    output
        .split(|&byte| byte == 0)
        .filter(|field| !field.is_empty())
}

fn source_counts(blob: &[u8]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    // Unreadable historical source cannot establish any unchanged functions.
    if !blob.contains(&0)
        && let Ok(source) = str::from_utf8(blob)
        && let Ok(functions) = extract_functions(source)
    {
        for function in functions {
            *counts.entry(function.code).or_default() += 1;
        }
    }
    counts
}

fn take_match(counts: &mut BTreeMap<String, usize>, code: &str) -> bool {
    if let Some(count) = counts.get_mut(code)
        && *count > 0
    {
        *count -= 1;
        return true;
    }
    false
}

#[cfg(test)]
mod tests {
    use super::{extract_functions, fields, source_counts, take_match};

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
    fn selects_only_regular_rust_blobs() {
        let tree = b"100644 blob aaa\ta\tb.rs\0\
                     100755 blob bbb\t\xff.rs\0\
                     120000 blob ccc\tlink.rs\0\
                     160000 commit ddd\tsub.rs\0\
                     100644 blob eee\tother.txt\0";
        let blobs = super::regular_rust_blobs(tree).unwrap();
        assert_eq!(
            blobs,
            [
                (b"a\tb.rs".to_vec(), "aaa".to_owned()),
                (b"\xff.rs".to_vec(), "bbb".to_owned())
            ]
            .into()
        );
    }

    #[test]
    fn separates_paths_before_decoding() {
        let paths =
            fields(b"bad-\xff.rs\0ok\nname.rs\0").filter_map(|path| str::from_utf8(path).ok());
        assert_eq!(paths.collect::<Vec<_>>(), ["ok\nname.rs"]);
    }

    #[test]
    fn matches_each_historical_function_once_per_file() {
        for (before, after, changed) in [
            ("fn a() {\n}", "fn a() {\r\n}", vec!["a"]),
            ("#[cfg(test)]\nfn a() {}", "fn a() {}", vec!["a"]),
            (
                "fn a() {}\n// gap\nfn b() {}",
                "fn a() {}\nfn b() {}",
                vec![],
            ),
            (
                "fn a() {} fn b() {} fn c() {}",
                "fn a() {1} fn b() {} fn c() {2}",
                vec!["a", "c"],
            ),
            ("fn a() {} fn b() {}", "fn b() {} fn a() {}", vec![]),
            ("fn a() {}", "fn a() {} mod m { fn a() {} }", vec!["a"]),
        ] {
            let mut counts = source_counts(before.as_bytes());
            let actual: Vec<_> = extract_functions(after)
                .unwrap()
                .into_iter()
                .filter(|f| !take_match(&mut counts, &f.code))
                .map(|f| f.name)
                .collect();
            assert_eq!(actual, changed, "{before} -> {after}");
        }
    }

    #[test]
    fn unusable_history_has_no_matches() {
        for blob in [
            b"fn a() {} // \x00".as_slice(),
            b"fn a() {} // \xff",
            b"fn a() {} fn (",
        ] {
            assert!(source_counts(blob).is_empty(), "{blob:?}");
        }
    }
}
