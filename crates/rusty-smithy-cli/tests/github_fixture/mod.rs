use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rusty_smithy_build_github::catalog::CatalogCache;
use rusty_smithy_build_github::{METADATA, Status};
use rusty_smithy_dependency_cache::{Cache, Digest};
use serde_json::{Value, json};
use tempfile::TempDir;
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

mod catalog;

pub(super) use catalog::{COMMIT, COORDINATE, TRUST, blob};
use catalog::{
    LIBRARY, LIBRARY_COORDINATE, LIBRARY_MODEL, NEXT_COMMIT, PUBLISHER, REGISTRY, REGISTRY_REF,
    TAG, asset, catalog_responses, package, registry_config, search_row,
};
pub(super) const HOST: &str = "x86_64-unknown-linux-gnu";
pub(super) const PROJECT_MODEL: &str = r#"$version: "2.0"
namespace project
use release#Payload
use local#Imported

structure Visible {
    released: Payload
    local: Imported
}

@tags(["internal"])
string Hidden
"#;

pub(super) const SECOND_TRUST: &str = "second=other/catalog@main";
pub(super) const CONFIG: &str = "smithy-build.json";
pub(super) const LOCK: &str = "rusty-smithy.lock";
pub(super) const RELEASE_MODEL: &[u8] = b"$version: \"2.0\"\nnamespace release\nstring Payload\n";
pub(super) const EXECUTABLE: &[u8] = br#"#!/bin/sh
set -eu
printf '%s\n' "$SMITHY_ARTIFACT_NAME" >> "$SMITHY_ROOT_DIR/started"
test "$2" = "$PWD"
test "$2" = "$SMITHY_PLUGIN_DIR"
test "$2" != "$SMITHY_ROOT_DIR/out/public/$SMITHY_ARTIFACT_NAME"
/bin/cat > model.json
/bin/cat "$1" > settings.json
"#;
pub(super) const BLOCKING_EXECUTABLE: &[u8] = br#"#!/bin/sh
set -eu
/bin/cat > model.json
printf '%s\n' "$PWD" > "$SMITHY_ROOT_DIR/pending"
/bin/mv "$SMITHY_ROOT_DIR/pending" "$SMITHY_ROOT_DIR/ready"
tries=0
while [ "$tries" -lt 300 ]; do
    test ! -f "$SMITHY_ROOT_DIR/proceed" || exit 0
    /bin/sleep 0.1
    tries=$((tries + 1))
done
exit 1
"#;

pub(super) fn model_jar(path: &Path) {
    let mut jar = ZipWriter::new(fs::File::create(path).unwrap());
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    for (name, body) in [
        ("META-INF/smithy/manifest", "local.smithy\n"),
        (
            "META-INF/smithy/local.smithy",
            "$version: \"2.0\"\nnamespace local\nstring Imported\n",
        ),
        ("META-INF/smithy/unlisted.smithy", "This is not Smithy"),
        (
            "META-INF/services/software.amazon.smithy.build.SmithyBuildPlugin",
            "NonexistentProvider\n",
        ),
    ] {
        jar.start_file(name, options).unwrap();
        jar.write_all(body.as_bytes()).unwrap();
    }
    drop(jar.finish().unwrap());
}

fn seed_catalog(
    cache: &Path,
    metadata: &[u8],
    library: Option<&[u8]>,
    executable: (&str, &[u8]),
) -> Digest {
    let tools = package(
        PUBLISHER,
        100,
        metadata,
        &[
            asset(PUBLISHER, executable.0, 301, executable.1),
            asset(PUBLISHER, "traits.smithy", 302, RELEASE_MODEL),
        ],
    );
    let mut rows = vec![search_row(
        PUBLISHER,
        100,
        &serde_json::from_slice(metadata).unwrap(),
    )];
    let checks = library.map_or_else(Vec::new, |metadata| {
        rows.push(search_row(
            LIBRARY,
            500,
            &serde_json::from_slice(metadata).unwrap(),
        ));
        package(
            LIBRARY,
            500,
            metadata,
            &[asset(LIBRARY, "library.smithy", 701, LIBRARY_MODEL)],
        )
    });
    let git = catalog_responses(COMMIT, &rows, &tools, &checks);

    let cache = CatalogCache::new(cache.join("github/catalog")).unwrap();
    let config = registry_config();
    let catalog = cache.refresh(&config, &git).unwrap();
    for (publisher, metadata) in [(PUBLISHER, Some(metadata)), (LIBRARY, library)] {
        if let Some(metadata) = metadata {
            let record = catalog.package(publisher, None).unwrap().unwrap();
            let release = record.package.release(TAG).unwrap();
            release.pin().validate_metadata(metadata).unwrap();
        }
    }
    blob(&tools).sha256
}

pub(super) struct Project {
    directory: TempDir,
    pub(super) root: PathBuf,
    pub(super) cache: PathBuf,
    pub(super) config: Value,
    pub(super) metadata: Vec<u8>,
    pub(super) reviewed_record: Digest,
}

impl Project {
    pub(super) fn new(provider_names: &[&str]) -> Self {
        Self::with_publishers(provider_names, false)
    }

    pub(super) fn with_publishers(provider_names: &[&str], include_library: bool) -> Self {
        Self::with_executable(
            provider_names,
            include_library,
            ("report-linux", EXECUTABLE),
        )
    }

    pub(super) fn with_executable(
        provider_names: &[&str],
        include_library: bool,
        executable: (&str, &[u8]),
    ) -> Self {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        let cache = directory.path().join("private");
        fs::create_dir(&root).unwrap();
        fs::write(root.join("model.smithy"), PROJECT_MODEL).unwrap();
        model_jar(&root.join("local.jar"));
        let mut config = json!({
            "version":"1.0",
            "sources":["model.smithy"],
            "imports":["local.jar"],
            "outputDirectory":"out",
            "github":{
                "dependencies":[COORDINATE],
                "repositories":[{"id":"fixture","repository":REGISTRY,"ref":REGISTRY_REF}]
            },
            "projections":{"public":{
                "transforms":[{"name":"excludeShapesByTag","args":{"tags":["internal"]}}],
                "plugins":{
                    "report::client":{"role":"caller"},
                    "report::server":{"role":"handler"},
                    "sources::inputs":{}
                }
            }}
        });
        let plugins: Vec<_> = provider_names
            .iter()
            .map(|name| {
                json!({
                    "name":name,"protocol":"smithy-run-v1","args":["{settings}","{output}"],
                    "targets":{HOST:{"asset":executable.0,"sha256":blob(executable.1).sha256.to_string()}}
                })
            })
            .collect();
        let metadata = serde_json::to_vec(&json!({
            "schemaVersion":1,"name":"Example tools","description":"Produce projected models.",
            "authors":["Example Publisher"],"version":"1.0.0","plugins":plugins,
            "models":[{"asset":"traits.smithy","sha256":blob(RELEASE_MODEL).sha256.to_string()}]
        }))
        .unwrap();
        let library = include_library.then(|| {
            config["github"]["dependencies"] = json!([COORDINATE, LIBRARY_COORDINATE]);
            serde_json::to_vec(&json!({
                "schemaVersion":1,"name":"Other library","description":"Share a model.",
                "authors":["Another Publisher"],"version":"1.0.0",
                "models":[{"asset":"library.smithy","sha256":blob(LIBRARY_MODEL).sha256.to_string()}]
            }))
            .unwrap()
        });
        let reviewed_record = seed_catalog(&cache, &metadata, library.as_deref(), executable);
        let project = Self {
            directory,
            root,
            cache,
            config,
            metadata,
            reviewed_record,
        };
        project.save();
        for raw in [project.metadata.as_slice(), executable.1, RELEASE_MODEL] {
            project.seed_blob(raw);
        }
        if let Some(library) = library {
            project.seed_blob(&library);
            project.seed_blob(LIBRARY_MODEL);
        }
        project
    }

    pub(super) fn save(&self) {
        fs::write(
            self.root.join(CONFIG),
            serde_json::to_vec(&self.config).unwrap(),
        )
        .unwrap();
    }

    pub(super) fn seed_blob(&self, raw: &[u8]) {
        let cache = Cache::new(self.cache.join("github/releases")).unwrap();
        cache.put_verified(blob(raw), raw).unwrap();
    }

    pub(super) fn blob_path(&self, raw: &[u8]) -> PathBuf {
        self.cache
            .join("github/releases")
            .join(blob(raw).sha256.to_string())
    }

    pub(super) fn corrupt_blob(&self, raw: &[u8]) {
        let mut damaged = raw.to_vec();
        damaged[0] ^= 1;
        fs::write(self.blob_path(raw), damaged).unwrap();
    }

    pub(super) fn online_command(&self, action: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rusty-smithy"));
        let _ = command
            .current_dir(&self.root)
            .env_clear()
            .arg("--cache-dir")
            .arg(&self.cache)
            .arg(action);
        command
    }

    pub(super) fn command(&self, action: &str) -> Command {
        let mut command = self.online_command(action);
        if matches!(action, "fetch" | "build") {
            let _ = command.arg("--offline");
        }
        command
    }

    pub(super) fn run(&self, action: &str, args: &[&str]) -> Output {
        self.command(action)
            .args(["--trust-registry", TRUST])
            .args(args)
            .output()
            .unwrap()
    }

    pub(super) fn idle(&self) {
        assert!(!self.root.join("started").exists(), "a plugin ran");
        assert!(!self.root.join("out").exists(), "build output was created");
    }

    pub(super) fn fetch(&self) -> Vec<u8> {
        success(&self.run("fetch", &[]));
        self.idle();
        fs::read(self.root.join(LOCK)).unwrap()
    }

    pub(super) fn plan(&self, args: &[&str]) -> String {
        self.plan_with_executable(args, EXECUTABLE)
    }

    pub(super) fn plan_with_executable(&self, args: &[&str], executable: &[u8]) -> String {
        let output = self.run("plan", args);
        success(&output);
        let stdout = std::str::from_utf8(&output.stdout).unwrap();
        let digest = stdout.strip_suffix('\n').unwrap();
        assert_eq!(digest.len(), 64, "{output:?}");
        assert!(
            digest
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase()),
            "{output:?}"
        );
        let summary = std::str::from_utf8(&output.stderr).unwrap();
        assert!(summary.contains(COORDINATE), "{summary}");
        assert!(
            summary.contains(&format!("{REGISTRY}@{REGISTRY_REF}")),
            "{summary}"
        );
        assert!(
            summary.contains(&blob(executable).sha256.to_string()),
            "{summary}"
        );
        self.idle();
        digest.into()
    }

    pub(super) fn copy_checkout(&mut self) {
        let checkout = self.directory.path().join("fresh checkout");
        fs::create_dir(&checkout).unwrap();
        for path in [CONFIG, LOCK, "model.smithy", "local.jar"] {
            let _ = fs::copy(self.root.join(path), checkout.join(path)).unwrap();
        }
        self.root = checkout;
    }

    pub(super) fn withdraw_from_index(&self) {
        let mut row = search_row(
            PUBLISHER,
            100,
            &serde_json::from_slice(&self.metadata).unwrap(),
        );
        row.status = Status::Withdrawn;
        let git = catalog_responses(NEXT_COMMIT, &[row], b"", b"");
        let cache = CatalogCache::new(self.cache.join("github/catalog")).unwrap();
        let config = registry_config();
        drop(cache.refresh(&config, &git).unwrap());
        let offline = cache.offline(&config).unwrap();
        assert_eq!(offline.snapshots()[0].source.commit, NEXT_COMMIT);
        let error = offline.package(PUBLISHER, None).unwrap_err();
        assert!(error.contains("offline registry cache miss"), "{error}");
    }

    pub(super) fn seed_second_registry(&self) {
        let (config, git) = catalog::second_registry();
        let cache = CatalogCache::new(self.cache.join("github/catalog")).unwrap();
        drop(cache.refresh(&config, &git).unwrap());
    }

    pub(super) fn seed_replacement(&self) {
        let mut upgraded: Value = serde_json::from_slice(&self.metadata).unwrap();
        upgraded["version"] = json!("2.0.0");
        let upgraded = serde_json::to_vec(&upgraded).unwrap();
        self.seed_blob(&upgraded);
        let old_assets = [
            asset(PUBLISHER, "report-linux", 301, EXECUTABLE),
            asset(PUBLISHER, "traits.smithy", 302, RELEASE_MODEL),
        ];
        let new_assets = [
            asset(PUBLISHER, "report-linux", 401, EXECUTABLE),
            asset(PUBLISHER, "traits.smithy", 402, RELEASE_MODEL),
        ];
        let mut record: Value =
            serde_json::from_slice(&package(PUBLISHER, 100, &self.metadata, &old_assets)).unwrap();
        record["releases"][0]["status"] = json!("withdrawn");
        record["releases"][0]["advisory"] = json!("Use v2.0.0.");
        let created: Value =
            serde_json::from_slice(&package(PUBLISHER, 100, &upgraded, &new_assets)).unwrap();
        let mut release = created["releases"][0].clone();
        release["tag"] = json!("v2.0.0");
        release["releaseId"] = json!(400);
        release["metadata"] = json!(asset(PUBLISHER, METADATA, 403, &upgraded));
        record["releases"]
            .as_array_mut()
            .unwrap()
            .insert(0, release);
        let mut previous = search_row(
            PUBLISHER,
            100,
            &serde_json::from_slice(&self.metadata).unwrap(),
        );
        previous.status = Status::Withdrawn;
        let mut next = search_row(PUBLISHER, 100, &serde_json::from_slice(&upgraded).unwrap());
        next.tag = "v2.0.0".into();
        let git = catalog_responses(
            NEXT_COMMIT,
            &[next, previous],
            &serde_json::to_vec(&record).unwrap(),
            b"",
        );
        let cache = CatalogCache::new(self.cache.join("github/catalog")).unwrap();
        let config = registry_config();
        let catalog = cache.refresh(&config, &git).unwrap();
        assert!(catalog.package(PUBLISHER, None).unwrap().is_some());
    }
}

pub(super) fn success(output: &Output) {
    assert!(output.status.success(), "{output:?}");
}

pub(super) fn failure(output: &Output, expected: &str) {
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "{output:?}");
    assert!(
        stderr.contains(expected),
        "expected {expected:?} in {stderr}"
    );
}
