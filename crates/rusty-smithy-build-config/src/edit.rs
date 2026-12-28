use std::fmt;
use std::ops::Range;
use std::path::Path;

use serde::de::{MapAccess, Visitor};
use serde_json::value::RawValue;

use super::json::{expand_string, mask_comments};
use super::{GitHubDependency, is_github_repository, validate_github_coordinate};

/// A change to an exact GitHub release request.
#[derive(Debug)]
pub enum DependencyEdit {
    /// Add a release or change the exact tag of an existing request.
    Add {
        /// Release to request.
        dependency: GitHubDependency,
        /// Allow changing an existing tag.
        replace: bool,
    },
    /// Remove a request by case-insensitive repository identity.
    Remove {
        /// GitHub `owner/repo`.
        repository: String,
    },
}

/// Edit only the selected source, preserving bytes outside the edited tokens.
///
/// Scan all inputs for ownership, including declarations with interpolated keys
/// or values. Validate the combined result with
/// [`crate::BuildConfig::load_with_request_sources`] before applying it.
///
/// # Errors
/// Rejects invalid edit arguments, malformed dependency declarations, ambiguous
/// ownership, and changes to a declaration outside the selected input.
pub fn edit_github_dependency(
    inputs: &[(&Path, &str)],
    destination: usize,
    edit: &DependencyEdit,
) -> Result<String, String> {
    let &(_, source) = inputs
        .get(destination)
        .ok_or("Expected a destination among the configuration inputs")?;
    let repository = match edit {
        DependencyEdit::Add { dependency, .. } => {
            validate_github_coordinate(&dependency.repository, &dependency.tag)?;
            &dependency.repository
        }
        DependencyEdit::Remove { repository } => {
            if !is_github_repository(repository) {
                return Err("expected GitHub repository owner/repo".into());
            }
            repository
        }
    };

    let layouts = inputs
        .iter()
        .map(|(path, text)| {
            Layout::parse(text).map_err(|error| format!("{}: {error}", path.display()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut owners = layouts.iter().enumerate().flat_map(|(index, layout)| {
        layout
            .entries
            .iter()
            .enumerate()
            .filter(|(_, entry)| entry.dependency.repository.eq_ignore_ascii_case(repository))
            .map(move |(entry, _)| (index, entry))
    });
    let owner = owners.next();
    if owners.next().is_some() {
        return Err("Ambiguous ownership: the GitHub dependency is declared more than once".into());
    }
    if let Some((index, _)) = owner
        && index != destination
    {
        return Err(format!(
            "GitHub dependency is declared in {}, outside the selected configuration",
            inputs[index].0.display()
        ));
    }

    let layout = &layouts[destination];
    let mut updated = source.to_owned();
    match (edit, owner) {
        (DependencyEdit::Add { dependency, .. }, None) => {
            layout.append(&mut updated, dependency);
        }
        (
            DependencyEdit::Add {
                dependency,
                replace,
            },
            Some((_, index)),
        ) => {
            let entry = &layout.entries[index];
            if entry.dependency.tag != dependency.tag {
                if !replace {
                    return Err("Changing an exact GitHub release tag requires --replace".into());
                }
                replace_entry(
                    &mut updated,
                    entry.span.clone(),
                    &format!("\"{}:{}\"", entry.dependency.repository, dependency.tag),
                );
            }
        }
        (DependencyEdit::Remove { .. }, Some((_, index))) => {
            layout.remove(&mut updated, index)?;
        }
        (DependencyEdit::Remove { .. }, None) => {}
    }
    Ok(updated)
}

struct Entry {
    dependency: GitHubDependency,
    span: Range<usize>,
}

enum Container {
    Root,
    GitHub,
    Dependencies,
}

struct Layout {
    entries: Vec<Entry>,
    container: Container,
    before_close: usize,
    after_last: Option<usize>,
}

impl Layout {
    fn parse(text: &str) -> Result<Self, String> {
        let should_expand = text.contains("${");
        let masked = mask_comments(text);
        let root: &RawValue = from_json(&masked)?;
        let root_fields = read_fields(root)?;
        let Some(github) = field(&root_fields, "github", should_expand)? else {
            return Ok(Self::new(
                &masked,
                root,
                root_fields.last().map(|&(_, value)| value),
                Container::Root,
                Vec::new(),
            ));
        };
        let github_fields = read_fields(github)?;
        let Some(dependencies) = field(&github_fields, "dependencies", should_expand)? else {
            return Ok(Self::new(
                &masked,
                github,
                github_fields.last().map(|&(_, value)| value),
                Container::GitHub,
                Vec::new(),
            ));
        };
        let values: Vec<&RawValue> = from_json(dependencies.get())?;
        let entries = values
            .iter()
            .enumerate()
            .map(|(index, value)| {
                let result = (|| {
                    let coordinate: String = from_json(value.get())?;
                    let coordinate = expand_if_needed(coordinate, should_expand)?;
                    Ok::<_, String>(Entry {
                        dependency: coordinate.parse()?,
                        span: span(&masked, value),
                    })
                })();
                result.map_err(|error| format!("github.dependencies[{index}]: {error}"))
            })
            .collect::<Result<_, _>>()?;
        Ok(Self::new(
            &masked,
            dependencies,
            values.last().copied(),
            Container::Dependencies,
            entries,
        ))
    }

    fn new(
        masked: &str,
        container: &RawValue,
        last: Option<&RawValue>,
        kind: Container,
        entries: Vec<Entry>,
    ) -> Self {
        Self {
            entries,
            container: kind,
            before_close: span(masked, container).end - 1,
            after_last: last.map(|value| span(masked, value).end),
        }
    }

    fn append(&self, source: &mut String, dependency: &GitHubDependency) {
        let coordinate = format!("\"{}:{}\"", dependency.repository, dependency.tag);
        let value = match self.container {
            Container::Root => format!("\"github\":{{\"dependencies\":[{coordinate}]}}"),
            Container::GitHub => format!("\"dependencies\":[{coordinate}]"),
            Container::Dependencies => coordinate,
        };
        // Insert the comma before any trailing comment on the preceding value.
        source.insert_str(self.before_close, &value);
        if let Some(after_last) = self.after_last {
            source.insert(after_last, ',');
        }
    }

    fn remove(&self, source: &mut String, index: usize) -> Result<(), String> {
        let mut span = self.entries[index].span.clone();
        let before = index.checked_sub(1).map(|i| &self.entries[i]);
        let after = self.entries.get(index + 1);
        let gap = before
            .map(|previous| previous.span.end..span.start)
            .or_else(|| after.map(|next| span.end..next.span.start));
        if let Some(gap) = gap {
            let comma = mask_comments(source)[gap.clone()]
                .find(',')
                .ok_or("Expected GitHub dependency separator")?
                + gap.start;
            source.replace_range(comma..=comma, "");
            if comma < span.start {
                span.start -= 1;
                span.end -= 1;
            }
        }
        replace_entry(source, span, "");
        Ok(())
    }
}

fn replace_entry(source: &mut String, span: Range<usize>, replacement: &str) {
    // The parser checks for a raw `${` before masking comments. If this entry
    // was the only trigger, keep it in a comment at the edit site.
    if source[span.clone()].contains("${")
        && !source[..span.start].contains("${")
        && !source[span.end..].contains("${")
    {
        source.replace_range(
            span,
            &format!(" // Preserve environment interpolation: ${{\n{replacement}"),
        );
    } else {
        source.replace_range(span, replacement);
    }
}

fn span(masked: &str, raw: &RawValue) -> Range<usize> {
    // Every raw value is borrowed from the same comment-masked source.
    let start = raw.get().as_ptr().addr() - masked.as_ptr().addr();
    start..start + raw.get().len()
}

fn from_json<'a, T: serde::Deserialize<'a>>(text: &'a str) -> Result<T, String> {
    serde_json::from_str(text).map_err(|error| error.to_string())
}

fn expand_if_needed(text: String, should_expand: bool) -> Result<String, String> {
    if should_expand {
        expand_string(&text)
    } else {
        Ok(text)
    }
}

fn field<'a>(
    fields: &[(String, &'a RawValue)],
    name: &str,
    should_expand: bool,
) -> Result<Option<&'a RawValue>, String> {
    let mut found = None;
    for (key, value) in fields {
        if (key == name || (should_expand && expand_string(key)? == name))
            && found.replace(*value).is_some()
        {
            return Err(format!("Ambiguous ownership: duplicate `{name}` key"));
        }
    }
    Ok(found)
}

fn read_fields(raw: &RawValue) -> Result<Vec<(String, &RawValue)>, String> {
    struct Fields;

    impl<'de> Visitor<'de> for Fields {
        type Value = Vec<(String, &'de RawValue)>;

        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an object containing build configuration fields")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut fields = Vec::new();
            while let Some(entry) = map.next_entry()? {
                fields.push(entry);
            }
            Ok(fields)
        }
    }

    use serde::Deserializer;
    serde_json::Deserializer::from_str(raw.get())
        .deserialize_map(Fields)
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BuildConfig, configured_plugin_ids};
    use test_case::test_case;

    const FIRST: &str = r#"{
  // non-ASCII comment: 日本語
  "version": "1",
  "sources": ["model"],
  "plugins": {"custom": {"$serde_json::private::Number":"42", "path":"${SMITHY_ROOT_DIR}"}},
  "maven": {"repositories":[{"url":"https://example.com/"}]},
  "github": {
    "repositories": [{"id":"one","repository":"one/catalog"}, {"id":"two","repository":"two/catalog"}],
    "dependencies": ["other/tool:v1" // comma in comment, with é
    ]
  }
}"#;

    fn add(coordinate: &str, replace: bool) -> DependencyEdit {
        DependencyEdit::Add {
            dependency: coordinate.parse().unwrap(),
            replace,
        }
    }

    fn remove(repository: &str) -> DependencyEdit {
        DependencyEdit::Remove {
            repository: repository.into(),
        }
    }

    #[test]
    fn idempotent_edits_round_trip_exact_source() {
        let path = Path::new("base/smithy-build.json");
        let source = FIRST.replace('\n', "\r\n");
        let add = add("Team/Tool:v2", false);
        let updated = edit_github_dependency(&[(path, &source)], 0, &add).unwrap();
        assert_eq!(
            updated,
            source
                .replace("\"other/tool:v1\" //", "\"other/tool:v1\", //")
                .replace("    ]", "    \"Team/Tool:v2\"]")
        );
        let (_, requests) = BuildConfig::load_with_request_sources(&[(path, &updated)]).unwrap();
        assert_eq!(requests.github.dependencies[1].repository, "Team/Tool");
        assert_eq!(requests.github.repositories.unwrap().len(), 2);
        assert_eq!(requests.maven.repositories.len(), 1);
        assert_eq!(
            edit_github_dependency(&[(path, &updated)], 0, &add).unwrap(),
            updated
        );
        let remove = remove("team/tool");
        let restored = edit_github_dependency(&[(path, &updated)], 0, &remove).unwrap();
        assert_eq!(restored, source);
        assert_eq!(
            edit_github_dependency(&[(path, &restored)], 0, &remove).unwrap(),
            source
        );
    }

    #[test]
    fn layered_load_and_edit_use_order_and_file_origins() {
        let first = Path::new("base/smithy-build.json");
        let second = Path::new("overlay/smithy-build.json");
        let overlay =
            r#"{"version":"2","sources":["model"],"github":{"dependencies":["Team/Tool:v1"]}}"#;
        let inputs = [(first, FIRST), (second, overlay)];
        assert!(
            edit_github_dependency(&inputs, 0, &remove("team/tool"))
                .unwrap_err()
                .contains("overlay/smithy-build.json")
        );
        assert!(
            edit_github_dependency(&inputs, 1, &add("team/tool:v2", false))
                .unwrap_err()
                .contains("--replace")
        );
        let updated = edit_github_dependency(&inputs, 1, &add("team/tool:v2", true)).unwrap();
        assert_eq!(updated, overlay.replace(":v1", ":v2"));
        let (config, requests) =
            BuildConfig::load_with_request_sources(&[(first, FIRST), (second, &updated)]).unwrap();
        assert_eq!(config.version, "2");
        assert_eq!(
            config.sources,
            [Path::new("base/model"), Path::new("overlay/model")]
        );
        assert_eq!(requests.github.dependencies[0].repository, "other/tool");
        assert_eq!(requests.github.dependencies[1].tag, "v2");
    }

    #[test_case(r#"{"version":"1","github":{"dependencies":["team/tool:v1","Team/tool:v1"]}}"#; "repeated dependency")]
    #[test_case(r#"{"version":"1","github":{},"gith\u0075b":{}}"#; "duplicate github key")]
    #[test_case(r#"{"version":"1","github":{"dependencies":[],"dependencie\u0073":[]}}"#; "duplicate dependencies key")]
    fn rejects_ambiguous_declarations(source: &str) {
        let path = Path::new("smithy-build.json");
        assert!(
            edit_github_dependency(&[(path, source)], 0, &remove("team/tool"))
                .unwrap_err()
                .contains("Ambiguous ownership")
        );
    }

    #[test]
    fn repeated_dependency_across_layers_is_ambiguous_even_for_a_noop_add() {
        let first = Path::new("base/smithy-build.json");
        let second = Path::new("overlay/smithy-build.json");
        let inputs = [
            (first, FIRST),
            (
                second,
                r#"{"version":"2","github":{"dependencies":["Other/Tool:v1"]}}"#,
            ),
        ];
        assert!(
            edit_github_dependency(&inputs, 0, &add("other/tool:v1", false))
                .unwrap_err()
                .contains("Ambiguous ownership")
        );
    }

    #[test_case(r#"{"version":"1"}"#, r#"{"version":"1","github":{"dependencies":["team/tool:v1"]}}"#; "missing provider")]
    #[test_case(r#"{"version":"1","github":{}}"#, r#"{"version":"1","github":{"dependencies":["team/tool:v1"]}}"#; "missing dependencies")]
    #[test_case(r#"{"version":"1","gith\u0075b":{"dependencie\u0073":[]}}"#, r#"{"version":"1","gith\u0075b":{"dependencie\u0073":["team/tool:v1"]}}"#; "escaped keys")]
    fn adds_to_an_empty_or_missing_container(source: &str, expected: &str) {
        let path = Path::new("smithy-build.json");
        assert_eq!(
            edit_github_dependency(&[(path, source)], 0, &add("team/tool:v1", false)).unwrap(),
            expected
        );
    }

    #[test_case(r#""team/tool:v1","other/tool:v2""#, "\"other/tool:v2\""; "first entry")]
    #[test_case(r#""other/tool:v1","team/tool:v1","other/second:v3""#, r#""other/tool:v1","other/second:v3""#; "middle entry")]
    #[test_case(r#""team/t\u006fol:v1""#, ""; "sole escaped entry")]
    fn removes_value_and_one_separator(dependencies: &str, expected: &str) {
        let path = Path::new("smithy-build.json");
        let config =
            |entries| format!(r#"{{"version":"1","github":{{"dependencies":[{entries}]}}}}"#);
        assert_eq!(
            edit_github_dependency(&[(path, &config(dependencies))], 0, &remove("TEAM/TOOL"))
                .unwrap(),
            config(expected)
        );
    }

    #[test_case(r#""team/tool:${SMITHY_EDIT_TEST_TAG}","other/tool:v2""#, &remove("team/tool"), " // Preserve environment interpolation: ${\n\"other/tool:v2\""; "remove first")]
    #[test_case(r#""other/tool:v2","team/tool:${SMITHY_EDIT_TEST_TAG}""#, &remove("team/tool"), "\"other/tool:v2\" // Preserve environment interpolation: ${\n"; "remove last")]
    #[test_case(
        r#""team/tool:${SMITHY_EDIT_TEST_TAG\u007d","other/tool:\u0024{SMITHY_EDIT_TEST_TAG}""#,
        &add("team/tool:v3", true),
        " // Preserve environment interpolation: ${\n\"team/tool:v3\",\"other/tool:\\u0024{SMITHY_EDIT_TEST_TAG}\"";
        "replace"
    )]
    #[test_case(r#""team/tool:${SMITHY_EDIT_TEST_TAG}""#, &add("team/tool:v1", false), r#""team/tool:${SMITHY_EDIT_TEST_TAG}""#; "same tag")]
    #[test_case("\"team/tool:\\u0024{SMITHY_EDIT_TEST_TAG}\" // existing trigger: ${\n", &remove("team/tool"), " // existing trigger: ${\n"; "existing trigger")]
    fn preserves_environment_interpolation(
        dependencies: &str,
        edit: &DependencyEdit,
        expected: &str,
    ) {
        use std::{env, process::Command, thread};

        const TAG: &str = "SMITHY_EDIT_TEST_TAG";
        if env::var(TAG).as_deref() != Ok("v1") {
            let child = Command::new(env::current_exe().unwrap())
                .arg("--exact")
                .arg(thread::current().name().unwrap())
                .env(TAG, "v1")
                .output()
                .unwrap();
            assert!(child.status.success(), "{child:?}");
            return;
        }

        let path = Path::new("smithy-build.json");
        let config = |entries| {
            format!(
                r#"{{"version":"1","plugins":{{"custom":{{"path":"\u0024{{SMITHY_ROOT_DIR}}"}}}},"github":{{"dependencies":[{entries}]}}}}"#
            )
        };
        let source = config(dependencies);
        let updated = edit_github_dependency(&[(path, &source)], 0, edit).unwrap();
        let (before, _) = BuildConfig::load_with_request_sources(&[(path, &source)]).unwrap();
        let (after, _) = BuildConfig::load_with_request_sources(&[(path, &updated)]).unwrap();
        assert_eq!(
            before.plugins["custom"]["path"],
            env::current_dir().unwrap().to_str().unwrap()
        );
        assert_eq!(after.plugins, before.plugins);
        assert_eq!(updated, config(expected));
    }

    #[test]
    fn finds_plugins_in_projections_that_a_later_file_replaces() {
        let inputs = [
            (
                Path::new("base/smithy-build.json"),
                r#"{"version":"1","plugins":{"global":{}},"projections":{"p":{"plugins":{"prior::id":{}}}}}"#,
            ),
            (
                Path::new("overlay/smithy-build.json"),
                r#"{"version":"2","projections":{"p":{"plugins":{"current::id":{}}}}}"#,
            ),
        ];
        let (config, _) = BuildConfig::load_with_request_sources(&inputs).unwrap();
        assert!(!config.plugins("p").unwrap().contains_key("prior::id"));
        assert_eq!(
            configured_plugin_ids(&inputs).unwrap(),
            ["current::id".into(), "global".into(), "prior::id".into()].into()
        );
    }
}
