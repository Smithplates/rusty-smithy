use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_build_config::is_github_device_name;
use serde::{Deserialize, Deserializer, Serialize, de::Error};

use crate::{Manifest, Metadata, ReleasePin, is_hex};

const MAX_FILES: usize = 128;
const MAX_TOTAL: u64 = 8 * 1024 * 1024;
const MAX_MARKDOWN: u64 = 512 * 1024;
const MAX_IMAGE: u64 = 2 * 1024 * 1024;

/// Reviewed documentation at the release tag's peeled commit.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Docs {
    /// Lowercase Git commit SHA, including for an uploaded publisher manifest.
    pub source_commit: String,
    /// Inventories keyed by the exact IDs of plugins declaring `docsDir`.
    pub plugins: BTreeMap<String, PluginDocs>,
}

/// A single plugin's documentation inventory.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PluginDocs {
    /// Files in strict ASCII path order, including `index.md`.
    pub files: Vec<DocsFile>,
}

/// Evidence for one original Markdown or image file.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DocsFile {
    /// Path relative to the plugin's `docsDir`.
    pub path: String,
    /// Raw byte length.
    pub size: u64,
    /// Lowercase hexadecimal SHA-256 of the original bytes.
    pub sha256: String,
}

fn is_path(path: &str) -> bool {
    path.len() <= 240
        && path.split('/').count() <= 12
        && path.split('/').all(|part| {
            part.len() <= 100
                && part
                    .as_bytes()
                    .first()
                    .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
                && !part.ends_with('.')
                && !is_github_device_name(part)
        })
}

fn directory(raw: &str) -> Result<&str, &'static str> {
    let path = raw.strip_suffix('/').unwrap_or(raw);
    is_path(path)
        .then_some(path)
        .ok_or("invalid docsDir: expected a portable repository-relative directory")
}

pub(crate) fn deserialize_directory<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    let raw = String::deserialize(deserializer)
        .map_err(|_| D::Error::custom("invalid docsDir: expected a string"))?;
    let _ = directory(&raw).map_err(D::Error::custom)?;
    Ok(Some(raw))
}

#[derive(Default)]
struct Paths<'a> {
    // Only directories can recur, and each prefix must keep its original spelling.
    entries: BTreeMap<String, Option<&'a str>>,
}

impl<'a> Paths<'a> {
    fn insert_directory(&mut self, path: &'a str) -> bool {
        std::iter::successors(Some(path), |p| p.rsplit_once('/').map(|(parent, _)| parent)).all(
            |dir| {
                self.entries
                    .insert(dir.to_ascii_lowercase(), Some(dir))
                    .is_none_or(|previous| previous == Some(dir))
            },
        )
    }

    fn insert_file(&mut self, path: &'a str) -> bool {
        self.entries
            .insert(path.to_ascii_lowercase(), None)
            .is_none()
            && path
                .rsplit_once('/')
                .is_none_or(|(dir, _)| self.insert_directory(dir))
    }
}

fn declarations(manifest: &Manifest) -> impl Iterator<Item = (&str, &str)> {
    manifest
        .plugins
        .iter()
        .flatten()
        .filter_map(|plugin| Some((plugin.name.as_str(), plugin.docs_dir.as_deref()?)))
}

pub(crate) fn validate_declarations(manifest: &Manifest) -> Result<(), String> {
    let mut names = BTreeSet::new();
    let mut paths = Paths::default();
    for (name, raw) in declarations(manifest) {
        if manifest.license.is_none() {
            return Err("docsDir requires a license".into());
        }
        if name.len() > 100 || manifest.version.len() > 100 {
            return Err(
                "docsDir requires a plugin name and version of at most 100 characters each".into(),
            );
        }
        if !names.insert(name.to_ascii_lowercase()) {
            return Err("ambiguous plugin names with docsDir".into());
        }
        if !paths.insert_directory(directory(raw)?) {
            return Err("conflicting docsDir capitalization".into());
        }
    }
    Ok(())
}

fn markdown_route(stem: &str) -> &str {
    if stem == "index" {
        ""
    } else {
        stem.strip_suffix("/index").unwrap_or(stem)
    }
}

impl PluginDocs {
    fn checked_size(&self) -> Result<u64, &'static str> {
        if !self.files.iter().any(|file| file.path == "index.md") {
            return Err("missing index.md");
        }
        if !self.files.is_sorted_by(|a, b| a.path < b.path) {
            return Err("files must be strictly sorted by path");
        }
        let mut paths = Paths::default();
        let mut routes = BTreeSet::new();
        let mut total = 0;
        for file in &self.files {
            if !is_path(&file.path) || !paths.insert_file(&file.path) {
                return Err("invalid or ambiguous file path");
            }
            let limit = match file.path.rsplit_once('.') {
                Some((stem, "md")) => {
                    if !routes.insert(markdown_route(stem).to_ascii_lowercase()) {
                        return Err("duplicate Markdown route");
                    }
                    MAX_MARKDOWN
                }
                Some((_, "png" | "jpg" | "jpeg" | "gif" | "webp")) => MAX_IMAGE,
                _ => return Err("unsupported file extension"),
            };
            if !(1..=limit).contains(&file.size) || !is_hex(&file.sha256, 64) {
                return Err("invalid file size or SHA-256");
            }
            total += file.size;
        }
        Ok(total)
    }
}

fn validate_overlaps(mut inventories: Vec<(&str, &str, &PluginDocs)>) -> Result<(), String> {
    // An ancestor sorts before its descendants. Compare both inventories in
    // their existing file order after projecting the ancestor onto the subtree.
    inventories.sort_unstable_by_key(|&(path, _, _)| path);
    for (index, &(path, name, plugin)) in inventories.iter().enumerate() {
        let directory_prefix = format!("{path}/");
        for &(outer_path, outer_name, outer_plugin) in &inventories[..index] {
            let Some(prefix) = directory_prefix
                .strip_prefix(outer_path)
                .and_then(|suffix| suffix.strip_prefix('/'))
            else {
                continue;
            };
            let subtree = outer_plugin.files.iter().filter_map(|file| {
                let path = file.path.strip_prefix(prefix)?;
                Some((path, file.size, file.sha256.as_str()))
            });
            let files = plugin
                .files
                .iter()
                .map(|file| (file.path.as_str(), file.size, file.sha256.as_str()));
            if !subtree.eq(files) {
                return Err(format!(
                    "overlapping docs inventories for {outer_name} ({outer_path}) and {name} ({path}) disagree"
                ));
            }
        }
    }
    Ok(())
}

pub(crate) fn validate_evidence(pin: &ReleasePin, docs: Option<&Docs>) -> Result<(), String> {
    let expected: BTreeMap<_, _> = declarations(&pin.manifest).collect();
    if expected.is_empty() && docs.is_none() {
        return Ok(());
    }
    let docs = docs.ok_or("missing docs for plugins with docsDir")?;
    if expected.is_empty()
        || !docs
            .plugins
            .keys()
            .map(String::as_str)
            .eq(expected.keys().copied())
    {
        return Err("docs must cover exactly the plugins with docsDir".into());
    }
    if !is_hex(&docs.source_commit, 40)
        || matches!(&pin.metadata, Metadata::Tagged { commit, .. } if *commit != docs.source_commit)
    {
        return Err("invalid or inconsistent docs sourceCommit".into());
    }
    let mut files = 0;
    let mut size = 0;
    let mut inventories = Vec::new();
    for ((name, raw), plugin) in expected.into_iter().zip(docs.plugins.values()) {
        files += plugin.files.len();
        if files > MAX_FILES {
            return Err("release docs exceed 128 files".into());
        }
        size += plugin
            .checked_size()
            .map_err(|e| format!("docs for {name}: {e}"))?;
        if size > MAX_TOTAL {
            return Err("release docs exceed 8 MiB".into());
        }
        inventories.push((directory(raw)?, name, plugin));
    }
    validate_overlaps(inventories)
}
