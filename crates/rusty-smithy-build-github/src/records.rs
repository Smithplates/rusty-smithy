use std::collections::BTreeSet;

use chrono::NaiveDateTime;
use rusty_smithy_build_config::validate_github_coordinate;
use serde::{Deserialize, Deserializer, Serialize, Serializer, de::Error};
use sha2::{Digest, Sha256};

use crate::{Docs, MAX_JSON, MAX_METADATA, METADATA, Manifest, documentation, is_hex, json};

/// Evidence for one uploaded GitHub release file, including unselected targets.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AssetEvidence {
    /// Exact filename.
    pub asset: String,
    /// GitHub asset identity.
    pub asset_id: u64,
    /// Canonical API URL for the asset ID.
    pub url: String,
    /// Raw byte length.
    pub size: u64,
    /// Expected lowercase hexadecimal digest.
    pub sha256: String,
}

/// Provenance of the original publisher manifest.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Metadata {
    /// Uploaded `rusty-smithy.json`.
    Uploaded(AssetEvidence),
    /// Regular root blob from the tagged commit when no upload exists.
    Tagged {
        /// Peeled commit SHA.
        commit: String,
        /// Raw byte length.
        size: u64,
        /// Digest of the original bytes.
        sha256: String,
    },
}

impl Metadata {
    /// Length and SHA-256 for cache lookup.
    #[must_use]
    pub fn content(&self) -> (u64, &str) {
        match self {
            Self::Uploaded(asset) => (asset.size, &asset.sha256),
            Self::Tagged { size, sha256, .. } => (*size, sha256),
        }
    }
}

/// Immutable evidence for a single release. A lock entry alone grants no trust.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(remote = "Self", rename_all = "camelCase", deny_unknown_fields)]
pub struct ReleasePin {
    /// Canonical owner/name.
    pub repository: String,
    /// GitHub repository ID.
    pub repository_id: u64,
    /// Exact release tag.
    pub tag: String,
    /// GitHub release ID.
    pub release_id: u64,
    /// Publication time in UTC.
    pub published_at: String,
    /// Complete publisher declarations.
    pub manifest: Manifest,
    /// Original publisher metadata source and digest.
    pub metadata: Metadata,
    /// All advertised files sorted by filename.
    pub assets: Vec<AssetEvidence>,
}

impl Serialize for ReleasePin {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        Self::serialize(self, serializer)
    }
}

impl<'de> Deserialize<'de> for ReleasePin {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let json::Unique(value) = json::Unique::deserialize(deserializer)?;
        let pin = Self::deserialize(&value).map_err(D::Error::custom)?;
        if !json::printable(&value)
            || serde_json::to_value(&pin).map_err(D::Error::custom)? != value
        {
            return Err(D::Error::custom("invalid release pin shape or text"));
        }
        pin.validate(&mut BTreeSet::new())
            .map_err(D::Error::custom)?;
        Ok(pin)
    }
}

pub(crate) fn digest(raw: &[u8]) -> String {
    hex::encode(Sha256::digest(raw))
}

pub(crate) fn asset_url(repository: &str, id: u64) -> String {
    format!("https://api.github.com/repos/{repository}/releases/assets/{id}")
}

pub(crate) fn is_timestamp(s: &str) -> bool {
    const FORMAT: &str = "%Y-%m-%dT%H:%M:%SZ";
    s.len() == 20
        && !s.starts_with("0000")
        && !s.ends_with(":60Z")
        && NaiveDateTime::parse_from_str(s, FORMAT).is_ok_and(|t| t.format(FORMAT).to_string() == s)
}

impl ReleasePin {
    pub(crate) fn validate(&self, ids: &mut BTreeSet<u64>) -> Result<(), String> {
        validate_github_coordinate(&self.repository, &self.tag)?;
        if self.repository_id == 0 || self.release_id == 0 || !is_timestamp(&self.published_at) {
            return Err("invalid release identity or publication time".into());
        }
        let mut expected = self.manifest.advertised(&self.repository)?;
        for asset in &self.assets {
            if expected.remove(asset.asset.as_str()) != Some(asset.sha256.as_str()) {
                return Err("asset evidence disagrees with manifest".into());
            }
        }
        if !expected.is_empty() || !self.assets.is_sorted_by_key(|a| &a.asset) {
            return Err("missing or unordered asset evidence".into());
        }
        let (size, sha) = self.metadata.content();
        if !(1..=MAX_METADATA).contains(&size) || !is_hex(sha, 64) {
            return Err("invalid metadata size or digest".into());
        }
        let uploaded = match &self.metadata {
            Metadata::Uploaded(file) if file.asset == METADATA => Some(file),
            Metadata::Tagged { commit, .. } if is_hex(commit, 40) => None,
            _ => return Err("invalid metadata provenance".into()),
        };
        for asset in self.assets.iter().chain(uploaded) {
            if asset.asset_id == 0
                || asset.size == 0
                || !ids.insert(asset.asset_id)
                || asset.url != asset_url(&self.repository, asset.asset_id)
            {
                return Err("invalid or duplicate asset identity, size or URL".into());
            }
        }
        Ok(())
    }

    /// Recheck original metadata bytes and the parsed manifest against this pin.
    ///
    /// # Errors
    /// Rejects invalid evidence, modified bytes and substituted declarations.
    pub fn validate_metadata(&self, raw: &[u8]) -> Result<(), String> {
        self.validate(&mut BTreeSet::new())?;
        let (size, sha) = self.metadata.content();
        if raw.len() as u64 != size || digest(raw) != sha || Manifest::parse(raw)? != self.manifest
        {
            return Err("metadata disagrees with release pin".into());
        }
        Ok(())
    }
}

/// Mutable registry policy, independent of the pinned bytes.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Available.
    Active,
    /// Available with an advisory.
    Deprecated,
    /// Unavailable for resolution.
    Withdrawn,
}

/// A validated registry entry. The caller chooses the trusted registry snapshot.
#[derive(Clone, Debug)]
pub struct ReviewedRelease {
    pin: ReleasePin,
    docs: Option<Docs>,
    status: Status,
    advisory: Option<String>,
    notes: Option<String>,
}

impl ReviewedRelease {
    /// Immutable identity and evidence.
    #[must_use]
    pub fn pin(&self) -> &ReleasePin {
        &self.pin
    }
    /// Reviewed documentation inventory, separate from the executable and model pin.
    #[must_use]
    pub fn docs(&self) -> Option<&Docs> {
        self.docs.as_ref()
    }
    /// Availability in this snapshot.
    #[must_use]
    pub fn status(&self) -> Status {
        self.status
    }
    /// Registry advisory, required for deprecation and withdrawal.
    #[must_use]
    pub fn advisory(&self) -> Option<&str> {
        self.advisory.as_deref()
    }
    /// Optional release notes.
    #[must_use]
    pub fn release_notes(&self) -> Option<&str> {
        self.notes.as_deref()
    }
}

/// Validated history from one registry package file.
#[derive(Clone, Debug)]
pub struct ReviewedPackage {
    /// Canonical repository name.
    pub repository: String,
    /// GitHub repository identity.
    pub repository_id: u64,
    /// History in registry order, including withdrawn releases.
    pub releases: Vec<ReviewedRelease>,
}

impl ReviewedPackage {
    /// Look up the exact tag without applying availability policy.
    #[must_use]
    pub fn release(&self, tag: &str) -> Option<&ReviewedRelease> {
        self.releases.iter().find(|r| r.pin.tag == tag)
    }

    /// Look up an exact manifest version, independent of tag spelling and availability.
    #[must_use]
    pub fn release_by_version(&self, version: &str) -> Option<&ReviewedRelease> {
        self.releases
            .iter()
            .find(|r| r.pin.manifest.version == version)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct History {
    schema_version: u64,
    repository: String,
    repository_id: u64,
    releases: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    tag: String,
    release_id: u64,
    published_at: String,
    status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    advisory: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    release_notes: Option<String>,
    metadata: Metadata,
    manifest: Manifest,
    #[serde(skip_serializing_if = "Option::is_none")]
    docs: Option<Docs>,
    assets: Vec<AssetEvidence>,
}

/// Parse an entire v1 package from one trusted registry snapshot.
///
/// # Errors
/// Rejects malformed JSON, invalid records and conflicting identities across releases.
pub fn parse_package(raw: &[u8]) -> Result<ReviewedPackage, String> {
    parse_history(raw, false)
}

pub(crate) fn parse_history(raw: &[u8], generated: bool) -> Result<ReviewedPackage, String> {
    let history: History = json::document(raw, MAX_JSON)?;
    if history.schema_version != 1 || history.releases.is_empty() {
        return Err("expected a nonempty v1 registry package".into());
    }
    let mut tags = BTreeSet::new();
    let mut versions = BTreeSet::new();
    let mut releases = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut reviewed = Vec::new();
    for mut entry in history.releases {
        if !tags.insert(entry.tag.clone())
            || !versions.insert(entry.manifest.version.clone())
            || !releases.insert(entry.release_id)
        {
            return Err("duplicate release tag, version or ID".into());
        }
        if entry.advisory.as_ref().is_some_and(|s| s.trim().is_empty())
            || (entry.status != Status::Active && entry.advisory.is_none())
        {
            return Err("missing or empty registry advisory".into());
        }
        if !generated {
            entry.assets.sort_by(|a, b| a.asset.cmp(&b.asset));
        }
        let pin = ReleasePin {
            repository: history.repository.clone(),
            repository_id: history.repository_id,
            tag: entry.tag,
            release_id: entry.release_id,
            published_at: entry.published_at,
            metadata: entry.metadata,
            manifest: entry.manifest,
            assets: entry.assets,
        };
        pin.validate(&mut ids)?;
        documentation::validate_evidence(&pin, entry.docs.as_ref())?;
        reviewed.push(ReviewedRelease {
            pin,
            docs: entry.docs,
            status: entry.status,
            advisory: entry.advisory,
            notes: entry.release_notes,
        });
    }
    Ok(ReviewedPackage {
        repository: history.repository,
        repository_id: history.repository_id,
        releases: reviewed,
    })
}
