//! Command-line entry point for Smithy builds.
#[cfg(target_os = "linux")]
mod approval;
#[cfg(target_os = "linux")]
mod consumer;
mod github;
mod plugin;
#[cfg(target_os = "linux")]
mod plugin_edit;
#[cfg(target_os = "linux")]
mod release_imports;
#[cfg(target_os = "linux")]
mod release_lock;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{ArgMatches, Args, CommandFactory, FromArgMatches, Parser, Subcommand};
use rusty_smithy_build::{BuildConfig, SmithyBuild};
use rusty_smithy_build_config::{DependencyRequests, MavenConfig};
use rusty_smithy_build_jvm::JavaLogging;

#[cfg(target_os = "linux")]
const HOST: &str = env!("RUSTY_SMITHY_TARGET");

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

#[derive(Args, Default)]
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
    /// Browse registry metadata, or edit GitHub dependencies on Linux.
    Plugin(plugin::Plugin),
    /// Verify and cache GitHub releases without executing dependencies.
    #[cfg(target_os = "linux")]
    Fetch {
        #[command(flatten)]
        config: ConfigInput,
        /// Require the existing lock to match.
        #[arg(long, conflicts_with = "update")]
        locked: bool,
        /// Replace the lock after successful verification.
        #[arg(long)]
        update: bool,
        /// Use only verified local metadata and assets.
        #[arg(long)]
        offline: bool,
    },
    /// Verify and print an execution plan digest without starting providers.
    #[cfg(target_os = "linux")]
    Plan(BuildInput),
    /// Assemble and validate without executing plugins.
    Validate(Inputs),
    /// Build projections. Only use trusted configuration: plugins can run commands.
    Build {
        #[command(flatten)]
        input: BuildInput,
        #[command(flatten)]
        policy: BuildPolicy,
    },
}

#[derive(Args)]
struct BuildPolicy {
    /// Require a matching GitHub lock, including an empty set, and --approve-plan.
    #[cfg(target_os = "linux")]
    #[arg(long)]
    locked: bool,
    /// Resolve only from the local cache. Incompatible with Maven resolution.
    #[arg(long)]
    offline: bool,
    /// Require this independently approved execution plan, including in CI.
    #[cfg(target_os = "linux")]
    #[arg(long, value_name = "SHA256")]
    approve_plan: Option<rusty_smithy_dependency_cache::Digest>,
}

#[derive(Args)]
struct ConfigInput {
    #[command(flatten)]
    diagnostics: Diagnostics,
    /// Configuration file; repeat to merge files in order.
    #[arg(short, long, default_value = "smithy-build.json")]
    config: Vec<PathBuf>,
    #[cfg(target_os = "linux")]
    #[command(flatten)]
    access: consumer::GitHubAccess,
}

impl ConfigInput {
    fn load(&self) -> Result<(BuildConfig, DependencyRequests), String> {
        load_config(&self.config)
    }
}

fn load_config(paths: &[PathBuf]) -> Result<(BuildConfig, DependencyRequests), String> {
    #[cfg(target_os = "linux")]
    {
        rusty_smithy_dependency_cache::with_config_sources(paths, |sources| {
            BuildConfig::merge_request_sources(sources)
        })
    }
    #[cfg(not(target_os = "linux"))]
    BuildConfig::load_with_requests(paths)
}

#[derive(Args)]
struct Inputs {
    #[command(flatten)]
    config: ConfigInput,
    /// Additional source files or directories.
    sources: Vec<PathBuf>,
}

impl Inputs {
    fn load(&self) -> Result<(BuildConfig, DependencyRequests), String> {
        let (mut config, requests) = self.config.load()?;
        config.sources.extend_from_slice(&self.sources);
        Ok((config, requests))
    }
}

#[derive(Args)]
struct BuildInput {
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
    classpath: Option<OsString>,
    /// Use a trusted directory containing a precompiled SmithyBridge.class.
    #[arg(long, requires = "classpath")]
    bridge_classes: Option<PathBuf>,
    /// Resolve Maven dependencies and load their executable providers.
    #[arg(long, requires = "classpath")]
    resolve_maven: bool,
}

const MAVEN_PERMISSION: &str =
    "Maven dependencies require --resolve-maven and --classpath, or use local imports";

impl BuildInput {
    fn load(&self, offline: bool) -> Result<(BuildConfig, DependencyRequests), String> {
        let (mut config, requests) = self.inputs.load()?;
        if !requests.maven.dependencies.is_empty() {
            if !self.resolve_maven {
                return Err(MAVEN_PERMISSION.into());
            }
            if offline {
                return Err("Maven resolution is unavailable offline; use local imports".into());
            }
        }
        if let Some(output) = &self.output {
            config.output_directory = Some(output.clone());
        }
        Ok((config, requests))
    }

    fn register_java(
        &self,
        build: &mut SmithyBuild,
        requests: &MavenConfig,
        logging: JavaLogging,
    ) -> Result<(), String> {
        let Some(classpath) = &self.classpath else {
            return Ok(());
        };
        let resolved;
        let paths = if requests.dependencies.is_empty() {
            classpath.as_os_str()
        } else {
            let jars = rusty_smithy_build_jvm::resolve_maven(classpath, requests)?;
            resolved =
                std::env::join_paths(std::env::split_paths(classpath).chain(jars.iter().cloned()))
                    .map_err(|e| e.to_string())?;
            build.add_imports(jars);
            resolved.as_os_str()
        };
        rusty_smithy_build_jvm::register_with_logging(
            build,
            paths,
            self.bridge_classes.as_deref(),
            logging,
        )
    }
}

fn run(
    action: Action,
    logging: JavaLogging,
    cache_dir: Option<&Path>,
) -> Result<Vec<String>, String> {
    match action {
        Action::Plugin(plugin) => {
            plugin.run(cache_dir)?;
            Ok(Vec::new())
        }
        #[cfg(target_os = "linux")]
        Action::Fetch {
            config,
            locked,
            update,
            offline,
        } => {
            consumer::fetch(&config, cache_dir, locked, update, offline)?;
            Ok(Vec::new())
        }
        #[cfg(target_os = "linux")]
        Action::Plan(input) => {
            consumer::plan(&input, logging, cache_dir)?;
            Ok(Vec::new())
        }
        Action::Validate(inputs) => {
            let (config, requests) = inputs.load()?;
            if !requests.maven.dependencies.is_empty() {
                return Err(
                    "validation cannot resolve Maven dependencies; use local model imports".into(),
                );
            }
            #[cfg(not(target_os = "linux"))]
            if !requests.github.dependencies.is_empty() {
                return Err("GitHub release dependencies require Linux".into());
            }
            #[cfg(target_os = "linux")]
            let mut imports =
                consumer::validation_imports(&inputs.config, &config, cache_dir, &requests.github)?;
            let build = SmithyBuild::new(config);
            #[cfg(target_os = "linux")]
            let build = {
                let mut build = build;
                if let Some(imports) = imports.as_mut() {
                    imports.register(&mut build)?;
                }
                build
            };
            build.validate().map(|(_, warnings)| warnings)
        }
        Action::Build { input, policy } => {
            let (config, requests) = input.load(policy.offline)?;
            #[cfg(target_os = "linux")]
            let releases =
                consumer::build_releases(&input, &config, &requests, logging, cache_dir, &policy)?;
            #[cfg(target_os = "linux")]
            let mut imports = releases
                .as_ref()
                .map(|releases| releases.imports(&input.inputs.config, &config, false))
                .transpose()?
                .flatten();
            #[cfg(not(target_os = "linux"))]
            if !requests.github.dependencies.is_empty() {
                return Err("GitHub release dependencies require Linux".into());
            }
            let mut build = SmithyBuild::new(config);
            build.plugin.clone_from(&input.plugin);
            build.projection.clone_from(&input.projection);
            #[cfg(target_os = "linux")]
            if let Some(imports) = imports.as_mut() {
                imports.register(&mut build)?;
            }
            #[cfg(target_os = "linux")]
            if let Some(releases) = &releases {
                releases.recheck(&requests.github, &input.inputs.config.access)?;
            }
            input.register_java(&mut build, &requests.maven, logging)?;
            #[cfg(target_os = "linux")]
            if input.classpath.is_some()
                && let Some(releases) = &releases
            {
                releases.recheck(&requests.github, &input.inputs.config.access)?;
            }
            let result = build.build()?;
            #[cfg(target_os = "linux")]
            if policy.locked && !requests.maven.dependencies.is_empty() {
                let mut warnings = result.warnings;
                warnings.push("the GitHub lock does not pin Maven dependencies".into());
                return Ok(warnings);
            }
            Ok(result.warnings)
        }
    }
}

fn main() -> ExitCode {
    let matches = Cli::command().get_matches();
    let cli = Cli::from_arg_matches(&matches).unwrap_or_else(|error| error.exit());
    let (_, action_matches) = matches.subcommand().expect("CLI requires a subcommand");
    let diagnostics = match &cli.command {
        Action::Plugin(_) => None,
        #[cfg(target_os = "linux")]
        Action::Fetch { config, .. } => Some(&config.diagnostics),
        #[cfg(target_os = "linux")]
        Action::Plan(input) => Some(&input.inputs.config.diagnostics),
        Action::Validate(inputs)
        | Action::Build {
            input: BuildInput { inputs, .. },
            ..
        } => Some(&inputs.config.diagnostics),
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

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::fs;
    use std::io::pipe;
    use std::os::fd::AsRawFd;
    use std::path::PathBuf;
    use std::sync::mpsc;
    use std::thread;
    use std::time::Duration;

    use super::load_config;

    #[test]
    fn reports_malformed_config_before_reading_a_later_pipe() {
        let root = tempfile::tempdir().unwrap();
        let malformed = root.path().join("malformed.json");
        fs::write(&malformed, b"{").unwrap();
        let (reader, writer) = pipe().unwrap();
        let (send, receive) = mpsc::channel();
        let load = thread::spawn(move || {
            let paths = [
                malformed,
                PathBuf::from(format!("/proc/self/fd/{}", reader.as_raw_fd())),
            ];
            let error = load_config(&paths).err().unwrap();
            send.send(error).unwrap();
        });

        let result = receive.recv_timeout(Duration::from_secs(5));
        drop(writer);
        load.join().unwrap();
        let error = result.expect("loading a malformed config waited for the later pipe");
        assert!(
            error.contains("malformed.json: EOF while parsing an object"),
            "{error}"
        );
    }
}
