//! Read registry metadata at immutable Git commits. No release asset requests.

#[cfg(target_os = "linux")]
mod cache;
mod search;

use std::{collections::BTreeSet, fmt};

use rusty_smithy_build_config::{
    GitHubConfig, GitHubRegistry, is_github_registry_ref, is_github_repository, is_name,
};
use serde::{Deserialize, Serialize};

use crate::{MAX_JSON, ReviewedPackage, Transport, repository_identity, tagged};

#[cfg(target_os = "linux")]
pub use cache::CatalogCache;
pub use search::SearchRelease;

const LIST: &str = "plugin_list_index.txt";
const SEARCH: &str = "search-index.json";

/// Registry provenance. A deserialized source is a lookup key, never a receipt.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Source {
    /// Configured registry ID, case-sensitive.
    pub id: String,
    /// Canonical registry owner/name.
    pub repository: String,
    /// Numeric GitHub registry repository ID.
    pub repository_id: u64,
    /// Requested ref, preserving case.
    pub git_ref: String,
    /// Full resolved Git commit SHA.
    pub commit: String,
}

/// A single registry at a single commit.
#[derive(Debug)]
pub struct Snapshot {
    /// Registry identity and revision.
    pub source: Source,
    /// All releases, grouped by repository in generated index order.
    pub releases: Vec<SearchRelease>,
    packages_tree: Option<String>,
}

/// Full reviewed history and the original verified file for pinning.
#[derive(Debug)]
pub struct PackageRecord {
    /// Registry that supplied this exact record.
    pub source: Source,
    /// Original `plugin_db/packages/<owner>/<repo>.json` bytes.
    pub raw: Vec<u8>,
    /// Reviewed releases including withdrawn versions and advisories.
    pub package: ReviewedPackage,
}

/// Snapshot set in configured order. Offline catalogs have no transport.
pub struct Catalog<'a> {
    snapshots: Vec<Snapshot>,
    transport: Option<&'a dyn Transport>,
    #[cfg(target_os = "linux")]
    cache: Option<&'a CatalogCache>,
}

impl fmt::Debug for Catalog<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Catalog")
            .field("snapshots", &self.snapshots)
            .field("offline", &self.is_offline())
            .finish_non_exhaustive()
    }
}

fn configured<T>(
    config: &GitHubConfig,
    mut read: impl FnMut(&GitHubRegistry) -> Result<T, String>,
) -> Result<Vec<T>, String> {
    let default = [GitHubRegistry {
        id: "default".into(),
        repository: "Smithplates/rusty-smithy-plugin-registry".into(),
        git_ref: GitHubRegistry::DEFAULT_REF.into(),
    }];
    let registries = config.repositories.as_deref().unwrap_or(&default);
    let mut ids = BTreeSet::new();
    for registry in registries {
        if !is_name(&registry.id)
            || !ids.insert(registry.id.to_ascii_lowercase())
            || !is_github_repository(&registry.repository)
            || !is_github_registry_ref(&registry.git_ref)
        {
            return Err("invalid or duplicate registry configuration".into());
        }
    }
    registries
        .iter()
        .map(|registry| {
            read(registry).map_err(|e| {
                format!(
                    "registry {} ({}@{}): {e}",
                    registry.id, registry.repository, registry.git_ref
                )
            })
        })
        .collect()
}

fn resolve(transport: &dyn Transport, registry: &GitHubRegistry) -> Result<Source, String> {
    let (repository, repository_id) = repository_identity(transport, &registry.repository)?;
    let root = format!("https://api.github.com/repos/{repository}");
    let requested = registry.git_ref.as_str();
    let commit = if requested.len() == 40 && requested.bytes().all(|b| b.is_ascii_hexdigit()) {
        requested.to_ascii_lowercase()
    } else if let Some(name) = requested.strip_prefix("refs/") {
        if !name.starts_with("heads/") && !name.starts_with("tags/") {
            return Err("expected refs/heads/ or refs/tags/".into());
        }
        tagged::resolve_ref(transport, &root, name)?.1
    } else {
        tagged::resolve_ref(transport, &root, &format!("heads/{requested}"))?.1
    };
    Ok(Source {
        id: registry.id.clone(),
        repository,
        repository_id,
        git_ref: requested.into(),
        commit,
    })
}

struct Indexes {
    list: Vec<u8>,
    search: Vec<u8>,
}

impl Snapshot {
    fn fetch(
        transport: &dyn Transport,
        registry: &GitHubRegistry,
    ) -> Result<(Self, Indexes), String> {
        let source = resolve(transport, registry)?;
        let root = format!("https://api.github.com/repos/{}", source.repository);
        let tree = tagged::commit_tree(transport, &root, &source.commit)?;
        let db = tagged::read_tree(transport, &root, tagged::directory(&tree, "plugin_db")?)?;
        let indexes = Indexes {
            list: tagged::read_blob(transport, &root, &db, LIST, 0..=MAX_JSON)?,
            search: tagged::read_blob(transport, &root, &db, SEARCH, 1..=MAX_JSON)?,
        };
        let releases = search::indexes(&indexes.list, &indexes.search)?;
        let packages_tree = if releases.is_empty() {
            None
        } else {
            Some(tagged::directory(&db, "packages")?.to_owned())
        };
        if repository_identity(transport, &source.repository)?
            != (source.repository.clone(), source.repository_id)
        {
            return Err("registry identity changed during refresh".into());
        }
        Ok((
            Self {
                source,
                releases,
                packages_tree,
            },
            indexes,
        ))
    }

    fn fetch_package(&self, transport: &dyn Transport, key: &str) -> Result<Vec<u8>, String> {
        let (owner, repo) = key.split_once('/').ok_or("invalid package name")?;
        let root = format!("https://api.github.com/repos/{}", self.source.repository);
        let packages = tagged::read_tree(
            transport,
            &root,
            self.packages_tree
                .as_deref()
                .ok_or("missing packages tree")?,
        )?;
        let tree = tagged::read_tree(transport, &root, tagged::directory(&packages, owner)?)?;
        tagged::read_blob(
            transport,
            &root,
            &tree,
            &format!("{repo}.json"),
            1..=MAX_JSON,
        )
    }
}

impl<'a> Catalog<'a> {
    /// Fetch both indexes in each configured registry without persistent storage.
    ///
    /// # Errors
    /// Fails on invalid configuration, transport failure or inconsistent metadata.
    pub fn online(config: &GitHubConfig, transport: &'a dyn Transport) -> Result<Self, String> {
        let snapshots = configured(config, |r| {
            Snapshot::fetch(transport, r).map(|(snapshot, _)| snapshot)
        })?;
        Ok(Self {
            snapshots,
            transport: Some(transport),
            #[cfg(target_os = "linux")]
            cache: None,
        })
    }

    /// All pinned indexes in configured order.
    #[must_use]
    pub fn snapshots(&self) -> &[Snapshot] {
        &self.snapshots
    }

    /// Whether these indexes are cached and may be stale.
    #[must_use]
    pub fn is_offline(&self) -> bool {
        self.transport.is_none()
    }

    fn select(
        &self,
        registry: Option<&str>,
        matches: impl Fn(&SearchRelease) -> bool,
    ) -> Result<Option<(&Snapshot, &[SearchRelease])>, String> {
        let mut selected = registry.is_none();
        for snapshot in &self.snapshots {
            if registry.is_some_and(|id| id != snapshot.source.id) {
                continue;
            }
            selected = true;
            if let Some(group) = snapshot
                .releases
                .chunk_by(|a, b| a.repository == b.repository)
                .find(|group| matches(&group[0]))
            {
                let first = &group[0];
                if registry.is_none()
                    && let Some(other) = self.snapshots.iter().find(|other| {
                        other.source.id != snapshot.source.id
                            && other.releases.iter().any(|row| {
                                row.repository_id == first.repository_id
                                    || row.repository.eq_ignore_ascii_case(&first.repository)
                            })
                    })
                {
                    return Err(format!(
                        "ambiguous registry package in {} and {}; select a registry ID",
                        snapshot.source.id, other.source.id
                    ));
                }
                return Ok(Some((snapshot, group)));
            }
        }
        if !selected {
            return Err("unknown registry ID".into());
        }
        Ok(None)
    }

    /// Find a potential rename by stable publisher ID. Never follows a move.
    ///
    /// # Errors
    /// Rejects unknown registry IDs and ambiguous publisher names or IDs.
    pub fn repository_by_id(
        &self,
        id: u64,
        registry: Option<&str>,
    ) -> Result<Option<&str>, String> {
        Ok(self
            .select(registry, |row| row.repository_id == id)?
            .map(|(_, rows)| rows[0].repository.as_str()))
    }

    fn select_by_name(
        &self,
        repository: &str,
        registry: Option<&str>,
    ) -> Result<Option<(&Snapshot, &[SearchRelease])>, String> {
        if !is_github_repository(repository) {
            return Err("invalid package repository".into());
        }
        self.select(registry, |row| {
            row.repository.eq_ignore_ascii_case(repository)
        })
    }

    /// Select a package's indexed releases without reading its package file.
    ///
    /// # Errors
    /// Rejects invalid names, unknown registries and ambiguous names or numeric IDs.
    pub fn package_index(
        &self,
        repository: &str,
        registry: Option<&str>,
    ) -> Result<Option<(&Source, &[SearchRelease])>, String> {
        Ok(self
            .select_by_name(repository, registry)?
            .map(|(snapshot, rows)| (&snapshot.source, rows)))
    }

    /// Read one complete package by name, or return `None` for an unlisted name.
    ///
    /// # Errors
    /// Rejects ambiguous names or numeric IDs, unknown registries, missing files,
    /// invalid histories and disagreement with the search index.
    pub fn package(
        &self,
        repository: &str,
        registry: Option<&str>,
    ) -> Result<Option<PackageRecord>, String> {
        let Some((snapshot, rows)) = self.select_by_name(repository, registry)? else {
            return Ok(None);
        };
        let key = repository.to_ascii_lowercase();
        let source = &snapshot.source;
        self.read_package(snapshot, rows, &key)
            .map(Some)
            .map_err(|e| {
                format!(
                    "registry {} at {}: plugin_db/packages/{key}.json: {e}",
                    source.id, source.commit
                )
            })
    }

    fn read_package(
        &self,
        snapshot: &Snapshot,
        rows: &[SearchRelease],
        key: &str,
    ) -> Result<PackageRecord, String> {
        let source = &snapshot.source;
        let raw = match self.transport {
            Some(transport) => snapshot.fetch_package(transport, key)?,
            #[cfg(target_os = "linux")]
            None => self
                .cache
                .ok_or("missing offline cache")?
                .read_package(source, key)?,
            #[cfg(not(target_os = "linux"))]
            None => return Err("offline storage requires Linux".into()),
        };
        let package = search::package(&raw, rows)?;
        #[cfg(target_os = "linux")]
        if let (Some(cache), Some(_)) = (self.cache, self.transport) {
            cache.store_package(source, key, &raw)?;
        }
        Ok(PackageRecord {
            source: source.clone(),
            raw,
            package,
        })
    }
}

#[cfg(test)]
mod tests;
