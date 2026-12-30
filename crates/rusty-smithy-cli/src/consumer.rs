use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use clap::Args;
use rusty_smithy_build::BuildConfig;
use rusty_smithy_build_config::{DependencyRequests, GitHubConfig, GitHubDependency};
use rusty_smithy_build_github::Transport;
use rusty_smithy_build_jvm::JavaLogging;

use crate::release_imports::{self, ReleaseImports};
use crate::release_lock::{
    ReleaseLock, ReleaseStore, ResolutionMode, empty_lock, load_lock, optional_lock,
};
use crate::{BuildInput, BuildPolicy, ConfigInput, HOST, approval, github};

#[derive(Args)]
pub(crate) struct GitHubAccess {
    /// Trust the implicit `default` registry or an exact ID=OWNER/REPO@REF.
    #[arg(long, value_name = "REGISTRY")]
    trust_registry: Vec<String>,
    /// Allow publisher-only verification of this unlisted OWNER/REPO:TAG.
    #[arg(long, value_name = "COORDINATE")]
    pub(crate) allow_unregistered: Vec<GitHubDependency>,
}

impl GitHubAccess {
    fn check(&self, config: &GitHubConfig) -> Result<(), String> {
        let is_trusted = |id: &str, repository: &str, git_ref: &str| {
            self.trust_registry.iter().any(|choice| {
                choice.split_once('=').is_some_and(|(approved_id, source)| {
                    approved_id == id
                        && source
                            .split_once('@')
                            .is_some_and(|(approved_repo, approved_ref)| {
                                approved_repo.eq_ignore_ascii_case(repository)
                                    && approved_ref == git_ref
                            })
                })
            })
        };
        if let Some(registries) = &config.repositories {
            for registry in registries {
                if !is_trusted(&registry.id, &registry.repository, &registry.git_ref) {
                    return Err(format!(
                        "registry trust required: --trust-registry {}={}@{}",
                        registry.id, registry.repository, registry.git_ref
                    ));
                }
            }
        } else if !self.trust_registry.iter().any(|choice| choice == "default") {
            return Err("registry trust required: --trust-registry default".into());
        }
        Ok(())
    }
}

fn project_directory(input: &ConfigInput) -> Result<PathBuf, String> {
    let first = input.config.first().ok_or("missing build configuration")?;
    std::path::absolute(first)
        .map_err(|e| e.to_string())?
        .parent()
        .map(Path::to_owned)
        .ok_or_else(|| "cannot locate the project lock directory".into())
}

fn require_lock(project: &Path) -> Result<ReleaseLock, String> {
    load_lock(project)?.ok_or_else(|| missing_lock(project))
}

fn missing_lock(project: &Path) -> String {
    format!(
        "missing {}: run rusty-smithy fetch first",
        project.join("rusty-smithy.lock").display()
    )
}

fn configuration_roots(input: &ConfigInput) -> Result<Vec<PathBuf>, String> {
    let mut roots = Vec::new();
    for file in &input.config {
        let config = std::path::absolute(file).map_err(|e| e.to_string())?;
        let parent = config
            .parent()
            .ok_or("cannot locate the build configuration directory")?
            .canonicalize()
            .map_err(|e| format!("{}: {e}", file.display()))?;
        roots.extend(
            parent
                .ancestors()
                .skip(1)
                .filter(|directory| directory.join(".git").exists())
                .map(Path::to_owned),
        );
        roots.push(parent);
    }
    Ok(roots)
}

pub(crate) fn store(
    input: &ConfigInput,
    request: &GitHubConfig,
    cache_dir: Option<&Path>,
) -> Result<ReleaseStore, String> {
    input.access.check(request)?;
    let cache = std::path::absolute(github::cache_root(cache_dir)?).map_err(|e| e.to_string())?;
    if cache.components().any(|part| part == Component::ParentDir) {
        return Err("cache directory must not contain `..`".into());
    }
    if configuration_roots(input)?
        .iter()
        .any(|root| cache.starts_with(root))
    {
        return Err(
            "cache directory must be outside the project; pass a trusted --cache-dir".into(),
        );
    }
    ReleaseStore::new(&cache)
}

pub(crate) fn verify(
    store: &ReleaseStore,
    input: &ConfigInput,
    config: &GitHubConfig,
    previous: Option<&ReleaseLock>,
    offline: bool,
    mode: ResolutionMode,
) -> Result<ReleaseLock, String> {
    let api = (!offline).then(github::transport).transpose()?;
    let transport = api.as_ref().map(|api| -> &dyn Transport { api });
    store.resolve(
        config,
        transport,
        previous,
        mode,
        &input.access.allow_unregistered,
    )
}

pub(crate) fn fetch(
    input: &ConfigInput,
    cache_dir: Option<&Path>,
    locked: bool,
    update: bool,
    offline: bool,
) -> Result<(), String> {
    let project = project_directory(input)?;
    // An approved removal can restore the original lock bytes while we resolve.
    let ((previous, requests), snapshot) =
        ReleaseLock::load_with_config_sources(&project, &input.config, |result, sources| {
            let previous = optional_lock(result)?;
            if locked && previous.is_none() {
                return Err(missing_lock(&project));
            }
            let (_, requests) = BuildConfig::merge_request_sources(sources)?;
            Ok((previous, requests))
        })?;
    let replay = if update { None } else { previous.as_ref() };
    let next = if requests.github.dependencies.is_empty() {
        empty_lock()
    } else {
        let store = store(input, &requests.github, cache_dir)?;
        let mode = if offline {
            ResolutionMode::PreferCached
        } else {
            ResolutionMode::RefreshPublisher
        };
        let next = verify(&store, input, &requests.github, replay, offline, mode)?;
        store.check_current(&requests.github, &next, &input.access.allow_unregistered)?;
        next
    };
    let result = if replay.is_some() {
        next.require_locked(&project)
    } else {
        snapshot.publish(&next, previous.as_ref())
    };
    result.map_err(|error| format!("{}: {error}", project.join("rusty-smithy.lock").display()))
}

pub(crate) struct Releases {
    project: PathBuf,
    lock: ReleaseLock,
    store: Option<ReleaseStore>,
}

impl Releases {
    pub(crate) fn recheck(
        &self,
        config: &GitHubConfig,
        access: &GitHubAccess,
    ) -> Result<(), String> {
        self.lock
            .require_locked(&self.project)
            .map_err(|e| format!("rusty-smithy.lock: {e}"))?;
        if let Some(store) = &self.store {
            store.check_current(config, &self.lock, &access.allow_unregistered)?;
        }
        Ok(())
    }

    pub(crate) fn imports(
        &self,
        input: &ConfigInput,
        config: &BuildConfig,
        models_only: bool,
    ) -> Result<Option<ReleaseImports>, String> {
        let Some(store) = &self.store else {
            return Ok(None);
        };
        release_imports::imports(
            &store.cache,
            &self.lock,
            config,
            configuration_roots(input)?,
            models_only,
        )
    }
}

pub(crate) fn validation_imports(
    input: &ConfigInput,
    config: &BuildConfig,
    cache_dir: Option<&Path>,
    requests: &GitHubConfig,
) -> Result<Option<ReleaseImports>, String> {
    if requests.dependencies.is_empty() {
        return Ok(None);
    }
    let project = project_directory(input)?;
    let previous = require_lock(&project)?;
    let store = store(input, requests, cache_dir)?;
    let lock = verify(
        &store,
        input,
        requests,
        Some(&previous),
        true,
        ResolutionMode::ModelsOnly,
    )?;
    let releases = Releases {
        project,
        lock,
        store: Some(store),
    };
    let imports = releases.imports(input, config, true)?;
    releases.recheck(requests, &input.access)?;
    Ok(imports)
}

fn describe(lock: &ReleaseLock) {
    for (coordinate, entry) in &lock.packages {
        let pin = &entry.pin;
        if let Some(review) = &entry.review {
            eprintln!(
                "{coordinate}: reviewed by {}@{} ({})",
                review.source.repository, review.source.git_ref, review.source.commit
            );
        } else {
            eprintln!("{coordinate}: explicitly allowed unregistered release");
        }
        for plugin in pin.manifest.plugins.as_deref().unwrap_or_default() {
            if let Some(asset) = plugin.targets.get(HOST) {
                eprintln!(
                    "  {} ({HOST}): {} sha256 {}",
                    plugin.name, asset.asset, asset.sha256
                );
            }
        }
    }
}

pub(crate) fn plan(
    input: &BuildInput,
    logging: JavaLogging,
    cache_dir: Option<&Path>,
) -> Result<(), String> {
    let (config, requests) = input.load(false)?;
    let config_input = &input.inputs.config;
    let project = project_directory(config_input)?;
    let lock = if requests.github.dependencies.is_empty() {
        let empty = empty_lock();
        if load_lock(&project)?.is_some() {
            empty
                .require_locked(&project)
                .map_err(|e| format!("rusty-smithy.lock: {e}; run fetch --update"))?;
        }
        empty
    } else {
        let previous = require_lock(&project)?;
        let store = store(config_input, &requests.github, cache_dir)?;
        let lock = verify(
            &store,
            config_input,
            &requests.github,
            Some(&previous),
            true,
            ResolutionMode::PreferCached,
        )?;
        let releases = Releases {
            project,
            lock,
            store: Some(store),
        };
        releases.recheck(&requests.github, &config_input.access)?;
        releases.lock
    };
    let selected = release_imports::selected_providers(&lock, &config, input)?;
    let digest = approval::digest(
        input,
        &config,
        &requests,
        &lock,
        logging,
        !selected.is_empty(),
    )?;
    describe(&lock);
    for selection in selected {
        for provider in selection.providers {
            eprintln!(
                "projection {}: artifact {}: provider {provider:?}",
                selection.projection, selection.artifact
            );
        }
    }
    writeln!(io::stdout().lock(), "{digest}").map_err(|e| e.to_string())
}

pub(crate) fn build_releases(
    input: &BuildInput,
    config: &BuildConfig,
    requests: &DependencyRequests,
    logging: JavaLogging,
    cache_dir: Option<&Path>,
    policy: &BuildPolicy,
) -> Result<Option<Releases>, String> {
    let github = &requests.github;
    if github.dependencies.is_empty() && policy.approve_plan.is_none() && !policy.locked {
        return Ok(None);
    }
    let expected = policy.approve_plan.ok_or(if policy.locked {
        "--locked requires --approve-plan SHA256; run rusty-smithy plan"
    } else {
        "GitHub dependencies require --approve-plan SHA256; run rusty-smithy plan"
    })?;
    let config_input = &input.inputs.config;
    let project = project_directory(config_input)?;
    let previous = if policy.locked || !github.dependencies.is_empty() {
        Some(require_lock(&project)?)
    } else {
        load_lock(&project)?
    };
    let empty = empty_lock();
    // Preflight the approval before network access. Only use the lock to run a
    // build after its evidence has been independently rederived below.
    let candidate = if github.dependencies.is_empty() {
        &empty
    } else {
        previous.as_ref().ok_or("missing GitHub lock")?
    };
    let selected = release_imports::selected_providers(candidate, config, input)?;
    if expected
        != approval::digest(
            input,
            config,
            requests,
            candidate,
            logging,
            !selected.is_empty(),
        )?
    {
        return Err("execution plan changed; new approval required (rusty-smithy plan)".into());
    }
    if github.dependencies.is_empty() {
        let Some(previous) = previous else {
            return Ok(None);
        };
        if empty != previous {
            return Err("GitHub dependency selection changed; run fetch --update".into());
        }
        return Ok(Some(Releases {
            project,
            lock: empty,
            store: None,
        }));
    }
    let store = store(config_input, github, cache_dir)?;
    let lock = verify(
        &store,
        config_input,
        github,
        previous.as_ref(),
        policy.offline,
        ResolutionMode::PreferCached,
    )?;
    let releases = Releases {
        project,
        lock,
        store: Some(store),
    };
    describe(&releases.lock);
    Ok(Some(releases))
}
