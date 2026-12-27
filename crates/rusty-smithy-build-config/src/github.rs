use serde_json::Value;

/// GitHub release requests in first-declaration order.
#[derive(Debug, Default)]
pub struct GitHubConfig {
    /// One exact tag per case-insensitive repository identity.
    pub dependencies: Vec<GitHubDependency>,
    /// `None` selects the resolver's default registry. Explicit lists append
    /// across files and replace the default, even when empty.
    pub repositories: Option<Vec<GitHubRegistry>>,
}

/// A release coordinate, retaining its first spelling.
#[derive(Debug)]
pub struct GitHubDependency {
    /// GitHub `owner/repo`.
    pub repository: String,
    /// Exact, case-sensitive release tag.
    pub tag: String,
}

/// A configured GitHub plugin catalog.
#[derive(Debug)]
pub struct GitHubRegistry {
    /// Unique registry ID.
    pub id: String,
    /// GitHub `owner/repo` hosting the catalog.
    pub repository: String,
    /// Case-sensitive Git ref, defaulting to `db`.
    pub git_ref: String,
}

impl GitHubConfig {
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
                    let registries = self.repositories.get_or_insert_default();
                    for (index, entry) in entries.iter().enumerate() {
                        add_registry(registries, entry)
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
        let (repository, tag) = entry
            .as_str()
            .and_then(|s| s.split_once(':'))
            .filter(|(repository, _)| is_repository(repository))
            .ok_or("expected owner/repo:tag")?;
        if !is_ref_component(tag) || tag.eq_ignore_ascii_case("latest") || is_version_range(tag) {
            return Err("expected an exact GitHub release tag");
        }
        if let Some(previous) = self
            .dependencies
            .iter()
            .find(|d| d.repository.eq_ignore_ascii_case(repository))
        {
            if previous.tag != tag {
                return Err("conflicting GitHub release tags for the same repository");
            }
        } else {
            self.dependencies.push(GitHubDependency {
                repository: repository.into(),
                tag: tag.into(),
            });
        }
        Ok(())
    }
}

fn add_registry(registries: &mut Vec<GitHubRegistry>, entry: &Value) -> Result<(), &'static str> {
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
        .filter(|s| is_repository(s))
        .ok_or("expected repository owner/repo")?;
    let git_ref = fields
        .get("ref")
        .map_or(Some("db"), Value::as_str)
        .filter(|s| s.len() <= 255 && s.split('/').all(is_ref_component))
        .ok_or("invalid registry ref")?;
    if let Some(previous) = registries.iter().find(|r| r.id.eq_ignore_ascii_case(id)) {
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

fn is_repository(value: &str) -> bool {
    let Some((owner, name)) = value.split_once('/') else {
        return false;
    };
    (1..=39).contains(&owner.len())
        && !owner.starts_with('-')
        && !owner.ends_with('-')
        && !owner.contains("--")
        && owner
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        && (1..=100).contains(&name.len())
        && !matches!(name, "." | "..")
        && !name.to_ascii_lowercase().ends_with(".git")
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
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
    for part in tag.split('-') {
        let version = part.strip_prefix(['v', 'V']).unwrap_or(part);
        let core = version.split_once('+').map_or(version, |(core, _)| core);
        if let Some((major, rest)) = core.split_once('.') {
            if is_number(major) {
                return (core.ends_with('.') && core != version)
                    || rest.split('.').any(is_wildcard);
            }
            if is_wildcard(major) && rest.split('.').all(|n| is_number(n) || is_wildcard(n)) {
                return true;
            }
        } else if part == tag && is_wildcard(core) {
            return true;
        }
        if core != version {
            break;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use test_case::test_case;

    #[test_case("v1.2.3"; "version")]
    #[test_case("rust-v0.1.0"; "package prefix")]
    #[test_case("1.2.3+build.x"; "metadata ending in x")]
    #[test_case("rust-core-v1.2.3-rc.x"; "prerelease ending in x")]
    #[test_case("1.2.3-x.x.x"; "wildcard text in prerelease")]
    #[test_case("x-v1.2.3"; "x package name")]
    #[test_case("x.tools-v1.2.3"; "dotted package name")]
    #[test_case("Release_1.0-RC2+Build"; "mixed case and metadata")]
    #[test_case("v1.LOCK"; "git suffix is case sensitive")]
    #[test_case(&"a".repeat(255); "maximum length")]
    fn preserves_exact_tags(tag: &str) {
        let mut github = GitHubConfig::default();
        github
            .merge(&json!({"dependencies":[format!("My-Team/Rust.Tools_1:{tag}")]}))
            .unwrap();
        assert_eq!(github.dependencies[0].tag, tag);
    }

    #[test_case("owner/repo"; "missing tag")]
    #[test_case("owner/repo:"; "empty tag")]
    #[test_case("owner/repo:LaTeSt"; "floating latest")]
    #[test_case("owner/repo:^1.2"; "caret range")]
    #[test_case("owner/repo:x"; "bare wildcard")]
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
        let error = GitHubConfig::default()
            .merge(&json!({"dependencies":[coordinate]}))
            .unwrap_err();
        assert!(error.starts_with("github.dependencies[0]:"), "{error}");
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
    #[test_case(&json!({"repositories":[{"id":"team","repository":"team/catalog","ref":"../db"}]}), "registry ref"; "parent ref")]
    #[test_case(&json!({"repositories":[{"id":"team","repository":"team/catalog","token":"secret"}]}), "unknown registry field"; "unknown registry field")]
    fn rejects_invalid_settings(input: &Value, reason: &str) {
        let error = GitHubConfig::default().merge(input).unwrap_err();
        assert!(error.contains(reason), "{error}");
        assert!(!error.contains("secret"));
    }
}
