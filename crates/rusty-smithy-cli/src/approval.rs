use std::env;
use std::path::{Path, PathBuf};

use rusty_smithy_build::BuildConfig;
use rusty_smithy_build_config::{DependencyRequests, MavenConfig};
use rusty_smithy_build_executable::ExecutablePlugin;
use rusty_smithy_build_jvm::JavaLogging;
use rusty_smithy_dependency_cache::Digest;
use serde::Serialize;
use sha2::{Digest as _, Sha256};

use crate::release_lock::ReleaseLock;
use crate::{BuildInput, HOST};

#[derive(Serialize)]
struct Plan<'a> {
    schema: &'static str,
    cli_version: &'static str,
    target: &'static str,
    config_files: Vec<PathBuf>,
    config: BuildConfig,
    dependencies: Vec<(String, &'a str)>,
    registries: Option<Vec<(&'a str, String, &'a str)>>,
    releases: &'a ReleaseLock,
    projection: Option<&'a str>,
    plugin: Option<&'a str>,
    java: Option<Java<'a>>,
}

#[derive(Serialize)]
struct Java<'a> {
    classpath: Vec<PathBuf>,
    bridge_classes: Option<PathBuf>,
    logging: (&'static str, Option<i32>),
    maven: Option<&'a MavenConfig>,
    environment: Vec<(&'static str, Option<std::ffi::OsString>)>,
}

fn plan_path(root: &Path, path: &Path) -> Result<PathBuf, String> {
    let path = std::path::absolute(path).map_err(|e| e.to_string())?;
    Ok(path
        .strip_prefix(root)
        .map_or_else(|_| path.clone(), Path::to_owned))
}

fn normalize_paths(config: &BuildConfig, root: &Path) -> Result<BuildConfig, String> {
    let mut config = config.clone();
    let paths = config
        .sources
        .iter_mut()
        .chain(&mut config.imports)
        .chain(config.projections.values_mut().flat_map(|p| &mut p.imports));
    for path in paths {
        *path = plan_path(root, path)?;
    }
    let output = config
        .output_directory
        .as_deref()
        .unwrap_or(Path::new("build/smithy"));
    config.output_directory = Some(plan_path(root, output)?);
    Ok(config)
}

fn java_plan<'a>(
    input: &BuildInput,
    maven: &'a MavenConfig,
    logging: JavaLogging,
    root: &Path,
) -> Result<Option<Java<'a>>, String> {
    let Some(classpath) = &input.classpath else {
        return Ok(None);
    };
    let classpath = env::split_paths(classpath)
        .map(|path| {
            plan_path(
                root,
                if path.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    &path
                },
            )
        })
        .collect::<Result<Vec<_>, _>>()?;
    let bridge_classes = input
        .bridge_classes
        .as_deref()
        .map(|path| plan_path(root, path))
        .transpose()?;
    let logging = match logging {
        JavaLogging::JvmDefault => ("jvm-default", None),
        JavaLogging::SmithyDefault => ("smithy-default", None),
        JavaLogging::Level(level) => ("threshold", Some(level)),
    };
    let resolve_maven = !maven.dependencies.is_empty();
    let maven_vars = ["SMITHY_MAVEN_REPOS", "SMITHY_MAVEN_CACHE"];
    let environment = ["JAVA_TOOL_OPTIONS", "JDK_JAVA_OPTIONS", "_JAVA_OPTIONS"]
        .into_iter()
        .chain(maven_vars.into_iter().filter(|_| resolve_maven))
        .map(|key| (key, env::var_os(key)))
        .collect();
    Ok(Some(Java {
        classpath,
        bridge_classes,
        logging,
        maven: resolve_maven.then_some(maven),
        environment,
    }))
}

// An approval made before delegated execution existed must never authorize
// additional processes, even with identical release pins and settings.
pub(crate) fn provider_sets(
    config: &BuildConfig,
) -> impl Iterator<Item = (&str, &serde_json::Value)> {
    config
        .plugins
        .iter()
        .chain(
            config
                .projections
                .values()
                .flat_map(|projection| &projection.plugins),
        )
        .filter_map(|(id, settings)| {
            let plugin = id.split_once("::").map_or(id.as_str(), |(base, _)| base);
            (plugin == "smithplates").then_some(())?;
            Some((
                id.as_str(),
                ExecutablePlugin::smithplates_providers(settings)?,
            ))
        })
}

pub(crate) fn digest(
    input: &BuildInput,
    config: &BuildConfig,
    requests: &DependencyRequests,
    releases: &ReleaseLock,
    logging: JavaLogging,
) -> Result<Digest, String> {
    let root = env::current_dir().map_err(|e| e.to_string())?;
    let config_files = input
        .inputs
        .config
        .config
        .iter()
        .map(|path| plan_path(&root, path))
        .collect::<Result<Vec<_>, _>>()?;
    let dependencies = requests
        .github
        .dependencies
        .iter()
        .map(|d| (d.repository.to_ascii_lowercase(), d.tag.as_str()))
        .collect();
    let registries = requests.github.repositories.as_ref().map(|registries| {
        registries
            .iter()
            .map(|r| {
                (
                    r.id.as_str(),
                    r.repository.to_ascii_lowercase(),
                    r.git_ref.as_str(),
                )
            })
            .collect()
    });
    let plan = Plan {
        schema: if provider_sets(config).next().is_some() {
            "rusty-smithy-execution-plan-v2"
        } else {
            "rusty-smithy-execution-plan-v1"
        },
        cli_version: env!("CARGO_PKG_VERSION"),
        target: HOST,
        config_files,
        config: normalize_paths(config, &root)?,
        dependencies,
        registries,
        releases,
        projection: input.projection.as_deref(),
        plugin: input.plugin.as_deref(),
        java: java_plan(input, &requests.maven, logging, &root)?,
    };
    // Serialize typed settings directly; interpreting a generic JSON value again
    // can change opaque keys and arbitrary-precision numbers.
    let bytes = serde_json::to_vec(&plan).map_err(|_| "cannot serialize execution plan")?;
    Ok(Digest(Sha256::digest(bytes).into()))
}
