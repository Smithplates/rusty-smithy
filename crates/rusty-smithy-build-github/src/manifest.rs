use std::collections::{BTreeMap, BTreeSet};

use rusty_smithy_build_config::{is_github_device_name, validate_github_coordinate};
use serde::{Deserialize, Serialize};
use url::{Host, Url};

use crate::{MAX_METADATA, METADATA, documentation, json};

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
    /// Documentation directory relative to the tagged repository root, preserving a trailing slash.
    #[serde(
        rename = "docsDir",
        default,
        deserialize_with = "documentation::deserialize_directory",
        skip_serializing_if = "Option::is_none"
    )]
    pub docs_dir: Option<String>,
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

fn is_name(s: &str, extra: &str) -> bool {
    s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || extra.contains(c))
}

fn is_decimal(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())
}

fn is_version(s: &str) -> bool {
    s.split('.').count() == 3
        && s.split('.')
            .all(|part| is_decimal(part) && (part == "0" || !part.starts_with('0')))
}

pub(crate) fn is_cli_compatible(minimum_version: Option<&str>) -> bool {
    fn parts(version: &str) -> impl Iterator<Item = (usize, &str)> {
        version.split('.').map(|part| (part.len(), part))
    }
    minimum_version.is_none_or(|min| parts(min).le(parts(env!("CARGO_PKG_VERSION"))))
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
            Some(Host::Ipv4(_)) => {
                // URL parsing accepts legacy shorthand and octal IPv4 components.
                let raw = authority
                    .split_once(':')
                    .map_or(authority, |(host, _)| host);
                raw.strip_suffix('.')
                    .unwrap_or(raw)
                    .parse::<std::net::Ipv4Addr>()
                    .is_ok()
            }
            Some(Host::Ipv6(_)) => true,
            None => false,
        }
}

pub(crate) fn is_plugin(s: &str) -> bool {
    is_name(s, "_.-") && !s.ends_with('.') && !is_github_device_name(s)
}

pub(crate) fn is_target(s: &str) -> bool {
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

pub(crate) fn is_package_summary(
    name: &str,
    description: &str,
    authors: &[String],
    version: &str,
    minimum_cli_version: Option<&str>,
) -> bool {
    !name.trim().is_empty()
        && !description.trim().is_empty()
        && !authors.is_empty()
        && unique_text(authors)
        && is_version(version)
        && minimum_cli_version.is_none_or(is_version)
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
    /// Whether this release's declared minimum CLI version permits this build.
    #[must_use]
    pub fn is_cli_compatible(&self) -> bool {
        is_cli_compatible(self.minimum_cli_version.as_deref())
    }

    pub(crate) fn parse(raw: &[u8]) -> Result<Self, String> {
        json::document(raw, MAX_METADATA)
    }

    fn validate_fields(&self, repository: &str) -> Result<(), String> {
        if self.schema_version != 1
            || !is_package_summary(
                &self.name,
                &self.description,
                &self.authors,
                &self.version,
                self.minimum_cli_version.as_deref(),
            )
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
        {
            return Err("invalid v1 package information".into());
        }
        documentation::validate_declarations(self)?;
        let mut seen = BTreeSet::from([repository.to_ascii_lowercase()]);
        for dependency in self.dependencies.iter().flatten() {
            validate_github_coordinate(&dependency.repository, &dependency.tag)?;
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
                    || is_github_device_name(name)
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
        executable_host: Option<&str>,
        declared: &[Dependency],
    ) -> Result<BTreeSet<&str>, String> {
        if !self.is_cli_compatible() {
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
        let Some(host) = executable_host else {
            return Ok(names);
        };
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
    use super::is_documentation;
    use test_case::test_case;

    #[test_case("https://123.999", false; "legacy IPv4 shorthand")]
    #[test_case("https://127.1:443/docs", false; "shorthand with port")]
    #[test_case("https://0177.0.0.1", false; "octal")]
    #[test_case("https://192.0.2.1", true; "dotted decimal")]
    #[test_case("https://192.0.2.1:8443/docs", true; "IPv4 with port")]
    #[test_case("https://[2001:db8::1]:443/docs", true; "IPv6")]
    #[test_case("https://docs.example.org/v1", true; "DNS")]
    fn documentation_hosts(url: &str, valid: bool) {
        assert_eq!(is_documentation(url), valid);
    }
}
