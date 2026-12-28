use std::env;
#[cfg(target_os = "linux")]
use std::path::Path;
use std::path::PathBuf;

use rusty_smithy_build_config::{BuildConfig, DependencyRequests, GitHubConfig};
use rusty_smithy_build_github::GitHub;
#[cfg(target_os = "linux")]
use rusty_smithy_build_github::{
    Transport,
    catalog::{Catalog, CatalogCache},
};

pub(crate) fn load_catalog_config(paths: &[PathBuf]) -> Result<GitHubConfig, String> {
    if paths.is_empty() {
        return Ok(GitHubConfig::default());
    }
    load_config(paths).map(|(_, requests)| requests.github)
}

pub(crate) fn load_config(paths: &[PathBuf]) -> Result<(BuildConfig, DependencyRequests), String> {
    #[cfg(target_os = "linux")]
    {
        rusty_smithy_dependency_cache::with_config_sources(paths, |sources| {
            BuildConfig::merge_request_sources(sources)
        })
    }
    #[cfg(not(target_os = "linux"))]
    BuildConfig::load_with_requests(paths)
}

#[cfg(target_os = "linux")]
pub(crate) fn cache_root(override_dir: Option<&Path>) -> Result<PathBuf, String> {
    let base = |name| {
        env::var_os(name)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    };
    if let Some(dir) = override_dir {
        Ok(dir.to_owned())
    } else if let Some(dir) = base("XDG_CACHE_HOME") {
        Ok(dir.join("rusty-smithy"))
    } else {
        base("HOME")
            .map(|home| home.join(".cache/rusty-smithy"))
            .ok_or_else(|| "no cache home; pass --cache-dir".into())
    }
}

pub(crate) fn transport() -> Result<GitHub, String> {
    for name in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Some(token) = env::var_os(name).filter(|token| !token.is_empty()) {
            let token = token.into_string().map_err(|_| format!("invalid {name}"))?;
            return Ok(GitHub::new(Some(token)));
        }
    }
    Ok(GitHub::new(None))
}

#[cfg(target_os = "linux")]
pub(crate) fn catalog_cache(root: &Path) -> Result<CatalogCache, String> {
    CatalogCache::new(root.join("github/catalog")).map_err(|e| format!("registry cache: {e}"))
}

#[cfg(target_os = "linux")]
pub(crate) fn open_catalog<'a>(
    config: &GitHubConfig,
    cache: &'a CatalogCache,
    transport: Option<&'a dyn Transport>,
) -> Result<Catalog<'a>, String> {
    match transport {
        Some(transport) => cache.refresh(config, transport),
        None => cache.offline(config),
    }
}
