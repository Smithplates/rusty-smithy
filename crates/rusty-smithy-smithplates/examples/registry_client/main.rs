//! Regenerate the GitHub registry request bindings.

mod contract;

use std::{
    env,
    error::Error,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use rusty_smithy_build::{BuildConfig, PluginContext, SmithyBuild, SmithyBuildPlugin};
use rusty_smithy_smithplates::import_traits;

const BINDINGS: &str = "src/client/bindings.rs";
const PROJECTION: &str = "registry";
const PROVIDER: &str = "smithplates-http-rust";

struct RegistryBindings;

impl SmithyBuildPlugin for RegistryBindings {
    fn name(&self) -> &'static str {
        PROVIDER
    }

    fn execute(&self, ctx: &mut PluginContext<'_>) -> Result<(), String> {
        let model = ctx.projected_document()?;
        contract::validate(model)?;
        contract::validate_output_selection(ctx.settings)?;
        let generation = smithplates_http_rust::generate(model, ctx.settings, ctx.root)
            .map_err(|error| error.to_string())?;
        for warning in generation.warnings {
            ctx.warn(&warning);
        }
        for (path, contents) in generation.artifacts {
            ctx.manifest.write(path, contents)?;
        }
        Ok(())
    }
}

fn github() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../rusty-smithy-build-github")
}

fn generate(mut config: BuildConfig, output: &Path) -> Result<PathBuf, Box<dyn Error>> {
    config.output_directory = Some(output.to_owned());
    let _traits = import_traits(&mut config)?;
    let mut build = SmithyBuild::new(config);
    build.projection = Some(PROJECTION.into());
    build.plugin = Some(PROVIDER.into());
    build.try_register_plugin(PROVIDER, RegistryBindings)?;
    let result = build.build()?;
    if !result.warnings.is_empty() {
        return Err(result.warnings.join("\n").into());
    }
    let generated = output.join(PROJECTION).join(PROVIDER).join(BINDINGS);
    let files = result
        .artifacts
        .get(PROJECTION)
        .and_then(|p| p.get(PROVIDER));
    if files.is_none_or(|files| files.len() != 1 || !files.contains(&generated)) {
        return Err(format!("unexpected registry bindings: {files:?}").into());
    }
    Ok(generated)
}

fn main() -> Result<(), Box<dyn Error>> {
    let check = match env::args_os().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [arg] if arg == "--check" => true,
        _ => return Err("usage: registry_client [--check]".into()),
    };
    let config = BuildConfig::load(&github().join("codegen/smithy-build.json"))?;
    let output = tempfile::tempdir()?;
    let generated = generate(config, output.path())?;
    if !Command::new("rustfmt")
        .args(["--edition", "2024"])
        .arg(&generated)
        .status()?
        .success()
    {
        return Err("failed to format registry bindings".into());
    }
    let source = fs::read(generated)?;
    let target = github().join(BINDINGS);
    if check {
        if fs::read(target)? != source {
            return Err("stale registry bindings: rerun the example without --check".into());
        }
    } else {
        fs::create_dir_all(github().join("src/client"))?;
        fs::write(target, source)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests;
