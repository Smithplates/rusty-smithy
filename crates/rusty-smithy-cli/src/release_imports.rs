use std::collections::{BTreeMap, btree_map::Entry};
use std::fs::Permissions;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use rusty_smithy_build::{BuildConfig, RELEASE_STAGING_PREFIX, SmithyBuild, is_builtin_plugin};
use rusty_smithy_build_executable::{ExecutableInput, ExecutablePlugin};
use rusty_smithy_build_github::{Plugin, ReleasePin};
use rusty_smithy_dependency_cache::{Cache, Materialized};
use tempfile::TempDir;

use super::{BuildInput, HOST, approval, release_lock};
use release_lock::ReleaseLock;

/// Owns the verified copies used by assembly and generation.
#[derive(Debug)]
#[must_use = "keep the release files alive through assembly and generation"]
pub(crate) struct ReleaseImports {
    models: Vec<Materialized>,
    executables: Vec<Materialized>,
    plugins: Vec<PendingPlugin>,
    staging: TempDir,
}

#[derive(Debug)]
struct PendingPlugin {
    origin: String,
    provider: ExecutablePlugin,
    reviewed: bool,
}

impl ReleaseImports {
    fn new(staging: TempDir) -> Self {
        Self {
            models: Vec::new(),
            executables: Vec::new(),
            plugins: Vec::new(),
            staging,
        }
    }

    /// Register explicit model imports and consume the pending providers, retaining the files.
    pub(crate) fn register(&mut self, build: &mut SmithyBuild) -> Result<(), String> {
        let mut plugins = std::mem::take(&mut self.plugins);
        // An opt-in to run an unregistered release does not admit it to dispatch.
        ExecutablePlugin::enable_smithplates_providers(
            plugins
                .iter_mut()
                .filter(|plugin| plugin.reviewed)
                .map(|plugin| &mut plugin.provider),
        );
        build.try_register_plugins(
            plugins
                .into_iter()
                .map(|plugin| (plugin.origin, plugin.provider)),
        )?;
        build.add_imports(self.models.iter().map(|model| model.path().to_owned()));
        Ok(())
    }

    fn prepare_plugins(
        &mut self,
        cache: &Cache,
        entry: &release_lock::Entry,
    ) -> Result<(), String> {
        let pin = &entry.pin;
        let origin = format!("{}:{}", pin.repository, pin.tag);
        let mut copies = BTreeMap::new();
        for plugin in pin.manifest.plugins.iter().flatten() {
            let target = plugin.targets.get(HOST).ok_or_else(|| {
                format!(
                    "{origin}: plugin `{}` has no target for `{HOST}`",
                    plugin.name
                )
            })?;
            let copy = match copies.entry(target.asset.as_str()) {
                Entry::Occupied(entry) => entry.into_mut(),
                Entry::Vacant(entry) => entry.insert(materialize(
                    cache,
                    pin,
                    &target.asset,
                    true,
                    self.staging.path(),
                )?),
            };
            let provider = ExecutablePlugin::new(executable_input(plugin, copy.path().to_owned()))
                .map_err(|error| format!("{origin}: plugin `{}`: {error}", plugin.name))?
                .with_staging_directory(self.staging.path().to_owned());
            self.plugins.push(PendingPlugin {
                origin: origin.clone(),
                provider,
                reviewed: entry.review.is_some(),
            });
        }
        self.executables.extend(copies.into_values());
        Ok(())
    }
}

fn executable_input(plugin: &Plugin, executable: PathBuf) -> ExecutableInput {
    ExecutableInput {
        name: plugin.name.clone(),
        protocol: plugin.protocol.clone(),
        args: plugin.args.clone(),
        before: plugin.before.clone().unwrap_or_default(),
        after: plugin.after.clone().unwrap_or_default(),
        executable,
    }
}

pub(crate) struct SelectedProviders {
    pub(crate) projection: String,
    pub(crate) artifact: String,
    pub(crate) providers: Vec<String>,
}

pub(crate) fn selected_providers(
    lock: &ReleaseLock,
    config: &BuildConfig,
    input: &BuildInput,
) -> Result<Vec<SelectedProviders>, String> {
    let selected = approval::provider_sets(config, input)?;
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let definitions = lock
        .packages
        .iter()
        .flat_map(|(origin, entry)| {
            entry
                .pin
                .manifest
                .plugins
                .iter()
                .flatten()
                .map(move |plugin| (origin, entry.review.is_some(), plugin))
        })
        .collect::<Vec<_>>();
    // A Java plugin may have its own opaque settings. An absent plugin
    // suppressed by ignoreMissingPlugins won't dispatch either.
    if !definitions
        .iter()
        .any(|(_, _, plugin)| plugin.name == "smithplates")
        && (input.classpath.is_some() || config.ignore_missing_plugins)
    {
        return Ok(Vec::new());
    }

    let mut installed = BTreeMap::new();
    for (origin, reviewed, plugin) in definitions {
        let name = plugin.name.as_str();
        let previous = if is_builtin_plugin(name) {
            Some("built-in")
        } else {
            installed.get(name).map(|(origin, _, _)| *origin)
        };
        if let Some(previous) = previous {
            return Err(format!(
                "duplicate plugin `{name}`: provided by `{previous}` and `{origin}`"
            ));
        }
        let command = executable_input(plugin, PathBuf::new());
        command
            .validate_command()
            .map_err(|error| format!("{origin}: plugin `{name}`: {error}"))?;
        drop(installed.insert(name, (origin.as_str(), reviewed, command)));
    }
    let reviewed = |name: &str| {
        let (_, reviewed, command) = installed.get(name)?;
        reviewed.then_some(command)
    };
    selected
        .into_iter()
        .map(|(projection, artifact, entries)| {
            let providers = ExecutablePlugin::resolve_smithplates_providers(
                reviewed("smithplates"),
                reviewed,
                &entries,
            )
            .map_err(|error| format!("projection {projection}: artifact {artifact}: {error}"))?;
            Ok(SelectedProviders {
                projection,
                artifact,
                providers: providers
                    .into_iter()
                    .map(|(command, _)| command.name.clone())
                    .collect(),
            })
        })
        .collect()
}

// Resolve existing ancestors and symlinks before `..`. Keep unresolved components
// for the overlap check; the loader decides whether a model path must be readable.
fn resolve_root(path: &Path) -> io::Result<PathBuf> {
    if let Ok(real) = path.canonicalize() {
        return Ok(real);
    }
    let absolute = std::path::absolute(path)?;
    let mut resolved = PathBuf::new();
    for part in absolute.components() {
        if part == Component::ParentDir {
            let _ = resolved.pop();
        } else {
            resolved.push(part);
            if let Ok(real) = resolved.canonicalize() {
                resolved = real;
            }
        }
    }
    Ok(resolved)
}

fn staging_directory(config: &BuildConfig, mut roots: Vec<PathBuf>) -> Result<TempDir, String> {
    let output = config
        .output_directory
        .as_deref()
        .unwrap_or(Path::new("build/smithy"));
    let model_paths = config
        .sources
        .iter()
        .chain(&config.imports)
        .chain(config.projections.values().flat_map(|p| &p.imports))
        .map(PathBuf::as_path)
        .chain([output]);
    for path in model_paths {
        roots.push(resolve_root(path).map_err(|error| format!("{}: {error}", path.display()))?);
    }
    let mut rejected = Vec::new();
    for candidate in [
        std::env::temp_dir(),
        PathBuf::from("/tmp"),
        PathBuf::from("/var/tmp"),
    ] {
        let create = || -> io::Result<TempDir> {
            let parent = candidate.canonicalize()?;
            if roots.iter().any(|root| parent.starts_with(root)) {
                return Err(io::Error::other(
                    "inside the project, a model root or the build output",
                ));
            }
            let staging = tempfile::Builder::new()
                .prefix(RELEASE_STAGING_PREFIX)
                .permissions(Permissions::from_mode(0o700))
                .tempdir_in(parent)?;
            if roots.iter().any(|root| root.starts_with(staging.path())) {
                return Err(io::Error::other(
                    "contains the project, a model root or the build output",
                ));
            }
            Ok(staging)
        };
        match create() {
            Ok(staging) => return Ok(staging),
            Err(error) => rejected.push(format!("{}: {error}", candidate.display())),
        }
    }
    Err(format!(
        "cannot stage GitHub releases; narrow the model roots or set TMPDIR to a writable directory outside the project, model roots and build output ({})",
        rejected.join("; ")
    ))
}

/// Materialize a verified lock's model imports. Only call with `models_only`
/// set to false after approving execution.
pub(crate) fn imports(
    cache: &Cache,
    lock: &ReleaseLock,
    config: &BuildConfig,
    project_roots: Vec<PathBuf>,
    models_only: bool,
) -> Result<Option<ReleaseImports>, String> {
    let mut entries: Vec<_> = lock.packages.values().collect();
    entries.sort_by_key(|entry| entry.position);
    if !entries.iter().any(|entry| {
        let manifest = &entry.pin.manifest;
        manifest
            .models
            .as_ref()
            .is_some_and(|models| !models.is_empty())
            || (!models_only
                && manifest
                    .plugins
                    .as_ref()
                    .is_some_and(|plugins| !plugins.is_empty()))
    }) {
        return Ok(None);
    }

    let mut imports = ReleaseImports::new(staging_directory(config, project_roots)?);
    for entry in entries {
        let pin = &entry.pin;
        for model in pin.manifest.models.iter().flatten() {
            imports.models.push(materialize(
                cache,
                pin,
                &model.asset,
                false,
                imports.staging.path(),
            )?);
        }
        if !models_only {
            imports.prepare_plugins(cache, entry)?;
        }
    }
    Ok(Some(imports))
}

fn materialize(
    cache: &Cache,
    pin: &ReleasePin,
    name: &str,
    executable: bool,
    staging: &Path,
) -> Result<Materialized, String> {
    let contextualize =
        |error: &str| format!("{}:{}: asset `{name}`: {error}", pin.repository, pin.tag);
    let evidence = pin
        .assets
        .iter()
        .find(|asset| asset.asset == name)
        .ok_or_else(|| contextualize("missing pinned asset evidence"))?;
    let blob = release_lock::asset_blob(evidence).map_err(|error| contextualize(&error))?;
    cache
        .materialize_in(blob, name, executable, staging)
        .map_err(|error| contextualize(&error.to_string()))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::os::unix::fs::{PermissionsExt, symlink};
    use std::path::Path;

    use rusty_smithy_build::{
        BuildConfig, BuildResult, ProjectionConfig, TransformConfig, parse_json_value,
    };
    use rusty_smithy_build_github::{AssetEvidence, Metadata, catalog::Source};
    use rusty_smithy_dependency_cache::Digest;
    use serde_json::{Value, json};
    use sha2::{Digest as _, Sha256};
    use test_case::test_case;

    use super::{
        Cache, HOST, ReleaseImports, ReleasePin, SmithyBuild, imports, materialize, resolve_root,
    };
    use crate::release_lock::{Entry, Review, asset_blob, empty_lock};

    const MODEL: &[u8] = b"$version: \"2\"\nnamespace example.models\nstring Label\n";
    const EXE: &[u8] = br"#!/usr/bin/python3
import json, os, sys
from pathlib import Path

settings, out, root = map(Path, sys.argv[1:])
name = os.environ['SMITHY_ARTIFACT_NAME']
with (root / 'started').open('a') as log:
    print(name, file=log)
assert Path.cwd() == out == Path(os.environ['SMITHY_PLUGIN_DIR'])
assert os.environ['SMITHY_PROJECTION_NAME'] == 'public'
assert os.environ['SMITHY_INCLUDES_PRELUDE'] == 'false'
model = sys.stdin.buffer.read()
if name == 'bundle':
    stage = Path(os.environ['SMITHY_PROVIDER_OUTPUTS'])
    assert stage.is_absolute() and stage.parent == out.parent.parent
    assert stage != out.parent and stage.stat().st_mode & 0o777 == 0o700
    assert sorted(p.name for p in stage.iterdir()) == ['alpha', 'zeta']
    for provider in stage.iterdir():
        assert not Path((provider / 'scratch').read_text()).exists()
        assert (provider / 'nested/model').read_bytes() == model
        assert not (provider / 'empty').exists()
        (out / provider.name).write_bytes((provider / 'settings').read_bytes())
    (out / 'binary').write_bytes((stage / 'alpha/binary').read_bytes())
    (out / 'stage').write_text(str(stage))
else:
    assert 'SMITHY_PROVIDER_OUTPUTS' not in os.environ
    mode = json.loads(settings.read_bytes()).get('mode')
    if mode == 'empty':
        sys.exit(0)
    (out / 'scratch').write_text(str(out))
    (out / 'empty').mkdir()
    (out / 'nested').mkdir()
    (out / 'nested/model').write_bytes(model)
    (out / 'binary').write_bytes(b'\x00\xff')
    if mode == 'fail':
        sys.exit('fixture failure')
    if mode == 'symlink':
        (out / 'link').symlink_to(settings)
    if mode == 'hardlink':
        os.link(settings, out / 'link')
    if mode == 'escape':
        (out.parent / 'other').touch()
    if mode == 'deep':
        (out / ('d/' * 129)).mkdir(parents=True)
    if mode == 'budget':
        with (out / 'large').open('wb') as file:
            file.truncate(128 * 1024 * 1024)
    print('fixture warning', file=sys.stderr)
(out / 'model').write_bytes(model)
(out / 'settings').write_bytes(settings.read_bytes())
";

    #[test]
    fn resolves_missing_output_below_a_symlinked_ancestor() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("real/existing")).unwrap();
        symlink(root.join("real/existing"), root.join("link")).unwrap();

        let output = root.join("link/../missing/out");
        assert!(!output.exists());
        assert_eq!(
            resolve_root(&output).unwrap(),
            root.join("real/missing/out")
        );
    }

    fn fixture(repository: &str, model: &str, host: &str, id: u64) -> ReleasePin {
        let evidence = |asset: &str, asset_id, bytes: &[u8]| AssetEvidence {
            asset: asset.to_owned(),
            asset_id,
            url: format!("https://api.github.com/repos/{repository}/releases/assets/{asset_id}"),
            size: bytes.len() as u64,
            sha256: Digest(Sha256::digest(bytes).into()).to_string(),
        };
        let model = evidence(model, id + 2, MODEL);
        let executable = evidence("fixture-provider", id + 3, EXE);
        let manifest: rusty_smithy_build_github::Manifest = serde_json::from_value(json!({
            "schemaVersion": 1,
            "name": "Fixture",
            "authors": ["Fixture publisher"],
            "description": "Release imports fixture",
            "version": "1.2.3",
            "models": [{"asset": model.asset, "sha256": model.sha256}],
            "plugins": [{
                "name": "fixture",
                "protocol": "smithy-run-v1",
                "args": ["{settings}", "{output}"],
                "targets": {host: {"asset": executable.asset, "sha256": executable.sha256}}
            }]
        }))
        .unwrap();
        let metadata = evidence(
            "rusty-smithy.json",
            id + 4,
            &serde_json::to_vec(&manifest).unwrap(),
        );
        let mut assets = vec![model, executable];
        assets.sort_by(|left, right| left.asset.cmp(&right.asset));
        ReleasePin {
            repository: repository.to_owned(),
            repository_id: id,
            tag: "Preview-v1.2.3".into(),
            release_id: id + 1,
            published_at: "2026-01-01T00:00:00Z".into(),
            manifest,
            metadata: Metadata::Uploaded(metadata),
            assets,
        }
    }

    #[test]
    fn model_only_imports_follow_declaration_order_and_retain_original_filenames() {
        let temp = tempfile::tempdir().unwrap();
        let cache = Cache::new(temp.path().join("cache")).unwrap();
        let mut lock = empty_lock();
        let other_host = format!("{HOST}-other");
        for (position, (repository, filename)) in
            [("Z/Fixture", "z.smithy"), ("A/Fixture", "a.smithy")]
                .into_iter()
                .enumerate()
        {
            let pin = fixture(repository, filename, &other_host, 1 + 10 * position as u64);
            let model = pin
                .assets
                .iter()
                .find(|file| file.asset == filename)
                .unwrap();
            cache
                .put_verified(asset_blob(model).unwrap(), MODEL)
                .unwrap();
            assert!(
                lock.packages
                    .insert(
                        format!("{}:{}", repository.to_ascii_lowercase(), pin.tag),
                        Entry {
                            position,
                            review: None,
                            pin
                        },
                    )
                    .is_none()
            );
        }
        let materialized = imports(&cache, &lock, &BuildConfig::default(), Vec::new(), true)
            .unwrap()
            .unwrap();
        let paths: Vec<_> = materialized
            .models
            .iter()
            .map(|copy| copy.path().to_owned())
            .collect();
        assert_eq!(
            paths
                .iter()
                .filter_map(|path| Path::file_name(path))
                .collect::<Vec<_>>(),
            ["z.smithy", "a.smithy"],
        );
        assert!(materialized.executables.is_empty());
        assert!(materialized.plugins.is_empty());
        for path in &paths {
            assert_eq!(fs::read(path).unwrap(), MODEL);
            assert_eq!(
                fs::metadata(path).unwrap().permissions().mode() & 0o777,
                0o400
            );
        }
        drop(materialized);
        assert!(paths.iter().all(|path| !path.exists()));
    }

    #[test]
    fn shared_executable_is_kept_until_imports_drop() {
        let temp = tempfile::tempdir().unwrap();
        let cache = Cache::new(temp.path().join("cache")).unwrap();
        let mut pin = fixture("Publisher/Shared", "model.smithy", HOST, 1);
        let mut second = pin.manifest.plugins.as_ref().unwrap()[0].clone();
        second.name = "other".into();
        pin.manifest.plugins.as_mut().unwrap().push(second);
        let executable = pin
            .assets
            .iter()
            .find(|file| file.asset == "fixture-provider")
            .unwrap();
        cache
            .put_verified(asset_blob(executable).unwrap(), EXE)
            .unwrap();

        let mut imports = ReleaseImports::new(tempfile::tempdir_in(temp.path()).unwrap());
        let entry = Entry {
            position: 0,
            review: None,
            pin,
        };
        imports.prepare_plugins(&cache, &entry).unwrap();
        assert_eq!(imports.executables.len(), 1);
        assert_eq!(imports.plugins.len(), 2);
        let path = imports.executables[0].path().to_owned();
        let mut build = SmithyBuild::new(BuildConfig::default());
        imports.register(&mut build).unwrap();
        assert_eq!(fs::read(&path).unwrap(), EXE);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o500
        );
        drop(imports);
        assert!(!path.exists());
    }

    fn run_plugins(
        root: &Path,
        id: &str,
        settings: Value,
        unreviewed: &str,
    ) -> Result<BuildResult, String> {
        let cache = Cache::new(root.join("cache")).unwrap();
        let mut lock = empty_lock();
        for (position, name) in ["alpha", "smithplates", "zeta"].into_iter().enumerate() {
            let repository = format!("publisher/{name}");
            let mut pin = fixture(&repository, "model.smithy", HOST, 10 * position as u64 + 1);
            let plugin = &mut pin.manifest.plugins.as_mut().unwrap()[0];
            plugin.name = name.into();
            plugin.args.push(root.to_str().unwrap().into());
            if position != 0 {
                pin.manifest.models = None;
            }
            for asset in &pin.assets {
                let bytes = if asset.asset == "model.smithy" {
                    MODEL
                } else {
                    EXE
                };
                cache
                    .put_verified(asset_blob(asset).unwrap(), bytes)
                    .unwrap();
            }
            let review = (name != unreviewed).then(|| Review {
                source: Source {
                    id: "fixture".into(),
                    repository: "example/catalog".into(),
                    repository_id: 100,
                    git_ref: "main".into(),
                    commit: "a".repeat(40),
                },
                record: Digest([1; 32]),
            });
            drop(lock.packages.insert(
                format!("{repository}:{}", pin.tag),
                Entry {
                    position,
                    review,
                    pin,
                },
            ));
        }
        let model = root.join("project.smithy");
        fs::write(&model, "$version: \"2\"\nnamespace project\nblob Hidden\n").unwrap();
        let projection = ProjectionConfig {
            transforms: vec![TransformConfig {
                name: "excludeShapesBySelector".into(),
                args: json!({"selector": "blob"}),
            }],
            plugins: [(id.into(), settings)].into(),
            ..ProjectionConfig::default()
        };
        let config = BuildConfig {
            sources: vec![model],
            projections: [("public".into(), projection)].into(),
            output_directory: Some(root.join("out")),
            ..BuildConfig::default()
        };
        let mut imports = imports(&cache, &lock, &config, vec![root.to_owned()], false)?.unwrap();
        let mut build = SmithyBuild::new(config);
        imports.register(&mut build)?;
        build.build()
    }

    fn bundle(mode: &str) -> Value {
        json!({
            "python": {"existing": true},
            "providers": {
                "zeta": {"output": "wire", "settings": {"mode": mode}},
                "alpha": {"output": "cli", "settings": {"service": "example#Tools"}}
            }
        })
    }

    #[test]
    fn registered_providers_receive_only_their_settings_and_the_same_projection() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let mut settings = bundle("success");
        settings["providers"]["alpha"]["settings"]["limit"] =
            parse_json_value("123456789012345678901234567890").unwrap();
        let result = run_plugins(root, "smithplates::bundle", settings.clone(), "").unwrap();
        assert_eq!(
            fs::read_to_string(root.join("started")).unwrap(),
            "alpha\nzeta\nbundle\n"
        );
        assert_eq!(result.artifacts["public"].len(), 1);
        let output = root.join("out/public/bundle");
        let read =
            |file| parse_json_value(&fs::read_to_string(output.join(file)).unwrap()).unwrap();
        assert_eq!(read("settings"), settings);
        assert_eq!(read("alpha"), settings["providers"]["alpha"]["settings"]);
        assert_eq!(read("zeta"), settings["providers"]["zeta"]["settings"]);
        assert_eq!(
            read("model")["shapes"]["example.models#Label"]["type"],
            "string"
        );
        assert!(read("model")["shapes"].get("project#Hidden").is_none());
        assert_eq!(fs::read(output.join("binary")).unwrap(), [0, 255]);
        let stage = fs::read_to_string(output.join("stage")).unwrap();
        assert!(!Path::new(&stage).exists());
        assert!(
            result
                .warnings
                .iter()
                .any(|warning| warning.contains("provider alpha: fixture warning"))
        );
    }

    #[test_case("smithplates", "registered smithplates"; "unregistered dispatcher")]
    #[test_case("zeta", "unregistered provider `zeta`"; "unregistered second provider")]
    fn checks_the_entire_registered_set_before_starting(unreviewed: &str, expected: &str) {
        let temp = tempfile::tempdir().unwrap();
        let error = run_plugins(
            temp.path(),
            "smithplates::bundle",
            bundle("success"),
            unreviewed,
        )
        .unwrap_err();
        assert!(error.contains(expected), "{error}");
        assert!(!temp.path().join("started").exists());
        assert!(!temp.path().join("out/public/bundle").exists());
    }

    #[test_case("empty", "no files"; "empty provider")]
    #[test_case("fail", "fixture failure"; "nonzero exit")]
    #[test_case("symlink", "link"; "symlink")]
    #[test_case("hardlink", "link"; "hard link")]
    #[test_case("escape", "outside staging"; "outside scratch output")]
    #[test_case("deep", "nesting exceeds 128"; "directory depth")]
    #[test_case("budget", "128 MiB"; "aggregate byte budget")]
    fn failed_provider_skips_smithplates_and_preserves_previous_artifacts(
        mode: &str,
        expected: &str,
    ) {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let output = root.join("out/public/bundle");
        fs::create_dir_all(&output).unwrap();
        fs::write(output.join("binary"), "previous").unwrap();
        let error = run_plugins(root, "smithplates::bundle", bundle(mode), "").unwrap_err();
        assert!(
            error.contains("provider zeta") && error.contains(expected),
            "{error}"
        );
        assert_eq!(
            fs::read_to_string(root.join("started")).unwrap(),
            "alpha\nzeta\n"
        );
        assert_eq!(fs::read_dir(&output).unwrap().count(), 1);
        assert_eq!(
            fs::read_to_string(output.join("binary")).unwrap(),
            "previous"
        );
        assert_eq!(fs::read_dir(root.join("out/public")).unwrap().count(), 1);
    }

    #[test_case("smithplates", &json!({"python":{}}), "smithplates"; "plain smithplates")]
    #[test_case("alpha", &json!({"providers": "opaque"}), "alpha"; "other plugin settings")]
    #[test_case("smithplates", &json!({"providers":{"sql":{"templateDirectory":"views"}}}), ""; "legacy providers sql language")]
    #[test_case("smithplates", &json!({"providers":{"enableExternalTemplates":true,"http":{"server":{"templateDirectory":"views"}}}}), "smithplates"; "legacy providers http language")]
    fn ordinary_aliases_keep_their_own_settings(name: &str, settings: &Value, unreviewed: &str) {
        let temp = tempfile::tempdir().unwrap();
        let result = run_plugins(
            temp.path(),
            &format!("{name}::plain"),
            settings.clone(),
            unreviewed,
        )
        .unwrap();
        assert_eq!(
            fs::read_to_string(temp.path().join("started")).unwrap(),
            "plain\n"
        );
        let file = temp.path().join("out/public/plain/settings");
        assert!(result.artifacts["public"]["plain"].contains(&file));
        assert_eq!(
            parse_json_value(&fs::read_to_string(file).unwrap()).unwrap(),
            *settings
        );
    }

    #[test]
    fn missing_asset_evidence_identifies_publisher_and_file() {
        let temp = tempfile::tempdir().unwrap();
        let cache = Cache::new(temp.path().join("cache")).unwrap();
        let pin = fixture("Publisher/Models", "model.smithy", HOST, 1);
        let error = materialize(&cache, &pin, "missing.smithy", false, temp.path()).unwrap_err();
        assert_eq!(
            error,
            "Publisher/Models:Preview-v1.2.3: asset `missing.smithy`: missing pinned asset evidence"
        );
    }
}
