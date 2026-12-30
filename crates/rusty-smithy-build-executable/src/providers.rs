use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Write};
use std::path::Path;
use std::sync::Arc;

use rusty_smithy_build::{PluginContext, is_portable_output_name, output_name_key};
use serde_json::Value;
use tempfile::TempDir;
use unicode_normalization::UnicodeNormalization;

use super::{Budget, ExecutableInput, ExecutablePlugin, Files, Invocation, is_plugin_name};

const SMITHPLATES: &str = "smithplates";

impl ExecutablePlugin {
    /// Identify the provider selection for both execution approval and dispatch.
    /// A custom language named `providers` can have HTTP or SQL template blocks.
    /// Either request key reserves a block for provider validation, even if null.
    #[must_use]
    pub fn smithplates_providers(settings: &Value) -> Option<&Value> {
        let entries = settings.get("providers")?;
        let is_language = entries.as_object().is_some_and(|entries| {
            entries.iter().any(|(name, block)| {
                (name.eq_ignore_ascii_case("http") || name.eq_ignore_ascii_case("sql"))
                    && block.is_object()
                    && block.get("output").is_none()
                    && block.get("settings").is_none()
            })
        });
        (!is_language).then_some(entries)
    }

    /// Enable `providers` on the approved `smithplates` executable in this batch.
    ///
    /// Supply only registry-reviewed, verified and approved releases. Register the
    /// whole batch with [`rusty_smithy_build::SmithyBuild::try_register_plugins`]
    /// to reject conflicting IDs before execution. Nested providers must accept
    /// `{settings}` and have no ordering constraints. Each runs once per selection
    /// with the same projection. Only `smithplates` receives the checked files
    /// under `SMITHY_PROVIDER_OUTPUTS/<id>`. Standalone aliases remain independent.
    pub fn enable_smithplates_providers<'a>(reviewed: impl IntoIterator<Item = &'a mut Self>) {
        let mut smithplates = None;
        let mut providers = BTreeMap::new();
        for plugin in reviewed {
            if plugin.input.name == SMITHPLATES {
                smithplates = Some(plugin);
            } else {
                drop(providers.insert(plugin.input.name.clone(), Arc::clone(&plugin.input)));
            }
        }
        if let Some(plugin) = smithplates {
            plugin.providers = Some(providers);
        }
    }

    fn provider_plan<'a>(
        &'a self,
        value: &'a Value,
    ) -> Result<Vec<(&'a ExecutableInput, &'a Value)>, String> {
        Self::resolve_smithplates_providers(
            self.providers.as_ref().map(|_| self.input.as_ref()),
            |id| self.providers.as_ref()?.get(id).map(Arc::as_ref),
            value,
        )
    }

    /// Validate a selected `providers` block using reviewed release definitions.
    ///
    /// Executable paths are unused; definitions can be taken from the verified
    /// lock before materialization. Return providers in dispatch order.
    ///
    /// # Errors
    /// Rejects unregistered, malformed or incompatible provider requests.
    pub fn resolve_smithplates_providers<'a, 'b>(
        dispatcher: Option<&ExecutableInput>,
        provider: impl Fn(&str) -> Option<&'a ExecutableInput>,
        value: &'b Value,
    ) -> Result<Vec<(&'a ExecutableInput, &'b Value)>, String> {
        let dispatcher =
            dispatcher.ok_or("provider dispatch requires a registered smithplates release")?;
        let entries = value
            .as_object()
            .filter(|map| !map.is_empty())
            .ok_or("providers must be a nonempty object keyed by plugin ID")?;
        require_settings(dispatcher)?;
        let mut ids = BTreeSet::new();
        let mut outputs = BTreeSet::new();
        let mut plan = Vec::new();
        for (id, request) in entries {
            if !is_plugin_name(id)
                || id.eq_ignore_ascii_case(SMITHPLATES)
                || !ids.insert(output_name_key(id))
            {
                return Err(format!(
                    "invalid, duplicate or recursive provider ID {id:?}"
                ));
            }
            let output = request["output"]
                .as_str()
                .filter(|name| is_portable_output_name(name))
                .ok_or_else(|| {
                    format!("providers.{id}.output must be a portable directory name")
                })?;
            if !outputs.insert(output_name_key(output).nfc().collect::<String>()) {
                return Err(format!("duplicate provider output {output:?}"));
            }
            let settings = &request["settings"];
            if !settings.is_object() || request.as_object().is_none_or(|map| map.len() != 2) {
                return Err(format!(
                    "providers.{id} requires only output and a settings object"
                ));
            }
            let input =
                provider(id).ok_or_else(|| format!("unknown or unregistered provider `{id}`"))?;
            if !input.before.is_empty()
                || !input.after.is_empty()
                || dispatcher.before.contains(id)
                || dispatcher.after.contains(id)
            {
                return Err(format!("unsupported ordering for nested provider `{id}`"));
            }
            require_settings(input)?;
            plan.push((input, settings));
        }
        plan.sort_by_key(|(input, _)| &input.name);
        Ok(plan)
    }

    pub(super) fn stage_providers(
        &self,
        ctx: &mut PluginContext<'_>,
    ) -> Result<Option<TempDir>, String> {
        if self.input.name != SMITHPLATES {
            return Ok(None);
        }
        let Some(entries) = Self::smithplates_providers(ctx.settings) else {
            return Ok(None);
        };
        let plan = self.provider_plan(entries)?;
        let mut budget = Budget::default();
        let mut groups = Vec::new();
        for (input, settings) in plan {
            // Count the directory for this ID as well as the staged tree below it.
            budget.count_entry().map_err(|e| e.to_string())?;
            let files = self
                .run(ctx, Invocation::Provider(input, settings), &mut budget)
                .map_err(|error| format!("provider {}: {error}", input.name))?;
            if files.is_empty() {
                return Err(format!("provider {} returned no files", input.name));
            }
            groups.push((&input.name, files));
        }

        // Create the handoff only after every provider scratch directory is gone.
        let root = self.scratch()?;
        for (id, files) in groups {
            write_group(&root.path().join(id), files)
                .map_err(|error| format!("staging provider {id}: {error}"))?;
        }
        Ok(Some(root))
    }
}

fn require_settings(input: &ExecutableInput) -> Result<(), String> {
    if !input.accepts_settings() {
        return Err(format!(
            "provider `{}` must accept {{settings}} for dispatch",
            input.name
        ));
    }
    Ok(())
}

fn write_group(directory: &Path, files: Files) -> io::Result<()> {
    for (relative, bytes) in files {
        let path = directory.join(relative);
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("missing provider output directory"))?;
        fs::create_dir_all(parent)?;
        fs::File::create_new(path)?.write_all(&bytes)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};
    use test_case::test_case;

    use super::{ExecutableInput, ExecutablePlugin, SMITHPLATES};

    fn plugin(name: &str) -> ExecutablePlugin {
        let mut input = ExecutableInput {
            name: name.into(),
            protocol: "smithy-run-v1".into(),
            args: vec!["{settings}".into(), "{output}".into()],
            before: Vec::new(),
            after: Vec::new(),
            executable: std::env::current_exe().unwrap(),
        };
        match name {
            "early" => input.before.push("model".into()),
            "late" => input.after.push("tool::alias".into()),
            "implicit" => input.args.clear(),
            _ => {}
        }
        ExecutablePlugin::new(input).unwrap()
    }

    #[test_case(&json!({}), "nonempty"; "empty map")]
    #[test_case(&json!([]), "nonempty"; "array")]
    #[test_case(&json!({"http":{"output":"web"}}), "settings object"; "http provider missing settings")]
    #[test_case(&json!({"sql":{"settings":null}}), "portable"; "sql provider missing output")]
    #[test_case(&json!({"http":[]}), "portable"; "nonobject http block")]
    #[test_case(&json!({"tool":{"settings":{}}}), "portable"; "missing output")]
    #[test_case(&json!({"tool":{"output":"x"}}), "settings object"; "missing settings")]
    #[test_case(&json!({"tool":{"output":"x","settings":[]}}), "settings object"; "list settings")]
    #[test_case(&json!({"tool":{"output":"x","settings":{},"path":"/usr/bin"}}), "only output"; "path override")]
    #[test_case(&json!({"tool":{"output":"../dest","settings":{}}}), "portable"; "path traversal")]
    #[test_case(&json!({"tool":{"output":"LPT¹.rs","settings":{}}}), "portable"; "device output")]
    #[test_case(&json!({"tool":{"output":"x","settings":{}},"other":{"output":"X","settings":{}}}), "duplicate provider output"; "case collision in outputs")]
    #[test_case(&json!({"tool":{"output":"café","settings":{}},"other":{"output":"cafe\u{301}","settings":{}}}), "duplicate provider output"; "equivalent Unicode outputs")]
    #[test_case(&json!({"tool":{"output":"x","settings":{}},"Tool":{"output":"y","settings":{}}}), "duplicate"; "case collision in IDs")]
    fn rejects_invalid_map(entries: &Value, expected: &str) {
        let mut plugins = [SMITHPLATES, "tool", "Tool", "other"].map(plugin);
        ExecutablePlugin::enable_smithplates_providers(&mut plugins);
        let settings = json!({"providers": entries});
        let entries = ExecutablePlugin::smithplates_providers(&settings).unwrap();
        let error = plugins[0].provider_plan(entries).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }

    #[test]
    fn explicit_requests_can_still_select_http_and_sql() {
        let mut plugins = [SMITHPLATES, "http", "sql"].map(plugin);
        ExecutablePlugin::enable_smithplates_providers(&mut plugins);
        let settings = json!({"providers": {
            "http": {"output": "web", "settings": {}},
            "sql": {"output": "db", "settings": {}}
        }});
        let entries = ExecutablePlugin::smithplates_providers(&settings).unwrap();
        let plan = plugins[0].provider_plan(entries).unwrap();
        assert!(
            plan.iter()
                .map(|(input, _)| input.name.as_str())
                .eq(["http", "sql"])
        );
    }

    #[test_case("smithplates", "recursive"; "recursive")]
    #[test_case("Smithplates", "recursive"; "case variant of dispatcher")]
    #[test_case("tool::alias", "invalid"; "alias")]
    #[test_case("/tmp/tool", "invalid"; "executable path")]
    #[test_case("nul.txt", "invalid"; "device name")]
    #[test_case("model", "unregistered"; "built in")]
    #[test_case("early", "unsupported ordering"; "before constraint")]
    #[test_case("late", "unsupported ordering"; "after constraint")]
    #[test_case("implicit", "{settings}"; "cannot receive settings")]
    fn rejects_unsupported_provider(id: &str, expected: &str) {
        let mut plugins = [SMITHPLATES, "tool", "early", "late", "implicit"].map(plugin);
        ExecutablePlugin::enable_smithplates_providers(&mut plugins);
        let entries = json!({id: {"output": "cli", "settings": {}}});
        let error = plugins[0].provider_plan(&entries).unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}
