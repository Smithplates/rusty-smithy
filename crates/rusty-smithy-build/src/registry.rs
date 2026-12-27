use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use rusty_smithy_interpreter::{
    DiagnosticKind, HttpResponseCodeEvent, Model, Severity, UnexpectedPayloadEvent,
};
use serde_json::{Value, json};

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
    pub(super) response_warnings: &'a BTreeMap<usize, HttpResponseCodeEvent>,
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

#[derive(Default)]
pub(super) struct Registry(BTreeMap<String, Box<dyn SmithyBuildPlugin>>);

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
    pub(super) fn register(&mut self, plugin: impl SmithyBuildPlugin + 'static) {
        drop(self.0.insert(plugin.name().to_owned(), Box::new(plugin)));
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
            let Some(plugin) = self.0.get(name) else {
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

impl ProjectionValidation {
    fn check_http_bindings(&mut self, projection: Projection<'_>, warnings: &mut Vec<String>) {
        let original = &projection.original.response_warnings;
        // The JVM can supply the same finding with richer source information.
        let provided: BTreeSet<_> = self
            .events
            .iter()
            .filter_map(|e| Some((e["id"].as_str()?, e["shapeId"].as_str()?)))
            .collect();
        let mut native = Vec::new();
        let mut record = |id: &str, target: &str, severity: Severity, message: &str| {
            if !provided.contains(&(id, target)) {
                native.push(json!({
                    "id": id, "shapeId": target,
                    "severity": severity.to_string(), "message": message
                }));
            }
        };
        let mut response = |event: &HttpResponseCodeEvent| {
            record(
                HttpResponseCodeEvent::ID,
                &event.target,
                event.severity,
                &event.message,
            );
        };
        if projection.config.transforms.is_empty() {
            original.values().for_each(response);
            self.events.extend(native);
            return;
        }
        let prior: BTreeSet<_> = original.values().map(|e| (&e.target, &e.message)).collect();
        for event in projection.snapshot.model().http_response_code_events() {
            if event.severity == Severity::Danger {
                let _ = self.error.get_or_insert_with(|| format!("DANGER: {event}"));
            } else if !prior.contains(&(&event.target, &event.message)) {
                warnings.push(format!("projection {}: WARNING: {event}", projection.name));
            }
            response(&event);
        }
        for event in projection.snapshot.model().unexpected_payload_events() {
            record(
                UnexpectedPayloadEvent::ID,
                &event.target,
                Severity::Danger,
                &event.message,
            );
            let _ = self.error.get_or_insert_with(|| {
                format!("DANGER: {}", DiagnosticKind::UnexpectedHttpPayload(event))
            });
        }
        self.events.extend(native);
    }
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
    if invalid.is_none()
        || (!snapshot.input.has_critical_error() && snapshot.model().validate_event_rules().is_ok())
    {
        validation.check_http_bindings(projection, plugin_warnings);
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
            response_warnings: &original.response_warnings,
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
