use serde_json::Value;
use sha1::{Digest, Sha1};

use crate::{MAX_METADATA, METADATA, Transport, api, is_hex, transport::fetch};

/// Resolve the exact release tag and read its root manifest if the commit matches the pin.
pub(crate) fn metadata(
    transport: &impl Transport,
    root: &str,
    tag: &str,
    expected: Option<&str>,
) -> Result<(String, Vec<u8>), String> {
    let commit = resolve_commit(transport, root, tag)?;
    if expected.is_some_and(|pin| pin != commit) {
        return Err("tag does not match the reviewed commit".into());
    }

    let revision = api(transport, &format!("{root}/git/commits/{commit}"))?;
    if revision["sha"] != commit {
        return Err("unexpected commit SHA".into());
    }
    let tree_id = object_sha(&revision["tree"])?;
    let tree = api(transport, &format!("{root}/git/trees/{tree_id}"))?;
    if tree["sha"] != tree_id || tree["truncated"].as_bool() != Some(false) {
        return Err("incomplete or unexpected root tree".into());
    }
    let (blob, size) = metadata_blob(&tree)?;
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
    Ok((commit, raw))
}

fn object_sha(object: &Value) -> Result<&str, String> {
    object["sha"]
        .as_str()
        .filter(|sha| is_hex(sha, 40))
        .ok_or_else(|| "invalid Git object SHA".into())
}

pub(crate) fn resolve_commit(
    transport: &impl Transport,
    root: &str,
    tag: &str,
) -> Result<String, String> {
    // Only '+' needs escaping in a validated registry tag.
    let encoded = tag.replace('+', "%2B");
    let mut reference = api(transport, &format!("{root}/git/ref/tags/{encoded}"))?;
    if reference["ref"] != format!("refs/tags/{tag}") {
        return Err("unexpected Git tag".into());
    }
    for _ in 0..8 {
        let object = &reference["object"];
        let sha = object_sha(object)?;
        match object["type"].as_str() {
            Some("commit") => return Ok(sha.to_owned()),
            Some("tag") => {
                let annotated = api(transport, &format!("{root}/git/tags/{sha}"))?;
                if annotated["sha"] != sha {
                    return Err("unexpected annotated tag SHA".into());
                }
                reference = annotated;
            }
            _ => break,
        }
    }
    Err("tag did not resolve to a commit".into())
}

// The contents API can follow symlinks. Require one regular file in the root tree.
fn metadata_blob(tree: &Value) -> Result<(&str, u64), String> {
    let entries = tree["tree"].as_array().ok_or("invalid Git root tree")?;
    let mut manifest = None;
    for entry in entries {
        let path = entry["path"].as_str().ok_or("invalid Git tree path")?;
        if path == METADATA && manifest.replace(entry).is_some() {
            return Err("duplicate root metadata file".into());
        }
    }
    let blob = manifest.ok_or("missing root metadata file")?;
    if !matches!(blob["mode"].as_str(), Some("100644" | "100755")) || blob["type"] != "blob" {
        return Err("expected a regular root metadata file".into());
    }
    let size = blob["size"]
        .as_u64()
        .filter(|size| (1..=MAX_METADATA).contains(size))
        .ok_or("invalid metadata blob size")?;
    Ok((object_sha(blob)?, size))
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use test_case::test_case;

    use super::*;

    #[test_case("120000", 1, "expected a regular root metadata file"; "symlink")]
    #[test_case("100644", 0, "invalid metadata blob size"; "empty")]
    #[test_case("100755", MAX_METADATA + 1, "invalid metadata blob size"; "oversized executable")]
    fn rejects_invalid_blob(mode: &str, size: u64, error: &str) {
        let tree = json!({"tree": [{
            "path": METADATA, "type": "blob", "mode": mode, "size": size, "sha": "a".repeat(40)
        }]});
        assert_eq!(metadata_blob(&tree).unwrap_err(), error);
    }

    #[test]
    fn rejects_duplicate_metadata_paths() {
        let tree = json!({"tree": [{"path": METADATA}, {"path": METADATA}]});
        assert_eq!(
            metadata_blob(&tree).unwrap_err(),
            "duplicate root metadata file"
        );
    }
}
