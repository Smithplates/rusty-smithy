#![cfg_attr(target_os = "linux", doc = include_str!("../README.md"))]
#![cfg_attr(
    not(target_os = "linux"),
    doc = "Dependency integrity types. Storage requires Linux."
)]

use std::{fmt, str::FromStr};

use serde::{Deserialize, Serialize};

#[cfg(target_os = "linux")]
mod cache;
#[cfg(target_os = "linux")]
mod edit;
#[cfg(target_os = "linux")]
mod lock;
#[cfg(target_os = "linux")]
mod storage;

#[cfg(target_os = "linux")]
pub use cache::{Cache, Materialized};
#[cfg(target_os = "linux")]
pub use edit::{EditSnapshot, FetchSnapshot, with_config_sources};
#[cfg(target_os = "linux")]
pub use lock::Lock;

/// Prefix reserved for edit transaction files.
pub const EDIT_FILE_PREFIX: &str = ".rusty-smithy-edit-";

/// SHA-256 of the original asset bytes, encoded as 64 lowercase hex digits.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Digest(pub [u8; 32]);

impl FromStr for Digest {
    type Err = &'static str;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let mut digest = [0; 32];
        if text.bytes().any(|b| b.is_ascii_uppercase())
            || hex::decode_to_slice(text, &mut digest).is_err()
        {
            return Err("expected 64 lowercase SHA-256 hex digits");
        }
        Ok(Self(digest))
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&hex::encode(self.0))
    }
}

impl Serialize for Digest {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for Digest {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer)?
            .parse()
            .map_err(serde::de::Error::custom)
    }
}

/// Integrity evidence for one model, executable or metadata file.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Blob {
    /// Expected digest.
    pub sha256: Digest,
    /// Exact byte count.
    pub size: u64,
}

#[cfg(test)]
mod tests {
    use super::Digest;
    use test_case::test_case;

    #[test_case("aa"; "short")]
    #[test_case(&"A".repeat(64); "uppercase")]
    #[test_case(&"g".repeat(64); "non hex")]
    #[test_case(&"a".repeat(65); "long")]
    fn rejects_invalid_digest(text: &str) {
        assert!(text.parse::<Digest>().is_err());
    }
}
