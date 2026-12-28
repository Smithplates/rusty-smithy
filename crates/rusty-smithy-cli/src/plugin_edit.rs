use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use rusty_smithy_build::{BuildConfig, is_builtin_plugin};
use rusty_smithy_build_config::{
    DependencyEdit, DependencyRequests, GitHubConfig, MavenConfig, configured_plugin_ids,
    edit_github_dependency,
};
use rusty_smithy_dependency_cache::{Digest, EditSnapshot};
use serde::Serialize;

use crate::consumer;
use crate::release_lock::{
    Entry, ReleaseLock, ReleaseStore, ResolutionMode, check_lock_dependencies, coordinate,
    empty_lock, hash,
};
use crate::{ConfigInput, HOST};

pub(crate) fn run(
    input: &ConfigInput,
    cache: Option<&Path>,
    offline: bool,
    edit_config: Option<&Path>,
    approval: Option<Digest>,
    edit: &DependencyEdit,
) -> Result<(), String> {
    let destination = destination(&input.config, edit_config)?;
    let snapshot = EditSnapshot::read(&input.config).map_err(|error| error.to_string())?;
    let sources = input
        .config
        .iter()
        .zip(snapshot.configs())
        .map(|(path, bytes)| {
            let text = std::str::from_utf8(bytes)
                .map_err(|error| format!("{}: {error}", path.display()))?;
            Ok((path.as_path(), text))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let (_, previous_requests) = BuildConfig::load_with_request_sources(&sources)?;
    let staged = edit_github_dependency(&sources, destination, edit)?;
    let mut staged_sources = sources;
    staged_sources[destination].1 = &staged;
    let (config, requests) = BuildConfig::load_with_request_sources(&staged_sources)?;
    let previous = prior_lock(&snapshot, &previous_requests.github)?;
    let retired = retired_entries(previous.as_ref(), &requests.github);
    let (store, next) = resolve(
        input,
        cache,
        offline,
        &requests.github,
        previous.as_ref(),
        &retired,
    )?;
    check_references(&staged_sources, &next, &retired)?;

    let digest = edit_digest(
        &input.config,
        &snapshot,
        destination,
        &staged,
        &config,
        &requests,
        &next,
    )?;
    let changed = snapshot.configs()[destination] != staged.as_bytes();
    let path = input.config[destination].display();
    let recheck = || {
        if let Some(store) = &store {
            store.check_current(&requests.github, &next, &input.access.allow_unregistered)?;
        }
        Ok(())
    };
    if let Some(approval) = approval {
        if approval != digest {
            return Err("dependency edit approval does not match; preview the edit again".into());
        }
        snapshot.publish(destination, staged.as_bytes(), &next, recheck)?;
        if changed {
            eprintln!("Updated {path}");
        } else {
            eprintln!("No dependency change in {path}");
        }
        return Ok(());
    }

    recheck()?;
    eprintln!("Edit destination: {path}");
    if changed {
        eprintln!("Approval updates the config and lock without approving execution.");
    } else {
        eprintln!("No dependency change.");
    }
    for (key, entry) in retired {
        describe("Remove", key, entry);
    }
    for (key, entry) in &next.packages {
        let action = if previous
            .as_ref()
            .is_some_and(|lock| lock.packages.contains_key(key))
        {
            "Retain"
        } else {
            "Add"
        };
        describe(action, key, entry);
    }
    writeln!(io::stdout().lock(), "{digest}").map_err(|error| error.to_string())
}

fn prior_lock(
    snapshot: &EditSnapshot,
    config: &GitHubConfig,
) -> Result<Option<ReleaseLock>, String> {
    if let Some(bytes) = snapshot.lock_bytes() {
        let lock =
            ReleaseLock::decode(bytes).map_err(|error| format!("rusty-smithy.lock: {error}"))?;
        check_lock_dependencies(config, &lock)?;
        Ok(Some(lock))
    } else if config.dependencies.is_empty() {
        Ok(None)
    } else {
        Err(
            "missing rusty-smithy.lock for existing dependencies; run rusty-smithy fetch first"
                .into(),
        )
    }
}

fn retired_entries<'a>(
    previous: Option<&'a ReleaseLock>,
    next: &GitHubConfig,
) -> Vec<(&'a String, &'a Entry)> {
    let selected: BTreeSet<_> = next
        .dependencies
        .iter()
        .map(|dependency| coordinate(&dependency.repository, &dependency.tag))
        .collect();
    previous
        .into_iter()
        .flat_map(|lock| &lock.packages)
        .filter(|(key, _)| !selected.contains(*key))
        .collect()
}

fn resolve(
    input: &ConfigInput,
    cache: Option<&Path>,
    offline: bool,
    config: &GitHubConfig,
    previous: Option<&ReleaseLock>,
    retired: &[(&String, &Entry)],
) -> Result<(Option<ReleaseStore>, ReleaseLock), String> {
    if config.dependencies.is_empty() && retired.is_empty() {
        return Ok((None, empty_lock()));
    }
    // The source editor only changes dependencies, so registry selection is unchanged.
    let store = consumer::store(input, config, cache)?;
    for (key, entry) in retired {
        store.verify_retired(config, entry).map_err(|error| {
            format!("{key}: cannot establish removed provider ownership: {error}")
        })?;
    }
    let next = if config.dependencies.is_empty() {
        empty_lock()
    } else {
        consumer::verify(
            &store,
            input,
            config,
            previous,
            offline,
            ResolutionMode::Edit,
        )?
    };
    Ok((Some(store), next))
}

#[derive(Serialize)]
struct EditPlan<'a> {
    schema: &'static str,
    cli_version: &'static str,
    target: &'static str,
    inputs: Vec<(&'a [u8], Digest, u32)>,
    destination: usize,
    staged: Digest,
    previous: Option<(Digest, u32)>,
    next: &'a ReleaseLock,
    config: &'a BuildConfig,
    maven: &'a MavenConfig,
    registries: Option<Vec<(&'a str, &'a str, &'a str)>>,
}

fn edit_digest(
    paths: &[PathBuf],
    snapshot: &EditSnapshot,
    destination: usize,
    staged: &str,
    config: &BuildConfig,
    requests: &DependencyRequests,
    next: &ReleaseLock,
) -> Result<Digest, String> {
    let paths = paths
        .iter()
        .map(std::path::absolute)
        .collect::<io::Result<Vec<_>>>()
        .map_err(|error| error.to_string())?;
    let plan = EditPlan {
        schema: "rusty-smithy-dependency-edit-v1",
        cli_version: env!("CARGO_PKG_VERSION"),
        target: HOST,
        inputs: paths
            .iter()
            .zip(snapshot.configs())
            .zip(snapshot.config_modes())
            .map(|((path, bytes), mode)| (path.as_os_str().as_encoded_bytes(), hash(bytes), mode))
            .collect(),
        destination,
        staged: hash(staged.as_bytes()),
        previous: snapshot.lock_bytes().map(hash).zip(snapshot.lock_mode()),
        next,
        config,
        maven: &requests.maven,
        registries: requests.github.repositories.as_ref().map(|registries| {
            registries
                .iter()
                .map(|registry| {
                    (
                        registry.id.as_str(),
                        registry.repository.as_str(),
                        registry.git_ref.as_str(),
                    )
                })
                .collect()
        }),
    };
    let bytes = serde_json::to_vec(&plan).map_err(|_| "cannot serialize dependency edit")?;
    Ok(hash(&bytes))
}

fn destination(inputs: &[PathBuf], requested: Option<&Path>) -> Result<usize, String> {
    let absolute = |path: &Path| std::path::absolute(path).map_err(|error| error.to_string());
    match (inputs, requested) {
        ([], _) => Err("missing build configuration".into()),
        ([_], None) => Ok(0),
        (_, None) => Err("--edit-config FILE is required with layered build configurations".into()),
        (_, Some(path)) => {
            let spelling = path.as_os_str().as_encoded_bytes();
            if spelling.ends_with(b"/") || spelling.ends_with(b"/.") || path.file_name().is_none() {
                return Err("--edit-config requires a config filename".into());
            }
            let path = absolute(path)?;
            for (index, input) in inputs.iter().enumerate() {
                if absolute(input)? == path {
                    return Ok(index);
                }
            }
            Err("--edit-config must select an input supplied with --config".into())
        }
    }
}

fn check_references(
    sources: &[(&Path, &str)],
    next: &ReleaseLock,
    retired: &[(&String, &Entry)],
) -> Result<(), String> {
    let mut providers = BTreeMap::new();
    for (key, entry) in &next.packages {
        for plugin in entry.pin.manifest.plugins.iter().flatten() {
            let name = plugin.name.as_str();
            if is_builtin_plugin(name) {
                return Err(format!(
                    "duplicate plugin `{name}`: provided by `built-in` and `{key}`"
                ));
            }
            if let Some((previous, _)) = providers.insert(name, (key, entry.pin.repository_id)) {
                return Err(format!(
                    "duplicate plugin `{name}`: provided by `{previous}` and `{key}`"
                ));
            }
        }
    }
    if retired.is_empty() {
        return Ok(());
    }
    let settings = configured_plugin_ids(sources)?;
    let ordering = next
        .packages
        .values()
        .flat_map(|entry| entry.pin.manifest.plugins.iter().flatten())
        .flat_map(|plugin| {
            plugin
                .before
                .iter()
                .flatten()
                .chain(plugin.after.iter().flatten())
        });
    let references: BTreeSet<_> = settings
        .iter()
        .chain(ordering)
        .map(|id| id.split_once("::").map_or(id.as_str(), |(name, _)| name))
        .collect();
    for (key, entry) in retired {
        if next.packages.values().any(|replacement| {
            replacement
                .pin
                .repository
                .eq_ignore_ascii_case(&entry.pin.repository)
                && replacement.pin.repository_id != entry.pin.repository_id
        }) {
            return Err(format!(
                "{key}: replacement has a different GitHub repository ID"
            ));
        }
        for plugin in entry.pin.manifest.plugins.iter().flatten() {
            let name = plugin.name.as_str();
            if providers
                .get(name)
                .is_none_or(|(_, repository)| *repository != entry.pin.repository_id)
                && !is_builtin_plugin(name)
                && references.contains(&name)
            {
                return Err(format!(
                    "{key}: plugin `{name}` is still referenced; remove its configuration or ordering references first"
                ));
            }
        }
    }
    Ok(())
}

fn describe(action: &str, key: &str, entry: &Entry) {
    let pin = &entry.pin;
    eprintln!(
        "{action} {key} (repository ID {}, release ID {})",
        pin.repository_id, pin.release_id
    );
    if let Some(review) = &entry.review {
        let source = &review.source;
        eprintln!(
            "  registry {}: {}@{} ({})",
            source.id, source.repository, source.git_ref, source.commit
        );
    } else {
        eprintln!("  explicitly unregistered publisher release");
    }
    for model in pin.manifest.models.iter().flatten() {
        print_asset(entry, "model", &model.asset);
    }
    for plugin in pin.manifest.plugins.iter().flatten() {
        eprintln!("  plugin {} ({})", plugin.name, plugin.protocol);
        if let Some(executable) = plugin.targets.get(HOST) {
            print_asset(entry, HOST, &executable.asset);
        }
    }
}

fn print_asset(entry: &Entry, kind: &str, name: &str) {
    if let Some(asset) = entry.pin.assets.iter().find(|asset| asset.asset == name) {
        eprintln!(
            "  {kind}: {name} (asset ID {}, {} bytes, sha256 {})",
            asset.asset_id, asset.size, asset.sha256
        );
    }
}
