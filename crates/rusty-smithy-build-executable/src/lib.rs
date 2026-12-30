//! Run approved, materialized `smithy-run-v1` providers with the caller's privileges.
//! The caller owns manifest resolution, verification, approval and registration.

mod output;
mod process;
mod providers;
mod publication;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use rusty_smithy_build::{PluginContext, PluginOrder, SmithyBuildPlugin, is_portable_output_name};
use rusty_smithy_build_config::is_name;
use serde_json::Value;
use tempfile::TempDir;

use output::{Budget, Files};

/// One resolved provider from a verified release.
#[derive(Debug)]
pub struct ExecutableInput {
    /// Base plugin ID, independent of repository and asset names.
    pub name: String,
    /// Must be `smithy-run-v1`.
    pub protocol: String,
    /// Literal arguments with optional whole `{settings}` and `{output}` arguments.
    pub args: Vec<String>,
    /// Configured plugin IDs to precede, including aliases.
    pub before: Vec<String>,
    /// Configured plugin IDs to follow, including aliases.
    pub after: Vec<String>,
    /// Local file whose verified contents the caller keeps stable through execution.
    pub executable: PathBuf,
}

impl ExecutableInput {
    fn accepts_settings(&self) -> bool {
        self.args.iter().any(|arg| arg == "{settings}")
    }

    /// Check the command declaration before looking for a local executable.
    ///
    /// # Errors
    /// Rejects invalid IDs, protocols, ordering or arguments.
    pub fn validate_command(&self) -> Result<(), String> {
        if self.protocol != "smithy-run-v1" {
            return Err("unsupported executable protocol: expected smithy-run-v1".into());
        }
        if !is_plugin_name(&self.name) {
            return Err(format!("invalid executable plugin name `{}`", self.name));
        }
        for order in [&self.before, &self.after] {
            let mut seen = BTreeSet::new();
            for id in order {
                if !id.splitn(2, "::").all(is_plugin_name) || !seen.insert(id) {
                    return Err(format!("invalid or duplicate plugin order ID `{id}`"));
                }
            }
        }
        for (index, arg) in self.args.iter().enumerate() {
            if !matches!(arg.as_str(), "{settings}" | "{output}")
                && (arg.contains(['{', '}']) || arg.chars().any(char::is_control))
            {
                return Err(format!("invalid smithy-run-v1 argument at index {index}"));
            }
        }
        Ok(())
    }
}

/// An executable provider for [`rusty_smithy_build::SmithyBuild::try_register_plugin`].
#[derive(Debug)]
pub struct ExecutablePlugin {
    input: Arc<ExecutableInput>,
    staging: Option<PathBuf>,
    providers: Option<BTreeMap<String, Arc<ExecutableInput>>>,
}

#[derive(Clone, Copy)]
enum Invocation<'a> {
    Artifact(Option<&'a Path>),
    Provider(&'a ExecutableInput, &'a Value),
}

fn is_plugin_name(name: &str) -> bool {
    is_name(name) && is_portable_output_name(name)
}

fn private_directory(parent: &Path) -> std::io::Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = builder.permissions(fs::Permissions::from_mode(0o700));
    }
    builder.prefix("smithy-").tempdir_in(parent)
}

impl ExecutablePlugin {
    /// Check the invocation contract without executing the provider.
    ///
    /// # Errors
    /// Rejects invalid IDs, protocols, arguments and non-file executable paths.
    pub fn new(mut input: ExecutableInput) -> Result<Self, String> {
        input.validate_command()?;
        input.executable = std::path::absolute(&input.executable).map_err(|e| e.to_string())?;
        if !input
            .executable
            .symlink_metadata()
            .is_ok_and(|m| m.is_file())
        {
            return Err(format!(
                "expected executable file: {}",
                input.executable.display()
            ));
        }
        #[cfg(windows)]
        if !input
            .executable
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Err("expected a Windows .exe provider".into());
        }
        Ok(Self {
            input: Arc::new(input),
            staging: None,
            providers: None,
        })
    }

    /// Create invocation scratch below an existing caller-managed directory.
    #[must_use]
    pub fn with_staging_directory(mut self, directory: PathBuf) -> Self {
        self.staging = Some(directory);
        self
    }

    fn scratch(&self) -> Result<TempDir, String> {
        let parent = self.staging.clone().unwrap_or_else(std::env::temp_dir);
        parent
            .canonicalize()
            .and_then(|path| private_directory(&path))
            .map_err(|e| e.to_string())
    }

    fn run(
        &self,
        ctx: &mut PluginContext<'_>,
        invocation: Invocation<'_>,
        budget: &mut Budget,
    ) -> Result<Files, String> {
        let private = self.scratch()?;
        let result = self.invoke(ctx, private.path(), invocation, budget);
        let cleanup = private.close();
        let files = result?;
        cleanup.map_err(|e| format!("cleaning up provider: {e}"))?;
        Ok(files)
    }

    fn invoke(
        &self,
        ctx: &mut PluginContext<'_>,
        private: &Path,
        invocation: Invocation<'_>,
        budget: &mut Budget,
    ) -> Result<Files, String> {
        let (input, settings, artifact) = match invocation {
            Invocation::Artifact(_) => (self.input.as_ref(), ctx.settings, ctx.artifact_name),
            Invocation::Provider(input, settings) => (input, settings, input.name.as_str()),
        };
        let output = private.join("output");
        fs::create_dir(&output).map_err(|e| e.to_string())?;
        let settings = if input.accepts_settings() {
            let mut file = tempfile::NamedTempFile::new_in(private).map_err(|e| e.to_string())?;
            serde_json::to_writer(&mut file, settings).map_err(|e| e.to_string())?;
            Some(file.into_temp_path())
        } else {
            None
        };
        let mut command = Command::new(&input.executable);
        let _ = command
            .current_dir(&output)
            .env_clear()
            .env("SMITHY_ROOT_DIR", ctx.root)
            .env("SMITHY_PLUGIN_DIR", &output)
            .env("SMITHY_PROJECTION_NAME", ctx.projection_name)
            .env("SMITHY_ARTIFACT_NAME", artifact)
            .env("SMITHY_INCLUDES_PRELUDE", "false")
            .args(
                input
                    .args
                    .iter()
                    .map(|arg| match (arg.as_str(), &settings) {
                        ("{settings}", Some(path)) => path.as_os_str(),
                        ("{output}", _) => output.as_os_str(),
                        (literal, _) => OsStr::new(literal),
                    }),
            );
        if let Invocation::Artifact(Some(root)) = invocation {
            let _ = command.env("SMITHY_PROVIDER_OUTPUTS", root);
        }
        let diagnostics = process::run(
            command,
            ctx.projected_json()?,
            private,
            Duration::from_secs(300),
        )?;
        if !diagnostics.is_empty() {
            match invocation {
                Invocation::Artifact(_) => ctx.warn(&diagnostics),
                Invocation::Provider(..) => {
                    ctx.warn(&format!("provider {artifact}: {diagnostics}"));
                }
            }
        }
        let destination =
            matches!(invocation, Invocation::Artifact(_)).then_some(ctx.manifest.base_dir());
        output::collect(&output, settings.as_deref(), destination, budget)
            .map_err(|e| e.to_string())
    }
}

impl SmithyBuildPlugin for ExecutablePlugin {
    fn name(&self) -> &str {
        self.input.name.as_str()
    }

    fn order(&self) -> PluginOrder<'_> {
        PluginOrder {
            before: self.input.before.iter().map(String::as_str).collect(),
            after: self.input.after.iter().map(String::as_str).collect(),
        }
    }

    fn requires_prelude(&self, _: &Value) -> bool {
        false
    }

    fn requires_portable_output_names(&self) -> bool {
        true
    }

    fn execute(&self, ctx: &mut PluginContext<'_>) -> Result<(), String> {
        let providers = self.stage_providers(ctx)?;
        let artifact = Invocation::Artifact(providers.as_ref().map(TempDir::path));
        let files = self.run(ctx, artifact, &mut Budget::default())?;
        publication::publish(ctx.manifest, files, providers)
    }
}

#[cfg(test)]
mod tests {
    use super::{ExecutableInput, ExecutablePlugin};
    use test_case::test_case;

    #[test_case("smithy-run-v2", "report", "ok", "protocol"; "unknown protocol")]
    #[test_case("smithy-run-v1", "report::a", "ok", "name"; "alias as base name")]
    #[test_case("smithy-run-v1", "nul.txt", "ok", "name"; "reserved device name")]
    #[test_case("smithy-run-v1", "report", "--out={output}", "argument"; "embedded placeholder")]
    #[test_case("smithy-run-v1", "report", "{root}", "argument"; "unknown placeholder")]
    #[test_case("smithy-run-v1", "report", "a}", "argument"; "stray brace")]
    #[test_case("smithy-run-v1", "report", "a\0b", "argument"; "nul byte")]
    fn rejects_invalid_input(protocol: &str, name: &str, arg: &str, expected: &str) {
        let error = ExecutablePlugin::new(ExecutableInput {
            name: name.into(),
            protocol: protocol.into(),
            args: vec![arg.into()],
            before: vec![],
            after: vec![],
            executable: std::env::current_exe().unwrap(),
        })
        .unwrap_err();
        assert!(error.contains(expected), "{error}");
    }
}
