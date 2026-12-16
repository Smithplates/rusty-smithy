//! Read Rust functions from a Git snapshot or the working tree.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, ensure};

use crate::extract::{Function, extract_functions};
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

pub(super) fn collect_functions(
    base: Option<&str>,
    delta: Option<&(String, String)>,
) -> Result<Vec<Entry>> {
    if let Some((left, right)) = delta {
        let before = rust_blobs(&resolve_commit(left)?)?;
        let after = rust_blobs(&resolve_commit(right)?)?;
        let mut entries = Vec::new();
        for (raw, oid) in after {
            let Some(path) = utf8_path(&raw) else {
                continue;
            };
            let source = git_bytes(&["cat-file", "blob", &oid])?;
            let source =
                str::from_utf8(&source).with_context(|| format!("reading {right}:{path}"))?;
            append_functions(&mut entries, path, source, before.get(&raw), Some(&oid))?;
        }
        return Ok(entries);
    }
    let root = git(&["rev-parse", "--show-toplevel"])?;
    std::env::set_current_dir(root.strip_suffix('\n').unwrap_or(&root))?;
    let ancestor = base
        .map(|rev| git(&["merge-base", "HEAD", &resolve_commit(rev)?]))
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
        let Some(path) = utf8_path(raw) else { continue };
        if !is_regular_file(Path::new("."), Path::new(path))
            .with_context(|| format!("checking {path}"))?
        {
            continue;
        }
        let source = fs::read_to_string(path).with_context(|| format!("reading {path}"))?;
        let previous = historical.get(raw).filter(|_| !new_files.contains(raw));
        append_functions(&mut entries, path, &source, previous, None)?;
    }
    Ok(entries)
}

fn utf8_path(raw: &[u8]) -> Option<&str> {
    str::from_utf8(raw)
        .map_err(|_| {
            eprintln!("Skipping non-UTF-8 Git path: {}", raw.escape_ascii());
        })
        .ok()
}

fn resolve_commit(rev: &str) -> Result<String> {
    let oid = git(&[
        "rev-parse",
        "--verify",
        "--end-of-options",
        &format!("{rev}^{{commit}}"),
    ])?;
    Ok(oid.trim().to_owned())
}

fn append_functions(
    entries: &mut Vec<Entry>,
    path: &str,
    source: &str,
    previous: Option<&String>,
    current: Option<&String>,
) -> Result<()> {
    let functions = extract_functions(source).map_err(|err| anyhow::anyhow!("{path}: {err}"))?;
    let mut identical = previous.is_some() && previous == current;
    let mut old_functions = Vec::new();
    if let Some(oid) = previous
        && !identical
    {
        let blob = git_bytes(&["cat-file", "blob", oid])?;
        identical = blob == source.as_bytes();
        if !identical {
            old_functions = historical_functions(&blob);
        }
    }
    let changes = if identical {
        vec![false; functions.len()]
    } else {
        changed_functions(&old_functions, &functions)
    };
    for (function, changed) in functions.into_iter().zip(changes) {
        entries.push(Entry::new(path, function, changed));
    }
    Ok(())
}

fn rust_blobs(rev: &str) -> Result<BTreeMap<Vec<u8>, String>> {
    let tree = git_bytes(&["ls-tree", "--full-tree", "-r", "-z", rev])?;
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

fn historical_functions(blob: &[u8]) -> Vec<Function> {
    // Unreadable historical source cannot establish any unchanged functions.
    if !blob.contains(&0)
        && let Ok(source) = str::from_utf8(blob)
        && let Ok(functions) = extract_functions(source)
    {
        return functions;
    }
    Vec::new()
}

type FunctionKey<'a> = (&'a str, Option<&'a str>, bool, &'a str);

fn function_key(function: &Function) -> FunctionKey<'_> {
    (
        &function.module,
        function.owner.as_deref(),
        function.is_test,
        &function.code,
    )
}

fn changed_functions(before: &[Function], after: &[Function]) -> Vec<bool> {
    let mut counts = BTreeMap::new();
    for function in before {
        *counts.entry(function_key(function)).or_insert(0_usize) += 1;
    }
    after
        .iter()
        .map(|function| {
            if let Some(count) = counts.get_mut(&function_key(function))
                && *count > 0
            {
                *count -= 1;
                false
            } else {
                true
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{changed_functions, extract_functions, fields, historical_functions};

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
            ("impl A { fn a() {} }", "impl B { fn a() {} }", vec!["a"]),
            ("fn a() {}", "mod m { fn a() {} }", vec!["a"]),
            ("fn a() {}", "fn a() {} mod m { fn a() {} }", vec!["a"]),
        ] {
            let old = historical_functions(before.as_bytes());
            let current = extract_functions(after).unwrap();
            let actual: Vec<_> = changed_functions(&old, &current)
                .into_iter()
                .zip(&current)
                .filter_map(|(changed, f)| changed.then_some(&f.name))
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
            assert!(historical_functions(blob).is_empty(), "{blob:?}");
        }
    }
}
