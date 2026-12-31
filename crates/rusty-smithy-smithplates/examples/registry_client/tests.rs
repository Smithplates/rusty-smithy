use test_case::test_case;

use super::*;

const OTHER_SERVICE: &str =
    "\n@httpService\nservice Other { version: \"1\", operations: [GetCommit] }\n";

fn edited(project: &Path, edit: impl FnOnce(&str) -> String) -> BuildConfig {
    let mut config = BuildConfig::load(&github().join("codegen/smithy-build.json")).unwrap();
    let model = fs::read_to_string(&config.sources[0]).unwrap();
    let changed = edit(&model);
    assert_ne!(changed, model);
    config.sources[0] = project.join("registry.smithy");
    fs::write(&config.sources[0], changed).unwrap();
    config
}

#[test_case("{reference+}", "{reference}", "GetReference must use {reference+}"; "ordinary reference")]
#[test_case("/tags/{sha}", "/tags/{sha+}", "GetTag does not support greedy"; "greedy object id")]
#[test_case(r#"@httpHeader("Accept")"#, r#"@httpHeader("X-GitHub-Api-Version")
    version: String = "2022-11-28"
    @httpHeader("Accept")"#, "unsupported input binding: GetRepository$version"; "additional request header")]
#[test_case("structure GetObjectInput", r#"@smithplates.codegen.http#httpStaticHeader(name: "X-Extra", value: "1")
structure GetObjectInput"#, "unsupported static request header"; "static request header")]
#[test_case(r#" = "application/vnd.github+json""#, "", "string default for Accept"; "no header default")]
#[test_case("application/vnd.github.raw+json", " ", "string default for Accept"; "blank header default")]
#[test_case(r#"method: "GET""#, r#"method: "POST""#, "requires GET"; "wrong method")]
#[test_case(r#"uri: "/repos/{owner}/{repo}""#, r#"code: 201, uri: "/repos/{owner}/{repo}""#, "HTTP 200"; "wrong status")]
#[test_case("@httpPayload\n        body: Blob", "body: Blob", "GetBlob requires one required smithy.api#Blob"; "unbound blob")]
#[test_case("@required\n        @httpPayload", "@httpPayload", "GetBlob requires one required smithy.api#Blob"; "optional blob")]
#[test_case("body: Blob", "body: Document", "GetBlob requires one required smithy.api#Blob"; "blob as json")]
#[test_case("body: Document", "body: Blob", "GetRepository requires one required smithy.api#Document"; "json as blob")]
#[test_case("GetTree, GetBlob]", "GetTree]", "expected six registry operations"; "missing operation")]
fn unsupported_registry_binding(from: &str, to: &str, message: &str) {
    let project = tempfile::tempdir().unwrap();
    let config = edited(project.path(), |model| model.replace(from, to));
    let output = project.path().join("out");
    let error = generate(config, &output).unwrap_err().to_string();
    assert!(error.contains(message), "{error}");
    assert!(!output.join(PROJECTION).join(PROVIDER).exists());
}

#[test_case("", "Repository requires smithplates.codegen.http#httpService"; "marker moved to another service")]
#[test_case("@httpService\n", "requires exactly one selected service"; "second marked service")]
fn rejects_misdirected_registry_service(marker: &str, message: &str) {
    let project = tempfile::tempdir().unwrap();
    let config = edited(project.path(), |model| {
        let model = model.replace(
            "@httpService\nservice Repository",
            &format!("{marker}service Repository"),
        );
        format!("{model}{OTHER_SERVICE}")
    });
    let output = project.path().join("out");
    let error = generate(config, &output).unwrap_err().to_string();
    assert!(error.contains(message), "{error}");
    assert!(!output.join(PROJECTION).join(PROVIDER).exists());
}

#[test_case("tags", "repositories"; "repository tag")]
#[test_case("services", "Other"; "different service")]
fn rejects_registry_output_selector(key: &str, value: &str) {
    let project = tempfile::tempdir().unwrap();
    let mut config = edited(project.path(), |model| format!("{model}{OTHER_SERVICE}"));
    let projection = config.projections.get_mut(PROJECTION).unwrap();
    let settings = projection.plugins.get_mut(PROVIDER).unwrap();
    settings["rust"]["http"]["outputs"][0][key] = serde_json::json!([value]);
    let output = project.path().join("out");
    let error = generate(config, &output).unwrap_err().to_string();
    assert!(
        error.contains(&format!(
            "registry bindings do not support output {key} selectors"
        )),
        "{error}"
    );
    assert!(!output.join(PROJECTION).join(PROVIDER).exists());
}

#[test]
fn rejects_a_different_manifest() {
    let project = tempfile::tempdir().unwrap();
    let mut config = BuildConfig::load(&github().join("codegen/smithy-build.json")).unwrap();
    let projection = config.projections.get_mut(PROJECTION).unwrap();
    let settings = projection.plugins.get_mut(PROVIDER).unwrap();
    settings["rust"]["http"]["rootNamespace"] = "other".into();
    let error = generate(config, project.path()).unwrap_err().to_string();
    assert!(error.contains("unexpected registry bindings"), "{error}");
}

#[test_case(
    |model| model.replace("/git/commits/{sha}", "/git/changes/{sha}"),
    r#"
        let commit = get_commit(base, &GetObjectInput {
            owner: "team".into(), repo: "sdk".into(), sha: "abc".into(), accept: None,
        }).unwrap();
        assert_eq!(commit.url, "https://api.example.com/repos/team/sdk/git/changes/abc");
        assert_eq!(commit.payload, Payload::Document);
    "#; "commit route"
)]
#[test_case(
    |model| model.replace("application/vnd.github.raw+json", "application/octet-stream"),
    r#"
        let blob = get_blob(base, &GetBlobInput {
            owner: "team".into(), repo: "sdk".into(), sha: "abc".into(), accept: None,
        }).unwrap();
        assert_eq!(blob.headers, [("Accept", "application/octet-stream".to_owned())]);
        assert_eq!(blob.payload, Payload::Blob);
    "#; "blob media type"
)]
#[test_case(
    |model| model.replace("{reference+}", "{scope}/{reference+}").replace(
        "reference: String",
        "scope: String\n        @required @httpLabel reference: String",
    ),
    r#"
        let reference = get_reference(base, &GetReferenceInput {
            owner: "team".into(), repo: "sdk".into(), accept: None,
            scope: "a/b".into(), reference: "heads/A+B/C+D".into(),
        }).unwrap();
        assert_eq!(reference.url, "https://api.example.com/repos/team/sdk/git/ref/a%2Fb/heads/A%2BB/C%2BD");
    "#; "ordinary and greedy labels"
)]
fn edited_requests_compile_and_run_without_a_transport(edit: fn(&str) -> String, assertions: &str) {
    let project = tempfile::tempdir().unwrap();
    let config = edited(project.path(), edit);
    let generated = generate(config, &project.path().join("out")).unwrap();
    let probe = generated.with_file_name("probe.rs");
    let source = format!(
        r#"
        pub mod bindings;
        use bindings::*;

        fn main() {{
            let base = "https://api.example.com";
            {assertions}
        }}
    "#
    );
    fs::write(&probe, source).unwrap();
    let binary = project
        .path()
        .join(format!("probe{}", env::consts::EXE_SUFFIX));
    let status = Command::new("rustc")
        .args(["--edition", "2024", "-o"])
        .arg(&binary)
        .arg(probe)
        .status()
        .unwrap();
    assert!(status.success());
    assert!(Command::new(binary).status().unwrap().success());
}
