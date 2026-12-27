use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use rusty_smithy_interpreter::Model;
use serde_json::Value;

use crate::{
    FileManifest, ProjectionConfig, ProjectionValidation, ProjectionValidator, Snapshot,
    loader::Loaded, manifest::check_name,
};

/// Optional execution constraints, using full plugin IDs including aliases.
#[derive(Debug, Default)]
pub struct PluginOrder<'a> {
    /// Run after these plugins when present.
    pub after: Vec<&'a str>,
    /// Run before these plugins when present.
    pub before: Vec<&'a str>,
}

/// A native, in-process equivalent of a Smithy build plugin.
pub trait SmithyBuildPlugin {
    /// Config key, without the optional `::artifact` suffix.
    fn name(&self) -> &str;
    /// Ordering relative to other configured plugins.
    fn order(&self) -> PluginOrder<'_> {
        PluginOrder::default()
    }
    /// Diagnostic plugins can opt in to inspecting semantically invalid projections.
    fn requires_valid_model(&self) -> bool {
        true
    }
    /// Return false if this invocation never reads [`PluginContext::prelude`].
    /// Untransformed projections may then omit loading the catalog.
    fn requires_prelude(&self, _settings: &Value) -> bool {
        true
    }
    /// Process one validated projection.
    ///
    /// # Errors
    /// Return an explanation if the plugin could not generate its artifacts.
    fn execute(&self, context: &mut PluginContext<'_>) -> Result<(), String>;
}

/// Borrowed inputs and output manifests for one plugin invocation.
#[derive(Debug)]
pub struct PluginContext<'a> {
    pub(super) projected: &'a Snapshot,
    pub(super) document: &'a OnceLock<Result<Value, String>>,
    original: &'a Snapshot,
    /// Invocation directory.
    pub root: &'a Path,
    /// Concrete projection.
    pub projection_name: &'a str,
    /// Projection configuration, before expanding `apply`.
    pub projection: &'a ProjectionConfig,
    /// Full plugin ID, including any artifact alias.
    pub id: &'a str,
    /// Effective output name.
    pub artifact_name: &'a str,
    /// Plugin-specific configuration.
    pub settings: &'a Value,
    /// The model after all transforms.
    pub model: &'a Model,
    /// Projected prelude shapes. May be null for plugins opting out.
    pub prelude: &'a Value,
    /// First semantic error and the unvalidated projected JSON, for diagnostics only.
    pub invalid: Option<&'a (String, Value)>,
    /// Events from additional projection validation.
    pub validation_events: &'a [Value],
    /// The input including projection imports, before transforms.
    pub original_model: &'a Model,
    /// Configured source roots, excluding dependencies.
    pub source_roots: &'a [PathBuf],
    /// Paths relative to the input roots. Excludes imports.
    pub sources: &'a BTreeMap<PathBuf, Vec<u8>>,
    /// Shape IDs from input sources, excluding imports.
    pub source_ids: &'a BTreeSet<String>,
    /// Metadata keys from input sources.
    pub source_metadata: &'a BTreeSet<String>,
    /// Assembly warnings.
    pub warnings: &'a [String],
    plugin_warnings: &'a mut Vec<String>,
    /// This plugin's output.
    pub manifest: &'a mut FileManifest,
    /// Shared output within this projection.
    pub shared: &'a mut FileManifest,
}

impl<'a> PluginContext<'a> {
    /// Report a non-fatal diagnostic in the build result.
    pub fn warn(&mut self, message: &str) {
        self.plugin_warnings.push(format!(
            "projection {}: plugin {}: {message}",
            self.projection_name, self.id
        ));
    }

    /// Borrow the projected Smithy AST without encoding the model as text.
    /// Plugins and aliases in this projection share one tree without prelude shapes.
    ///
    /// # Errors
    /// Returns the projection or encoding error. Diagnostic plugins can
    /// inspect the unvalidated document in [`Self::invalid`] instead.
    pub fn projected_document(&self) -> Result<&'a Value, String> {
        if let Some((error, _)) = self.invalid {
            return Err(error.clone());
        }
        self.document
            .get_or_init(|| self.projected.input.to_json_value())
            .as_ref()
            .map_err(Clone::clone)
    }

    /// Compact JSON for the selected projection, without prelude shapes.
    ///
    /// # Errors
    /// Returns the projection or serialization error. Diagnostic plugins can
    /// inspect the unvalidated document in [`Self::invalid`] instead.
    pub fn projected_json(&self) -> Result<&'a str, String> {
        if let Some((error, _)) = self.invalid {
            return Err(error.clone());
        }
        self.projected.json()
    }

    /// Compact JSON for the input including projection imports.
    ///
    /// # Errors
    /// Returns the serialization error if the input cannot be encoded.
    pub fn original_json(&self) -> Result<&'a str, String> {
        self.original.json()
    }

    /// Source declarations and shapes created by transforms belong to the projection.
    #[must_use]
    pub fn is_source_shape(&self, id: &str) -> bool {
        let root = id.split_once('$').map_or(id, |(root, _)| root);
        self.source_ids.contains(root) || !self.original_model.shapes.contains_key(root)
    }
}

struct Registration {
    source: String,
    plugin: Box<dyn SmithyBuildPlugin>,
}

#[derive(Default)]
pub(super) struct Registry(BTreeMap<String, Registration>);

impl std::fmt::Debug for Registry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(self.0.keys()).finish()
    }
}

pub(super) struct Invocation<'a> {
    plugin: &'a dyn SmithyBuildPlugin,
    id: String,
    artifact: String,
    settings: Value,
}

impl Invocation<'_> {
    pub(super) fn requires_prelude(&self) -> bool {
        self.plugin.requires_prelude(&self.settings)
    }
}

impl Registry {
    pub(super) fn replace(&mut self, source: &str, plugin: impl SmithyBuildPlugin + 'static) {
        let name = plugin.name().to_owned();
        let entry = Registration {
            source: source.to_owned(),
            plugin: Box::new(plugin),
        };
        drop(self.0.insert(name, entry));
    }

    pub(super) fn try_register<S: Into<String>, P: SmithyBuildPlugin + 'static>(
        &mut self,
        plugins: impl IntoIterator<Item = (S, P)>,
    ) -> Result<(), String> {
        let mut pending = BTreeMap::new();
        for (source, plugin) in plugins {
            let source = source.into();
            let name = plugin.name();
            check_name(name).map_err(|e| format!("plugin from `{source}`: {e}"))?;
            if let Some(previous) = self.0.get(name).or_else(|| pending.get(name)) {
                return Err(format!(
                    "duplicate plugin `{name}`: provided by `{}` and `{source}`",
                    previous.source
                ));
            }
            drop(pending.insert(
                name.to_owned(),
                Registration {
                    source,
                    plugin: Box::new(plugin),
                },
            ));
        }
        self.0.append(&mut pending);
        Ok(())
    }

    pub(super) fn resolve(
        &self,
        settings: BTreeMap<String, Value>,
        ignore_missing: bool,
        filter: Option<&str>,
        warnings: &mut Vec<String>,
    ) -> Result<Vec<Invocation<'_>>, String> {
        let mut artifacts = BTreeSet::new();
        let mut pending = BTreeMap::new();
        for (id, settings) in settings {
            let (name, artifact) = id.split_once("::").unwrap_or((&id, &id));
            check_name(name)?;
            check_name(artifact)?;
            if !artifacts.insert(artifact.to_owned()) {
                return Err(format!("multiple plugins use artifact `{artifact}`"));
            }
            let Some(Registration { plugin, .. }) = self.0.get(name) else {
                let message = format!("unknown plugin `{id}`");
                if ignore_missing {
                    warnings.push(message);
                    continue;
                }
                return Err(message);
            };
            drop(pending.insert(
                id.clone(),
                Invocation {
                    plugin: plugin.as_ref(),
                    artifact: artifact.to_owned(),
                    id,
                    settings,
                },
            ));
        }
        ordered(pending, filter)
    }
}

// Resolve ordering by full plugin ID before filtering by artifact name.
fn ordered<'a>(
    mut pending: BTreeMap<String, Invocation<'a>>,
    filter: Option<&str>,
) -> Result<Vec<Invocation<'a>>, String> {
    let mut dependencies = BTreeMap::<String, BTreeSet<String>>::new();
    for (id, invocation) in &pending {
        let prior = dependencies.entry(id.clone()).or_default();
        let order = invocation.plugin.order();
        for name in order.after {
            if pending.contains_key(name) {
                let _ = prior.insert(name.to_owned());
            }
        }
        for name in order.before {
            if pending.contains_key(name) {
                let _ = dependencies
                    .entry(name.to_owned())
                    .or_default()
                    .insert(id.clone());
            }
        }
    }
    let mut result = Vec::new();
    while !dependencies.is_empty() {
        let Some(next) = dependencies
            .iter()
            .find(|(_, prior)| prior.is_empty())
            .map(|(id, _)| id.clone())
        else {
            return Err(format!(
                "plugin dependency cycle: {:?}",
                dependencies.keys()
            ));
        };
        drop(dependencies.remove(&next));
        for prior in dependencies.values_mut() {
            let _ = prior.remove(&next);
        }
        if let Some(invocation) = pending.remove(&next)
            && filter.is_none_or(|name| name == invocation.artifact)
        {
            result.push(invocation);
        }
    }
    Ok(result)
}

#[derive(Clone, Copy)]
pub(super) struct Projection<'a> {
    pub invalid: Option<&'a (String, Value)>,
    pub removed_traits: &'a BTreeSet<String>,
    pub prelude: &'a Value,
    pub name: &'a str,
    pub config: &'a ProjectionConfig,
    pub original: &'a Loaded,
    pub source_roots: &'a [PathBuf],
    pub snapshot: &'a Snapshot,
    pub root: &'a Path,
    pub output: &'a Path,
}

pub(super) fn execute(
    projection: Projection<'_>,
    plugins: &[Invocation<'_>],
    validators: &[Box<ProjectionValidator>],
    plugin_warnings: &mut Vec<String>,
) -> Result<BTreeMap<String, BTreeSet<PathBuf>>, String> {
    let Projection {
        invalid,
        removed_traits,
        prelude,
        name,
        config,
        original,
        source_roots,
        snapshot,
        root,
        output,
    } = projection;
    let mut validation = ProjectionValidation::default();
    if !validators.is_empty() {
        let ast = match invalid {
            Some((_, ast)) => Cow::Owned(ast.to_string()),
            None => Cow::Borrowed(snapshot.json()?),
        };
        for validate in validators {
            let result = validate(&ast, removed_traits)?;
            validation.events.extend(result.events);
            validation.error = validation.error.or(result.error);
        }
    }
    let mut shared = FileManifest::new(output, name, "shared")?;
    let mut outputs = BTreeMap::new();
    let mut failures = Vec::new();
    // Keep the tree only for this execution, even in a long-lived session.
    let document = OnceLock::new();
    let error = invalid
        .map(|(error, _)| error)
        .or(validation.error.as_ref());
    if let Some(error) = error {
        failures.push(format!("invalid projected model: {error}"));
    }
    for Invocation {
        plugin,
        id,
        artifact,
        settings,
    } in plugins
    {
        if error.is_some() && plugin.requires_valid_model() {
            continue;
        }
        let mut manifest = FileManifest::new(output, name, artifact)?;
        let mut context = PluginContext {
            invalid,
            validation_events: &validation.events,
            prelude,
            root,
            projection_name: name,
            projection: config,
            id,
            artifact_name: artifact,
            settings,
            projected: snapshot,
            document: &document,
            original: &original.snapshot,
            model: snapshot.model(),
            original_model: original.snapshot.model(),
            source_roots,
            sources: &original.sources,
            source_ids: &original.source_ids,
            source_metadata: &original.source_metadata,
            warnings: &original.warnings,
            plugin_warnings,
            manifest: &mut manifest,
            shared: &mut shared,
        };
        if let Err(error) = plugin.execute(&mut context) {
            failures.push(format!("plugin {id}: {error}"));
        }
        drop(outputs.insert(artifact.clone(), manifest.into_files()));
    }
    if failures.is_empty() {
        Ok(outputs)
    } else {
        Err(failures.join("\n"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BuildConfig, SmithyBuild};
    use serde_json::json;
    use test_case::test_case;

    struct Probe(&'static str);

    impl SmithyBuildPlugin for Probe {
        fn name(&self) -> &'static str {
            self.0
        }

        fn order(&self) -> PluginOrder<'_> {
            if self.0 == "middle" {
                PluginOrder {
                    after: vec!["probe::z"],
                    before: vec!["probe::a"],
                }
            } else {
                PluginOrder::default()
            }
        }

        fn execute(&self, context: &mut PluginContext<'_>) -> Result<(), String> {
            let message = context.settings["message"].as_str().unwrap();
            context.warn(message);
            context.manifest.write("result", message)
        }
    }

    #[test_case("embedded", "executable"; "embedded first")]
    #[test_case("executable", "embedded"; "executable first")]
    fn conflict_preserves_original_and_discards_batch(first: &str, second: &str) {
        let mut build = SmithyBuild::new(BuildConfig::default());
        build.try_register_plugin(first, Probe("probe")).unwrap();
        let error = build
            .try_register_plugins([(second, Probe("other")), (second, Probe("probe"))])
            .unwrap_err();
        assert_eq!(
            error,
            format!("duplicate plugin `probe`: provided by `{first}` and `{second}`")
        );
        build.try_register_plugin(first, Probe("other")).unwrap();
        assert_eq!(
            build
                .try_register_plugin(second, Probe("probe"))
                .unwrap_err(),
            error
        );
    }

    #[test_case("probe", "duplicate plugin `probe`"; "same batch")]
    #[test_case("probe::alias", "invalid build name `probe::alias`"; "artifact suffix")]
    #[test_case("../out", "invalid build name `../out`"; "path")]
    #[test_case("", "invalid build name ``"; "empty")]
    fn invalid_batch_leaves_no_registrations(name: &'static str, expected: &str) {
        let mut build = SmithyBuild::new(BuildConfig::default());
        let error = build
            .try_register_plugins([("one", Probe("probe")), ("two", Probe(name))])
            .unwrap_err();
        assert!(
            error.contains(expected) && error.contains("`two`"),
            "{error}"
        );
        build.try_register_plugin("retry", Probe("probe")).unwrap();
    }

    #[test_case("model"; "model")]
    #[test_case("sources"; "sources")]
    #[test_case("build-info"; "build info")]
    #[test_case("nullabilityReport"; "nullability report")]
    #[test_case("run"; "run")]
    fn protects_standard_plugins(name: &'static str) {
        let mut build = SmithyBuild::new(BuildConfig::default());
        let error = build.try_register_plugin("host", Probe(name)).unwrap_err();
        assert_eq!(
            error,
            format!("duplicate plugin `{name}`: provided by `built-in` and `host`")
        );
    }

    fn configured(root: &Path, plugins: &[(&str, &str)]) -> SmithyBuild {
        SmithyBuild::new(BuildConfig {
            output_directory: Some(root.join("out")),
            projections: [("source".into(), ProjectionConfig::default())].into(),
            plugins: plugins
                .iter()
                .map(|&(id, message)| (id.to_owned(), json!({"message": message})))
                .collect(),
            ..BuildConfig::default()
        })
    }

    #[test]
    fn legacy_registration_can_replace_a_builtin() {
        let dir = tempfile::tempdir().unwrap();
        let mut build = configured(dir.path(), &[("model", "replacement")]);
        build.register_plugin(Probe("model"));
        let error = build
            .try_register_plugin("host", Probe("model"))
            .unwrap_err();
        assert!(error.contains(std::any::type_name::<Probe>()), "{error}");
        assert_eq!(
            build.build().unwrap().warnings,
            ["projection source: plugin model: replacement"]
        );
    }

    #[test]
    fn aliases_keep_settings_order_and_manifests() {
        let dir = tempfile::tempdir().unwrap();
        let mut build = configured(
            dir.path(),
            &[
                ("probe::a", "last"),
                ("middle", "between"),
                ("probe::z", "first"),
            ],
        );
        build
            .try_register_plugins([("host", Probe("probe")), ("host", Probe("middle"))])
            .unwrap();
        let result = build.build().unwrap();
        assert_eq!(
            result.warnings,
            [
                "projection source: plugin probe::z: first",
                "projection source: plugin middle: between",
                "projection source: plugin probe::a: last",
            ]
        );
        let outputs = &result.artifacts["source"];
        let root = dir.path().join("out/source");
        assert_eq!(outputs["a"], [root.join("a/result")].into());
        assert_eq!(outputs["z"], [root.join("z/result")].into());
    }

    #[test]
    fn duplicate_output_alias_fails_before_execution() {
        let dir = tempfile::tempdir().unwrap();
        let mut build = configured(dir.path(), &[("probe::out", "one"), ("model::out", "two")]);
        build.try_register_plugin("host", Probe("probe")).unwrap();
        let error = build.build().unwrap_err();
        assert_eq!(
            error,
            "projection source: multiple plugins use artifact `out`"
        );
        assert!(!dir.path().join("out").exists());
    }
}
