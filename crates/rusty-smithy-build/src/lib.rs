//! Smithy build orchestration, projections and plugin execution.
//!
//! Building runs commands from trusted configuration files. [`SmithyBuild::validate`]
//! only loads the base model and never invokes a plugin.

mod loader;
mod manifest;
mod plugins;
mod registry;

use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, OnceLock};

use loader::Loaded;
use registry::Registry;
use rusty_smithy_interpreter::{MetadataValue, Model};
use rusty_smithy_serialization::ModelSnapshot;
use serde_json::Value;

pub use manifest::{
    FileManifest, check_output_directory_path, check_output_name_collisions, is_output_directory,
    is_portable_output_name, output_name_key,
};
pub use registry::{PluginContext, PluginOrder, SmithyBuildPlugin};
pub use rusty_smithy_build_config::{BuildConfig, MavenConfig, ProjectionConfig, TransformConfig};
pub use rusty_smithy_serialization::parse_json_value;

/// Paths written through plugin manifests, grouped by projection and artifact.
#[derive(Debug, Default)]
pub struct BuildResult {
    /// Absolute paths. External programs manage their own output files.
    pub artifacts: BTreeMap<String, BTreeMap<String, BTreeSet<PathBuf>>>,
    /// Non-fatal diagnostics, including ignored missing plugins.
    pub warnings: Vec<String>,
}

// Serializing validates the entire model. Share the result only while this
// immutable input or projection is alive, including across plugin aliases.
#[derive(Debug)]
struct Snapshot {
    input: ModelSnapshot,
    json: OnceLock<Result<String, String>>,
    formats: Option<Box<plugins::Formats>>,
}

impl Snapshot {
    fn new(input: ModelSnapshot) -> Self {
        Self {
            input,
            json: OnceLock::new(),
            formats: None,
        }
    }

    fn model(&self) -> &Model {
        self.input.model()
    }

    fn json(&self) -> Result<&str, String> {
        self.json
            .get_or_init(|| self.input.to_json_ast())
            .as_deref()
            .map_err(Clone::clone)
    }
}

struct Projected {
    snapshot: Snapshot,
    invalid: Option<(String, Value)>,
    removed_traits: BTreeSet<String>,
}

/// Repeated validation and generation with a fixed build configuration.
/// Retains one successful assembly of the shared sources and imports.
pub struct BuildSession<'a> {
    build: &'a SmithyBuild,
    base: Option<loader::Cached>,
}

impl std::fmt::Debug for BuildSession<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuildSession")
            .field("build", &self.build)
            .field("has_model", &self.base.is_some())
            .finish()
    }
}

impl BuildSession<'_> {
    fn refresh(&mut self, output: &Path) -> Result<&Loaded, String> {
        let config = &self.build.config;
        loader::refresh(
            &mut self.base,
            &config.sources,
            &config.imports,
            output,
            &self.build.discovery_exclusions,
        )
    }

    /// Rediscover and compare model inputs, returning the validated model and warnings.
    ///
    /// # Errors
    /// Returns the same discovery, parsing and validation failures as [`SmithyBuild::validate`].
    pub fn validate(&mut self) -> Result<(&Model, &[String]), String> {
        let base = self.refresh(&self.build.output()?)?;
        Ok((base.snapshot.model(), &base.warnings))
    }

    /// Refresh the base model and run all selected transforms and plugins again.
    ///
    /// # Errors
    /// Returns the same failures as [`SmithyBuild::build`].
    pub fn build(&mut self) -> Result<BuildResult, String> {
        let build = self.build;
        let output = build.output()?;
        let base = self.refresh(&output)?;
        build.execute(base, &output)
    }
}

/// The current projection step, including inputs before any transforms ran.
#[derive(Debug)]
pub struct TransformContext<'a> {
    /// Current projection, including an abstract projection invoked through `apply`.
    pub projection_name: &'a str,
    /// Transform arguments.
    pub settings: &'a Value,
    /// Mutable Smithy JSON AST, revalidated after the transform chain.
    pub model: &'a mut Value,
    /// Immutable input, including projection imports.
    pub original_model: &'a Model,
    /// Compact JSON for the immutable input, before any transforms.
    pub original_json: &'a str,
    /// Trait definitions deliberately removed by prior transforms.
    pub removed_traits: &'a BTreeSet<String>,
    /// Source roots without imports.
    pub source_roots: &'a [PathBuf],
    /// Validation warnings before projection.
    pub warnings: &'a [String],
}

/// A registered transform returns additional projection names to apply immediately.
pub type ProjectionTransformer = dyn Fn(TransformContext<'_>) -> Result<Vec<String>, String>;

/// Additional validation of a projection before plugins run.
#[derive(Debug, Default)]
pub struct ProjectionValidation {
    /// Structured events for diagnostic plugins.
    pub events: Vec<Value>,
    /// Failure to report if the events make the projection invalid.
    pub error: Option<String>,
}

type ProjectionValidator = dyn Fn(&str, &BTreeSet<String>) -> Result<ProjectionValidation, String>;

/// Configured build with its own plugin and transform registries.
pub struct SmithyBuild {
    config: BuildConfig,
    discovery_exclusions: BTreeSet<PathBuf>,
    registry: Registry,
    transforms: BTreeMap<String, Box<ProjectionTransformer>>,
    validators: Vec<Box<ProjectionValidator>>,
    /// Only emit artifacts for this concrete projection, if set.
    pub projection: Option<String>,
    /// Only run this artifact name, if set (the suffix of `name::artifact`).
    pub plugin: Option<String>,
}

impl std::fmt::Debug for SmithyBuild {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmithyBuild")
            .field("registry", &self.registry)
            .field("transforms", &self.transforms.keys())
            .field("projection", &self.projection)
            .field("plugin", &self.plugin)
            .finish_non_exhaustive()
    }
}

impl SmithyBuild {
    /// Create a build with the standard plugins.
    #[must_use]
    pub fn new(config: BuildConfig) -> Self {
        Self {
            config,
            discovery_exclusions: BTreeSet::new(),
            registry: plugins::standard(),
            transforms: BTreeMap::new(),
            validators: Vec::new(),
            projection: None,
            plugin: None,
        }
    }

    /// Append dependency models to the shared imports before assembly.
    pub fn add_imports(&mut self, imports: impl IntoIterator<Item = PathBuf>) {
        self.config.imports.extend(imports);
    }

    /// Skip staging directories during recursive model discovery.
    /// Model files passed as explicit roots can still be loaded.
    ///
    /// # Errors
    /// Rejects staging directories inside the build output and paths that
    /// cannot be resolved.
    pub fn exclude_model_directories<'a>(
        &mut self,
        directories: impl IntoIterator<Item = &'a Path>,
    ) -> Result<(), String> {
        let output = loader::canonical_output(&self.output()?)?;
        let mut exclusions = BTreeSet::new();
        for directory in directories {
            let path = directory
                .canonicalize()
                .map_err(|error| format!("{}: {error}", directory.display()))?;
            if output
                .as_ref()
                .is_some_and(|output| path.starts_with(output))
            {
                return Err(format!(
                    "model staging directory {} is inside the build output directory",
                    directory.display()
                ));
            }
            let _ = exclusions.insert(path);
        }
        self.discovery_exclusions.append(&mut exclusions);
        Ok(())
    }

    /// Register one provider by its base name. `source` identifies it in diagnostics.
    ///
    /// # Errors
    /// Rejects invalid names, artifact suffixes and conflicts with any registered plugin.
    pub fn try_register_plugin(
        &mut self,
        source: impl Into<String>,
        plugin: impl SmithyBuildPlugin + 'static,
    ) -> Result<(), String> {
        self.try_register_plugins([(source, plugin)])
    }

    /// Register a batch of `(source, plugin)` pairs together.
    ///
    /// # Errors
    /// Returns the first invalid name or conflict, including duplicates within the
    /// batch. No plugin in the batch is registered on error.
    pub fn try_register_plugins<S: Into<String>, P: SmithyBuildPlugin + 'static>(
        &mut self,
        plugins: impl IntoIterator<Item = (S, P)>,
    ) -> Result<(), String> {
        self.registry.try_register(plugins)
    }

    /// Register a plugin by name, replacing any previous implementation.
    /// Use [`Self::try_register_plugin`] unless replacement is intentional.
    pub fn register_plugin(&mut self, plugin: impl SmithyBuildPlugin + 'static) {
        self.registry
            .replace(std::any::type_name_of_val(&plugin), plugin);
    }

    /// Register a transform by name. `apply` is expanded by the configuration layer.
    pub fn register_transform(
        &mut self,
        name: impl Into<String>,
        transform: impl Fn(TransformContext<'_>) -> Result<Vec<String>, String> + 'static,
    ) {
        drop(self.transforms.insert(name.into(), Box::new(transform)));
    }

    /// Register validation to run on the JSON AST before any projection plugins.
    /// Validators run in registration order, once per projection.
    /// The second argument lists trait definitions deliberately removed by transforms.
    /// An invalid result skips valid-only plugins; a callback error stops the projection.
    pub fn register_projection_validator(
        &mut self,
        validator: impl Fn(&str, &BTreeSet<String>) -> Result<ProjectionValidation, String> + 'static,
    ) {
        self.validators.push(Box::new(validator));
    }

    fn output(&self) -> Result<PathBuf, String> {
        std::path::absolute(
            self.config
                .output_directory
                .as_deref()
                .unwrap_or(Path::new("build/smithy")),
        )
        .map_err(|e| e.to_string())
    }

    /// Assemble the source files and shared imports without running generators.
    ///
    /// # Errors
    /// Returns source discovery, parsing and validation failures.
    pub fn validate(&self) -> Result<(Model, Vec<String>), String> {
        let base = self.load(&self.config.imports, &self.output()?)?;
        Ok((base.snapshot.input.into_model(), base.warnings))
    }

    /// Start an in-memory session. Reuse requires identical model paths, roles,
    /// contents and discovery order. Configuration and providers stay fixed.
    #[must_use]
    pub fn session(&self) -> BuildSession<'_> {
        BuildSession {
            build: self,
            base: None,
        }
    }

    /// Build the selected projections. Commands run with the caller's privileges.
    ///
    /// # Errors
    /// Returns model, transform, configuration, output or plugin failures.
    pub fn build(&self) -> Result<BuildResult, String> {
        let output = self.output()?;
        let base = self.load(&self.config.imports, &output)?;
        self.execute(&base, &output)
    }

    fn load(&self, imports: &[PathBuf], output: &Path) -> Result<Loaded, String> {
        loader::load(
            &self.config.sources,
            imports,
            output,
            &self.discovery_exclusions,
        )
    }

    fn execute(&self, base: &Loaded, output: &Path) -> Result<BuildResult, String> {
        static PRELUDE: LazyLock<Result<Value, String>> =
            LazyLock::new(rusty_smithy_interpreter::prelude::json_shapes);
        let root = env::current_dir().map_err(|e| e.to_string())?;
        let mut result = BuildResult {
            warnings: base.warnings.clone(),
            ..BuildResult::default()
        };
        let mut plans = BTreeMap::new();
        for (name, projection) in &self.config.projections {
            if projection.is_abstract || self.projection.as_ref().is_some_and(|p| p != name) {
                continue;
            }
            manifest::check_name(name)?;
            let plugins = self
                .registry
                .resolve(
                    self.config.plugins(name)?,
                    self.config.ignore_missing_plugins,
                    self.plugin.as_deref(),
                    &mut result.warnings,
                )
                .map_err(|e| format!("projection {name}: {e}"))?;
            drop(plans.insert(name, (projection, plugins)));
        }
        if plans.is_empty() {
            return Err("no matching concrete projection".into());
        }
        if self.plugin.is_some() && plans.values().all(|(_, plugins)| plugins.is_empty()) {
            return Err("no matching plugin artifact".into());
        }
        let names = plans
            .iter()
            .map(|(name, (_, plugins))| (name.as_str(), plugins.as_slice()));
        registry::check_output_names(output, names)?;
        let mut failures = Vec::new();
        let no_removed_traits = BTreeSet::new();
        for (name, (projection, plugins)) in plans {
            let mut run = || {
                let imported;
                let original = if projection.imports.is_empty() {
                    base
                } else {
                    let mut imports = self.config.imports.clone();
                    imports.extend_from_slice(&projection.imports);
                    imported = self.load(&imports, output)?;
                    result.warnings.extend(
                        imported
                            .warnings
                            .iter()
                            .filter(|w| !base.warnings.contains(w))
                            .cloned(),
                    );
                    &imported
                };
                let mut transformed;
                let (prelude, projected) = if projection.transforms.is_empty() {
                    let prelude = if plugins.iter().any(registry::Invocation::requires_prelude) {
                        PRELUDE.as_ref().map_err(Clone::clone)?
                    } else {
                        &Value::Null
                    };
                    (prelude, None)
                } else {
                    transformed = rusty_smithy_interpreter::prelude::json_shapes()?;
                    let projected = self.project(name, original, &mut transformed)?;
                    (&transformed, Some(projected))
                };
                let files = registry::execute(
                    registry::Projection {
                        prelude,
                        name,
                        config: projection,
                        original,
                        source_roots: &self.config.sources,
                        snapshot: projected
                            .as_ref()
                            .map_or(&original.snapshot, |p| &p.snapshot),
                        invalid: projected.as_ref().and_then(|p| p.invalid.as_ref()),
                        removed_traits: projected
                            .as_ref()
                            .map_or(&no_removed_traits, |p| &p.removed_traits),
                        root: &root,
                        output,
                    },
                    &plugins,
                    &self.validators,
                    &mut result.warnings,
                )?;
                drop(result.artifacts.insert(name.clone(), files));
                Ok::<_, String>(())
            };
            if let Err(error) = run() {
                failures.push(format!("projection {name}: {error}"));
            }
        }
        if failures.is_empty() {
            Ok(result)
        } else {
            Err(failures.join("\n"))
        }
    }

    fn project(
        &self,
        name: &str,
        original: &Loaded,
        prelude: &mut Value,
    ) -> Result<Projected, String> {
        let original_json = original.snapshot.json()?;
        let mut document = parse_json_value(original_json)?;
        let mut removed_traits = BTreeSet::new();
        self.config
            .visit_transforms(name, |projection_name, transform| {
                if let Some(custom) = self.transforms.get(&transform.name) {
                    custom(TransformContext {
                        projection_name,
                        settings: &transform.args,
                        model: &mut document,
                        original_model: original.snapshot.model(),
                        original_json,
                        removed_traits: &removed_traits,
                        source_roots: &self.config.sources,
                        warnings: &original.warnings,
                    })
                    .map_err(|e| format!("transform {}: {e}", transform.name))
                } else {
                    rusty_smithy_build_transforms::transform_recording_removed_traits(
                        &transform.name,
                        &transform.args,
                        &mut document,
                        &mut removed_traits,
                    )?;
                    rusty_smithy_build_transforms::transform_prelude(
                        &transform.name,
                        &transform.args,
                        prelude,
                    )?;
                    Ok(Vec::new())
                }
            })?;
        let model = ModelSnapshot::inspect_with_removed_trait_definitions(
            &document.to_string(),
            &removed_traits,
        )
        .map_err(|e| format!("invalid projected model: {e}"))?;
        let error = model
            .error()
            .map(str::to_owned)
            .or_else(|| dangling_auth_reference(model.model()));
        Ok(Projected {
            invalid: error.map(|error| (error, document)),
            snapshot: Snapshot::new(model),
            removed_traits,
        })
    }
}

fn dangling_auth_reference(model: &Model) -> Option<String> {
    // A shape filter can remove auth schemes while retaining references to them.
    // Check the effective projection so later transforms can repair the reference.
    for (id, traits) in &model.traits {
        if let Some(MetadataValue::Array(schemes)) = traits.get("smithy.api#auth") {
            for scheme in schemes {
                if let MetadataValue::String(scheme) = scheme
                    && !model.shapes.contains_key(scheme)
                    && rusty_smithy_interpreter::prelude::lookup(scheme).is_none()
                {
                    return Some(format!(
                        "AuthTrait: {id} references missing auth scheme `{scheme}`"
                    ));
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod session_tests;
