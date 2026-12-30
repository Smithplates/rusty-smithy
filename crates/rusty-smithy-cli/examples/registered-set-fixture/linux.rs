use std::collections::BTreeMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;

use clap::Parser;
use rusty_smithy_build_config::is_github_repository;
use rusty_smithy_build_github::{
    AssetEvidence, HeaderMap, METADATA, Metadata, ReleasePin, Response, Transport, parse_package,
};
use rusty_smithy_dependency_cache::{Blob, Digest};
use serde_json::{Value, json};
use sha1::{Digest as _, Sha1};
use sha2::Sha256;

use super::catalog::{REGISTRY, REGISTRY_ID, REGISTRY_REF, TRUST, registry_config};
use super::release_lock::{ReleaseLock, ReleaseStore, ResolutionMode, asset_blob};

const LIST: &str = "plugin_list_index.txt";
const SEARCH: &str = "search-index.json";
const DEFAULT_TAG: &str = "v0.1.0";

#[derive(Parser)]
#[command(about = "Warm a private Linux CLI cache from a local Smithplates registry rehearsal")]
pub(super) struct Options {
    /// Disposable cache outside the consumer project.
    #[arg(long, value_name = "CACHE")]
    cache_dir: PathBuf,
    /// Trusted directory containing `plugin_db/` and `releases/Smithplates/`.
    #[arg(long)]
    root: PathBuf,
}

impl Options {
    pub(super) fn prepare(&self) -> Result<Value, String> {
        let cache = std::path::absolute(&self.cache_dir).map_err(|e| e.to_string())?;
        if cache.components().any(|part| part == Component::ParentDir) {
            return Err("cache directory must not contain `..`".into());
        }

        let mut fixture = Fixture::default();
        fixture.load(&self.root)?;
        let mut config = registry_config();
        config.dependencies = fixture
            .coordinates
            .iter()
            .map(|s| s.parse())
            .collect::<Result<_, _>>()?;
        // Check the staged bytes even when every requested blob is already cached.
        let store = ReleaseStore::new(&cache)?;
        let lock = store.resolve(
            &config,
            Some(&fixture),
            None,
            ResolutionMode::RefreshPublisher,
            &[],
        )?;
        fixture.report(&lock)
    }
}

#[derive(Default)]
struct Fixture {
    coordinates: Vec<String>,
    advisories: Vec<Value>,
    api: BTreeMap<String, Value>,
    blobs: BTreeMap<String, Rc<[u8]>>,
    uploads: BTreeMap<String, PathBuf>,
}

impl Transport for Fixture {
    fn get(&self, url: &str, accept: &str) -> Result<Response, String> {
        let unexpected = || format!("unexpected fixture request: {url} ({accept})");
        let body: Box<dyn Read> = match accept {
            "application/vnd.github+json" => Box::new(Cursor::new(
                self.api.get(url).ok_or_else(unexpected)?.to_string(),
            )),
            "application/vnd.github.raw+json" => Box::new(Cursor::new(Rc::clone(
                self.blobs.get(url).ok_or_else(unexpected)?,
            ))),
            "application/octet-stream" => {
                let path = self.uploads.get(url).ok_or_else(unexpected)?;
                Box::new(fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?)
            }
            _ => return Err(unexpected()),
        };
        Ok(Response {
            status: 200,
            headers: HeaderMap::new(),
            body,
        })
    }
}

fn staged_metadata(path: &Path) -> Result<fs::Metadata, String> {
    let info = path
        .symlink_metadata()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if info.is_symlink() {
        return Err(format!("unexpected rehearsal symlink: {}", path.display()));
    }
    Ok(info)
}

fn staged_directory(parent: &Path, relative: &str) -> Result<PathBuf, String> {
    let mut path = parent.to_owned();
    for name in Path::new(relative) {
        path.push(name);
        if !staged_metadata(&path)?.is_dir() {
            return Err(format!("expected a directory: {}", path.display()));
        }
    }
    Ok(path)
}

fn file_size(path: &Path) -> Result<u64, String> {
    let info = staged_metadata(path)?;
    if !info.is_file() {
        return Err(format!("expected a regular file: {}", path.display()));
    }
    Ok(info.len())
}

fn read_catalog_file(path: &Path) -> Result<Vec<u8>, String> {
    if file_size(path)? > 8 * 1024 * 1024 {
        return Err(format!("catalog file exceeds 8 MiB: {}", path.display()));
    }
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn verify_upload(path: &Path, file: &AssetEvidence) -> Result<Blob, String> {
    if file_size(path)? != file.size {
        return Err(format!(
            "staged size differs from review: {}",
            path.display()
        ));
    }
    let failure = |e| format!("{}: {e}", path.display());
    let mut input = fs::File::open(path)
        .map_err(failure)?
        .take(file.size.saturating_add(1));
    let mut hash = Sha256::new();
    let mut size = 0;
    let mut buffer = [0; 8192];
    loop {
        let count = input.read(&mut buffer).map_err(failure)?;
        if count == 0 {
            break;
        }
        hash.update(&buffer[..count]);
        size += count as u64;
    }
    let actual = Blob {
        size,
        sha256: Digest(hash.finalize().into()),
    };
    if actual != asset_blob(file)? {
        return Err(format!(
            "staged size or SHA-256 mismatch: {}",
            path.display()
        ));
    }
    Ok(actual)
}

impl Fixture {
    fn report(self, lock: &ReleaseLock) -> Result<Value, String> {
        // Check the project's canonical lock size without writing it.
        drop(
            lock.encode()
                .map_err(|e| format!("cannot encode rusty-smithy.lock: {e}"))?,
        );
        let mut report = json!({
            "schema_version": 1, "fixture": "synthetic", "trust_registry": TRUST,
            "github": {
                "repositories": [{"id": REGISTRY_ID, "repository": REGISTRY, "ref": REGISTRY_REF}],
                "dependencies": self.coordinates
            }
        });
        if !self.advisories.is_empty() {
            report["advisories"] = Value::Array(self.advisories);
        }
        Ok(report)
    }

    fn load(&mut self, root: &Path) -> Result<(), String> {
        let db = staged_directory(root, "plugin_db")?;
        let names = read_catalog_file(&db.join(LIST))?;
        let search = read_catalog_file(&db.join(SEARCH))?;
        if names.is_empty() {
            return Err("empty rehearsal package list".into());
        }
        let records = staged_directory(&db, "packages/smithplates")?;
        let releases = staged_directory(root, "releases")?;
        let mut packages = Vec::new();
        for key in str::from_utf8(&names)
            .map_err(|e| format!("{LIST}: {e}"))?
            .lines()
        {
            let name = key
                .strip_prefix("smithplates/")
                .filter(|_| is_github_repository(key) && key == key.to_ascii_lowercase())
                .ok_or("expected a lowercase smithplates/repo in the package list")?;
            let filename = format!("{name}.json");
            let path = records.join(&filename);
            let raw = read_catalog_file(&path)?;
            let package = parse_package(&raw).map_err(|e| format!("{}: {e}", path.display()))?;
            let [release] = package.releases.as_slice() else {
                return Err(format!("{key}: expected only one registered release"));
            };
            let pin = release.pin();
            if !pin.repository.starts_with("Smithplates/")
                || !pin.repository.eq_ignore_ascii_case(key)
            {
                return Err(format!("{key}: expected matching Smithplates repository"));
            }
            let tags: &[&str] = if pin.repository == "Smithplates/Smithplates" {
                &[DEFAULT_TAG, "rust-v0.1.0"]
            } else {
                &[DEFAULT_TAG]
            };
            if !tags.contains(&pin.tag.as_str()) {
                return Err(format!("{key}: expected tag {}", tags.join(" or ")));
            }
            if pin.manifest.version != "0.1.0" {
                return Err(format!("{key}: expected version 0.1.0"));
            }
            if let Some(advisory) = release.advisory() {
                self.advisories.push(json!({
                    "repository": pin.repository, "tag": pin.tag,
                    "status": release.status(), "advisory": advisory
                }));
            }
            self.add_release(&releases, pin)?;
            self.coordinates
                .push(format!("{}:{}", pin.repository, pin.tag));
            packages.push(self.add_blob(&filename, raw));
        }

        let owner = self.add_tree("smithplates", packages);
        let directory = self.add_tree("packages", vec![owner]);
        let list = self.add_blob(LIST, names);
        let rows = self.add_blob(SEARCH, search);
        let database = self.add_tree("plugin_db", vec![directory, list, rows]);
        let tree = self.add_tree("", vec![database]);
        // A different snapshot needs its own immutable catalog receipts.
        let commit = hex::encode(Sha1::digest(tree.to_string()));
        let base = self.add_repository(REGISTRY, 42, &format!("heads/{REGISTRY_REF}"), &commit);
        drop(self.api.insert(
            format!("{base}/git/commits/{commit}"),
            json!({"sha": commit, "tree": tree}),
        ));
        Ok(())
    }

    fn add_repository(&mut self, name: &str, id: u64, reference: &str, commit: &str) -> String {
        let base = format!("https://api.github.com/repos/{name}");
        self.api.extend([
            (base.clone(), json!({"id": id, "full_name": name})),
            (
                format!("{base}/git/ref/{reference}"),
                json!({
                    "ref": format!("refs/{reference}"), "object": {"type": "commit", "sha": commit}
                }),
            ),
        ]);
        base
    }

    fn add_blob(&mut self, name: &str, raw: Vec<u8>) -> Value {
        let size = raw.len();
        let digest = Sha1::new()
            .chain_update(format!("blob {size}\0"))
            .chain_update(&raw)
            .finalize();
        let sha = hex::encode(digest);
        let url = format!("https://api.github.com/repos/{REGISTRY}/git/blobs/{sha}");
        drop(self.blobs.insert(url, raw.into()));
        json!({"path": name, "type": "blob", "mode": "100644", "sha": sha, "size": size})
    }

    fn add_tree(&mut self, name: &str, entries: Vec<Value>) -> Value {
        let entries = Value::Array(entries);
        let sha = hex::encode(Sha1::digest(entries.to_string()));
        let url = format!("https://api.github.com/repos/{REGISTRY}/git/trees/{sha}");
        drop(self.api.insert(
            url,
            json!({"sha": sha, "truncated": false, "tree": entries}),
        ));
        json!({"path": name, "type": "tree", "mode": "040000", "sha": sha})
    }

    fn add_release(&mut self, releases: &Path, pin: &ReleasePin) -> Result<(), String> {
        let Metadata::Uploaded(metadata) = &pin.metadata else {
            return Err(format!("{}: expected uploaded {METADATA}", pin.repository));
        };
        // parse_package already checked flat filenames and canonical asset URLs.
        let directory = staged_directory(releases, &pin.repository)?;
        let mut uploads = Vec::new();
        for file in std::iter::once(metadata).chain(&pin.assets) {
            let path = directory.join(&file.asset);
            let actual = verify_upload(&path, file)?;
            drop(self.uploads.insert(file.url.clone(), path));
            uploads.push(json!({
                "id": file.asset_id, "name": file.asset, "url": file.url, "size": actual.size,
                "state": "uploaded", "digest": format!("sha256:{}", actual.sha256)
            }));
        }
        let base = self.add_repository(
            &pin.repository,
            pin.repository_id,
            &format!("tags/{}", pin.tag),
            &format!("{:040x}", pin.release_id),
        );
        let release = format!("{base}/releases/{}", pin.release_id);
        drop(self.api.insert(
            format!("{base}/releases/tags/{}", pin.tag),
            json!({
                "id": pin.release_id, "url": release, "tag_name": pin.tag,
                "published_at": pin.published_at, "draft": false, "assets": uploads
            }),
        ));
        // A full last page requires one more empty response.
        for page in 0..=uploads.len() / 100 {
            let rows = uploads.iter().skip(page * 100).take(100).cloned().collect();
            let url = format!("{release}/assets?per_page=100&page={}", page + 1);
            drop(self.api.insert(url, Value::Array(rows)));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
