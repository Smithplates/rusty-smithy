use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Cursor, Read};
use std::path::{Component, Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use clap::{Parser, Subcommand};
use rusty_smithy_build_github::catalog::SearchRelease;
use rusty_smithy_build_github::{
    AssetEvidence, HeaderMap, METADATA, Manifest, Response, Transport,
};
use rusty_smithy_dependency_cache::Blob;
use serde::Serialize;
use serde_json::{Value, json};

use super::catalog::{
    COMMIT, COORDINATE, LIBRARY, LIBRARY_COORDINATE, LIBRARY_MODEL, PUBLISHED, PUBLISHER, REGISTRY,
    REGISTRY_ID, REGISTRY_REF, TAG, TRUST, asset, asset_from_blob, blob, catalog_responses,
    package, registry_config, search_row,
};
use super::release_lock::{ReleaseLock, ReleaseStore, ResolutionMode};

#[derive(Parser)]
#[command(about = "Prepare synthetic registered releases in a disposable Linux CLI cache")]
struct Options {
    #[arg(long)]
    cache_dir: PathBuf,
    #[command(subcommand)]
    source: Source,
}

#[derive(Subcommand)]
enum Source {
    /// Resolve against staged files. Use an empty cache for cold, or reuse it for warm.
    Online {
        #[arg(long)]
        dist: PathBuf,
        /// Optional second publisher executable: smithy-benchmark-types for this host.
        #[arg(long)]
        structs: Option<PathBuf>,
    },
    /// Replay verified cache receipts without staged files or a transport.
    Offline,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
enum Category {
    Catalog,
    PublisherApi,
    Manifest,
    Model,
    Executable,
}

#[derive(Default, Serialize)]
struct Traffic {
    requests: u64,
    bytes: u64,
    cache_hits: usize,
}

type Metrics = BTreeMap<Category, Traffic>;

fn empty_metrics() -> Metrics {
    [
        Category::Catalog,
        Category::PublisherApi,
        Category::Manifest,
        Category::Model,
        Category::Executable,
    ]
    .into_iter()
    .map(|category| (category, Traffic::default()))
    .collect()
}

struct CountedBody {
    inner: Box<dyn Read>,
    category: Category,
    metrics: Rc<RefCell<Metrics>>,
}

impl Read for CountedBody {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(output)?;
        self.metrics
            .borrow_mut()
            .get_mut(&self.category)
            .unwrap()
            .bytes += count as u64;
        Ok(count)
    }
}

struct Reply {
    category: Category,
    body: Rc<[u8]>,
}

struct Fixture<C> {
    catalog: C,
    publisher: BTreeMap<String, Reply>,
    metrics: Rc<RefCell<Metrics>>,
}

impl<C: Transport> Transport for Fixture<C> {
    fn get(&self, url: &str, accept: &str) -> Result<Response, String> {
        let (category, mut response) = if let Some(reply) = self.publisher.get(url) {
            let expected = if reply.category == Category::PublisherApi {
                "application/vnd.github+json"
            } else {
                "application/octet-stream"
            };
            if accept != expected {
                return Err(format!("unexpected fixture media type: {accept} for {url}"));
            }
            (
                reply.category,
                Response {
                    status: 200,
                    headers: HeaderMap::new(),
                    body: Box::new(Cursor::new(Rc::clone(&reply.body))),
                },
            )
        } else {
            if !url.starts_with("https://api.github.com/repos/example/catalog/")
                && url != "https://api.github.com/repos/example/catalog"
            {
                return Err(format!("unexpected fixture request: {url}"));
            }
            (Category::Catalog, self.catalog.get(url, accept)?)
        };
        self.metrics
            .borrow_mut()
            .get_mut(&category)
            .unwrap()
            .requests += 1;
        response.body = Box::new(CountedBody {
            inner: response.body,
            category,
            metrics: Rc::clone(&self.metrics),
        });
        Ok(response)
    }
}

struct Publisher {
    repository: &'static str,
    id: u64,
    metadata: Vec<u8>,
    manifest: Manifest,
    payloads: Vec<Payload>,
}

struct Payload {
    name: String,
    category: Category,
    bytes: Vec<u8>,
    content: Blob,
}

impl Payload {
    fn new(name: String, category: Category, bytes: Vec<u8>) -> Self {
        let content = blob(&bytes);
        Self {
            name,
            category,
            bytes,
            content,
        }
    }
}

fn read(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|error| format!("{}: {error}", path.display()))
}

fn smithplates(dist: &Path) -> Result<Publisher, String> {
    let metadata = read(&dist.join(METADATA))?;
    let manifest: Manifest = serde_json::from_slice(&metadata)
        .map_err(|error| format!("staged Smithplates manifest: {error}"))?;
    let Some([plugin]) = manifest.plugins.as_deref() else {
        return Err("expected one staged Smithplates plugin".into());
    };
    let models = manifest
        .models
        .as_deref()
        .filter(|models| models.len() == 5)
        .ok_or("expected five staged Smithplates model assets")?;
    if plugin.name != "smithplates" || plugin.targets.len() != 1 {
        return Err("expected the staged smithplates provider for one host".into());
    }
    let target = plugin
        .targets
        .get(super::HOST)
        .ok_or("missing staged executable for this host")?;
    let payloads = models
        .iter()
        .map(|file| (file, Category::Model))
        .chain([(target, Category::Executable)])
        .map(|(file, category)| {
            if Path::new(&file.asset).file_name() != Some(OsStr::new(&file.asset)) {
                return Err(format!("expected a flat staged filename: {}", file.asset));
            }
            let bytes = read(&dist.join(&file.asset))?;
            let payload = Payload::new(file.asset.clone(), category, bytes);
            if payload.content.sha256.to_string() != file.sha256 {
                return Err(format!("staged asset SHA-256 mismatch: {}", file.asset));
            }
            Ok(payload)
        })
        .collect::<Result<_, String>>()?;
    Ok(Publisher {
        repository: PUBLISHER,
        id: 100,
        metadata,
        manifest,
        payloads,
    })
}

fn checks(structs: Option<&Path>) -> Result<Publisher, String> {
    let mut manifest = json!({
        "schemaVersion":1, "name":"Synthetic checks fixture", "authors":["Synthetic fixture publisher"],
        "description":"Independent local fixture for registered release resolution.", "version":"1.0.0"
    });
    let payload = if let Some(path) = structs {
        let payload = Payload::new(
            "smithy-benchmark-types".into(),
            Category::Executable,
            read(path)?,
        );
        manifest["plugins"] = json!([{
            "name":"structs", "protocol":"smithy-run-v1", "args":["rust","--capture"],
            "targets":{(super::HOST):{"asset":payload.name,"sha256":payload.content.sha256}}
        }]);
        payload
    } else {
        let payload = Payload::new(
            "library.smithy".into(),
            Category::Model,
            LIBRARY_MODEL.to_vec(),
        );
        manifest["models"] = json!([{"asset":payload.name,"sha256":payload.content.sha256}]);
        payload
    };
    let metadata = serde_json::to_vec(&manifest).unwrap();
    let manifest = serde_json::from_value(manifest).unwrap();
    Ok(Publisher {
        repository: LIBRARY,
        id: 500,
        metadata,
        manifest,
        payloads: vec![payload],
    })
}

fn upload(file: &AssetEvidence) -> Value {
    json!({"id":file.asset_id, "name":file.asset, "url":file.url, "size":file.size,
        "digest":format!("sha256:{}", file.sha256), "state":"uploaded"})
}

impl Publisher {
    fn register(mut self, replies: &mut BTreeMap<String, Reply>) -> (SearchRelease, Vec<u8>) {
        let repository = self.repository;
        let id = self.id;
        let base = format!("https://api.github.com/repos/{repository}");
        let release_id = id + 100;
        let release_url = format!("{base}/releases/{release_id}");
        self.payloads.sort_by(|a, b| a.name.cmp(&b.name));
        let assets: Vec<_> = self
            .payloads
            .iter()
            .enumerate()
            .map(|(index, payload)| {
                asset_from_blob(
                    repository,
                    &payload.name,
                    id + 201 + index as u64,
                    payload.content,
                )
            })
            .collect();
        let row = search_row(repository, id, &self.manifest);
        let package = package(repository, id, &self.metadata, &assets);
        let metadata = asset(repository, METADATA, id + 200, &self.metadata);
        let inventory: Vec<_> = std::iter::once(&metadata)
            .chain(&assets)
            .map(upload)
            .collect();
        for (url, body) in [
            (base.clone(), json!({"id":id, "full_name":repository})),
            (
                format!("{base}/releases/tags/{TAG}"),
                json!({
                    "id":release_id, "tag_name":TAG, "url":release_url,
                    "published_at":PUBLISHED, "draft":false, "assets":inventory
                }),
            ),
            (
                format!("{base}/git/ref/tags/{TAG}"),
                json!({
                    "ref":format!("refs/tags/{TAG}"), "object":{"type":"commit","sha":format!("{id:040x}")}
                }),
            ),
            (
                format!("{release_url}/assets?per_page=100&page=1"),
                json!(inventory),
            ),
        ] {
            drop(replies.insert(
                url,
                Reply {
                    category: Category::PublisherApi,
                    body: serde_json::to_vec(&body).unwrap().into(),
                },
            ));
        }
        drop(replies.insert(
            metadata.url,
            Reply {
                category: Category::Manifest,
                body: self.metadata.into(),
            },
        ));
        for (file, payload) in assets.into_iter().zip(self.payloads) {
            drop(replies.insert(
                file.url,
                Reply {
                    category: payload.category,
                    body: payload.bytes.into(),
                },
            ));
        }
        (row, package)
    }
}

fn online_fixture(
    dist: &Path,
    structs: Option<&Path>,
    metrics: &Rc<RefCell<Metrics>>,
) -> Result<impl Transport + use<>, String> {
    let mut publisher = BTreeMap::new();
    let (tools_row, tools) = smithplates(dist)?.register(&mut publisher);
    let (checks_row, checks) = checks(structs)?.register(&mut publisher);
    Ok(Fixture {
        catalog: catalog_responses(COMMIT, &[tools_row, checks_row], &tools, &checks),
        publisher,
        metrics: Rc::clone(metrics),
    })
}

fn cache_hits(lock: &ReleaseLock, prior: &BTreeSet<std::ffi::OsString>, metrics: &mut Metrics) {
    for entry in lock.packages.values() {
        let pin = &entry.pin;
        let cached = |digest: &str| usize::from(prior.contains(OsStr::new(digest)));
        metrics.get_mut(&Category::Manifest).unwrap().cache_hits +=
            cached(pin.metadata.content().1);
        for file in &pin.assets {
            let is_model = pin
                .manifest
                .models
                .iter()
                .flatten()
                .any(|model| model.asset == file.asset);
            let category = if is_model {
                Category::Model
            } else {
                Category::Executable
            };
            metrics.get_mut(&category).unwrap().cache_hits += cached(&file.sha256);
        }
    }
}

fn prepare(cache_dir: &Path, source: &Source) -> Result<Value, String> {
    let cache_dir = std::path::absolute(cache_dir).map_err(|error| error.to_string())?;
    if cache_dir
        .components()
        .any(|part| part == Component::ParentDir)
    {
        return Err("cache directory must not contain `..`".into());
    }

    let metrics = Rc::new(RefCell::new(empty_metrics()));
    let transport = match source {
        Source::Online { dist, structs } => {
            Some(online_fixture(dist, structs.as_deref(), &metrics)?)
        }
        Source::Offline => None,
    };
    let store = ReleaseStore::new(&cache_dir)?;
    let prior = fs::read_dir(cache_dir.join("github/releases"))
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|file| file.file_name()))
                .collect()
        })
        .map_err(|error| format!("fixture cache: {error}"))?;
    let mut config = registry_config();
    config.dependencies = vec![COORDINATE.parse()?, LIBRARY_COORDINATE.parse()?];
    let start = Instant::now();
    let lock = store.resolve(
        &config,
        transport
            .as_ref()
            .map(|fixture| -> &dyn Transport { fixture }),
        None,
        ResolutionMode::PreferCached,
        &[],
    )?;
    let ns = start.elapsed().as_nanos();
    let mut metrics = metrics.borrow_mut();
    cache_hits(&lock, &prior, &mut metrics);
    let mode = if transport.is_some() {
        "online"
    } else {
        // One names index, one search index, and one package receipt per publisher.
        metrics.get_mut(&Category::Catalog).unwrap().cache_hits = 2 + lock.packages.len();
        "offline"
    };
    Ok(json!({
        "schema_version":1, "fixture":"synthetic", "mode":mode, "resolution_ns":ns,
        "trust_registry":TRUST, "metrics":*metrics,
        "github":{
            "repositories":[{"id":REGISTRY_ID,"repository":REGISTRY,"ref":REGISTRY_REF}],
            "dependencies":[COORDINATE,LIBRARY_COORDINATE]
        }
    }))
}

pub(super) fn run() -> Result<(), String> {
    let options = Options::parse();
    let summary = prepare(&options.cache_dir, &options.source)?;
    println!("{summary}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use test_case::test_case;

    use super::*;

    fn stage(dist: &Path) -> Vec<u8> {
        let models: Vec<_> = (0..5)
            .rev()
            .map(|index| {
                let name = format!("model-{index}.smithy");
                let raw = format!("$version: \"2.0\"\nnamespace fixture\nstring Model{index}\n");
                fs::write(dist.join(&name), &raw).unwrap();
                json!({"asset":name,"sha256":blob(raw.as_bytes()).sha256.to_string()})
            })
            .collect();
        // Resolution checks bytes without executing either provider.
        let executable = b"this is not a runnable provider";
        fs::write(dist.join("smithplates"), executable).unwrap();
        let raw = serde_json::to_vec_pretty(&json!({
            "schemaVersion":1,"name":"Smithplates test stub","description":"Test stub metadata.",
            "authors":["Test author"],"version":"0.1.0","languages":["rust","java"],
            "models":models,"plugins":[{
                "name":"smithplates","protocol":"smithy-run-v1","args":["{output}"],
                "targets":{(crate::HOST):{"asset":"smithplates","sha256":blob(executable).sha256.to_string()}}
            }]
        })).unwrap();
        fs::write(dist.join(METADATA), &raw).unwrap();
        raw
    }

    #[test_case(false, 6, 1; "model only second publisher")]
    #[test_case(true, 5, 2; "independent second executable")]
    fn measures_cold_warm_and_offline(include_structs: bool, models: u64, executables: u64) {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().canonicalize().unwrap();
        let dist = root_path.join("dist");
        fs::create_dir(&dist).unwrap();
        let raw = stage(&dist);
        let structs = include_structs.then(|| {
            let path = dist.join("structs");
            fs::write(&path, b"another non-runnable provider").unwrap();
            path
        });
        let cache = root_path.join("private");
        let online = Source::Online { dist, structs };
        let cold = prepare(&cache, &online).unwrap();
        let cold_metrics = &cold["metrics"];
        assert_eq!(cold["fixture"], "synthetic");
        assert_eq!(cold_metrics["manifest"]["requests"], 2);
        assert_eq!(cold_metrics["model"]["requests"], models);
        assert_eq!(cold_metrics["executable"]["requests"], executables);
        assert_eq!(cold_metrics["executable"]["cache_hits"], 0);
        assert!(cold_metrics["executable"]["bytes"].as_u64().unwrap() > 0);
        assert_eq!(
            fs::read(
                cache
                    .join("github/releases")
                    .join(blob(&raw).sha256.to_string())
            )
            .unwrap(),
            raw
        );

        let warm = prepare(&cache, &online).unwrap();
        assert_eq!(warm["metrics"]["catalog"], cold_metrics["catalog"]);
        let offline = prepare(&cache, &Source::Offline).unwrap();
        for (category, count) in [
            ("manifest", 2),
            ("model", models),
            ("executable", executables),
        ] {
            let expected = json!({"requests":0,"bytes":0,"cache_hits":count});
            assert_eq!(warm["metrics"][category], expected);
            assert_eq!(offline["metrics"][category], expected);
        }
        assert_eq!(
            offline["metrics"]["catalog"],
            json!({"requests":0,"bytes":0,"cache_hits":4})
        );
        assert_eq!(offline["metrics"]["publisher_api"]["requests"], 0);
        assert!(!root_path.join("rusty-smithy.lock").exists());
    }

    #[test_case(true; "online before reading staged files")]
    #[test_case(false; "offline before opening the cache")]
    fn rejects_cache_with_parent_component(online: bool) {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().canonicalize().unwrap();
        let nested = root_path.join("nested");
        fs::create_dir(&nested).unwrap();
        let cache = nested.join("../private");
        let source = if online {
            Source::Online {
                dist: root_path.join("missing-dist"),
                structs: None,
            }
        } else {
            Source::Offline
        };
        assert_eq!(
            prepare(&cache, &source).unwrap_err(),
            "cache directory must not contain `..`"
        );
        assert!(!cache.exists());
    }

    #[test_case("model-0.smithy"; "model")]
    #[test_case("smithplates"; "executable")]
    fn rejects_changed_staged_bytes(name: &str) {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path().canonicalize().unwrap();
        drop(stage(&root_path));
        fs::write(root_path.join(name), b"changed").unwrap();
        let cache = root_path.join("private");
        let online = Source::Online {
            dist: root_path,
            structs: None,
        };
        assert_eq!(
            prepare(&cache, &online).unwrap_err(),
            format!("staged asset SHA-256 mismatch: {name}")
        );
        assert!(!cache.exists());
    }
}
