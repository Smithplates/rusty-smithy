use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
#[cfg(target_os = "linux")]
use rusty_smithy_build_config::{DependencyEdit, GitHubDependency, is_github_repository};
use rusty_smithy_build_github::catalog::{Catalog, PackageRecord, SearchRelease, Source};
use rusty_smithy_build_github::{Metadata, ReleasePin, ReviewedRelease, Status, Transport};
#[cfg(target_os = "linux")]
use rusty_smithy_dependency_cache::{Digest, EditSnapshot};
use serde::Serialize;
use unicase::UniCase;

use crate::github;
#[cfg(target_os = "linux")]
use crate::{ConfigInput, Diagnostics, consumer::GitHubAccess, plugin_edit};

const CLI_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Args)]
pub(crate) struct Plugin {
    /// Read a Smithy build configuration; repeat to merge in order.
    #[arg(short, long, value_name = "FILE")]
    config: Vec<PathBuf>,
    /// Use only cached GitHub evidence, which may be stale (Linux).
    #[arg(long, global = true)]
    offline: bool,
    /// Write discovery results as a JSON document.
    #[arg(long, global = true)]
    json: bool,
    /// Show results from this exact configured registry ID.
    #[arg(long, global = true, value_name = "ID")]
    registry: Option<String>,
    /// Match advertised executable targets and report platform compatibility.
    #[arg(long, global = true, value_name = "TARGET")]
    platform: Option<String>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    #[command(flatten)]
    Discovery(Discovery),
    #[cfg(target_os = "linux")]
    #[command(flatten)]
    Edit(Edit),
}

#[derive(Subcommand)]
enum Discovery {
    /// List indexed plugin releases and their capabilities.
    List(Filters),
    /// Search releases by repository, package/plugin name, author or description.
    Search {
        /// Case-insensitive search text.
        query: String,
        #[command(flatten)]
        filters: Filters,
    },
    /// Show publisher metadata, hashes and the full reviewed release history.
    Info {
        #[arg(value_name = "OWNER/REPO")]
        repository: String,
    },
    /// List exact release tags, compatibility and advisories.
    Versions {
        #[arg(value_name = "OWNER/REPO")]
        repository: String,
    },
}

#[cfg(target_os = "linux")]
#[derive(Subcommand)]
enum Edit {
    /// Preview or apply an exact GitHub dependency addition.
    Add {
        #[arg(value_name = "OWNER/REPO:TAG")]
        dependency: GitHubDependency,
        /// Allow changing the exact tag of an existing dependency.
        #[arg(long)]
        replace: bool,
        #[command(flatten)]
        options: EditOptions,
    },
    /// Preview or apply removal of a GitHub dependency.
    Remove {
        #[arg(value_name = "OWNER/REPO", value_parser = parse_repository)]
        repository: String,
        #[command(flatten)]
        options: EditOptions,
    },
    /// Recover an interrupted edit using the original ordered --config inputs.
    #[command(name = "recover-edit")]
    Recover,
}

#[cfg(target_os = "linux")]
#[derive(Args)]
struct EditOptions {
    /// Apply only the edit matching this reviewed digest.
    #[arg(long, value_name = "SHA256")]
    approve_edit: Option<Digest>,
    /// Edit this file from the ordered --config inputs.
    #[arg(long, value_name = "FILE")]
    edit_config: Option<PathBuf>,
    #[command(flatten)]
    access: GitHubAccess,
}

#[cfg(target_os = "linux")]
fn parse_repository(value: &str) -> Result<String, &'static str> {
    if is_github_repository(value) {
        Ok(value.into())
    } else {
        Err("expected owner/repo")
    }
}

#[derive(Args)]
struct Filters {
    /// Also match this case-insensitive keyword.
    #[arg(long)]
    keyword: Option<String>,
    /// Match a declared programming language (case-insensitive).
    #[arg(long)]
    language: Option<String>,
}

fn fold_case(value: &str) -> String {
    UniCase::new(value).to_folded_case()
}

fn matches_keyword(row: &SearchRelease, needle: &str) -> bool {
    [&row.repository, &row.name, &row.description]
        .into_iter()
        .chain(&row.authors)
        .chain(&row.keywords)
        .chain(row.plugins.keys())
        .any(|field| fold_case(field).contains(needle))
}

impl Plugin {
    pub(crate) fn run(self, cache_dir: Option<&Path>) -> Result<(), String> {
        match self.command {
            Command::Discovery(ref command) => self.discover(command, cache_dir),
            #[cfg(target_os = "linux")]
            Command::Edit(command) => {
                if self.json || self.registry.is_some() || self.platform.is_some() {
                    return Err("--json, --registry and --platform are for discovery only".into());
                }
                if self.config.is_empty() {
                    return Err("plugin edits require --config FILE before the subcommand".into());
                }
                let (edit, options) = match command {
                    Edit::Add {
                        dependency,
                        replace,
                        options,
                    } => (
                        DependencyEdit::Add {
                            dependency,
                            replace,
                        },
                        options,
                    ),
                    Edit::Remove {
                        repository,
                        options,
                    } => (DependencyEdit::Remove { repository }, options),
                    Edit::Recover => {
                        return EditSnapshot::recover(&self.config)
                            .map_err(|error| error.to_string());
                    }
                };
                let input = ConfigInput {
                    diagnostics: Diagnostics::default(),
                    config: self.config,
                    access: options.access,
                };
                plugin_edit::run(
                    &input,
                    cache_dir,
                    self.offline,
                    options.edit_config.as_deref(),
                    options.approve_edit,
                    &edit,
                )
            }
        }
    }

    fn discover(&self, command: &Discovery, cache_dir: Option<&Path>) -> Result<(), String> {
        let config = github::load_catalog_config(&self.config)?;
        let transport = (!self.offline).then(github::transport).transpose()?;
        let transport = transport
            .as_ref()
            .map(|client| -> &dyn Transport { client });
        #[cfg(target_os = "linux")]
        let cache = github::catalog_cache(&github::cache_root(cache_dir)?)?;
        #[cfg(target_os = "linux")]
        let catalog = github::open_catalog(&config, &cache, transport)?;
        #[cfg(not(target_os = "linux"))]
        let catalog = {
            if cache_dir.is_some() {
                return Err("registry caching requires Linux".into());
            }
            Catalog::online(
                &config,
                transport.ok_or("offline registry discovery requires Linux")?,
            )?
        };
        self.write(command, &catalog, &mut io::stdout().lock())
    }

    fn write(
        &self,
        command: &Discovery,
        catalog: &Catalog<'_>,
        out: &mut impl Write,
    ) -> Result<(), String> {
        match command {
            Discovery::List(filters) => self.write_index(catalog, None, filters, out),
            Discovery::Search { query, filters } => {
                self.write_index(catalog, Some(query), filters, out)
            }
            Discovery::Info { repository } | Discovery::Versions { repository } => {
                let record = catalog
                    .package(repository, self.registry.as_deref())?
                    .ok_or_else(|| format!("package {repository} not found"))?;
                let header = self.header(catalog, vec![&record.source]);
                let report = History::new(header, &record);
                if self.json {
                    write_json(out, &report)
                } else {
                    report.write_text(out, matches!(command, Discovery::Info { .. }))
                }
                .map_err(|e| e.to_string())
            }
        }?;
        out.flush().map_err(|e| e.to_string())
    }

    fn header<'a>(&'a self, catalog: &Catalog<'_>, registries: Vec<&'a Source>) -> Header<'a> {
        Header {
            offline: catalog.is_offline(),
            cli_version: CLI_VERSION,
            platform: self.platform.as_deref(),
            registries,
        }
    }

    fn write_index(
        &self,
        catalog: &Catalog<'_>,
        query: Option<&str>,
        filters: &Filters,
        out: &mut impl Write,
    ) -> Result<(), String> {
        let registry = self.registry.as_deref();
        let snapshots: Vec<_> = catalog
            .snapshots()
            .iter()
            .filter(|snapshot| registry.is_none_or(|id| id == snapshot.source.id))
            .collect();
        if registry.is_some() && snapshots.is_empty() {
            return Err("unknown registry ID".into());
        }
        let header = self.header(
            catalog,
            snapshots.iter().map(|snapshot| &snapshot.source).collect(),
        );
        let terms: Vec<_> = query
            .into_iter()
            .chain(filters.keyword.as_deref())
            .map(fold_case)
            .collect();
        let language = filters.language.as_deref().map(fold_case);
        let platform = header.platform;
        let releases = snapshots
            .iter()
            .flat_map(|snapshot| {
                snapshot
                    .releases
                    .iter()
                    .map(move |release| (snapshot, release))
            })
            .filter(|(_, row)| {
                terms.iter().all(|term| matches_keyword(row, term))
                    && language.as_ref().is_none_or(|language| {
                        row.languages.iter().any(|s| fold_case(s) == *language)
                    })
                    && platform.is_none_or(|platform| {
                        row.plugins.is_empty()
                            || row.plugins.values().flatten().any(|t| t == platform)
                    })
            })
            .map(|(snapshot, release)| IndexRelease {
                registry: &snapshot.source.id,
                release,
                compatibility: Compatibility {
                    cli_compatible: release.is_cli_compatible(),
                    platform_supported: platform.map(|platform| {
                        release
                            .plugins
                            .values()
                            .all(|targets| targets.iter().any(|t| t == platform))
                    }),
                },
            })
            .collect();
        let report = Index { header, releases };
        if self.json {
            write_json(out, &report)
        } else {
            report.write_text(out)
        }
        .map_err(|e| e.to_string())
    }
}

fn write_json(out: &mut impl Write, report: &impl Serialize) -> io::Result<()> {
    serde_json::to_writer_pretty(&mut *out, report)?;
    writeln!(out)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Header<'a> {
    offline: bool,
    cli_version: &'static str,
    platform: Option<&'a str>,
    registries: Vec<&'a Source>,
}

impl Header<'_> {
    fn write_text(&self, out: &mut impl Write) -> io::Result<()> {
        if self.offline {
            writeln!(out, "Offline registry metadata (may be stale).")?;
        }
        writeln!(out, "CLI {}", self.cli_version)?;
        if let Some(platform) = self.platform {
            writeln!(out, "Platform: {platform:?}")?;
        }
        for source in &self.registries {
            writeln!(
                out,
                "Registry {}: {} (ID {}, ref {}, commit {})",
                source.id, source.repository, source.repository_id, source.git_ref, source.commit
            )?;
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Compatibility {
    cli_compatible: bool,
    platform_supported: Option<bool>,
}

impl Compatibility {
    fn write_text(&self, out: &mut impl Write, minimum: Option<&str>) -> io::Result<()> {
        let cli = if self.cli_compatible {
            "compatible CLI"
        } else {
            "newer CLI required"
        };
        write!(out, "  {cli}")?;
        if let Some(minimum) = minimum {
            write!(out, " (minimum {minimum})")?;
        }
        if let Some(supported) = self.platform_supported {
            write!(
                out,
                "; {} platform",
                if supported {
                    "supported"
                } else {
                    "unsupported"
                }
            )?;
        }
        writeln!(out)
    }
}

#[derive(Serialize)]
struct IndexRelease<'a> {
    registry: &'a str,
    release: &'a SearchRelease,
    compatibility: Compatibility,
}

#[derive(Serialize)]
struct Index<'a> {
    #[serde(flatten)]
    header: Header<'a>,
    releases: Vec<IndexRelease<'a>>,
}

fn status_label(status: Status) -> &'static str {
    match status {
        Status::Active => "active",
        Status::Deprecated => "deprecated",
        Status::Withdrawn => "withdrawn",
    }
}

impl Index<'_> {
    fn write_text(&self, out: &mut impl Write) -> io::Result<()> {
        self.header.write_text(out)?;
        if self.releases.is_empty() {
            return writeln!(out, "No matching releases.");
        }
        for row in &self.releases {
            let release = row.release;
            writeln!(
                out,
                "{}:{} [{}] {} ({}, {})",
                release.repository,
                release.tag,
                row.registry,
                release.name,
                release.version,
                status_label(release.status)
            )?;
            writeln!(out, "  {}", release.description)?;
            writeln!(out, "  Authors: {}", release.authors.join(", "))?;
            if !release.languages.is_empty() {
                writeln!(out, "  Languages: {}", release.languages.join(", "))?;
            }
            row.compatibility
                .write_text(out, release.minimum_cli_version.as_deref())?;
            for (name, targets) in &release.plugins {
                writeln!(out, "  {name}: {}", targets.join(", "))?;
            }
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct HistoryRelease<'a> {
    release: &'a ReleasePin,
    status: Status,
    advisory: Option<&'a str>,
    release_notes: Option<&'a str>,
    compatibility: Compatibility,
}

impl<'a> HistoryRelease<'a> {
    fn new(reviewed: &'a ReviewedRelease, platform: Option<&str>) -> Self {
        let release = reviewed.pin();
        Self {
            release,
            status: reviewed.status(),
            advisory: reviewed.advisory(),
            release_notes: reviewed.release_notes(),
            compatibility: Compatibility {
                cli_compatible: release.manifest.is_cli_compatible(),
                platform_supported: platform.map(|platform| {
                    release
                        .manifest
                        .plugins
                        .iter()
                        .flatten()
                        .all(|p| p.targets.contains_key(platform))
                }),
            },
        }
    }

    fn write_details(&self, out: &mut impl Write) -> io::Result<()> {
        let release = self.release;
        let manifest = &release.manifest;
        writeln!(out, "  {}: {}", manifest.name, manifest.description)?;
        writeln!(out, "  Authors: {}", manifest.authors.join(", "))?;
        if let Some(languages) = &manifest.languages {
            writeln!(out, "  Languages: {}", languages.join(", "))?;
        }
        if let Some(keywords) = &manifest.keywords {
            writeln!(out, "  Keywords: {}", keywords.join(", "))?;
        }
        if let Some(license) = &manifest.license {
            writeln!(out, "  License: {license}")?;
        }
        if let Some(documentation) = &manifest.documentation {
            writeln!(out, "  Documentation: {documentation}")?;
        }
        if let Some(notes) = self.release_notes {
            writeln!(out, "  Release notes: {notes}")?;
        }
        for prerequisite in manifest.dependencies.iter().flatten() {
            writeln!(
                out,
                "  Requires {}:{}",
                prerequisite.repository, prerequisite.tag
            )?;
        }
        for model in manifest.models.iter().flatten() {
            writeln!(out, "  Model: {}", model.asset)?;
        }
        for plugin in manifest.plugins.iter().flatten() {
            writeln!(out, "  Plugin: {} ({})", plugin.name, plugin.protocol)?;
            for (target, asset) in &plugin.targets {
                writeln!(out, "    {target}: {}", asset.asset)?;
            }
        }
        let (size, hash) = release.metadata.content();
        write!(out, "  Manifest: {size} bytes, SHA-256 {hash}")?;
        match &release.metadata {
            Metadata::Uploaded(asset) => writeln!(out, " (uploaded asset ID {})", asset.asset_id)?,
            Metadata::Tagged { commit, .. } => writeln!(out, " (tagged commit {commit})")?,
        }
        for asset in &release.assets {
            writeln!(
                out,
                "  Asset {} (ID {}): {} bytes, SHA-256 {}",
                asset.asset, asset.asset_id, asset.size, asset.sha256
            )?;
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct History<'a> {
    #[serde(flatten)]
    header: Header<'a>,
    repository: &'a str,
    repository_id: u64,
    registry: &'a str,
    releases: Vec<HistoryRelease<'a>>,
}

impl<'a> History<'a> {
    fn new(header: Header<'a>, record: &'a PackageRecord) -> Self {
        let releases = record
            .package
            .releases
            .iter()
            .map(|reviewed| HistoryRelease::new(reviewed, header.platform))
            .collect();
        Self {
            header,
            repository: &record.package.repository,
            repository_id: record.package.repository_id,
            registry: &record.source.id,
            releases,
        }
    }

    fn write_text(&self, out: &mut impl Write, details: bool) -> io::Result<()> {
        self.header.write_text(out)?;
        writeln!(
            out,
            "Repository: https://github.com/{} (ID {})",
            self.repository, self.repository_id
        )?;
        for row in &self.releases {
            let release = row.release;
            writeln!(
                out,
                "{}:{} ({}, {}, {}, release ID {})",
                self.repository,
                release.tag,
                release.manifest.version,
                status_label(row.status),
                release.published_at,
                release.release_id
            )?;
            row.compatibility
                .write_text(out, release.manifest.minimum_cli_version.as_deref())?;
            if let Some(advisory) = row.advisory {
                writeln!(out, "  Advisory: {advisory}")?;
            }
            if details {
                row.write_details(out)?;
            }
        }
        Ok(())
    }
}
