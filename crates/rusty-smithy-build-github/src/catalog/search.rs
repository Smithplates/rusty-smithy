use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::manifest::{is_package_summary, is_plugin, is_target};
use crate::records::{is_timestamp, parse_history};
use crate::{MAX_JSON, ReviewedPackage, ReviewedRelease, Status, json};

/// A discovery row. Only a reviewed package supplies release evidence.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SearchRelease {
    /// Canonical GitHub repository spelling.
    pub repository: String,
    /// Stable publisher repository ID.
    pub repository_id: u64,
    /// Exact release tag.
    pub tag: String,
    /// Availability at this revision.
    pub status: Status,
    /// Publication timestamp in UTC.
    pub published_at: String,
    /// Package name.
    pub name: String,
    /// Package summary.
    pub description: String,
    /// Publisher names in declaration order.
    pub authors: Vec<String>,
    /// Numeric version, independent of the tag.
    pub version: String,
    /// Lowest compatible CLI version, if declared.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum_cli_version: Option<String>,
    /// Sorted search terms.
    pub keywords: Vec<String>,
    /// Sorted programming languages.
    pub languages: Vec<String>,
    /// Base plugin names and their sorted target triples.
    pub plugins: BTreeMap<String, Vec<String>>,
}

impl SearchRelease {
    /// Whether this release's declared minimum CLI version permits this build.
    #[must_use]
    pub fn is_cli_compatible(&self) -> bool {
        crate::manifest::is_cli_compatible(self.minimum_cli_version.as_deref())
    }

    fn validate(&self) -> Result<(), String> {
        rusty_smithy_build_config::validate_github_coordinate(&self.repository, &self.tag)?;
        if self.repository_id == 0
            || !is_timestamp(&self.published_at)
            || !is_package_summary(
                &self.name,
                &self.description,
                &self.authors,
                &self.version,
                self.minimum_cli_version.as_deref(),
            )
            || [&self.languages, &self.keywords]
                .iter()
                .any(|v| !v.is_sorted_by(|a, b| a < b) || v.iter().any(|s| s.trim().is_empty()))
            || self.plugins.iter().any(|(id, targets)| {
                !is_plugin(id)
                    || targets.is_empty()
                    || !targets.is_sorted_by(|a, b| a < b)
                    || !targets.iter().all(|t| is_target(t))
            })
        {
            return Err("invalid registry search release".into());
        }
        Ok(())
    }

    fn is_consistent_with(&self, release: &ReviewedRelease) -> bool {
        let pin = release.pin();
        let manifest = &pin.manifest;
        let sorted = |values: &Option<Vec<String>>| {
            let mut items = values.clone().unwrap_or_default();
            items.sort_unstable();
            items
        };
        let plugins = manifest.plugins.as_deref().unwrap_or_default();
        self.repository == pin.repository
            && self.repository_id == pin.repository_id
            && self.tag == pin.tag
            && self.published_at == pin.published_at
            && self.status == release.status()
            && self.name == manifest.name
            && self.description == manifest.description
            && self.authors == manifest.authors
            && self.version == manifest.version
            && self.minimum_cli_version == manifest.minimum_cli_version
            && self.keywords == sorted(&manifest.keywords)
            && self.languages == sorted(&manifest.languages)
            && self.plugins.len() == plugins.len()
            && plugins.iter().all(|p| {
                self.plugins
                    .get(&p.name)
                    .is_some_and(|targets| targets.iter().eq(p.targets.keys()))
            })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Search {
    schema_version: u64,
    releases: Vec<SearchRelease>,
}

pub(super) fn indexes(list: &[u8], search: &[u8]) -> Result<Vec<SearchRelease>, String> {
    let search: Search = json::document(search, MAX_JSON)?;
    if search.schema_version != 1 {
        return Err("expected a v1 registry search index".into());
    }
    let mut ids = BTreeSet::new();
    let mut previous = String::new();
    let mut expected = String::new();
    for group in search
        .releases
        .chunk_by(|a, b| a.repository == b.repository)
    {
        let first = &group[0];
        let key = first.repository.to_ascii_lowercase();
        if key <= previous || !ids.insert(first.repository_id) {
            return Err("unordered or conflicting registry repositories".into());
        }
        expected.push_str(&key);
        expected.push('\n');
        previous = key;
        let mut tags = BTreeSet::new();
        let mut versions = BTreeSet::new();
        for row in group {
            row.validate()?;
            if first.repository_id != row.repository_id
                || !tags.insert(&row.tag)
                || !versions.insert(&row.version)
            {
                return Err("conflicting search repository ID, tag or version".into());
            }
        }
        if !group.is_sorted_by(|a, b| (&a.published_at, &a.tag) > (&b.published_at, &b.tag)) {
            return Err("unordered registry releases".into());
        }
    }
    if list != expected.as_bytes() {
        return Err("registry list and search index disagree".into());
    }
    Ok(search.releases)
}

pub(super) fn package(raw: &[u8], rows: &[SearchRelease]) -> Result<ReviewedPackage, String> {
    let package = parse_history(raw, true)?;
    if package.releases.len() != rows.len()
        || !rows
            .iter()
            .zip(&package.releases)
            .all(|(row, release)| row.is_consistent_with(release))
    {
        return Err("registry package and search index disagree".into());
    }
    Ok(package)
}
