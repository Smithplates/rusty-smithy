//! Command-line entry point for Smithy builds.
mod github;
mod plugin;

use std::path::PathBuf;
use std::process::ExitCode;

use clap::{ArgMatches, Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use rusty_smithy_build::{BuildConfig, SmithyBuild};
use rusty_smithy_build_jvm::JavaLogging;

#[cfg(feature = "mimalloc")]
#[global_allocator]
static ALLOCATOR: mimalloc::MiMalloc = mimalloc::MiMalloc;

#[derive(Parser)]
#[command(name = "rusty-smithy", version)]
struct Cli {
    #[command(flatten)]
    diagnostics: Diagnostics,
    /// Override the user cache directory.
    #[arg(long, global = true, value_name = "DIR")]
    cache_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Action,
}

#[derive(Args)]
struct Diagnostics {
    /// Hide CLI warnings and set Java provider logging to SEVERE.
    #[arg(long, overrides_with = "quiet")]
    quiet: bool,
    /// Java provider JUL level (default WARNING or explicit JVM config).
    ///
    /// Accepts OFF, SEVERE, WARNING, INFO, CONFIG, FINE, FINER, FINEST, ALL,
    /// or an integer JUL level. Does not change native validation diagnostics.
    #[arg(
        long,
        allow_negative_numbers = true,
        overrides_with = "logging",
        value_name = "LEVEL"
    )]
    logging: Option<JavaLogging>,
}

impl Diagnostics {
    fn logging(&self, matches: &ArgMatches) -> Option<JavaLogging> {
        // A later --logging changes the threshold without undoing quiet UI.
        if self.quiet && matches.index_of("quiet") > matches.index_of("logging") {
            Some(JavaLogging::SEVERE)
        } else {
            self.logging
        }
    }
}

#[derive(Subcommand)]
enum Action {
    /// Browse registry metadata without running a build.
    Plugin(plugin::Discovery),
    /// Assemble and validate without executing plugins.
    Validate(Inputs),
    /// Build projections. Only use trusted configuration: plugins can run commands.
    Build {
        #[command(flatten)]
        inputs: Inputs,
        /// Select one concrete projection.
        #[arg(long)]
        projection: Option<String>,
        /// Select one artifact (the suffix of `name::artifact`).
        #[arg(long)]
        plugin: Option<String>,
        /// Override the build output directory.
        #[arg(short, long)]
        output: Option<PathBuf>,
        /// Discover Java build plugins from an explicit, trusted JDK classpath.
        #[arg(long)]
        classpath: Option<std::ffi::OsString>,
        /// Use a trusted directory containing a precompiled SmithyBridge.class.
        #[arg(long, requires = "classpath")]
        bridge_classes: Option<PathBuf>,
        /// Resolve Maven dependencies and load their executable providers.
        /// GitHub release resolution is unavailable.
        #[arg(long, requires = "classpath")]
        resolve_maven: bool,
    },
}

#[derive(Args)]
struct Inputs {
    #[command(flatten)]
    diagnostics: Diagnostics,
    /// Configuration file; repeat to merge files in order.
    #[arg(short, long, default_value = "smithy-build.json")]
    config: Vec<PathBuf>,
    /// Additional source files or directories.
    sources: Vec<PathBuf>,
}

impl Inputs {
    fn load(self) -> Result<BuildConfig, String> {
        let mut config = BuildConfig::load_many(&self.config)?;
        config.sources.extend(self.sources);
        Ok(config)
    }
}

fn run(
    action: Action,
    logging: JavaLogging,
    cache_dir: Option<&std::path::Path>,
) -> Result<Vec<String>, String> {
    match action {
        Action::Plugin(discovery) => {
            discovery.run(cache_dir)?;
            Ok(Vec::new())
        }
        Action::Validate(inputs) => SmithyBuild::new(inputs.load()?)
            .validate()
            .map(|(_, warnings)| warnings),
        Action::Build {
            inputs,
            projection,
            plugin,
            output,
            mut classpath,
            bridge_classes,
            resolve_maven,
        } => {
            let mut config = if resolve_maven {
                let mut config = BuildConfig::load_with_resolver(&inputs.config, |request| {
                    let cp = classpath.as_deref().ok_or("missing classpath")?;
                    let jars = rusty_smithy_build_jvm::resolve_maven(cp, request)?;
                    classpath = Some(
                        std::env::join_paths(std::env::split_paths(cp).chain(jars.iter().cloned()))
                            .map_err(|e| e.to_string())?,
                    );
                    Ok(jars)
                })?;
                config.sources.extend(inputs.sources);
                config
            } else {
                inputs.load()?
            };
            if output.is_some() {
                config.output_directory = output;
            }
            let mut build = SmithyBuild::new(config);
            build.plugin = plugin;
            build.projection = projection;
            if let Some(paths) = classpath {
                rusty_smithy_build_jvm::register_with_logging(
                    &mut build,
                    &paths,
                    bridge_classes.as_deref(),
                    logging,
                )?;
            }
            Ok(build.build()?.warnings)
        }
    }
}

fn main() -> ExitCode {
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    let (_, action_matches) = matches.subcommand().expect("CLI requires a subcommand");
    let diagnostics = match &cli.command {
        Action::Validate(inputs) | Action::Build { inputs, .. } => Some(&inputs.diagnostics),
        Action::Plugin(_) => None,
    };
    // Argument indices are local to each command; subcommand flags are later.
    let logging = diagnostics
        .and_then(|diagnostics| diagnostics.logging(action_matches))
        .or_else(|| cli.diagnostics.logging(&matches))
        .unwrap_or(JavaLogging::SmithyDefault);
    let quiet = cli.diagnostics.quiet || diagnostics.is_some_and(|diagnostics| diagnostics.quiet);
    match run(cli.command, logging, cli.cache_dir.as_deref()) {
        Ok(warnings) => {
            if !quiet {
                for warning in warnings {
                    eprintln!("{warning}");
                }
            }
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
