//! Regenerate the GitHub registry client from the workspace root.

use std::{env, error::Error, fs, path::Path, process::Command};

use rusty_smithy_build::{BuildConfig, SmithyBuild};
use rusty_smithy_smithplates::{Smithplates, import_traits};

fn main() -> Result<(), Box<dyn Error>> {
    let check = match env::args_os().skip(1).collect::<Vec<_>>().as_slice() {
        [] => false,
        [arg] if arg == "--check" => true,
        _ => return Err("usage: registry_client [--check]".into()),
    };
    // Smithplates resolves external templates from the invocation directory.
    env::set_current_dir(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../rusty-smithy-build-github"),
    )?;
    let mut config = BuildConfig::load(Path::new("codegen/smithy-build.json"))?;
    let output = tempfile::tempdir()?;
    config.output_directory = Some(output.path().to_owned());
    let _traits = import_traits(&mut config)?;
    let mut build = SmithyBuild::new(config);
    build.plugin = Some("smithplates".into());
    build.try_register_plugin("rusty-smithy-smithplates", Smithplates)?;
    let result = build.build()?;
    if !result.warnings.is_empty() {
        return Err(result.warnings.join("\n").into());
    }
    let generated = output.path().join("source/smithplates/src/client.rs");
    let files = &result.artifacts["source"]["smithplates"];
    if files.len() != 1 || !files.contains(&generated) {
        return Err(format!("unexpected registry client outputs: {files:?}").into());
    }
    if !Command::new("rustfmt")
        .args(["--edition", "2024"])
        .arg(&generated)
        .status()?
        .success()
    {
        return Err("failed to format registry client".into());
    }
    let source = fs::read(generated)?;
    let target = Path::new("src/client.rs");
    if check {
        if fs::read(target)? != source {
            return Err("stale registry client: rerun the example without --check".into());
        }
    } else {
        fs::write(target, source)?;
    }
    Ok(())
}
