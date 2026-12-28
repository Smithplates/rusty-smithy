use std::ops::RangeInclusive;

use serde_json::Value;
use sha1::{Digest, Sha1};

use crate::{MAX_METADATA, METADATA, Transport, api, is_hex, transport::fetch};

/// Read the root manifest at the commit from the release snapshot.
pub(crate) fn metadata(
    transport: &impl Transport,
    root: &str,
    commit: &str,
) -> Result<Vec<u8>, String> {
    let tree = commit_tree(transport, root, commit)?;
    read_blob(transport, root, &tree, METADATA, 1..=MAX_METADATA)
}

pub(crate) fn commit_tree(
    transport: &dyn Transport,
    root: &str,
    commit: &str,
) -> Result<Value, String> {
    let revision = api(transport, &format!("{root}/git/commits/{commit}"))?;
    if revision["sha"] != commit {
        return Err("unexpected commit SHA".into());
    }
    read_tree(transport, root, object_sha(&revision["tree"])?)
}

pub(crate) fn read_tree(
    transport: &dyn Transport,
    root: &str,
    tree_id: &str,
) -> Result<Value, String> {
    let tree = api(transport, &format!("{root}/git/trees/{tree_id}"))?;
    if tree["sha"] != tree_id || tree["truncated"].as_bool() != Some(false) {
        return Err("incomplete or unexpected Git tree".into());
    }
    Ok(tree)
}

pub(crate) fn read_blob(
    transport: &dyn Transport,
    root: &str,
    tree: &Value,
    name: &str,
    sizes: RangeInclusive<u64>,
) -> Result<Vec<u8>, String> {
    let (blob, size) = metadata_blob(tree, name, sizes)?;
    let raw = fetch(
        transport,
        &format!("{root}/git/blobs/{blob}"),
        "application/vnd.github.raw+json",
        size,
    )?;
    if raw.len() as u64 != size {
        return Err("metadata blob size mismatch".into());
    }
    // GitHub's Git object ID covers the object header and the original bytes.
    let object = Sha1::new()
        .chain_update(format!("blob {size}\0"))
        .chain_update(&raw)
        .finalize();
    if hex::encode(object) != blob {
        return Err("metadata Git blob identity mismatch".into());
    }
    Ok(raw)
}

fn object_sha(object: &Value) -> Result<&str, String> {
    object["sha"]
        .as_str()
        .filter(|sha| is_hex(sha, 40))
        .ok_or_else(|| "invalid Git object SHA".into())
}

/// Return the exact ref's tip and its peeled commit.
pub(crate) fn resolve_ref(
    transport: &dyn Transport,
    root: &str,
    name: &str,
) -> Result<(String, String), String> {
    let encoded = name.replace('+', "%2B");
    let mut reference = api(transport, &format!("{root}/git/ref/{encoded}"))?;
    if reference["ref"] != format!("refs/{name}") {
        return Err("unexpected Git ref".into());
    }
    let tip = object_sha(&reference["object"])?.to_owned();
    for _ in 0..8 {
        let object = &reference["object"];
        let sha = object_sha(object)?;
        match object["type"].as_str() {
            Some("commit") => return Ok((tip, sha.to_owned())),
            Some("tag") if name.starts_with("tags/") => {
                let annotated = api(transport, &format!("{root}/git/tags/{sha}"))?;
                if annotated["sha"] != sha {
                    return Err("unexpected annotated tag SHA".into());
                }
                reference = annotated;
            }
            _ => break,
        }
    }
    Err("Git ref did not resolve to a commit".into())
}

fn entry_named<'a>(tree: &'a Value, name: &str) -> Result<&'a Value, String> {
    let entries = tree["tree"].as_array().ok_or("invalid Git tree")?;
    let mut found = None;
    for entry in entries {
        let path = entry["path"].as_str().ok_or("invalid Git tree path")?;
        if path == name && found.replace(entry).is_some() {
            return Err(format!("duplicate Git tree entry: {name}"));
        }
    }
    found.ok_or_else(|| format!("missing Git tree entry: {name}"))
}

pub(crate) fn directory<'a>(tree: &'a Value, name: &str) -> Result<&'a str, String> {
    let entry = entry_named(tree, name)?;
    if entry["type"] != "tree" || entry["mode"] != "040000" {
        return Err(format!("expected Git directory: {name}"));
    }
    object_sha(entry)
}

// The contents API can follow symlinks. Require one regular file in the exact tree.
fn metadata_blob<'a>(
    tree: &'a Value,
    name: &str,
    sizes: RangeInclusive<u64>,
) -> Result<(&'a str, u64), String> {
    let blob = entry_named(tree, name)?;
    if !matches!(blob["mode"].as_str(), Some("100644" | "100755")) || blob["type"] != "blob" {
        return Err("expected a regular metadata file".into());
    }
    let size = blob["size"]
        .as_u64()
        .filter(|size| sizes.contains(size))
        .ok_or("invalid metadata blob size")?;
    Ok((object_sha(blob)?, size))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use test_case::test_case;

    use super::*;

    #[test_case("120000", 1, "expected a regular metadata file"; "symlink")]
    #[test_case("100644", 0, "invalid metadata blob size"; "empty")]
    #[test_case("100755", MAX_METADATA + 1, "invalid metadata blob size"; "oversized executable")]
    fn rejects_invalid_blob(mode: &str, size: u64, error: &str) {
        let tree = json!({"tree": [{
            "path": METADATA, "type": "blob", "mode": mode, "size": size, "sha": "a".repeat(40)
        }]});
        assert_eq!(
            metadata_blob(&tree, METADATA, 1..=MAX_METADATA).unwrap_err(),
            error
        );
    }

    #[test]
    fn rejects_duplicate_metadata_paths() {
        let tree = json!({"tree": [{"path": METADATA}, {"path": METADATA}]});
        assert_eq!(
            metadata_blob(&tree, METADATA, 1..=MAX_METADATA).unwrap_err(),
            "duplicate Git tree entry: rusty-smithy.json"
        );
    }
}
