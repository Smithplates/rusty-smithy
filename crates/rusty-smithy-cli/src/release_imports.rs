use std::collections::{BTreeMap, btree_map::Entry};
use std::fs::Permissions;
use std::io;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use rusty_smithy_build::{BuildConfig, RELEASE_STAGING_PREFIX, SmithyBuild};
use rusty_smithy_build_executable::{ExecutableInput, ExecutablePlugin};
use rusty_smithy_build_github::ReleasePin;
use rusty_smithy_dependency_cache::{Cache, Materialized};
use tempfile::TempDir;

use super::{HOST, release_lock};
use release_lock::ReleaseLock;

/// Owns the verified copies used by assembly and generation.
#[derive(Debug)]
#[must_use = "keep the release files alive through assembly and generation"]
pub(crate) struct ReleaseImports {
    models: Vec<Materialized>,
    executables: Vec<Materialized>,
    plugins: Vec<(String, ExecutablePlugin)>,
    staging: TempDir,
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
        build.try_register_plugins(std::mem::take(&mut self.plugins))?;
        build.add_imports(self.models.iter().map(|model| model.path().to_owned()));
        Ok(())
    }

    fn prepare_plugins(&mut self, cache: &Cache, pin: &ReleasePin) -> Result<(), String> {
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
            let provider = ExecutablePlugin::new(ExecutableInput {
                name: plugin.name.clone(),
                protocol: plugin.protocol.clone(),
                args: plugin.args.clone(),
                before: plugin.before.clone().unwrap_or_default(),
                after: plugin.after.clone().unwrap_or_default(),
                executable: copy.path().to_owned(),
            })
            .map_err(|error| format!("{origin}: plugin `{}`: {error}", plugin.name))?
            .with_staging_directory(self.staging.path().to_owned());
            self.plugins.push((origin.clone(), provider));
        }
        self.executables.extend(copies.into_values());
        Ok(())
    }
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
            imports.prepare_plugins(cache, pin)?;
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

    use rusty_smithy_build::BuildConfig;
    use rusty_smithy_build_github::{AssetEvidence, Metadata};
    use rusty_smithy_dependency_cache::Digest;
    use serde_json::json;
    use sha2::{Digest as _, Sha256};

    use super::{
        Cache, HOST, ReleaseImports, ReleasePin, SmithyBuild, imports, materialize, resolve_root,
    };
    use crate::release_lock::{Entry, asset_blob, empty_lock};

    const MODEL: &[u8] = b"$version: \"2\"\nnamespace example.models\nstring Label\n";
    const EXE: &[u8] = b"fixture provider";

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
        imports.prepare_plugins(&cache, &pin).unwrap();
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
