//! Typed Smithy build configuration and projection planning.

mod edit;
mod github;
mod json;
mod plan;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::{env, fs};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub use edit::{DependencyEdit, edit_github_dependency};
pub use github::{
    GitHubConfig, GitHubDependency, GitHubRegistry, is_github_device_name, is_github_registry_ref,
    is_github_repository, validate_github_coordinate,
};
use json::LiteralValue;
pub use json::substitute_values;

/// Combined configuration, including the implicit source projection and plugins.
#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BuildConfig {
    /// Version from the last file.
    pub version: String,
    /// Source paths resolved against each declaring file.
    pub sources: Vec<PathBuf>,
    /// Dependency paths resolved against each declaring file.
    pub imports: Vec<PathBuf>,
    /// Output path relative to the process working directory unless absolute.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output_directory: Option<PathBuf>,
    /// Named projections, including abstract definitions.
    pub projections: BTreeMap<String, ProjectionConfig>,
    /// Global plugin settings keyed by full plugin ID.
    pub plugins: BTreeMap<String, Value>,
    /// Whether the executor can skip unavailable plugins.
    pub ignore_missing_plugins: bool,
}

/// Settings for a single projection.
#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ProjectionConfig {
    /// Abstract projections supply transforms without generating artifacts.
    #[serde(rename = "abstract")]
    pub is_abstract: bool,
    /// Extra imports for this projection only.
    pub imports: Vec<PathBuf>,
    /// Declared transforms before expanding `apply`.
    pub transforms: Vec<TransformConfig>,
    /// Local plugin settings replacing global entries with the same ID.
    pub plugins: BTreeMap<String, Value>,
}

/// A transform and its object settings.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct TransformConfig {
    /// Transform provider name.
    pub name: String,
    /// Legacy argument arrays are wrapped in `__args`.
    #[serde(default = "empty_args")]
    pub args: Value,
}

fn empty_args() -> Value {
    json!({})
}

// File decoding uses literal JSON for opaque settings; the public config
// types retain their format-independent Serde implementations.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ConfigFile {
    version: String,
    #[serde(default)]
    sources: Vec<PathBuf>,
    #[serde(default)]
    imports: Vec<PathBuf>,
    output_directory: Option<PathBuf>,
    #[serde(default)]
    projections: BTreeMap<String, ProjectionFile>,
    #[serde(default)]
    plugins: BTreeMap<String, LiteralValue>,
    ignore_missing_plugins: Option<bool>,
    #[serde(default)]
    maven: MavenFile,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct ProjectionFile {
    #[serde(rename = "abstract")]
    is_abstract: bool,
    imports: Vec<PathBuf>,
    transforms: Vec<TransformFile>,
    plugins: BTreeMap<String, LiteralValue>,
}

#[derive(Deserialize)]
struct TransformFile {
    name: String,
    #[serde(default = "empty_literal_args")]
    args: LiteralValue,
}

fn empty_literal_args() -> LiteralValue {
    LiteralValue(empty_args())
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct MavenFile {
    dependencies: Vec<String>,
    repositories: Vec<LiteralValue>,
}

fn unwrap_plugin_settings(settings: BTreeMap<String, LiteralValue>) -> BTreeMap<String, Value> {
    settings
        .into_iter()
        .map(|(id, value)| (id, value.0))
        .collect()
}

/// Unresolved requests, kept out of the serialized build configuration.
#[derive(Debug, Default)]
pub struct DependencyRequests {
    /// Java Smithy Maven coordinates and repository settings.
    pub maven: MavenConfig,
    /// GitHub release coordinates and registry selection.
    pub github: GitHubConfig,
}

/// Dependency request for an explicitly enabled resolver. Repository settings
/// can contain credentials, so omit them from debug output.
#[derive(Default, Deserialize, Serialize)]
pub struct MavenConfig {
    /// Maven coordinates in declaration order.
    #[serde(default)]
    pub dependencies: Vec<String>,
    /// Repository objects accepted by Smithy's Maven resolver.
    #[serde(default)]
    pub repositories: Vec<Value>,
}

impl std::fmt::Debug for MavenConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MavenConfig")
            .field("dependencies", &self.dependencies)
            .finish_non_exhaustive()
    }
}

/// Collect declared plugin IDs from each source before merging projections.
///
/// # Errors
/// Returns an error with the source path if a source cannot be decoded.
pub fn configured_plugin_ids(inputs: &[(&Path, &str)]) -> Result<BTreeSet<String>, String> {
    let mut ids = BTreeSet::new();
    for &(path, text) in inputs {
        let file: ConfigFile = json::parse(text)
            .and_then(|document| serde_json::from_value(document).map_err(|e| e.to_string()))
            .map_err(|e| format!("{}: {e}", path.display()))?;
        ids.extend(file.plugins.into_keys());
        for projection in file.projections.into_values() {
            ids.extend(projection.plugins.into_keys());
        }
    }
    Ok(ids)
}

impl BuildConfig {
    /// Read one `smithy-build.json` file.
    ///
    /// # Errors
    /// Returns file, syntax, environment, configuration or unresolved dependency errors.
    pub fn load(path: &Path) -> Result<Self, String> {
        Self::load_many(&[path])
    }

    /// Load files in order. Append paths and replace projections and plugins by key.
    ///
    /// # Errors
    /// Requires valid files, a valid combined projection graph and no unresolved dependencies.
    pub fn load_many(paths: &[impl AsRef<Path>]) -> Result<Self, String> {
        Self::load_with_resolver(paths, |_| {
            Err(
                "Maven dependencies require --resolve-maven and --classpath, or use local imports"
                    .into(),
            )
        })
    }

    /// Merge configuration files, then resolve Maven dependencies once as imports.
    ///
    /// # Errors
    /// Rejects invalid configurations and GitHub dependencies before calling the
    /// resolver. Propagates resolution failures.
    pub fn load_with_resolver(
        paths: &[impl AsRef<Path>],
        resolve: impl FnOnce(&MavenConfig) -> Result<Vec<PathBuf>, String>,
    ) -> Result<Self, String> {
        let (mut config, requests) = Self::load_with_requests(paths)?;
        if !requests.github.dependencies.is_empty() {
            return Err(
                "GitHub dependencies are unresolved: this loader only supports Maven resolution"
                    .into(),
            );
        }
        if !requests.maven.dependencies.is_empty() {
            config.imports.extend(resolve(&requests.maven)?);
        }
        Ok(config)
    }

    /// Merge files in order and return both provider requests without resolving them.
    /// The caller must handle all requested dependencies before using the build.
    ///
    /// # Errors
    /// Requires at least one readable file, valid and compatible dependency
    /// declarations, and a valid combined projection graph.
    pub fn load_with_requests(
        paths: &[impl AsRef<Path>],
    ) -> Result<(Self, DependencyRequests), String> {
        Self::merge_request_sources(paths.iter().map(|path| {
            let path = path.as_ref();
            (path, fs::read_to_string(path))
        }))
    }

    /// Merge in-memory config sources in order, using each path as its file origin.
    ///
    /// # Errors
    /// Requires at least one source, valid and compatible dependency declarations,
    /// and a valid combined projection graph.
    pub fn load_with_request_sources(
        inputs: &[(&Path, &str)],
    ) -> Result<(Self, DependencyRequests), String> {
        Self::merge_request_sources(inputs.iter().map(|&(path, text)| (path, Ok(text))))
    }

    /// Merge config text in order, using each path as its file origin.
    /// Requests each source only after the previous source has merged.
    ///
    /// # Errors
    /// Requires at least one readable source, valid and compatible dependency
    /// declarations, and a valid combined projection graph.
    pub fn merge_request_sources<'a>(
        inputs: impl IntoIterator<Item = (&'a Path, std::io::Result<impl AsRef<str>>)>,
    ) -> Result<(Self, DependencyRequests), String> {
        let mut result = Self::default();
        let mut maven = MavenConfig::default();
        let mut github = github::GitHubMerge::default();
        let mut first = None;
        for (path, text) in inputs {
            let _ = first.get_or_insert(path);
            let text = text.map_err(|e| format!("{}: {e}", path.display()))?;
            result
                .add_file(path, text.as_ref(), &mut maven, &mut github)
                .map_err(|e| format!("{}: {e}", path.display()))?;
        }
        let Some(first) = first else {
            return Err("Expected at least one configuration file".into());
        };
        result
            .finish()
            .map_err(|e| format!("{}: {e}", first.display()))?;
        Ok((
            result,
            DependencyRequests {
                maven,
                github: github.config,
            },
        ))
    }

    fn add_file(
        &mut self,
        path: &Path,
        text: &str,
        maven: &mut MavenConfig,
        github: &mut github::GitHubMerge,
    ) -> Result<(), String> {
        let document = json::parse(text)?;
        if let Some(settings) = document.get("github") {
            github.merge(settings)?;
        }
        let file: ConfigFile = serde_json::from_value(document).map_err(|e| e.to_string())?;
        maven.dependencies.extend(file.maven.dependencies);
        maven
            .repositories
            .extend(file.maven.repositories.into_iter().map(|value| value.0));
        let base = match path.parent().filter(|p| !p.as_os_str().is_empty()) {
            Some(parent) => parent.to_owned(),
            None => env::current_dir().map_err(|e| e.to_string())?,
        };
        self.version = file.version;
        self.sources
            .extend(file.sources.iter().map(|p| base.join(p)));
        self.imports
            .extend(file.imports.iter().map(|p| base.join(p)));
        if let Some(output) = file.output_directory {
            self.output_directory = Some(output);
        }
        if let Some(ignore) = file.ignore_missing_plugins {
            self.ignore_missing_plugins = ignore;
        }
        let mut projections = BTreeMap::new();
        for (name, projection) in file.projections {
            let mut projection = ProjectionConfig {
                is_abstract: projection.is_abstract,
                imports: projection.imports,
                transforms: projection
                    .transforms
                    .into_iter()
                    .map(|transform| TransformConfig {
                        name: transform.name,
                        args: transform.args.0,
                    })
                    .collect(),
                plugins: unwrap_plugin_settings(projection.plugins),
            };
            if projection.is_abstract
                && !(projection.imports.is_empty() && projection.plugins.is_empty())
            {
                return Err(format!(
                    "Abstract projections must not define plugins or imports: `{name}`"
                ));
            }
            for path in &mut projection.imports {
                *path = base.join(&*path);
            }
            for transform in &mut projection.transforms {
                if transform.args.is_array() {
                    transform.args = json!({"__args": transform.args.take()});
                } else if !transform.args.is_object() {
                    return Err(format!(
                        "Expected object or array args for `{}`",
                        transform.name
                    ));
                }
            }
            validate_plugins(&projection.plugins)?;
            drop(projections.insert(name, projection));
        }
        let plugins = unwrap_plugin_settings(file.plugins);
        validate_plugins(&plugins)?;
        self.projections.extend(projections);
        self.plugins.extend(plugins);
        Ok(())
    }

    fn finish(&mut self) -> Result<(), String> {
        if self
            .output_directory
            .as_ref()
            .is_some_and(|p| p.as_os_str().is_empty())
        {
            return Err("outputDirectory must be set to a valid directory".into());
        }
        if !self
            .projections
            .entry("source".into())
            .or_default()
            .transforms
            .is_empty()
        {
            return Err("The source projection cannot contain any transforms".into());
        }
        // SmithyBuildConfig.Builder.build overwrites even explicitly configured built-ins.
        for name in ["model", "build-info", "sources"] {
            drop(self.plugins.insert(name.into(), json!({})));
        }
        for (name, projection) in &self.projections {
            if !is_name(name) {
                return Err(format!("Invalid Smithy build projection name `{name}`"));
            }
            for transform in &projection.transforms {
                if !is_name(&transform.name) {
                    return Err(format!(
                        "Invalid transform name `{}` in `{name}`",
                        transform.name
                    ));
                }
            }
        }
        self.validate_graph()
    }

    /// Merge global and local settings, replacing whole objects by full ID.
    ///
    /// # Errors
    /// Returns an error for an unknown projection.
    pub fn plugins(&self, projection: &str) -> Result<BTreeMap<String, Value>, String> {
        let mut plugins = self.plugins.clone();
        plugins.extend(self.projection(projection)?.plugins.clone());
        Ok(plugins)
    }

    fn projection(&self, name: &str) -> Result<&ProjectionConfig, String> {
        self.projections
            .get(name)
            .ok_or_else(|| format!("Unable to find projection named `{name}`"))
    }
}

/// Whether a projection, transform, plugin or artifact name is valid.
#[must_use]
pub fn is_name(name: &str) -> bool {
    name.as_bytes()
        .first()
        .is_some_and(u8::is_ascii_alphanumeric)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn validate_plugins(plugins: &BTreeMap<String, Value>) -> Result<(), String> {
    for (id, settings) in plugins {
        if !id.splitn(2, "::").all(is_name) {
            return Err(format!("Invalid plugin name `{id}`"));
        }
        if !settings.is_object() {
            return Err(format!("Expected object settings for plugin `{id}`"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
