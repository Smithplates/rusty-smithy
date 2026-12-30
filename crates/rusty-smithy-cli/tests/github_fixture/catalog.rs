use rusty_smithy_build_config::{GitHubConfig, GitHubRegistry};
use rusty_smithy_build_github::catalog::SearchRelease;
use rusty_smithy_build_github::{
    AssetEvidence, HeaderMap, METADATA, Manifest, Response, Status, Transport,
};
use rusty_smithy_dependency_cache::{Blob, Digest};
use serde_json::json;
use sha2::{Digest as _, Sha256};

#[path = "../../../rusty-smithy-build-github/fixtures/catalog/responses.rs"]
#[allow(
    dead_code,
    reason = "The CLI fixtures supply their own catalog records"
)]
mod responses;

use responses::{CatalogFiles, CatalogResponses};

pub(super) const REGISTRY: &str = "example/catalog";
pub(super) const REGISTRY_ID: &str = "fixture";
pub(super) const REGISTRY_REF: &str = "main";
pub(super) const PUBLISHER: &str = "example/tools";
pub(super) const LIBRARY: &str = "other/checks";
pub(super) const LIBRARY_COORDINATE: &str = "other/checks:v1.0.0";
pub(super) const TAG: &str = "v1.0.0";
pub(super) const PUBLISHED: &str = "2026-01-02T00:00:00Z";
pub(super) const LIBRARY_MODEL: &[u8] = b"$version: \"2.0\"\nnamespace library\nstring Shared\n";
pub(crate) const TRUST: &str = "fixture=example/catalog@main";
pub(crate) const COORDINATE: &str = "example/tools:v1.0.0";
pub(crate) const COMMIT: &str = responses::FIRST;
pub(super) const NEXT_COMMIT: &str = responses::SECOND;

pub(crate) fn blob(raw: &[u8]) -> Blob {
    Blob {
        size: raw.len() as u64,
        sha256: Digest(Sha256::digest(raw).into()),
    }
}

pub(super) fn asset(repository: &str, name: &str, id: u64, raw: &[u8]) -> AssetEvidence {
    asset_from_blob(repository, name, id, blob(raw))
}

pub(super) fn asset_from_blob(
    repository: &str,
    name: &str,
    id: u64,
    content: Blob,
) -> AssetEvidence {
    AssetEvidence {
        asset: name.into(),
        asset_id: id,
        url: format!("https://api.github.com/repos/{repository}/releases/assets/{id}"),
        sha256: content.sha256.to_string(),
        size: content.size,
    }
}

pub(super) fn search_row(repository: &str, id: u64, manifest: &Manifest) -> SearchRelease {
    let sorted = |values: &Option<Vec<String>>| {
        let mut items = values.clone().unwrap_or_default();
        items.sort_unstable();
        items
    };
    SearchRelease {
        repository: repository.into(),
        repository_id: id,
        tag: TAG.into(),
        status: Status::Active,
        published_at: PUBLISHED.into(),
        name: manifest.name.clone(),
        description: manifest.description.clone(),
        authors: manifest.authors.clone(),
        version: manifest.version.clone(),
        minimum_cli_version: manifest.minimum_cli_version.clone(),
        keywords: sorted(&manifest.keywords),
        languages: sorted(&manifest.languages),
        plugins: manifest
            .plugins
            .iter()
            .flatten()
            .map(|plugin| {
                (
                    plugin.name.clone(),
                    plugin.targets.keys().cloned().collect(),
                )
            })
            .collect(),
    }
}

fn registry(id: &str, repository: &str) -> GitHubConfig {
    GitHubConfig {
        repositories: Some(vec![GitHubRegistry {
            id: id.into(),
            repository: repository.into(),
            git_ref: REGISTRY_REF.into(),
        }]),
        ..GitHubConfig::default()
    }
}

pub(super) fn registry_config() -> GitHubConfig {
    registry(REGISTRY_ID, REGISTRY)
}

pub(super) fn second_registry() -> (GitHubConfig, impl Transport) {
    let mut git = CatalogResponses::default();
    git.add_catalog(
        "other/catalog",
        43,
        COMMIT,
        &CatalogFiles {
            names: b"",
            rows: br#"{"schemaVersion":1,"releases":[]}"#,
            tools: b"",
            checks: b"",
        },
    );
    (registry("second", "other/catalog"), git)
}

pub(super) fn package(
    repository: &str,
    id: u64,
    metadata: &[u8],
    assets: &[AssetEvidence],
) -> Vec<u8> {
    let manifest: serde_json::Value = serde_json::from_slice(metadata).unwrap();
    serde_json::to_vec(&json!({"schemaVersion":1,"repository":repository,"repositoryId":id,"releases":[{
        "tag":TAG,"releaseId":id+100,"publishedAt":PUBLISHED,"status":"active",
        "metadata":asset(repository,METADATA,id+200,metadata),"manifest":manifest,"assets":assets
    }]}))
    .unwrap()
}

pub(super) fn catalog_responses(
    commit: &str,
    rows: &[SearchRelease],
    tools: &[u8],
    checks: &[u8],
) -> impl Transport + use<> {
    let mut git = CatalogResponses::default();
    git.add_catalog(
        REGISTRY,
        42,
        commit,
        &CatalogFiles {
            names: if rows.iter().any(|row| row.repository == LIBRARY) {
                responses::NAMES
            } else {
                b"example/tools\n"
            },
            rows: &serde_json::to_vec(&json!({"schemaVersion":1,"releases":rows})).unwrap(),
            tools,
            checks,
        },
    );
    // An empty package represents a missing blob at this commit.
    git.blobs.retain(|_, raw| !raw.is_empty());
    git
}
