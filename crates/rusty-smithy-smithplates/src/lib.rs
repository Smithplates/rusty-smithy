//! In-process Smithplates generation for a Rust build host.

use std::{fs, io};

use rusty_smithy_build::{BuildConfig, PluginContext, SmithyBuildPlugin};
use serde_json::Value;
use tempfile::TempDir;

/// Add the pinned Smithplates trait IDLs to the base imports.
/// Keep the returned directory alive for the lifetime of the build session.
/// Skip this step if the configuration already imports the traits.
///
/// # Errors
/// Returns an I/O error if the temporary directory or an IDL cannot be written.
pub fn import_traits(config: &mut BuildConfig) -> io::Result<TempDir> {
    let directory = tempfile::tempdir()?;
    for (name, idl) in smithplates_traits::MODELS {
        fs::write(directory.path().join(name), idl)?;
    }
    config.imports.push(directory.path().to_owned());
    Ok(directory)
}

/// Register with `SmithyBuild::try_register_plugin` to handle `smithplates::alias`.
#[derive(Clone, Copy, Debug)]
pub struct Smithplates;

impl SmithyBuildPlugin for Smithplates {
    fn name(&self) -> &'static str {
        "smithplates"
    }

    fn requires_prelude(&self, _: &Value) -> bool {
        false
    }

    fn execute(&self, ctx: &mut PluginContext<'_>) -> Result<(), String> {
        let generation = smithplates::generate(ctx.projected_document()?, ctx.settings, ctx.root)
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
