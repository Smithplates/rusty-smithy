use rusty_smithy_build::{ProjectionConfig, TransformConfig};
use serde_json::{Value, json};
use test_case::test_case;

use super::*;

const OTHER_SERVICE: &str =
    "\n@httpService\nservice Other { version: \"1\", operations: [GetCommit] }\n";

fn registry_config() -> BuildConfig {
    BuildConfig::load(&github().join("codegen/smithy-build.json")).unwrap()
}

fn projection(config: &mut BuildConfig) -> &mut ProjectionConfig {
    config.projections.get_mut(PROJECTION).unwrap()
}

fn settings(config: &mut BuildConfig) -> &mut Value {
    projection(config).plugins.get_mut(PROVIDER).unwrap()
}

fn edited(project: &Path, edit: impl FnOnce(&str) -> String) -> BuildConfig {
    let mut config = registry_config();
    let model = fs::read_to_string(&config.sources[0]).unwrap();
    let changed = edit(&model);
    assert_ne!(changed, model);
    config.sources[0] = project.join("registry.smithy");
    fs::write(&config.sources[0], changed).unwrap();
    config
}

fn assert_rejected_before_publication(config: BuildConfig, message: &str) {
    let output = tempfile::tempdir().unwrap();
    let error = generate(config, output.path()).unwrap_err().to_string();
    assert!(error.contains(message), "{error}");
    assert!(!output.path().join(PROJECTION).join(PROVIDER).exists());
}

#[test_case("{reference+}", "{reference}", "GetReference must use {reference+}"; "ordinary reference")]
#[test_case("/tags/{sha}", "/tags/{sha+}", "GetTag does not support greedy"; "greedy object id")]
#[test_case(r#"@httpHeader("Accept")"#, r#"@httpHeader("X-GitHub-Api-Version")
    version: String = "2022-11-28"
    @httpHeader("Accept")"#, "unsupported input binding: GetRepository$version"; "additional request header")]
#[test_case("structure GetObjectInput", r#"@smithplates.codegen.http#httpStaticHeader(name: "X-Extra", value: "1")
structure GetObjectInput"#, "unsupported static request header"; "static request header")]
#[test_case("structure JsonAccept", r#"@smithplates.codegen.http#httpStaticHeader(name: "X-Extra", value: "1")
structure JsonAccept"#, "unsupported static request header"; "flattened static request header")]
#[test_case(r#" = "application/vnd.github+json""#, "", "string default for Accept"; "no header default")]
#[test_case("application/vnd.github.raw+json", " ", "string default for Accept"; "blank header default")]
#[test_case(r#"method: "GET""#, r#"method: "POST""#, "requires GET"; "wrong method")]
#[test_case(r#"uri: "/repos/{owner}/{repo}""#, r#"code: 201, uri: "/repos/{owner}/{repo}""#, "HTTP 200"; "wrong status")]
#[test_case("@httpPayload\n        body: Blob", "body: Blob", "GetBlob requires one required smithy.api#Blob"; "unbound blob")]
#[test_case("@required\n        @httpPayload", "@httpPayload", "GetBlob requires one required smithy.api#Blob"; "optional blob")]
#[test_case("body: Blob", "body: Document", "GetBlob requires one required smithy.api#Blob"; "blob as json")]
#[test_case("body: Document", "body: Blob", "GetRepository requires one required smithy.api#Document"; "json as blob")]
#[test_case("GetTree, GetBlob]", "GetTree]", "expected six registry operations"; "missing operation")]
#[test_case("GetObjectInput", "GitObjectLookupInput", "GetTag requires input structure rusty.smithy.github#GetObjectInput"; "renamed object input")]
#[test_case("operation GetTree {\n    input: GetObjectInput",
    "operation GetTree {\n    input := with [JsonAccept, ObjectPath] {}",
    "GetTree requires input structure rusty.smithy.github#GetObjectInput"; "dedicated tree input")]
#[test_case("sha", "objectId", "unsupported input binding: GetTag$objectId"; "renamed sha label")]
#[test_case(r#"@httpHeader("Accept")"#, r#"@required @httpHeader("Accept")"#,
    "GetRepository requires optional Accept"; "required accept with default")]
fn unsupported_registry_binding(from: &str, to: &str, message: &str) {
    rejects_edited_registry_model(|model| model.replace(from, to), message);
}

#[test_case(
    |model: &str| model.replace("{reference+}", "{scope}/{reference+}").replace(
        "reference: String",
        "scope: String\n        @required @httpLabel reference: String",
    ),
    "unsupported input binding: GetReference$scope"; "additional reference label"
)]
#[test_case(
    |model: &str| model.replace("/{owner}", "/owner").replace(
        "    @required\n    @httpLabel\n    owner: String\n\n", "",
    ),
    "missing input binding: GetRepository$owner"; "removed owner member"
)]
fn rejects_edited_registry_model(edit: impl FnOnce(&str) -> String, message: &str) {
    let project = tempfile::tempdir().unwrap();
    assert_rejected_before_publication(edited(project.path(), edit), message);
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
    assert_rejected_before_publication(config, message);
}

#[test]
fn rejects_repository_resource_before_publication() {
    let project = tempfile::tempdir().unwrap();
    let mut config = edited(project.path(), |model| {
        format!("{model}{OTHER_SERVICE}")
            .replace(
                "service Repository {\n    version: \"1\"",
                "resource Repository {",
            )
            .replace("@httpService", "@Api")
            + "\n@trait structure Api {}\n"
    });
    // A renamed trait can mark a resource as well as a service.
    projection(&mut config).transforms.push(TransformConfig {
        name: "renameShapes".into(),
        args: json!({"renamed": {
            "smithplates.codegen.http#httpService": "smithplates.codegen.http#Unused",
            "rusty.smithy.github#Api": "smithplates.codegen.http#httpService"
        }}),
    });
    assert_rejected_before_publication(config, "Repository must be a service");
}

#[test_case("service Repository", "@mixin\nservice Repository", OTHER_SERVICE; "repository mixin leaves only get commit")]
#[test_case("structure GetObjectInput", r#"@mixin
@smithplates.codegen.http#httpStaticHeader(name: "X-Extra", value: "1")
structure Extra {}
structure GetObjectInput with [Extra]"#, ""; "inherited static request header")]
fn rejects_retained_mixins_before_publication(from: &str, to: &str, extra: &str) {
    let project = tempfile::tempdir().unwrap();
    let mut config = edited(project.path(), |model| {
        // Inline the ordinary inputs so the unflattened model still has all required bindings.
        let (service, _) = model.split_once("@mixin").unwrap();
        let (_, requests) = model.split_once("structure GetObjectInput").unwrap();
        let path = r#"
            @httpHeader("Accept") accept: String = "application/vnd.github+json"
            @required @httpLabel owner: String
            @required @httpLabel repo: String
        "#;
        let object = format!("{{{path}@required @httpLabel sha: String}}");
        format!("{service}structure GetObjectInput{requests}{extra}")
            .replace("with [JsonAccept, RepositoryPath] {", &format!("{{{path}"))
            .replace("with [JsonAccept, ObjectPath] {}", &object)
            .replace(
                "with [RawAccept, ObjectPath] {}",
                &object.replace("github+", "github.raw+"),
            )
            .replace(from, to)
    });
    projection(&mut config).transforms.clear();
    assert_rejected_before_publication(config, "flattenAndRemoveMixins");
}

#[test]
fn rejects_projected_mixin_references_without_declarations() {
    let model = json!({"shapes": {
        "example#Input": {"type": "structure", "mixins": [{"target": "example#Extra"}]}
    }});
    let error = contract::validate(&model).unwrap_err();
    assert!(error.contains("flattenAndRemoveMixins"), "{error}");
}

#[test_case("http", "tags", "repositories", "rust.http.outputs[0].tags"; "repository tag")]
#[test_case("http", "services", "Other", "rust.http.outputs[0].services"; "different service")]
#[test_case("HTTP", "tags", "repositories", "rust.HTTP"; "uppercase HTTP with repository tag")]
#[test_case("Http", "services", "Other", "rust.Http"; "mixed case Http with different service")]
fn rejects_registry_output_selector(feature: &str, key: &str, value: &str, setting: &str) {
    let project = tempfile::tempdir().unwrap();
    let mut config = edited(project.path(), |model| format!("{model}{OTHER_SERVICE}"));
    let rust = &mut settings(&mut config)["rust"];
    let mut http = rust.as_object_mut().unwrap().remove("http").unwrap();
    http["outputs"][0][key] = json!([value]);
    rust[feature] = http;
    assert_rejected_before_publication(config, &format!("unsupported registry setting {setting}"));
}

#[test_case("enableExternalTemplates", json!(true); "enable external templates")]
#[test_case("templateSourcesDirectory", json!("templates"); "external template sources")]
fn rejects_external_templates(key: &str, value: Value) {
    let mut config = registry_config();
    settings(&mut config)["rust"][key] = value;
    assert_rejected_before_publication(config, &format!("unsupported registry setting rust.{key}"));
}

#[test_case(json!({}); "default client")]
#[test_case(json!({"bindingsOnly": false}); "bindings disabled")]
#[test_case(json!({"bindingsOnly": true, "templateDirectory": "classpath:custom"}); "replacement templates")]
#[test_case(json!({"bindingsOnly": true, "additionalTemplatesDirectory": "classpath:extra"}); "additional templates")]
fn requires_builtin_bindings_client(client: Value) {
    let mut config = registry_config();
    settings(&mut config)["rust"]["http"]["client"] = client;
    assert_rejected_before_publication(config, "require the built-in rust.http.client");
}

#[test]
fn rejects_a_different_manifest() {
    let project = tempfile::tempdir().unwrap();
    let mut config = registry_config();
    settings(&mut config)["rust"]["http"]["rootNamespace"] = "other".into();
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
    |model| model.replace("/git/ref/{reference+}", "/git/refs/{reference+}"),
    r#"
        let repository = get_repository(base, &GetRepositoryInput {
            owner: "a/b".into(), repo: "sdk".into(), accept: None,
        }).unwrap();
        assert_eq!(repository.url, "https://api.example.com/repos/a%2Fb/sdk");
        let reference = get_reference(base, &GetReferenceInput {
            owner: "a/b".into(), repo: "sdk".into(), reference: "heads/A+B/C+D".into(),
            accept: None,
        }).unwrap();
        assert_eq!(reference.url, "https://api.example.com/repos/a%2Fb/sdk/git/refs/heads/A%2BB/C%2BD");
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
            let _ = (get_repository, get_reference, get_tag, get_commit, get_tree, get_blob);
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
