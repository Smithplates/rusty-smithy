use std::{
    collections::BTreeMap,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use rusty_smithy_build_config::{GitHubConfig, GitHubDependency};
use rusty_smithy_build_github::{
    AssetEvidence, Dependency, MAX_METADATA, METADATA, ReleasePin, ReleaseRequest, ReleaseTrust,
    Status, Transport, VerifiedRelease,
    catalog::{Catalog, CatalogCache, PackageRecord, SearchRelease, Source},
    resolve, validate_release_set,
};
use rusty_smithy_dependency_cache::{Blob, Cache, Digest, Lock};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::{HOST, github};

pub(crate) type ReleaseLock = Lock<Entry>;

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub(crate) position: usize,
    pub(crate) review: Option<Review>,
    pub(crate) pin: ReleasePin,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Review {
    pub(crate) source: Source,
    pub(crate) record: Digest,
}

pub(crate) struct ReleaseStore {
    catalog: CatalogCache,
    unregistered: PathBuf,
    pub(crate) cache: Cache,
}

struct Resolution<'a> {
    config: &'a GitHubConfig,
    catalog: Catalog<'a>,
    transport: Option<&'a dyn Transport>,
    mode: ResolutionMode,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ResolutionMode {
    ModelsOnly,
    PreferCached,
    RefreshPublisher,
    Edit,
}

pub(crate) fn load_lock(project: &Path) -> Result<Option<ReleaseLock>, String> {
    optional_lock(ReleaseLock::load(project))
}

pub(crate) fn optional_lock(
    result: std::io::Result<ReleaseLock>,
) -> Result<Option<ReleaseLock>, String> {
    match result {
        Ok(lock) => Ok(Some(lock)),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("rusty-smithy.lock: {error}")),
    }
}

pub(crate) fn empty_lock() -> ReleaseLock {
    ReleaseLock {
        schema_version: 1,
        packages: BTreeMap::new(),
    }
}

pub(crate) fn coordinate(repository: &str, tag: &str) -> String {
    format!("{}:{tag}", repository.to_ascii_lowercase())
}

fn validate_lock(config: &GitHubConfig, lock: &ReleaseLock) -> Result<(), String> {
    check_lock_dependencies(config, lock)?;
    validate_release_set(lock.packages.values().map(|entry| &entry.pin))
}

pub(crate) fn check_lock_dependencies(
    config: &GitHubConfig,
    lock: &ReleaseLock,
) -> Result<(), String> {
    if lock.schema_version != 1 || config.dependencies.len() != lock.packages.len() {
        return Err("rusty-smithy.lock does not match configured GitHub dependencies".into());
    }
    for (position, dependency) in config.dependencies.iter().enumerate() {
        let key = coordinate(&dependency.repository, &dependency.tag);
        if !lock.packages.get(&key).is_some_and(|entry| {
            entry.position == position && coordinate(&entry.pin.repository, &entry.pin.tag) == key
        }) {
            return Err(format!(
                "rusty-smithy.lock does not match GitHub dependency {key} at position {position}"
            ));
        }
    }
    Ok(())
}

fn is_unregistered_allowed(unregistered: &[GitHubDependency], repository: &str, tag: &str) -> bool {
    unregistered
        .iter()
        .any(|entry| entry.repository.eq_ignore_ascii_case(repository) && entry.tag == tag)
}

fn require_unregistered(allowed: bool) -> Result<(), String> {
    if !allowed {
        return Err("unregistered release requires an explicit --allow-unregistered opt-in".into());
    }
    Ok(())
}

// Look up stable IDs as well as names: a renamed publisher must not look unregistered.
fn latest_source<'a>(
    catalog: &'a Catalog<'_>,
    repository: &str,
    tag: &str,
    previous: Option<&Entry>,
) -> Result<Option<&'a Source>, String> {
    if let Some(entry) = previous
        && let Some(current) = catalog.repository_by_id(entry.pin.repository_id, None)?
        && current != entry.pin.repository
    {
        return Err(format!("registry publisher was renamed to {current}"));
    }
    let Some((source, rows)) = catalog.package_index(repository, None)? else {
        if previous.is_some_and(|entry| entry.review.is_some()) {
            return Err("reviewed publisher is absent from the current catalog".into());
        }
        return Ok(None);
    };
    check_latest_policy(source, rows, tag, previous)?;
    Ok(Some(source))
}

fn check_latest_policy(
    source: &Source,
    rows: &[SearchRelease],
    tag: &str,
    previous: Option<&Entry>,
) -> Result<(), String> {
    let release = rows
        .iter()
        .find(|row| row.tag == tag)
        .ok_or("publisher appears in the registry without a review of this exact tag")?;
    if release.status == Status::Withdrawn {
        return Err("registry withdrew this release".into());
    }
    if let Some(entry) = previous {
        let review = entry
            .review
            .as_ref()
            .ok_or("release is now reviewed; refetch to pin the registry review")?;
        if source.id != review.source.id
            || source.repository != review.source.repository
            || source.repository_id != review.source.repository_id
            || source.git_ref != review.source.git_ref
            || release.repository_id != entry.pin.repository_id
            || release.published_at != entry.pin.published_at
        {
            return Err("current registry evidence differs from rusty-smithy.lock".into());
        }
    }
    Ok(())
}

pub(crate) fn hash(bytes: &[u8]) -> Digest {
    Digest(Sha256::digest(bytes).into())
}

fn blob(size: u64, sha256: &str) -> Result<Blob, String> {
    Ok(Blob {
        size,
        sha256: sha256.parse()?,
    })
}

pub(crate) fn asset_blob(asset: &AssetEvidence) -> Result<Blob, String> {
    blob(asset.size, &asset.sha256)
}

impl ReleaseStore {
    pub(crate) fn new(root: &Path) -> Result<Self, String> {
        Ok(Self {
            catalog: github::catalog_cache(root)?,
            unregistered: root.join("github/unregistered"),
            cache: Cache::new(root.join("github/releases"))
                .map_err(|error| format!("release cache: {error}"))?,
        })
    }

    pub(crate) fn resolve(
        &self,
        config: &GitHubConfig,
        transport: Option<&dyn Transport>,
        previous: Option<&ReleaseLock>,
        mode: ResolutionMode,
        unregistered: &[GitHubDependency],
    ) -> Result<ReleaseLock, String> {
        if let Some(lock) = previous.filter(|_| mode != ResolutionMode::Edit) {
            validate_lock(config, lock)?;
            for entry in lock
                .packages
                .values()
                .filter(|entry| entry.review.is_none())
            {
                require_unregistered(is_unregistered_allowed(
                    unregistered,
                    &entry.pin.repository,
                    &entry.pin.tag,
                ))?;
            }
        }
        let mut lock = empty_lock();
        if config.dependencies.is_empty() {
            return Ok(lock);
        }
        let transport = transport.filter(|_| mode != ResolutionMode::ModelsOnly);
        let resolution = Resolution {
            config,
            catalog: github::open_catalog(config, &self.catalog, transport)?,
            transport,
            mode,
        };
        let dependencies: Vec<_> = config
            .dependencies
            .iter()
            .map(|entry| Dependency {
                repository: entry.repository.clone(),
                tag: entry.tag.clone(),
            })
            .collect();
        for (position, dependency) in dependencies.iter().enumerate() {
            let repository = &dependency.repository;
            let tag = &dependency.tag;
            let key = coordinate(repository, tag);
            let request = ReleaseRequest {
                repository,
                tag,
                host: HOST,
                dependencies: &dependencies,
                trust: ReleaseTrust::UnregisteredExplicit,
            };
            let prior = previous.and_then(|lock| lock.packages.get(&key));
            let (pin, review) = self
                .resolve_entry(
                    &resolution,
                    request,
                    prior,
                    is_unregistered_allowed(unregistered, repository, tag),
                )
                .map_err(|error| format!("{key}: {error}"))?;
            drop(lock.packages.insert(
                key,
                Entry {
                    position,
                    review,
                    pin,
                },
            ));
        }
        validate_lock(config, &lock)?;
        Ok(lock)
    }

    /// Establish which providers a removed pin owned without requiring its payloads
    /// or checking whether the current registry still allows it to run.
    pub(crate) fn verify_retired(
        &self,
        config: &GitHubConfig,
        entry: &Entry,
    ) -> Result<(), String> {
        if entry.review.is_some() {
            drop(self.locked_record(config, &entry.pin.repository, entry, None)?);
        } else {
            self.check_publisher_receipt(&entry.pin)?;
        }
        Ok(())
    }

    pub(crate) fn check_current(
        &self,
        config: &GitHubConfig,
        lock: &ReleaseLock,
        unregistered: &[GitHubDependency],
    ) -> Result<(), String> {
        if lock.packages.is_empty() {
            return Ok(());
        }
        let current = github::open_catalog(config, &self.catalog, None)?;
        for (key, entry) in &lock.packages {
            let repository = &entry.pin.repository;
            let tag = &entry.pin.tag;
            let latest = latest_source(&current, repository, tag, Some(entry))
                .map_err(|error| format!("{key}: {error}"))?;
            if latest.is_none() {
                require_unregistered(is_unregistered_allowed(unregistered, repository, tag))
                    .map_err(|error| format!("{key}: {error}"))?;
            }
        }
        Ok(())
    }

    fn resolve_entry(
        &self,
        resolution: &Resolution<'_>,
        request: ReleaseRequest<'_>,
        previous: Option<&Entry>,
        allow_unregistered: bool,
    ) -> Result<(ReleasePin, Option<Review>), String> {
        let repository = request.repository;
        let tag = request.tag;
        let latest = latest_source(&resolution.catalog, repository, tag, previous)?;
        if let Some(source) = latest {
            let record = self.reviewed_record(resolution, repository, source, previous)?;
            let release = record.package.release(tag).ok_or("missing exact review")?;
            let review = Review {
                source: record.source.clone(),
                record: hash(&record.raw),
            };
            let request = ReleaseRequest {
                trust: ReleaseTrust::Reviewed(release),
                ..request
            };
            self.ensure_payloads(resolution, request, release.pin())?;
            return Ok((release.pin().clone(), Some(review)));
        }
        require_unregistered(allow_unregistered)?;
        if let Some(entry) = previous {
            self.check_publisher_receipt(&entry.pin)?;
            self.ensure_payloads(resolution, request, &entry.pin)?;
            return Ok((entry.pin.clone(), None));
        }
        let transport = resolution
            .transport
            .ok_or("unregistered release needs an online fetch and a lock")?;
        let verified = resolve(transport, request)?;
        if let Some(name) = resolution
            .catalog
            .repository_by_id(verified.pin.repository_id, None)?
        {
            return Err(format!("registry lists this publisher as {name}"));
        }
        let missing = self.missing_payloads(request, &verified.pin, false)?;
        self.install_payloads(&verified, missing)?;
        let (raw, receipt) = publisher_receipt(&verified.pin)?;
        Cache::new(&self.unregistered)
            .and_then(|cache| cache.put_verified(receipt, raw.as_slice()))
            .map_err(|error| format!("publisher receipt: {error}"))?;
        Ok((verified.pin, None))
    }

    fn check_publisher_receipt(&self, pin: &ReleasePin) -> Result<(), String> {
        let (_, receipt) = publisher_receipt(pin)?;
        Cache::open(&self.unregistered)
            .and_then(|cache| cache.check_verified(receipt))
            .map_err(|error| {
                format!(
                    "cannot verify private publisher receipt ({error}); fetch the exact release online without replaying the lock to create it"
                )
            })
    }

    fn reviewed_record(
        &self,
        resolution: &Resolution<'_>,
        repository: &str,
        latest: &Source,
        previous: Option<&Entry>,
    ) -> Result<PackageRecord, String> {
        let Some(entry) = previous else {
            return resolution
                .catalog
                .package(repository, Some(&latest.id))?
                .ok_or_else(|| "current package missing".into());
        };
        // Reuse the verified indexes for the current commit. A historical
        // commit from the project lock must already have private receipts.
        let current = entry
            .review
            .as_ref()
            .filter(|review| *latest == review.source);
        self.locked_record(
            resolution.config,
            repository,
            entry,
            current.map(|_| &resolution.catalog),
        )
    }

    fn locked_record(
        &self,
        config: &GitHubConfig,
        repository: &str,
        entry: &Entry,
        current: Option<&Catalog<'_>>,
    ) -> Result<PackageRecord, String> {
        let review = entry.review.as_ref().ok_or("missing locked review")?;
        let verify = || {
            let record = if let Some(catalog) = current {
                catalog.package(repository, Some(&review.source.id))?
            } else {
                self.catalog
                    .pinned(config, &review.source)?
                    .package(repository, Some(&review.source.id))?
            }
            .ok_or("historical package missing")?;
            let pin = &entry.pin;
            if hash(&record.raw) != review.record
                || !record.package.release(&pin.tag).is_some_and(|release| {
                    release.status() != Status::Withdrawn && release.pin() == pin
                })
            {
                return Err("historical review disagrees with the lock".into());
            }
            Ok::<_, String>(record)
        };
        verify().map_err(|error| {
            format!(
                "cannot verify historical review {} at {} ({error}); restore its private registry cache or refetch against the current review",
                review.source.id, review.source.commit
            )
        })
    }

    fn ensure_payloads(
        &self,
        resolution: &Resolution<'_>,
        request: ReleaseRequest<'_>,
        pin: &ReleasePin,
    ) -> Result<(), String> {
        let missing =
            self.missing_payloads(request, pin, resolution.mode == ResolutionMode::ModelsOnly)?;
        let should_refresh =
            resolution.mode == ResolutionMode::RefreshPublisher && resolution.transport.is_some();
        if missing.is_empty() && !should_refresh {
            return Ok(());
        }
        let transport = resolution.transport.ok_or_else(|| {
            format!(
                "offline release cache miss: {}; run rusty-smithy fetch",
                missing.keys().copied().collect::<Vec<_>>().join(", ")
            )
        })?;
        let verified = resolve(transport, request)?;
        if verified.pin != *pin {
            return Err("publisher release evidence differs from rusty-smithy.lock".into());
        }
        self.install_payloads(&verified, missing)
    }

    fn missing_payloads<'a>(
        &self,
        request: ReleaseRequest<'_>,
        pin: &'a ReleasePin,
        models_only: bool,
    ) -> Result<BTreeMap<&'a str, Blob>, String> {
        let assets = if models_only {
            pin.required_models(request)?
        } else {
            pin.required_assets(request)?
        };
        let (size, sha256) = pin.metadata.content();
        let files = std::iter::once(Ok((METADATA, blob(size, sha256)?))).chain(
            assets
                .into_iter()
                .map(|asset| asset_blob(asset).map(|blob| (asset.asset.as_str(), blob))),
        );
        let mut missing = BTreeMap::new();
        for file in files {
            let (name, blob) = file?;
            let checked = if name == METADATA {
                self.cache.read_verified(blob, MAX_METADATA).map(Some)
            } else {
                self.cache.check_verified(blob).map(|()| None)
            };
            match checked {
                Ok(Some(raw)) => pin.validate_metadata(&raw)?,
                Ok(None) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    let _ = missing.insert(name, blob);
                }
                Err(error) => return Err(format!("cached {name}: {error}")),
            }
        }
        Ok(missing)
    }

    fn install_payloads(
        &self,
        release: &VerifiedRelease,
        missing: BTreeMap<&str, Blob>,
    ) -> Result<(), String> {
        release
            .pin
            .validate_metadata(release.downloads.get(METADATA).ok_or("missing metadata")?)?;
        for (name, blob) in missing {
            let raw = release.downloads.get(name).ok_or("missing verified file")?;
            self.cache
                .put_verified(blob, raw.as_slice())
                .map_err(|error| format!("cache {name}: {error}"))?;
        }
        Ok(())
    }
}

fn publisher_receipt(pin: &ReleasePin) -> Result<(Vec<u8>, Blob), String> {
    let raw = serde_json::to_vec(pin).map_err(|error| error.to_string())?;
    let blob = Blob {
        size: raw.len() as u64,
        sha256: hash(&raw),
    };
    Ok((raw, blob))
}

#[cfg(test)]
mod tests {
    use rusty_smithy_build_config::GitHubRegistry;
    use rusty_smithy_build_github::{Metadata, Response, parse_package};
    use serde_json::json;
    use test_case::test_case;

    use super::*;

    const KEY: &str = "owner/tools:Release-v1";
    const MODEL: &[u8] = b"$version: \"2\"\n";

    fn config() -> GitHubConfig {
        GitHubConfig {
            dependencies: vec!["Owner/Tools:Release-v1".parse().unwrap()],
            repositories: Some(Vec::new()),
        }
    }

    fn fixture() -> (ReleaseLock, Vec<u8>) {
        let model_digest = hash(MODEL).to_string();
        let raw = serde_json::to_vec(&json!({
            "schemaVersion": 1,
            "name": "Tools",
            "authors": ["An Author"],
            "description": "Tools for a build",
            "version": "1.0.0",
            "models": [{"asset": "traits.smithy", "sha256": model_digest}],
            "plugins": [{
                "name": "report",
                "protocol": "smithy-run-v1",
                "args": [],
                "targets": {
                    (HOST): {"asset": "report", "sha256": hash(b"binary").to_string()}
                }
            }]
        }))
        .unwrap();
        let root = "https://api.github.com/repos/Owner/Tools/releases/assets";
        let pin = ReleasePin {
            repository: "Owner/Tools".into(),
            repository_id: 1,
            tag: "Release-v1".into(),
            release_id: 2,
            published_at: "2026-01-02T00:00:00Z".into(),
            metadata: Metadata::Tagged {
                commit: "a".repeat(40),
                size: raw.len() as u64,
                sha256: hash(&raw).to_string(),
            },
            manifest: serde_json::from_slice(&raw).unwrap(),
            assets: vec![
                AssetEvidence {
                    asset: "report".into(),
                    asset_id: 3,
                    url: format!("{root}/3"),
                    size: 6,
                    sha256: hash(b"binary").to_string(),
                },
                AssetEvidence {
                    asset: "traits.smithy".into(),
                    asset_id: 4,
                    url: format!("{root}/4"),
                    size: MODEL.len() as u64,
                    sha256: model_digest,
                },
            ],
        };
        let mut lock = empty_lock();
        drop(lock.packages.insert(
            KEY.into(),
            Entry {
                position: 0,
                review: None,
                pin,
            },
        ));
        (lock, raw)
    }

    #[test_case("Owner/tools:Release-v1", "Release-v1", 0; "noncanonical repository key")]
    #[test_case(KEY, "release-v1", 0; "tag case drift")]
    #[test_case(KEY, "Release-v1", 1; "position drift")]
    fn rejects_wrong_pin_position_or_coordinate(key: &str, tag: &str, position: usize) {
        let (mut lock, _) = fixture();
        let mut entry = lock.packages.remove(KEY).unwrap();
        entry.position = position;
        entry.pin.tag = tag.into();
        drop(lock.packages.insert(key.into(), entry));
        assert!(validate_lock(&config(), &lock).unwrap_err().contains(KEY));
    }

    #[test]
    fn lock_round_trips_and_requires_every_dependency() {
        let project = tempfile::tempdir().unwrap();
        assert!(load_lock(project.path()).unwrap().is_none());
        let (lock, _) = fixture();
        assert!(validate_lock(&config(), &lock).is_ok());
        assert!(validate_lock(&config(), &empty_lock()).is_err());
        lock.write(project.path(), None).unwrap();
        assert_eq!(load_lock(project.path()).unwrap(), Some(lock));
        std::fs::write(project.path().join("rusty-smithy.lock"), b"{}\n").unwrap();
        assert!(load_lock(project.path()).is_err());
    }

    struct NoNetwork;

    impl Transport for NoNetwork {
        fn get(&self, url: &str, _: &str) -> Result<Response, String> {
            panic!("unexpected request to {url}")
        }
    }

    #[test]
    fn models_only_uses_receipt_and_cached_models_without_network_or_executables() {
        let root = tempfile::tempdir().unwrap();
        let store = ReleaseStore::new(root.path()).unwrap();
        let config = config();
        let (lock, metadata) = fixture();
        let pin = &lock.packages[KEY].pin;
        let model_blob = asset_blob(&pin.assets[1]).unwrap();
        store.cache.put_verified(model_blob, MODEL).unwrap();
        let (size, sha256) = pin.metadata.content();
        store
            .cache
            .put_verified(blob(size, sha256).unwrap(), metadata.as_slice())
            .unwrap();

        let resolve = |opt_in| {
            store.resolve(
                &config,
                Some(&NoNetwork),
                Some(&lock),
                ResolutionMode::ModelsOnly,
                opt_in,
            )
        };
        assert!(
            resolve(&config.dependencies)
                .unwrap_err()
                .contains("receipt")
        );
        assert!(!store.unregistered.exists());
        let (raw, receipt) = publisher_receipt(pin).unwrap();
        Cache::new(&store.unregistered)
            .unwrap()
            .put_verified(receipt, raw.as_slice())
            .unwrap();
        let wrong_tag = ["Owner/Tools:release-v1".parse().unwrap()];
        assert!(
            resolve(&wrong_tag)
                .unwrap_err()
                .contains("--allow-unregistered")
        );
        assert_eq!(resolve(&config.dependencies).unwrap(), lock);
        assert!(store.check_current(&config, &lock, &wrong_tag).is_err());
        store
            .check_current(&config, &lock, &config.dependencies)
            .unwrap();
        let error = store
            .resolve(
                &config,
                None,
                Some(&lock),
                ResolutionMode::PreferCached,
                &config.dependencies,
            )
            .unwrap_err();
        assert!(
            error.contains("offline release cache miss: report"),
            "{error}"
        );
    }

    #[test]
    fn corrupt_cached_model_prevents_online_recovery_of_other_missing_blobs() {
        let root = tempfile::tempdir().unwrap();
        let store = ReleaseStore::new(root.path()).unwrap();
        let config = config();
        let (lock, _) = fixture();
        let pin = &lock.packages[KEY].pin;
        let (receipt, receipt_blob) = publisher_receipt(pin).unwrap();
        Cache::new(&store.unregistered)
            .unwrap()
            .put_verified(receipt_blob, receipt.as_slice())
            .unwrap();
        let model_blob = asset_blob(&pin.assets[1]).unwrap();
        store.cache.put_verified(model_blob, MODEL).unwrap();
        std::fs::write(
            root.path()
                .join("github/releases")
                .join(model_blob.sha256.to_string()),
            b"modified",
        )
        .unwrap();
        let error = store
            .resolve(
                &config,
                Some(&NoNetwork),
                Some(&lock),
                ResolutionMode::PreferCached,
                &config.dependencies,
            )
            .unwrap_err();
        assert!(error.contains("cached traits.smithy:"), "{error}");
    }

    #[test]
    fn offline_fetch_cannot_initialize_unregistered_pin() {
        let root = tempfile::tempdir().unwrap();
        let store = ReleaseStore::new(root.path()).unwrap();
        let config = config();
        let error = store
            .resolve(
                &config,
                None,
                None,
                ResolutionMode::PreferCached,
                &config.dependencies,
            )
            .unwrap_err();
        assert!(
            error.contains("needs an online fetch and a lock"),
            "{error}"
        );
    }

    #[test]
    fn historical_review_at_another_commit_requires_a_private_receipt() {
        let root = tempfile::tempdir().unwrap();
        let store = ReleaseStore::new(root.path()).unwrap();
        let raw = include_bytes!(
            "../../rusty-smithy-build-github/fixtures/catalog/packages/example/tools.json"
        )
        .to_vec();
        let source = Source {
            id: "default".into(),
            repository: "Owner/Catalog".into(),
            repository_id: 42,
            git_ref: "main".into(),
            commit: "1".repeat(40),
        };
        let registry_config = GitHubConfig {
            repositories: Some(vec![GitHubRegistry {
                id: source.id.clone(),
                repository: source.repository.clone(),
                git_ref: source.git_ref.clone(),
            }]),
            ..GitHubConfig::default()
        };
        let package = parse_package(&raw).unwrap();
        let entry = Entry {
            position: 0,
            review: Some(Review {
                source: source.clone(),
                record: hash(&raw),
            }),
            pin: package.release("tools-v1.2.4").unwrap().pin().clone(),
        };
        let latest = Source {
            commit: "2".repeat(40),
            ..source
        };
        let resolution = Resolution {
            config: &registry_config,
            catalog: store.catalog.offline(&config()).unwrap(),
            transport: None,
            mode: ResolutionMode::PreferCached,
        };
        let error = store
            .reviewed_record(&resolution, &entry.pin.repository, &latest, Some(&entry))
            .unwrap_err();
        assert!(
            error.contains("restore its private registry cache"),
            "{error}"
        );
    }

    #[test_case(Status::Active, true; "accepts active")]
    #[test_case(Status::Deprecated, true; "accepts deprecated")]
    #[test_case(Status::Withdrawn, false; "rejects withdrawn")]
    fn newer_index_controls_review_policy_without_a_package_receipt(status: Status, allowed: bool) {
        let (lock, _) = fixture();
        let mut entry = lock.packages[KEY].clone();
        let source = Source {
            id: "default".into(),
            repository: "Owner/Catalog".into(),
            repository_id: 42,
            git_ref: "main".into(),
            commit: "1".repeat(40),
        };
        let latest = Source {
            commit: "2".repeat(40),
            ..source.clone()
        };
        entry.review = Some(Review {
            source,
            record: hash(b"historical package"),
        });
        let fixture =
            include_bytes!("../../rusty-smithy-build-github/fixtures/catalog/search-index.json");
        let index: serde_json::Value = serde_json::from_slice(fixture).unwrap();
        let mut row: SearchRelease = serde_json::from_value(index["releases"][0].clone()).unwrap();
        row.repository = entry.pin.repository.clone();
        row.repository_id = entry.pin.repository_id;
        row.tag = entry.pin.tag.clone();
        row.published_at = entry.pin.published_at.clone();
        row.status = status;
        let rows = [row];
        assert_eq!(
            check_latest_policy(&latest, &rows, &entry.pin.tag, Some(&entry)).is_ok(),
            allowed
        );
        assert!(check_latest_policy(&latest, &rows, "never-reviewed", None).is_err());
    }
}
