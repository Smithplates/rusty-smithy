use std::collections::HashMap;
use std::str::FromStr;

use serde_json::Value;

const INVALID_COORDINATE: &str = "expected owner/repo:tag";

/// GitHub release requests in first-declaration order.
#[derive(Debug, Default)]
pub struct GitHubConfig {
    /// One exact tag per case-insensitive repository identity.
    pub dependencies: Vec<GitHubDependency>,
    /// `None` selects the resolver's default registry. Explicit lists append
    /// across files and replace the default, even when empty.
    pub repositories: Option<Vec<GitHubRegistry>>,
}

/// An exact `owner/repo:tag` release coordinate. Parsing preserves case.
///
/// ```
/// use rusty_smithy_build_config::{
///     GitHubDependency, is_github_repository, validate_github_coordinate,
/// };
///
/// assert!(is_github_repository("Team/Tools"));
/// validate_github_coordinate("Team/Tools", "rust-v1.2.3")?;
/// assert!(validate_github_coordinate("Team/Tools", "rust-vX").is_err());
/// let dependency: GitHubDependency = "Team/Tools:rust-v1.2.3".parse()?;
/// assert_eq!(dependency.repository, "Team/Tools");
/// assert_eq!(dependency.tag, "rust-v1.2.3");
/// # Ok::<(), &'static str>(())
/// ```
#[derive(Clone, Debug)]
pub struct GitHubDependency {
    /// GitHub `owner/repo`.
    pub repository: String,
    /// Exact, case-sensitive release tag.
    pub tag: String,
}

impl FromStr for GitHubDependency {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        let (repository, tag) = value.split_once(':').ok_or(INVALID_COORDINATE)?;
        validate_github_coordinate(repository, tag)?;
        Ok(Self {
            repository: repository.into(),
            tag: tag.into(),
        })
    }
}

/// Check the two fields of a [`GitHubDependency`] without allocating a coordinate.
///
/// # Errors
/// Rejects invalid repositories and non-exact release tags without echoing input.
pub fn validate_github_coordinate(repository: &str, tag: &str) -> Result<(), &'static str> {
    if !is_github_repository(repository) {
        return Err(INVALID_COORDINATE);
    }
    if !is_ref_component(tag) || tag.eq_ignore_ascii_case("latest") || is_version_range(tag) {
        return Err("expected an exact GitHub release tag");
    }
    Ok(())
}

/// A configured GitHub plugin catalog.
#[derive(Debug)]
pub struct GitHubRegistry {
    /// Unique registry ID.
    pub id: String,
    /// GitHub `owner/repo` hosting the catalog.
    pub repository: String,
    /// Case-sensitive Git ref, defaulting to [`Self::DEFAULT_REF`].
    pub git_ref: String,
}

impl GitHubRegistry {
    /// Branch used by the built-in registry and by entries without a `ref`.
    pub const DEFAULT_REF: &str = "main";
}

// Folded identities index the first declaration across all files in one load.
#[derive(Default)]
pub(super) struct GitHubMerge {
    pub(super) config: GitHubConfig,
    dependency_indices: HashMap<String, usize>,
    registry_indices: HashMap<String, usize>,
}

impl GitHubMerge {
    // Report locations without echoing untrusted URLs, credentials or settings.
    pub(super) fn merge(&mut self, value: &Value) -> Result<(), String> {
        let fields = value.as_object().ok_or("Expected a github object")?;
        for (key, value) in fields {
            match key.as_str() {
                "dependencies" => {
                    let entries = value
                        .as_array()
                        .ok_or("Expected a github.dependencies array")?;
                    for (index, entry) in entries.iter().enumerate() {
                        self.add_dependency(entry)
                            .map_err(|e| format!("github.dependencies[{index}]: {e}"))?;
                    }
                }
                "repositories" => {
                    let entries = value
                        .as_array()
                        .ok_or("Expected a github.repositories array")?;
                    let registries = self.config.repositories.get_or_insert_default();
                    for (index, entry) in entries.iter().enumerate() {
                        add_registry(registries, &mut self.registry_indices, entry)
                            .map_err(|e| format!("github.repositories[{index}]: {e}"))?;
                    }
                }
                _ => {
                    return Err(
                        "Unknown github field; expected dependencies or repositories".into(),
                    );
                }
            }
        }
        Ok(())
    }

    fn add_dependency(&mut self, entry: &Value) -> Result<(), &'static str> {
        let dependency: GitHubDependency = entry.as_str().ok_or(INVALID_COORDINATE)?.parse()?;
        let dependencies = &mut self.config.dependencies;
        let index = self
            .dependency_indices
            .entry(dependency.repository.to_ascii_lowercase())
            .or_insert(dependencies.len());
        if let Some(previous) = dependencies.get(*index) {
            if previous.tag != dependency.tag {
                return Err("conflicting GitHub release tags for the same repository");
            }
        } else {
            dependencies.push(dependency);
        }
        Ok(())
    }
}

fn add_registry(
    registries: &mut Vec<GitHubRegistry>,
    indices: &mut HashMap<String, usize>,
    entry: &Value,
) -> Result<(), &'static str> {
    let fields = entry.as_object().ok_or("expected a registry object")?;
    if fields
        .keys()
        .any(|key| !matches!(key.as_str(), "id" | "repository" | "ref"))
    {
        return Err("unknown registry field; expected id, repository or ref");
    }
    let id = entry["id"]
        .as_str()
        .filter(|id| super::is_name(id))
        .ok_or("invalid registry id")?;
    let repository = entry["repository"]
        .as_str()
        .filter(|s| is_github_repository(s))
        .ok_or("expected repository owner/repo")?;
    let git_ref = fields
        .get("ref")
        .map_or(Some(GitHubRegistry::DEFAULT_REF), Value::as_str)
        .filter(|s| is_github_registry_ref(s))
        .ok_or("invalid registry ref")?;
    let index = indices
        .entry(id.to_ascii_lowercase())
        .or_insert(registries.len());
    if let Some(previous) = registries.get(*index) {
        if previous.id != id
            || !previous.repository.eq_ignore_ascii_case(repository)
            || previous.git_ref != git_ref
        {
            return Err("conflicting GitHub registry IDs");
        }
    } else {
        registries.push(GitHubRegistry {
            id: id.into(),
            repository: repository.into(),
            git_ref: git_ref.into(),
        });
    }
    Ok(())
}

/// Whether `value` is a safe slash-separated GitHub registry ref.
#[must_use]
pub fn is_github_registry_ref(value: &str) -> bool {
    value.len() <= 255 && value.split('/').all(is_ref_component)
}

/// Whether `value` is a GitHub `owner/repo` accepted for dependencies and registries.
/// The owner and the repository name before the first dot cannot be Windows device names.
#[must_use]
pub fn is_github_repository(value: &str) -> bool {
    let Some((owner, name)) = value.split_once('/') else {
        return false;
    };
    (1..=39).contains(&owner.len())
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && !owner.contains("--")
        && !is_github_device_name(owner)
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && (1..=100).contains(&name.len())
        && !matches!(name, "." | "..")
        && !name
            .rsplit_once('.')
            .is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("git"))
        && !is_github_device_name(name)
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Whether a GitHub package path component uses a reserved Windows device stem.
/// Applies to owners, repository names, assets and plugin IDs on every host.
#[must_use]
pub fn is_github_device_name(component: &str) -> bool {
    let name = component
        .split_once('.')
        .map_or(component, |(stem, _)| stem);
    match name.as_bytes() {
        [port @ .., b'1'..=b'9'] => {
            port.eq_ignore_ascii_case(b"com") || port.eq_ignore_ascii_case(b"lpt")
        }
        _ => ["con", "prn", "aux", "nul"]
            .iter()
            .any(|device| name.eq_ignore_ascii_case(device)),
    }
}

fn is_ref_component(value: &str) -> bool {
    value.len() <= 255
        && value
            .as_bytes()
            .first()
            .is_some_and(u8::is_ascii_alphanumeric)
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'+' | b'-'))
        && !value.contains("..")
        && !matches!(value.rsplit_once('.'), Some((_, "" | "lock")))
}

fn is_version_range(tag: &str) -> bool {
    let is_number = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    let is_wildcard = |s: &str| matches!(s, "x" | "X");
    // Skip package prefixes, then stop at the first version's prerelease or metadata.
    let (release, metadata) = tag
        .split_once('+')
        .map_or((tag, None), |(v, m)| (v, Some(m)));
    let mut parts = release.split('-').peekable();
    while let Some(part) = parts.next() {
        let core = part.strip_prefix(['v', 'V']).unwrap_or(part);
        let is_last = parts.peek().is_none();
        if is_last && metadata == Some("") && core.split('.').all(is_number) {
            return true;
        }
        if let Some((major, rest)) = core.split_once('.') {
            if is_number(major) {
                return (core.ends_with('.') && is_last && metadata.is_some())
                    || rest.split('.').any(is_wildcard);
            }
            if is_wildcard(major) && rest.split('.').all(|n| is_number(n) || is_wildcard(n)) {
                return true;
            }
        } else if is_last && is_wildcard(core) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use test_case::test_case;

    #[test_case("CON/tools"; "reserved owner")]
    #[test_case("prN/tools"; "mixed case printer")]
    #[test_case("example/aux.txt"; "reserved stem")]
    #[test_case("example/NuL"; "reserved repository")]
    #[test_case("com1/tools"; "first serial port")]
    #[test_case("example/CoM9.a.b"; "last serial port before first dot")]
    #[test_case("LpT1/tools"; "first parallel port")]
    #[test_case("example/lpt9"; "last parallel port")]
    fn rejects_device_names_in_both_lists(repository: &str) {
        let dependency = json!({"dependencies":[format!("{repository}:v1")]});
        let registry = json!({"repositories":[{"id":"team","repository":repository}]});
        assert_eq!(
            GitHubMerge::default().merge(&dependency).unwrap_err(),
            "github.dependencies[0]: expected owner/repo:tag"
        );
        assert_eq!(
            GitHubMerge::default().merge(&registry).unwrap_err(),
            "github.repositories[0]: expected repository owner/repo"
        );
    }

    #[test_case("console/auxiliary.txt"; "longer names")]
    #[test_case("com0/lpt10.txt"; "outside port range")]
    #[test_case("lpt/com"; "unnumbered ports")]
    #[test_case("team/tools.con"; "device after first dot")]
    #[test_case("team/.aux"; "empty stem")]
    fn accepts_device_name_near_misses(repository: &str) {
        assert!(is_github_repository(repository));
    }

    #[test_case("v1.2.3"; "version")]
    #[test_case("rust-v0.1.0"; "package prefix")]
    #[test_case("1.2.3+build.x"; "metadata ending in x")]
    #[test_case("1.2.3+build-vX"; "wildcard text in metadata")]
    #[test_case("1.2.3-rc.1+"; "plus after prerelease")]
    #[test_case("release+"; "plus after nonnumeric name")]
    #[test_case("rust-v1.2.3-X"; "bare x in prerelease")]
    #[test_case("rust-core-v1.2.3-rc.x"; "prerelease ending in x")]
    #[test_case("1.2.3-x.x.x"; "wildcard text in prerelease")]
    #[test_case("x-v1.2.3"; "x package name")]
    #[test_case("rust-x-v1.2.3"; "x in package name")]
    #[test_case("x.tools-v1.2.3"; "dotted package name")]
    #[test_case("Release_1.0-RC2+Build"; "mixed case and metadata")]
    #[test_case("v1.LOCK"; "git suffix is case sensitive")]
    #[test_case(&"a".repeat(255); "maximum length")]
    fn preserves_exact_tags(tag: &str) {
        let mut github = GitHubMerge::default();
        github
            .merge(&json!({"dependencies":[format!("My-Team/Rust.Tools_1:{tag}")]}))
            .unwrap();
        assert_eq!(github.config.dependencies[0].tag, tag);
    }

    #[test_case("owner/repo"; "missing tag")]
    #[test_case("owner/repo:"; "empty tag")]
    #[test_case("owner/repo:LaTeSt"; "floating latest")]
    #[test_case("owner/repo:^1.2"; "caret range")]
    #[test_case("owner/repo:x"; "bare wildcard")]
    #[test_case("owner/repo:rust-vX"; "prefixed bare wildcard")]
    #[test_case("owner/repo:rust-core-x"; "multi part prefix bare wildcard")]
    #[test_case("owner/repo:rust-vX+build"; "prefixed bare wildcard with metadata")]
    #[test_case("owner/repo:x.x.x"; "major wildcard")]
    #[test_case("owner/repo:vX.X.X"; "uppercase major wildcard")]
    #[test_case("owner/repo:rust-x.1.2"; "prefixed wildcard major with numbers")]
    #[test_case("owner/repo:1.x"; "minor wildcard")]
    #[test_case("owner/repo:v1.2.X"; "patch wildcard")]
    #[test_case("owner/repo:rust-v1.2.x"; "prefixed wildcard")]
    #[test_case("owner/repo:1.2.x-beta"; "wildcard with prerelease")]
    #[test_case("owner/repo:1.2.x+build"; "wildcard with metadata")]
    #[test_case("owner/repo:rust-core-v1.X-rc.1+build"; "prefixed wildcard with suffixes")]
    #[test_case("owner/repo:1.+"; "dynamic range")]
    #[test_case("owner/repo:1+"; "dynamic major")]
    #[test_case("owner/repo:1.3+"; "dynamic minor")]
    #[test_case("owner/repo:rust-v1.2.3+"; "prefixed dynamic patch")]
    #[test_case("owner/repo:[1,2)"; "Maven range")]
    #[test_case("owner/repo:v1..v2"; "git range")]
    #[test_case("owner/repo:v1."; "trailing dot")]
    #[test_case("owner/repo:v1.lock"; "git lock suffix")]
    #[test_case("owner/repo:-bad"; "leading punctuation")]
    #[test_case("owner/repo:tag/sub"; "nested tag")]
    #[test_case("owner/repo:v1:extra"; "extra colon")]
    #[test_case("owner/repo:tag "; "trailing space")]
    #[test_case("owner/repo:v\u{e9}"; "non ascii")]
    #[test_case(&format!("owner/repo:{}", "a".repeat(256)); "oversized tag")]
    #[test_case("owner/../repo:v1"; "extra path")]
    #[test_case("owner/..:v1"; "parent path")]
    #[test_case("/repo:v1"; "empty owner")]
    #[test_case("owner/:v1"; "empty repository")]
    #[test_case("bad.owner/repo:v1"; "invalid owner")]
    #[test_case("owner/repo.git:v1"; "clone suffix")]
    #[test_case("https://user:secret@github.com/owner/repo:v1"; "credential URL")]
    fn rejects_invalid_coordinates(coordinate: &str) {
        let error = GitHubMerge::default()
            .merge(&json!({"dependencies":[coordinate]}))
            .unwrap_err();
        let reason = coordinate.parse::<GitHubDependency>().unwrap_err();
        assert_eq!(error, format!("github.dependencies[0]: {reason}"));
        assert!(!error.contains("secret"));
    }

    #[test_case(&Value::Null, "github object"; "null provider")]
    #[test_case(&json!([]), "github object"; "array provider")]
    #[test_case(&json!({"token":"secret"}), "Unknown github field"; "unknown provider field")]
    #[test_case(&json!({"dependencies":null}), "dependencies array"; "null dependencies")]
    #[test_case(&json!({"dependencies":[{}]}), "owner/repo:tag"; "coordinate type")]
    #[test_case(&json!({"repositories":null}), "repositories array"; "null registries")]
    #[test_case(&json!({"repositories":["secret"]}), "registry object"; "registry type")]
    #[test_case(&json!({"repositories":[{"repository":"team/catalog"}]}), "registry id"; "missing ID")]
    #[test_case(&json!({"repositories":[{"id":"../team","repository":"team/catalog"}]}), "registry id"; "invalid ID")]
    #[test_case(&json!({"repositories":[{"id":"team","repository":"https://secret@github.com/team/catalog"}]}), "owner/repo"; "registry URL")]
    #[test_case(&json!({"repositories":[{"id":"team","repository":"team/catalog","ref":null}]}), "registry ref"; "null ref")]
    #[test_case(&json!({"repositories":[{"id":"team","repository":"team/catalog","ref":"../main"}]}), "registry ref"; "parent ref")]
    #[test_case(&json!({"repositories":[{"id":"team","repository":"team/catalog","token":"secret"}]}), "unknown registry field"; "unknown registry field")]
    fn rejects_invalid_settings(input: &Value, reason: &str) {
        let error = GitHubMerge::default().merge(input).unwrap_err();
        assert!(error.contains(reason), "{error}");
        assert!(!error.contains("secret"));
    }
}
