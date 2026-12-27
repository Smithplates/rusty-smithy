//! Generate the public catalog client and repository with a native provider.

use std::{env, path::Path};

use rusty_smithy_build::{BuildConfig, SmithyBuild};
use rusty_smithy_smithplates::{Smithplates, import_traits};

fn main() -> Result<(), String> {
    let path = env::args_os().nth(1).ok_or("expected smithy-build.json")?;
    let mut config = BuildConfig::load(Path::new(&path))?;
    // Only the two providers declared on the public projection are needed.
    config.plugins.clear();
    let _traits = import_traits(&mut config).map_err(|error| error.to_string())?;
    let mut build = SmithyBuild::new(config);
    build.projection = Some("public".into());
    build.try_register_plugin("rusty-smithy-smithplates", Smithplates)?;
    for warning in build.build()?.warnings {
        eprintln!("{warning}");
    }
    Ok(())
}
