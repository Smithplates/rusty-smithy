use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_build_config::validate_github_coordinate;
use serde_json::Value;
use ureq::http::header::LINK;

use crate::{
    AssetEvidence, Dependency, MAX_METADATA, METADATA, Manifest, Metadata, ReleasePin,
    ReviewedRelease, Status, Transport, api, api_with_headers,
    client::Repository,
    records::{asset_url, digest, is_timestamp},
    tagged,
    transport::download_release_asset,
};

const MAX_ASSET: u64 = 256 * 1024 * 1024;
const MAX_TOTAL: u64 = 512 * 1024 * 1024;
const JSON_ACCEPT: &str = "application/vnd.github+json";

/// The caller must make a trust decision before contacting GitHub.
#[derive(Clone, Copy, Debug)]
pub enum ReleaseTrust<'a> {
    /// Require the exact evidence from a trusted registry snapshot.
    Reviewed(&'a ReviewedRelease),
    /// Caller explicitly accepts publisher-only evidence for this request.
    UnregisteredExplicit,
}

/// Resolve one release for a single host, without following dependencies.
#[derive(Clone, Copy, Debug)]
pub struct ReleaseRequest<'a> {
    /// GitHub owner/name.
    pub repository: &'a str,
    /// Exact tag.
    pub tag: &'a str,
    /// Exact host target triple, including ABI. [`ReleasePin::required_models`] ignores it.
    pub host: &'a str,
    /// Other releases explicitly declared by the consumer.
    pub dependencies: &'a [Dependency],
    /// Required provenance.
    pub trust: ReleaseTrust<'a>,
}

impl<'a> ReleaseRequest<'a> {
    fn reviewed(self) -> Result<Option<&'a ReleasePin>, String> {
        validate_github_coordinate(self.repository, self.tag)?;
        let ReleaseTrust::Reviewed(review) = self.trust else {
            return Ok(None);
        };
        if review.status() == Status::Withdrawn {
            return Err("withdrawn release".into());
        }
        let pin = review.pin();
        if !pin.repository.eq_ignore_ascii_case(self.repository) || pin.tag != self.tag {
            return Err("review covers a different release".into());
        }
        Ok(Some(pin))
    }
}

/// Pinned declarations and only the bytes checked for this host.
#[derive(Debug)]
pub struct VerifiedRelease {
    /// All advertised targets and source identities.
    pub pin: ReleasePin,
    /// Exact raw files by name, including the original `rusty-smithy.json`.
    pub downloads: BTreeMap<String, Vec<u8>>,
}

impl ReleasePin {
    /// Required payloads for this host, excluding the metadata itself.
    ///
    /// # Errors
    /// Rejects incompatible hosts, missing prerequisites or drift from the requested release.
    pub fn required_assets(
        &self,
        request: ReleaseRequest<'_>,
    ) -> Result<Vec<&AssetEvidence>, String> {
        self.select_assets(request, Some(request.host))
    }

    /// Select only model imports for offline validation, regardless of `request.host`.
    /// Binary-only packages return an empty list. All plugin declarations are checked.
    ///
    /// This returns evidence without opening files. Even for an empty list, read the
    /// original metadata from the verified cache using [`Metadata::content`] and call
    /// [`Self::validate_metadata`]. For each model, materialize a non-executable copy
    /// using its pinned size and SHA-256. Keep the copy alive through import.
    /// Use [`Self::required_assets`] and [`Self::replay`] for executable builds.
    ///
    /// # Errors
    /// Rejects invalid or withdrawn releases, mismatched review or coordinates,
    /// incompatible CLI versions, undeclared prerequisites and oversized models.
    pub fn required_models(
        &self,
        request: ReleaseRequest<'_>,
    ) -> Result<Vec<&AssetEvidence>, String> {
        self.select_assets(request, None)
    }

    fn select_assets(
        &self,
        request: ReleaseRequest<'_>,
        executable_host: Option<&str>,
    ) -> Result<Vec<&AssetEvidence>, String> {
        let reviewed = request.reviewed()?;
        if !self.repository.eq_ignore_ascii_case(request.repository)
            || self.tag != request.tag
            || reviewed.is_some_and(|expected| self != expected)
        {
            return Err("release evidence differs from request or review".into());
        }
        self.validate(&mut BTreeSet::new())?;
        let selected = self
            .manifest
            .selected(executable_host, request.dependencies)?;
        let mut remaining = MAX_TOTAL;
        let mut required = Vec::new();
        for file in &self.assets {
            if selected.contains(file.asset.as_str()) {
                if file.size > remaining.min(MAX_ASSET) {
                    return Err("release download limit exceeded".into());
                }
                remaining -= file.size;
                required.push(file);
            }
        }
        Ok(required)
    }

    /// Verify an offline set of original files without network access.
    ///
    /// # Errors
    /// Rejects missing, extra or changed files, invalid metadata and trust mismatches.
    pub fn replay(
        self,
        request: ReleaseRequest<'_>,
        downloads: BTreeMap<String, Vec<u8>>,
    ) -> Result<VerifiedRelease, String> {
        let required = self.required_assets(request)?;
        self.validate_metadata(downloads.get(METADATA).ok_or("missing cached metadata")?)?;
        if downloads.len() != required.len() + 1 {
            return Err("unexpected cached file set".into());
        }
        for file in required {
            verify(
                file,
                downloads.get(&file.asset).ok_or("missing cached asset")?,
            )?;
        }
        Ok(VerifiedRelease {
            pin: self,
            downloads,
        })
    }
}

fn verify(file: &AssetEvidence, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() as u64 != file.size || digest(bytes) != file.sha256 {
        return Err(format!("size or SHA-256 mismatch for {}", file.asset));
    }
    Ok(())
}

#[derive(Debug, Eq, PartialEq)]
struct Upload {
    name: String,
    id: u64,
    size: u64,
    state: String,
    digest: Option<String>,
}

impl Upload {
    fn parse(repo: &str, row: &Value) -> Result<Self, String> {
        let id = positive_id(row)?;
        if row["url"] != asset_url(repo, id) {
            return Err("invalid GitHub asset URL".into());
        }
        Ok(Self {
            name: row["name"]
                .as_str()
                .ok_or("missing GitHub asset name")?
                .into(),
            id,
            size: row["size"].as_u64().ok_or("invalid GitHub asset size")?,
            state: row["state"]
                .as_str()
                .ok_or("invalid GitHub asset state")?
                .into(),
            digest: match &row["digest"] {
                Value::Null => None,
                Value::String(d) => Some(d.clone()),
                _ => return Err("invalid GitHub asset digest".into()),
            },
        })
    }

    fn reconcile(&mut self, embedded: Self) -> Result<(), String> {
        if self.id != embedded.id
            || self.name != embedded.name
            || self.size != embedded.size
            || self.state != embedded.state
            || matches!((&self.digest, &embedded.digest), (Some(a), Some(b)) if a != b)
        {
            return Err("inconsistent release inventory".into());
        }
        if self.digest.is_none() {
            self.digest = embedded.digest;
        }
        Ok(())
    }

    fn evidence(&self, repo: &str, name: &str, sha: &str) -> Result<AssetEvidence, String> {
        if self.name != name
            || self.state != "uploaded"
            || self.size == 0
            || self
                .digest
                .as_ref()
                .is_some_and(|d| *d != format!("sha256:{sha}"))
        {
            return Err(format!("invalid uploaded release asset: {name}"));
        }
        Ok(AssetEvidence {
            asset: self.name.clone(),
            asset_id: self.id,
            url: asset_url(repo, self.id),
            size: self.size,
            sha256: sha.into(),
        })
    }
}

pub(crate) fn positive_id(row: &Value) -> Result<u64, String> {
    row["id"]
        .as_u64()
        .filter(|id| *id > 0)
        .ok_or_else(|| "invalid GitHub ID".into())
}

// Only accept GitHub's backwards pagination links. Targets may contain commas.
fn has_only_back_links(mut value: &str) -> bool {
    loop {
        let Some((target, rest)) = value
            .trim_ascii_start()
            .strip_prefix('<')
            .and_then(|s| s.split_once('>'))
        else {
            return false;
        };
        if target.is_empty() || target.contains('<') {
            return false;
        }
        let Some((key, relations)) = rest
            .trim_ascii_start()
            .strip_prefix(';')
            .and_then(|s| s.split_once('='))
        else {
            return false;
        };
        let mut parts = relations.splitn(2, ',');
        let relation = parts.next().unwrap_or_default().trim_ascii();
        if !key.trim_ascii().eq_ignore_ascii_case("rel")
            || !matches!(
                relation.to_ascii_lowercase().as_str(),
                "prev" | "first" | "\"prev\"" | "\"first\""
            )
        {
            return false;
        }
        let Some(next) = parts.next() else {
            return true;
        };
        value = next;
    }
}

fn inventory(
    transport: &dyn Transport,
    repo: &str,
    release_url: &str,
) -> Result<BTreeMap<String, Upload>, String> {
    let mut uploads = BTreeMap::new();
    let mut ids = BTreeSet::new();
    for page in 1..=11 {
        let (rows, headers) = api_with_headers(
            transport,
            &format!("{release_url}/assets?per_page=100&page={page}"),
            JSON_ACCEPT,
        )?;
        let rows = rows.as_array().ok_or("invalid GitHub asset list")?;
        if rows.len() > 100 || uploads.len() + rows.len() > 1000 {
            return Err("excessive GitHub asset list".into());
        }
        for row in rows {
            let upload = Upload::parse(repo, row)?;
            if !ids.insert(upload.id) {
                return Err("duplicate GitHub asset ID".into());
            }
            let key = upload.name.to_lowercase();
            if uploads.insert(key, upload).is_some() {
                return Err("ambiguous release asset name".into());
            }
        }
        if rows.len() < 100 {
            if !headers
                .get_all(LINK)
                .iter()
                .all(|link| link.to_str().is_ok_and(has_only_back_links))
            {
                return Err("incomplete GitHub asset list".into());
            }
            return Ok(uploads);
        }
    }
    Err("incomplete GitHub asset list".into())
}

#[derive(Debug, Eq, PartialEq)]
struct Snapshot {
    repository: String,
    repository_id: u64,
    release_id: u64,
    published_at: String,
    tip: String,
    commit: String,
    uploads: BTreeMap<String, Upload>,
}

fn snapshot(
    transport: &dyn Transport,
    request: ReleaseRequest<'_>,
    reviewed: Option<&ReleasePin>,
) -> Result<Snapshot, String> {
    let (repository, repository_id) = crate::repository_identity(transport, request.repository)?;
    if reviewed
        .is_some_and(|pin| pin.repository != repository || pin.repository_id != repository_id)
    {
        return Err("GitHub repository identity changed".into());
    }
    let root = format!("https://api.github.com/repos/{repository}");
    let tag = request.tag.replace('+', "%2B");
    let release = api(
        transport,
        &format!("{root}/releases/tags/{tag}"),
        JSON_ACCEPT,
    )?;
    let release_id = positive_id(&release)?;
    let url = format!("{root}/releases/{release_id}");
    let published_at = release["published_at"]
        .as_str()
        .filter(|s| is_timestamp(s))
        .ok_or("unpublished release")?;
    if release["tag_name"] != request.tag
        || release["draft"] != false
        || release["url"] != url
        || reviewed
            .is_some_and(|pin| pin.release_id != release_id || pin.published_at != published_at)
    {
        return Err("expected the exact published release".into());
    }
    let repo = Repository::new(transport, &repository)?;
    let (tip, commit) = tagged::resolve_ref(&repo, &format!("tags/{}", request.tag))?;
    if let ReleaseTrust::Reviewed(review) = request.trust
        && review
            .docs()
            .is_some_and(|docs| docs.source_commit != commit)
    {
        return Err("tag does not match the reviewed docs sourceCommit".into());
    }
    let mut uploads = inventory(transport, &repository, &url)?;
    let mut seen = BTreeSet::new();
    for asset in release["assets"]
        .as_array()
        .ok_or("missing release assets")?
    {
        let embedded = Upload::parse(&repository, asset)?;
        if !seen.insert(embedded.id) {
            return Err("inconsistent release inventory".into());
        }
        uploads
            .get_mut(&embedded.name.to_lowercase())
            .ok_or("inconsistent release inventory")?
            .reconcile(embedded)?;
    }
    Ok(Snapshot {
        repository,
        repository_id,
        release_id,
        published_at: published_at.into(),
        tip,
        commit,
        uploads,
    })
}

impl Snapshot {
    fn metadata(
        &self,
        transport: &dyn Transport,
        reviewed: Option<&ReleasePin>,
    ) -> Result<(Metadata, Vec<u8>), String> {
        let expected = reviewed.map(|p| &p.metadata);
        if let Some(file) = self.uploads.get(METADATA) {
            if file.name != METADATA
                || file.state != "uploaded"
                || !(1..=MAX_METADATA).contains(&file.size)
            {
                return Err("invalid metadata upload".into());
            }
            if let Some(proof) = expected {
                let Metadata::Uploaded(upload) = proof else {
                    return Err("unexpected metadata upload".into());
                };
                if &file.evidence(&self.repository, METADATA, &upload.sha256)? != upload {
                    return Err("metadata upload changed".into());
                }
            }
            let raw = download_release_asset(
                transport,
                &asset_url(&self.repository, file.id),
                file.size,
            )?;
            let evidence = file.evidence(&self.repository, METADATA, &digest(&raw))?;
            if raw.len() as u64 != file.size {
                return Err("truncated metadata upload".into());
            }
            Ok((Metadata::Uploaded(evidence), raw))
        } else {
            match expected {
                Some(Metadata::Uploaded(_)) => {
                    return Err("missing reviewed metadata upload".into());
                }
                Some(Metadata::Tagged { commit, .. }) if *commit != self.commit => {
                    return Err("tag does not match the reviewed commit".into());
                }
                _ => {}
            }
            let repository = Repository::new(transport, &self.repository)?;
            let raw = tagged::metadata(&repository, &self.commit)?;
            Ok((
                Metadata::Tagged {
                    commit: self.commit.clone(),
                    size: raw.len() as u64,
                    sha256: digest(&raw),
                },
                raw,
            ))
        }
    }
}

/// Resolve one release and verify the models and host executables without running them.
///
/// # Errors
/// Fails closed on transport errors, invalid or changed evidence, unsupported hosts,
/// undeclared dependencies and any disagreement with the requested review.
pub fn resolve(
    transport: &dyn Transport,
    request: ReleaseRequest<'_>,
) -> Result<VerifiedRelease, String> {
    let reviewed = request.reviewed()?;
    let source = snapshot(transport, request, reviewed)?;
    let (metadata, raw) = source.metadata(transport, reviewed)?;
    let manifest = Manifest::parse(&raw)?;
    let mut assets = Vec::new();
    for (name, sha) in manifest.advertised(&source.repository)? {
        let upload = source
            .uploads
            .get(&name.to_lowercase())
            .ok_or_else(|| format!("missing asset: {name}"))?;
        assets.push(upload.evidence(&source.repository, name, sha)?);
    }
    let pin = ReleasePin {
        repository: source.repository.clone(),
        repository_id: source.repository_id,
        tag: request.tag.into(),
        release_id: source.release_id,
        published_at: source.published_at.clone(),
        metadata,
        manifest,
        assets,
    };
    let mut downloads = BTreeMap::from([(METADATA.to_owned(), raw)]);
    for file in pin.required_assets(request)? {
        let bytes = download_release_asset(transport, &file.url, file.size)?;
        verify(file, &bytes)?;
        drop(downloads.insert(file.asset.clone(), bytes));
    }
    if snapshot(transport, request, reviewed)? != source {
        return Err("GitHub release changed during resolution".into());
    }
    Ok(VerifiedRelease { pin, downloads })
}
