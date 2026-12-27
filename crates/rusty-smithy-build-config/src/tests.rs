use super::*;
use test_case::test_case;

fn parse(text: &str) -> Result<BuildConfig, String> {
    let mut config = BuildConfig::default();
    config.add_file(
        Path::new("pkg/smithy-build.json"),
        text,
        &mut MavenConfig::default(),
        &mut github::GitHubMerge::default(),
    )?;
    config.finish()?;
    Ok(config)
}

#[test_case("{}", "version"; "required version")]
#[test_case(r#"{"version":1}"#, "string"; "string version")]
#[test_case(r#"{"version":"1", "outputDirectory":""}"#, "outputDirectory"; "empty directory")]
#[test_case(r#"{"version":"1", "maven":{"dependencies":[123]}}"#, "string"; "invalid maven coordinate")]
#[test_case(r#"{"version":"1", "plugins":{"x::y::z":{}}}"#, "Invalid plugin"; "extra artifact")]
#[test_case(r#"{"version":"1", "plugins":{"x::":{}}}"#, "Invalid plugin"; "empty artifact")]
#[test_case(r#"{"version":"1", "plugins":{"x":false}}"#, "object settings"; "plugin settings")]
#[test_case(r#"{"version":"1", "projections":{"_x":{}}}"#, "projection name"; "leading underscore")]
#[test_case(r#"{"version":"1", "projections":{"a":{"plugins":{"../x":{}}}}}"#, "Invalid plugin"; "local plugin name")]
#[test_case(r#"{"version":"1", "projections":{"a":{"abstract":true,"imports":["a"]}}}"#, "Abstract"; "abstract imports")]
#[test_case(r#"{"version":"1", "projections":{"a":{"abstract":true,"plugins":{"x":{}}}}}"#, "Abstract"; "abstract plugins")]
#[test_case(r#"{"version":"1", "projections":{"source":{"transforms":[{"name":"x"}]}}}"#, "source projection"; "source transforms")]
#[test_case(r#"{"version":"1", "projections":{"a":{"transforms":[{"name":"a::b"}]}}}"#, "Invalid transform"; "transform name")]
#[test_case(r#"{"version":"1", "projections":{"a":{"transforms":[{"name":"apply","args":["b"]}]}}}"#, "projection named `b`"; "unknown target")]
#[test_case(r#"{"version":"1", "projections":{"a":{"transforms":[{"name":"apply","args":["a"]}]}}}"#, "recursively"; "recursive apply")]
#[test_case(r#"{"version":"1", "projections":{"a":{"transforms":[{"name":"apply","args":["b"]}]},"b":{"transforms":[{"name":"apply","args":["a"]}]}}}"#, "a -> b -> a"; "cyclic apply")]
#[test_case(r#"{"version":"${RUSTY_SMITHY_UNKNOWN_ENV_098623}"}"#, "Unable to expand"; "missing variable")]
fn rejects_invalid_config(input: &str, message: &str) {
    let error = parse(input).unwrap_err();
    assert!(error.contains(message), "{error}");
}

#[test]
fn adjacent_substitutions_follow_java_match_boundaries() {
    let config = parse(r#"{"version":"${SMITHY_ROOT_DIR}${UNEXPANDED}"}"#).unwrap();
    assert_eq!(
        config.version,
        format!("{}${{UNEXPANDED}}", env::current_dir().unwrap().display())
    );
}

#[test]
fn expands_environment_after_parsing_comments() {
    let config = parse(
        r#"{
        // ${IGNORED}
        "version":"2.0", "plugins":{"x":{
            "${SMITHY_ROOT_DIR}":["a${PATH}b", "\\${SKIP}", "\"https://example.com"] // comment
        }}
    }"#,
    )
    .unwrap();
    let root = env::current_dir().unwrap();
    assert_eq!(
        config.plugins["x"][root.to_str().unwrap()],
        json!([
            format!("a{}b", env::var("PATH").unwrap()),
            "${SKIP}",
            "\"https://example.com"
        ])
    );
}

#[test_case(r#""$serde_json::private::Number":"123""#, "123"; "literal number marker")]
#[test_case(r#""\u0024serde_json::private::Number":"123""#, "123"; "escaped number marker")]
#[test_case(r#""$serde_json::private::Number":"${SMITHY_ROOT_DIR}""#, env::current_dir().unwrap().to_str().unwrap(); "expanded marker value")]
fn preserves_literal_settings(member: &str, expected: &str) {
    let config = parse(&format!(
        r#"{{"version":"1","plugins":{{"provider":{{"example":{{{member}}},"number":123456789012345678901234567890}}}},
        "projections":{{"custom":{{"plugins":{{"provider":{{{member}}}}},
        "transforms":[{{"name":"custom","args":{{{member}}}}},{{"name":"custom","args":[{{{member}}}]}}]}}}}}}"#
    ))
    .unwrap();
    let expected = json!({"$serde_json::private::Number": expected});
    let projection = &config.projections["custom"];
    assert_eq!(config.plugins["provider"]["example"], expected);
    assert_eq!(
        config.plugins["provider"]["number"].to_string(),
        "123456789012345678901234567890"
    );
    assert_eq!(projection.plugins["provider"], expected);
    assert_eq!(projection.transforms[0].args, expected);
    assert_eq!(projection.transforms[1].args["__args"][0], expected);
}

#[test]
fn merges_by_full_plugin_id() {
    let config = parse(
        r#"{"version":"1.0","ignoreMissingPlugins":true,
        "plugins":{"model":{"global":1},"x::a":{"global":1},"x::b":{}},
        "projections":{"2.x-y_z":{"plugins":{"model":{"local":1},"x::a":{"local":2}}}}}"#,
    )
    .unwrap();
    assert!(config.ignore_missing_plugins);
    let global = config.plugins("source").unwrap();
    assert_eq!(global["model"], json!({}));
    let local = config.plugins("2.x-y_z").unwrap();
    assert_eq!(local["model"], json!({"local":1}));
    assert_eq!(local["x::a"], json!({"local":2}));
    assert_eq!(
        local.keys().collect::<Vec<_>>(),
        ["build-info", "model", "sources", "x::a", "x::b"]
    );
}

#[test]
fn merges_files_before_expanding_apply() {
    let mut config = BuildConfig::default();
    let mut maven = MavenConfig::default();
    let mut github = github::GitHubMerge::default();
    config.add_file(Path::new("a/config.json"),r#"{"version":"1.0","sources":["src"],"imports":["lib"],"ignoreMissingPlugins":true,
        "outputDirectory":"out","projections":{"p":{"transforms":[{"name":"first"},{"name":"apply","args":{"projections":["q","r"]}},{"name":"last"}]}}}"#,&mut maven,&mut github).unwrap();
    config.add_file(Path::new("b/config.json"),r#"{"version":"2.0","sources":["src"],"imports":["/abs"],"ignoreMissingPlugins":false,
        "projections":{"q":{"abstract":true,"transforms":[{"name":"middle","args":["tag"]}]},"r":{"imports":["extra"],"transforms":[{"name":"apply","args":["q"]}]}}}"#,&mut maven,&mut github).unwrap();
    config.finish().unwrap();
    assert_eq!(config.sources, [Path::new("a/src"), Path::new("b/src")]);
    assert_eq!(config.imports, [Path::new("a/lib"), Path::new("/abs")]);
    assert_eq!(config.projections["r"].imports, [Path::new("b/extra")]);
    assert_eq!(config.output_directory.as_deref(), Some(Path::new("out")));
    assert!(!config.ignore_missing_plugins);
    let steps = config.transforms("p").unwrap();
    assert_eq!(
        steps.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(),
        ["first", "middle", "middle", "last"]
    );
    assert_eq!(steps[1].args, json!({"__args":["tag"]}));
}

#[test]
fn exact_substitution_preserves_keys_and_does_not_rescan() {
    let mut input = json!({"X":["X","prefix X"]});
    substitute_values(
        &mut input,
        &[("X".into(), json!({"a":"X"}))].into_iter().collect(),
    );
    assert_eq!(input, json!({"X":[{"a":"X"},"prefix X"]}));
}

#[test]
fn bounded_repeated_empty_projections() {
    let mut config = BuildConfig::default();
    for i in 0..30 {
        let mut projection = ProjectionConfig::default();
        if i > 0 {
            let child = (i - 1).to_string();
            projection.transforms.push(TransformConfig {
                name: "apply".into(),
                args: json!({"projections":[child,child]}),
            });
        }
        drop(config.projections.insert(i.to_string(), projection));
    }
    config.finish().unwrap();
    assert!(config.transforms("29").unwrap_err().contains("expansion"));
}

#[test]
fn dynamic_transform_cannot_queue_parent() {
    let config=parse(r#"{"version":"1.0","projections":{"a":{"transforms":[{"name":"apply","args":["b"]}]},"b":{"transforms":[{"name":"queue"}]}}}"#).unwrap();
    let error = config
        .visit_transforms("a", |projection, _| {
            assert_eq!(projection, "b");
            Ok(vec!["a".into()])
        })
        .unwrap_err();
    assert!(error.contains("a -> b -> a"));
}
