use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::{MAX_METADATA, METADATA, json};

/// Exact prerequisite. Consumers must explicitly declare each prerequisite.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    /// GitHub owner/name.
    pub repository: String,
    /// Case-sensitive tag.
    pub tag: String,
}

/// A publisher's declaration for one release file.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    /// Exact, flat filename.
    pub asset: String,
    /// Lowercase hexadecimal SHA-256 of the file.
    pub sha256: String,
}

/// One executable provider, before alias selection.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Plugin {
    /// Base plugin ID.
    pub name: String,
    /// Invocation protocol.
    pub protocol: String,
    /// Literal arguments and whole-argument placeholders.
    pub args: Vec<String>,
    /// Standalone executable by exact target triple.
    pub targets: BTreeMap<String, Asset>,
    /// IDs that follow this provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<Vec<String>>,
    /// IDs that precede this provider.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<Vec<String>>,
}

/// Registry v1 publisher metadata. Optional fields preserve absence for review.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    /// Publisher schema version.
    pub schema_version: u64,
    /// Package display name.
    pub name: String,
    /// Publisher names.
    pub authors: Vec<String>,
    /// Package summary.
    pub description: String,
    /// Numeric package version, independent of the release tag.
    pub version: String,
    /// License declaration.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// HTTPS documentation link.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub documentation: Option<String>,
    /// Search terms.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub keywords: Option<Vec<String>>,
    /// Supported languages.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub languages: Option<Vec<String>>,
    /// Lowest compatible CLI version.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub minimum_cli_version: Option<String>,
    /// Explicit prerequisites.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dependencies: Option<Vec<Dependency>>,
    /// Model imports.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub models: Option<Vec<Asset>>,
    /// Executable declarations.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plugins: Option<Vec<Plugin>>,
}

pub(crate) fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

fn is_device(s: &str) -> bool {
    let stem = s.split('.').next().unwrap_or_default().to_ascii_uppercase();
    matches!(
        stem.as_bytes(),
        b"CON"
            | b"PRN"
            | b"AUX"
            | b"NUL"
            | [b'C', b'O', b'M', b'1'..=b'9']
            | [b'L', b'P', b'T', b'1'..=b'9']
    )
}

fn is_name(s: &str, extra: &str) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

fn is_decimal(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

// Match build-config's tag policy (#65) until the shared coordinate parser lands.
fn is_version_range(tag: &str) -> bool {
    let wildcard = |s: &str| s.eq_ignore_ascii_case("x");
    for part in tag.split('-') {
        let version = part.strip_prefix(['v', 'V']).unwrap_or(part);
        let core = version.split_once('+').map_or(version, |(core, _)| core);
        if let Some((major, rest)) = core.split_once('.') {
            // A numeric version ends the package prefix. Ignore its prerelease and build text.
            if is_decimal(major) {
                return (core.ends_with('.') && core != version) || rest.split('.').any(wildcard);
            }
            if wildcard(major) && rest.split('.').all(|p| is_decimal(p) || wildcard(p)) {
                return true;
            }
        } else if part == tag && wildcard(core) {
            return true;
        }
        if core != version {
            break;
        }
    }
    false
}

pub(crate) fn coordinate(repository: &str, tag: &str) -> Result<(), String> {
    let Some((owner, name)) = repository.split_once('/') else {
        return Err("expected owner/repository".into());
    };
    if owner.len() > 39
        || !is_name(owner, "-")
        || owner.ends_with('-')
        || owner.contains("--")
        || !(1..=100).contains(&name.len())
        || matches!(name, "." | "..")
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
        || name.to_ascii_lowercase().ends_with(".git")
        || is_device(owner)
        || is_device(name)
    {
        return Err("invalid GitHub repository".into());
    }
    if tag.len() > 255
        || !is_name(tag, "._+-")
        || tag.eq_ignore_ascii_case("latest")
        || tag.contains("..")
        || tag.ends_with('.')
        || tag.strip_suffix(".lock").is_some()
        || is_version_range(tag)
    {
        return Err("expected an exact GitHub tag".into());
    }
    Ok(())
}

fn is_version(s: &str) -> bool {
    s.split('.').count() == 3
        && s.split('.')
            .all(|part| is_decimal(part) && (part == "0" || !part.starts_with('0')))
}

fn is_documentation(s: &str) -> bool {
    let Some(rest) = s.strip_prefix("https://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let Ok(url) = Url::parse(s) else { return false };
    !authority.is_empty()
        && !authority.contains(['@', '%', '\\'])
        && !authority.ends_with(':')
        && !s.contains(char::is_whitespace)
        && url.port() != Some(0)
        && match url.host() {
            Some(Host::Domain(host)) => {
                let host = host.strip_suffix('.').unwrap_or(host);
                host.len() <= 253
                    && host.split('.').all(|label| {
                        label.len() <= 63 && is_name(label, "-") && !label.ends_with('-')
                    })
            }
            Some(_) => true,
            None => false,
        }
}

fn is_plugin(s: &str) -> bool {
    is_name(s, "_.-") && !s.ends_with('.') && !is_device(s)
}

fn is_target(s: &str) -> bool {
    s.split('-').count() >= 3
        && s.split('-').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

fn unique_text(items: &[String]) -> bool {
    let mut seen = BTreeSet::new();
    items.iter().all(|s| !s.trim().is_empty() && seen.insert(s))
}

impl Plugin {
    fn validate(&self) -> Result<(), String> {
        if !is_plugin(&self.name)
            || self.protocol != "smithy-run-v1"
            || self.targets.is_empty()
            || !self.targets.keys().all(|s| is_target(s))
        {
            return Err("invalid plugin name, protocol or targets".into());
        }
        if self.args.iter().any(|arg| {
            arg.contains(['{', '}']) && !matches!(arg.as_str(), "{settings}" | "{output}")
        }) {
            return Err("invalid plugin argument placeholder".into());
        }
        for order in self.before.iter().chain(&self.after) {
            if !unique_text(order)
                || !order.iter().all(|id| {
                    id.split_once("::").map_or_else(
                        || is_plugin(id),
                        |(base, alias)| is_plugin(base) && is_plugin(alias),
                    )
                })
            {
                return Err("invalid plugin ordering IDs".into());
            }
        }
        Ok(())
    }
}

impl Manifest {
    pub(crate) fn parse(raw: &[u8]) -> Result<Self, String> {
        json::document(raw, MAX_METADATA)
    }

    fn validate_fields(&self, repository: &str) -> Result<(), String> {
        if self.schema_version != 1
            || self.name.trim().is_empty()
            || self.description.trim().is_empty()
            || self.authors.is_empty()
            || !unique_text(&self.authors)
            || self.license.as_ref().is_some_and(|s| s.trim().is_empty())
            || self
                .documentation
                .as_ref()
                .is_some_and(|s| !is_documentation(s))
            || !self
                .keywords
                .iter()
                .chain(&self.languages)
                .all(|items| unique_text(items))
            || !is_version(&self.version)
            || self
                .minimum_cli_version
                .as_ref()
                .is_some_and(|s| !is_version(s))
        {
            return Err("invalid v1 package information".into());
        }
        let mut seen = BTreeSet::from([repository.to_ascii_lowercase()]);
        for dependency in self.dependencies.iter().flatten() {
            coordinate(&dependency.repository, &dependency.tag)?;
            if !seen.insert(dependency.repository.to_ascii_lowercase()) {
                return Err("duplicate or self dependency".into());
            }
        }
        Ok(())
    }

    pub(crate) fn advertised(&self, repository: &str) -> Result<BTreeMap<&str, &str>, String> {
        self.validate_fields(repository)?;
        let mut assets = BTreeMap::new();
        let mut models = BTreeSet::new();
        let mut plugins = BTreeSet::new();
        for model in self.models.iter().flatten() {
            if ![".smithy", ".json", ".jar"]
                .iter()
                .any(|ext| model.asset.ends_with(ext))
                || !models.insert(&model.asset)
            {
                return Err("invalid or duplicate model".into());
            }
            let _ = assets.insert(model.asset.as_str(), model.sha256.as_str());
        }
        for plugin in self.plugins.iter().flatten() {
            plugin.validate()?;
            if !plugins.insert(&plugin.name) {
                return Err("duplicate plugin".into());
            }
            for file in plugin.targets.values() {
                if models.contains(&file.asset)
                    || assets
                        .insert(&file.asset, &file.sha256)
                        .is_some_and(|sha| sha != file.sha256)
                {
                    return Err("conflicting asset declarations".into());
                }
            }
        }
        let mut names = BTreeSet::from([METADATA.to_owned()]);
        if assets.is_empty()
            || assets.iter().any(|(name, sha)| {
                !is_hex(sha, 64)
                    || !is_name(name, "_.+-")
                    || is_device(name)
                    || name.ends_with('.')
                    || !names.insert(name.to_ascii_lowercase())
            })
        {
            return Err("missing, invalid or ambiguous release assets".into());
        }
        Ok(assets)
    }

    pub(crate) fn selected(
        &self,
        host: &str,
        declared: &[Dependency],
    ) -> Result<BTreeSet<&str>, String> {
        let parts = |s: &str| {
            s.split('.')
                .map(|p| (p.len(), p.to_owned()))
                .collect::<Vec<_>>()
        };
        if self
            .minimum_cli_version
            .as_ref()
            .is_some_and(|min| parts(min) > parts(env!("CARGO_PKG_VERSION")))
        {
            return Err("release requires a newer CLI".into());
        }
        for dep in self.dependencies.iter().flatten() {
            if !declared.iter().any(|item| {
                item.repository.eq_ignore_ascii_case(&dep.repository) && item.tag == dep.tag
            }) {
                return Err(format!(
                    "undeclared prerequisite {}:{}",
                    dep.repository, dep.tag
                ));
            }
        }
        let mut names: BTreeSet<_> = self
            .models
            .iter()
            .flatten()
            .map(|m| m.asset.as_str())
            .collect();
        for plugin in self.plugins.iter().flatten() {
            let target = plugin
                .targets
                .get(host)
                .ok_or_else(|| format!("unsupported host for {}", plugin.name))?;
            let _ = names.insert(target.asset.as_str());
        }
        Ok(names)
    }
}

#[cfg(test)]
mod tests {
    use super::coordinate;
    use test_case::test_case;

    #[test_case("x"; "bare wildcard")]
    #[test_case("X.X.X"; "uppercase wildcard")]
    #[test_case("rust-x.1.2"; "wildcard major after package prefix")]
    #[test_case("rust-v1.2.x-beta"; "wildcard before prerelease")]
    #[test_case("1.2.x+build"; "wildcard before metadata")]
    #[test_case("1.+"; "plus wildcard")]
    fn rejects_ranges(tag: &str) {
        assert_eq!(
            coordinate("example/tools", tag).unwrap_err(),
            "expected an exact GitHub tag"
        );
    }

    #[test_case("1.2.3+build.x"; "metadata")]
    #[test_case("x-v1.2.3"; "package name")]
    #[test_case("1.2.3-x.x.x"; "prerelease")]
    fn accepts_literal_x(tag: &str) {
        coordinate("example/tools", tag).unwrap();
    }
}
