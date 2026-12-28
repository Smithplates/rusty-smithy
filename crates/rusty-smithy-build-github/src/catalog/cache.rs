use std::collections::BTreeSet;
use std::io::{self, ErrorKind, Read};
use std::path::{Path, PathBuf};

use rusty_smithy_build_config::{GitHubConfig, GitHubRegistry};
use rusty_smithy_dependency_cache::{Blob, Cache, Lock};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::{Catalog, LIST, SEARCH, Snapshot, Source, configured, search};
use crate::{MAX_JSON, Status, Transport, is_hex, records::digest};

/// Dedicated private directory for registry metadata, outside the project.
#[derive(Debug)]
pub struct CatalogCache {
    root: PathBuf,
    blobs: Cache,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Receipt {
    source: Source,
    blob: Blob,
}

fn is_configured_source(source: &Source, registry: &GitHubRegistry) -> bool {
    source.id == registry.id
        && source.repository.eq_ignore_ascii_case(&registry.repository)
        && source.git_ref == registry.git_ref
        && source.repository_id > 0
        && is_hex(&source.commit, 40)
}

fn storage(error: impl std::fmt::Display) -> String {
    format!("registry cache: {error}")
}

fn withdrawals(snapshot: &Snapshot) -> BTreeSet<(u64, &str)> {
    snapshot
        .releases
        .iter()
        .filter(|row| row.status == Status::Withdrawn)
        .map(|row| (row.repository_id, row.tag.as_str()))
        .collect()
}

impl CatalogCache {
    /// Open or create an owner-only metadata cache under trusted parents.
    ///
    /// # Errors
    /// Rejects symlinks, insecure permissions and filesystem failures.
    pub fn new(root: impl AsRef<Path>) -> io::Result<Self> {
        let root = std::path::absolute(root)?;
        Ok(Self {
            blobs: Cache::new(&root)?,
            root,
        })
    }

    // Every mutable pointer and immutable receipt uses a separate private directory.
    // Lock<T> supplies bounded canonical JSON, atomic rename and compare-and-swap.
    fn directory(&self, key: impl Serialize, create: bool) -> Result<PathBuf, String> {
        let bytes = serde_json::to_vec(&key).map_err(|e| e.to_string())?;
        let path = self.root.join(format!("registry-{}", digest(&bytes)));
        if !create && !path.try_exists().map_err(storage)? {
            return Err("offline registry cache miss".into());
        }
        drop(Cache::new(&path).map_err(storage)?);
        Ok(path)
    }

    fn pointer(&self, registry: &GitHubRegistry, create: bool) -> Result<PathBuf, String> {
        self.directory(
            (
                "latest",
                &registry.id,
                registry.repository.to_ascii_lowercase(),
                &registry.git_ref,
            ),
            create,
        )
    }

    fn store(&self, source: &Source, group: &str, files: &[(&str, &[u8])]) -> Result<(), String> {
        let dir = self.directory((source, group), true)?;
        let mut packages = std::collections::BTreeMap::new();
        for &(name, raw) in files {
            let blob = Blob {
                size: raw.len() as u64,
                sha256: rusty_smithy_dependency_cache::Digest(Sha256::digest(raw).into()),
            };
            self.blobs.put_verified(blob, raw).map_err(storage)?;
            drop(packages.insert(
                format!("plugin_db/{name}"),
                Receipt {
                    source: source.clone(),
                    blob,
                },
            ));
        }
        let receipt = Lock {
            schema_version: 1,
            packages,
        };
        match receipt.write(&dir, None) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                receipt.require_locked(&dir).map_err(storage)
            }
            result => result.map_err(storage),
        }
    }

    fn read(&self, source: &Source, group: &str, name: &str) -> Result<Vec<u8>, String> {
        let dir = self.directory((source, group), false)?;
        let receipts = Lock::<Receipt>::load(&dir).map_err(storage)?;
        let receipt = receipts
            .packages
            .get(&format!("plugin_db/{name}"))
            .filter(|r| r.source == *source && r.blob.size <= MAX_JSON)
            .ok_or("invalid registry cache receipt")?;
        let mut bytes = Vec::new();
        let _ = self
            .blobs
            .open_verified(receipt.blob)
            .map_err(storage)?
            .read_to_end(&mut bytes)
            .map_err(storage)?;
        Ok(bytes)
    }

    pub(super) fn store_package(
        &self,
        source: &Source,
        key: &str,
        raw: &[u8],
    ) -> Result<(), String> {
        let path = format!("packages/{key}.json");
        self.store(source, &path, &[(&path, raw)])
    }

    pub(super) fn read_package(&self, source: &Source, key: &str) -> Result<Vec<u8>, String> {
        let path = format!("packages/{key}.json");
        self.read(source, &path, &path)
    }

    fn refresh_one(
        &self,
        registry: &GitHubRegistry,
        transport: &dyn Transport,
    ) -> Result<Snapshot, String> {
        let dir = self.pointer(registry, true)?;
        let previous = match Lock::<Source>::load(&dir) {
            Ok(lock) => Some(lock),
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(e) => return Err(storage(e)),
        };
        let (snapshot, indexes) = Snapshot::fetch(transport, registry)?;
        let source = &snapshot.source;
        if let Some(lock) = &previous {
            let prior = lock
                .packages
                .get(&registry.id)
                .filter(|s| is_configured_source(s, registry))
                .ok_or("invalid registry cache pointer")?;
            if prior.repository_id != source.repository_id {
                return Err("registry repository ID changed".into());
            }
            if prior.commit != source.commit {
                let previous = self.replay(prior.clone())?;
                if !withdrawals(&previous).is_subset(&withdrawals(&snapshot)) {
                    return Err("registry refresh would remove a known withdrawal".into());
                }
            }
        }
        self.store(
            source,
            "indexes",
            &[(LIST, &indexes.list), (SEARCH, &indexes.search)],
        )?;
        let next = Lock {
            schema_version: 1,
            packages: [(registry.id.clone(), source.clone())].into(),
        };
        next.write(&dir, previous.as_ref()).map_err(storage)?;
        Ok(snapshot)
    }

    /// Refresh each ref once. Publish each selection after both indexes agree.
    /// Fetch and retain package records on demand at the selected commit.
    ///
    /// # Errors
    /// Fails on inconsistent metadata, repository replacement, transport,
    /// storage or concurrent selection errors. No stale fallback.
    pub fn refresh<'a>(
        &'a self,
        config: &GitHubConfig,
        transport: &'a dyn Transport,
    ) -> Result<Catalog<'a>, String> {
        let snapshots = configured(config, |registry| self.refresh_one(registry, transport))?;
        Ok(Catalog {
            snapshots,
            transport: Some(transport),
            cache: Some(self),
        })
    }

    fn replay(&self, source: Source) -> Result<Snapshot, String> {
        let load = |name| {
            self.read(&source, "indexes", name).map_err(|e| {
                format!(
                    "offline {} at {}: plugin_db/{name}: {e}",
                    source.id, source.commit
                )
            })
        };
        let releases = search::indexes(&load(LIST)?, &load(SEARCH)?)?;
        Ok(Snapshot {
            source,
            releases,
            packages_tree: None,
        })
    }

    /// Recheck the last selected snapshot for each configured registry locally.
    ///
    /// # Errors
    /// Fails on invalid configuration, absent receipts or corrupt cached bytes.
    pub fn offline(&self, config: &GitHubConfig) -> Result<Catalog<'_>, String> {
        let snapshots = configured(config, |registry| {
            let mut latest =
                Lock::<Source>::load(&self.pointer(registry, false)?).map_err(storage)?;
            let source = latest
                .packages
                .remove(&registry.id)
                .filter(|s| is_configured_source(s, registry))
                .ok_or("invalid registry cache pointer")?;
            self.replay(source)
        })?;
        Ok(Catalog {
            snapshots,
            transport: None,
            cache: Some(self),
        })
    }

    /// Reopen one configured historical snapshot, independent of the latest pointer.
    /// Exact package reads still require their own private receipts.
    ///
    /// # Errors
    /// Rejects unconfigured sources, missing receipts and corrupt metadata.
    pub fn pinned(&self, config: &GitHubConfig, source: &Source) -> Result<Catalog<'_>, String> {
        if !configured(config, |registry| {
            Ok(is_configured_source(source, registry))
        })?
        .contains(&true)
        {
            return Err("unconfigured registry snapshot".into());
        }
        let snapshots = vec![self.replay(source.clone())?];
        Ok(Catalog {
            snapshots,
            transport: None,
            cache: Some(self),
        })
    }
}
