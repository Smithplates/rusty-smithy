//! In-process Smithplates generation through the public build API.

use std::{fs, path::Path};

use rusty_smithy_build::{BuildConfig, ProjectionValidation, SmithyBuild};
use rusty_smithy_smithplates::{Smithplates, import_traits};
use serde_json::json;
use tempfile::TempDir;
use test_case::test_case;

const CLIENT: &str = "src/example/catalog/client/items_client.py";
const INTERNAL: &str = "src/example/catalog/client/internal_client.py";
const SCHEMA: &str = "db/v1_initial_schema.sql";
const REPOSITORY: &str = "src/example/sqlite/item_repository_aiosqlite.py";

fn catalog(output: &Path, configure: impl FnOnce(&mut BuildConfig)) -> (SmithyBuild, TempDir) {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../rusty-smithy-smithplates/examples/catalog/smithy-build.json");
    let mut config = BuildConfig::load(&path).unwrap();
    config.output_directory = Some(output.to_owned());
    config.plugins.clear();
    configure(&mut config);
    with_smithplates(config)
}

fn with_smithplates(mut config: BuildConfig) -> (SmithyBuild, TempDir) {
    let traits = import_traits(&mut config).unwrap();
    let mut build = SmithyBuild::new(config);
    build
        .try_register_plugin("rusty-smithy-smithplates", Smithplates)
        .unwrap();
    (build, traits)
}

fn registry_client(edit: impl FnOnce(&str) -> String) -> String {
    let templates =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../rusty-smithy-build-github/codegen");
    let mut config = BuildConfig::load(&templates.join("smithy-build.json")).unwrap();
    let model = fs::read_to_string(&config.sources[0]).unwrap();
    let project = tempfile::tempdir().unwrap();
    config.sources[0] = project.path().join("registry.smithy");
    fs::write(&config.sources[0], edit(&model)).unwrap();
    config.output_directory = Some(project.path().join("out"));
    let settings = config.plugins.get_mut("smithplates").unwrap();
    settings["rust"]["http"]["client"]["templateDirectory"] = json!(templates);
    let (mut build, _traits) = with_smithplates(config);
    build.plugin = Some("smithplates".into());
    let result = build.build().unwrap();
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    let files = &result.artifacts["source"]["smithplates"];
    assert_eq!(files.len(), 1);
    fs::read_to_string(files.first().unwrap()).unwrap()
}

#[test_case("/git/commits/{sha}", "/git/changes/{sha}"; "commit route")]
#[test_case("application/vnd.github.raw+json", "application/octet-stream"; "blob media type")]
fn registry_request_follows_the_model(original: &str, changed: &str) {
    let source = registry_client(|model| model.replace(original, changed));
    assert!(source.contains(changed));
    assert!(!source.contains(original));
}

#[test_case("@httpPayload\n        body: Blob", "body: Blob",
    "GetBlob must bind a required Document or Blob with @httpPayload"; "unbound blob")]
#[test_case(r#"@httpHeader("Accept")"#, r#"@httpHeader("X-GitHub-Api-Version")
    version: String = "2022-11-28"
    @httpHeader("Accept")"#, "Unsupported input header: GetBlob$version"; "additional request header")]
#[test_case("{reference+}", "{reference}",
    "GetReference must use {reference+} as a greedy URI label"; "ordinary reference label")]
fn unsupported_registry_binding(from: &str, to: &str, message: &str) {
    let source = registry_client(|model| model.replace(from, to));
    assert!(
        source.contains(&format!("compile_error!(\"{message}\")")),
        "{source}"
    );
}

#[test]
fn mixed_registry_path_labels() {
    let source = registry_client(|model| {
        model
            .replace("{reference+}", "{scope}/{reference+}")
            .replace(
                "reference: String",
                "scope: String\n        @required @httpLabel reference: String",
            )
    });
    assert!(!source.contains("compile_error!"), "{source}");
    assert!(source.contains(r#".replace("{scope}", scope)"#), "{source}");
    assert!(source.contains(r#".replace("{reference+}","#), "{source}");
}

#[test]
fn aliases_publish_separate_manifests_for_the_projected_model() {
    let output = tempfile::tempdir().unwrap();
    let (build, _traits) = catalog(output.path(), |config| {
        config.projections.get_mut("source").unwrap().plugins =
            config.projections["public"].plugins.clone();
    });
    let result = build.build().unwrap();
    let public = output.path().join("public");
    let aliases = &result.artifacts["public"];
    assert_eq!(aliases.len(), 2);
    for (alias, files) in aliases {
        let root = public.join(alias);
        assert!(files.iter().all(|p| p.starts_with(&root) && p.is_file()));
    }
    let client = public.join("client");
    let storage = public.join("storage");
    assert!(aliases["client"].contains(&client.join(CLIENT)));
    assert!(aliases["storage"].contains(&storage.join(REPOSITORY)));
    assert!(aliases["storage"].contains(&storage.join(SCHEMA)));
    assert!(!client.join(SCHEMA).exists());
    assert!(!storage.join(CLIENT).exists());

    let client_code = fs::read_to_string(client.join(CLIENT)).unwrap();
    assert!(client_code.contains("from example.item import Item"));
    assert!(client.join("src/example/item.py").is_file());
    let bindings =
        fs::read_to_string(client.join("src/example/catalog/client/operation_bindings.py"))
            .unwrap();
    assert!(bindings.contains("from smithplates.codegen.http.bindings import"));
    assert!(
        client
            .join("src/smithplates/codegen/http/bindings.py")
            .is_file()
    );
    let repository = fs::read_to_string(storage.join(REPOSITORY)).unwrap();
    assert!(
        repository
            .contains("from example.item_repository_protocol import ItemRepositoryServiceProtocol")
    );
    assert!(
        storage
            .join("src/example/item_repository_protocol.py")
            .is_file()
    );

    let source = output.path().join("source");
    assert!(result.artifacts["source"]["client"].contains(&source.join("client").join(INTERNAL)));
    assert!(!client.join(INTERNAL).exists());
    let schema = fs::read_to_string(storage.join(SCHEMA)).unwrap();
    let original = fs::read_to_string(source.join("storage").join(SCHEMA)).unwrap();
    assert!(schema.contains("CREATE TABLE items"));
    assert!(original.contains("CREATE TABLE secrets"));
    assert!(!schema.contains("secrets"));
}

#[test]
fn invalid_projection_skips_both_aliases() {
    let output = tempfile::tempdir().unwrap();
    let (mut build, _traits) = catalog(output.path(), |_| {});
    build.projection = Some("public".into());
    build.register_projection_validator(|_, _| {
        Ok(ProjectionValidation {
            error: Some("rejected catalog".into()),
            ..ProjectionValidation::default()
        })
    });
    assert_eq!(
        build.build().unwrap_err(),
        "projection public: invalid projected model: rejected catalog"
    );
    assert!(!output.path().join("public/client").exists());
    assert!(!output.path().join("public/storage").exists());
}

#[cfg(unix)]
#[test_case(302, "DANGER"; "redirect blocks provider and stdin")]
#[test_case(204, "WARNING"; "body warning allows provider and stdin")]
#[test_case(200, ""; "later transform repairs redirect")]
fn final_http_response_code(code: u16, severity: &str) {
    use rusty_smithy_build::TransformConfig;

    let output = tempfile::tempdir().unwrap();
    let (mut build, _traits) = catalog(output.path(), |config| {
        let public = config.projections.get_mut("public").unwrap();
        public
            .transforms
            .extend([302, code].map(|status| TransformConfig {
                name: "status".into(),
                args: json!({"code":status}),
            }));
        drop(public.plugins.insert(
            "run::stdin".into(),
            json!({"command":["sh","-c","cat > model.json"]}),
        ));
        drop(public.plugins.insert("build-info".into(), json!({})));
    });
    build.projection = Some("public".into());
    build.register_transform("status", |ctx| {
        ctx.model["shapes"]["example#ReadItem"]["traits"]["smithy.api#http"]["code"] =
            ctx.settings["code"].clone();
        Ok(Vec::new())
    });
    let (_, warnings) = build.validate().unwrap();
    assert!(warnings.is_empty(), "{warnings:?}");
    let result = build.build();
    let root = output.path().join("public");
    let stdin = root.join("stdin/model.json");
    if severity == "DANGER" {
        let error = result.unwrap_err();
        assert!(
            error.contains("DANGER: HttpResponseCodeSemantics on example#ReadItem"),
            "{error}"
        );
        assert!(!root.join("client").exists());
        assert!(!root.join("stdin").exists());
    } else {
        let result = result.unwrap();
        assert_eq!(
            result.warnings.len(),
            usize::from(severity == "WARNING"),
            "{result:?}"
        );
        assert!(root.join("client").join(CLIENT).is_file());
        let ast: serde_json::Value = serde_json::from_slice(&fs::read(stdin).unwrap()).unwrap();
        assert_eq!(
            ast["shapes"]["example#ReadItem"]["traits"]["smithy.api#http"]["code"],
            code
        );
    }
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(root.join("build-info/smithy-build-info.json")).unwrap())
            .unwrap();
    let events = report["validationEvents"].as_array().unwrap();
    assert_eq!(
        events.len(),
        usize::from(!severity.is_empty()),
        "{events:?}"
    );
    if let Some(event) = events.first() {
        assert_eq!(event["id"], "HttpResponseCodeSemantics");
        assert_eq!(event["shapeId"], "example#ReadItem");
        assert_eq!(event["severity"], severity);
    }
}

#[test]
fn unmatched_service_warns_only_for_the_client() {
    let output = tempfile::tempdir().unwrap();
    let (build, _traits) = catalog(output.path(), |config| {
        let plugins = &mut config.projections.get_mut("public").unwrap().plugins;
        let client = plugins.get_mut("smithplates::client").unwrap();
        client["python"]["http"]["outputs"][0]["services"] = json!(["example#Missing"]);
    });
    let result = build.build().unwrap();
    let warning = "projection public: plugin smithplates::client: python.http.outputs[0]: \
                   no @httpService matches filter; available services: example#Catalog";
    assert!(result.warnings.iter().any(|w| w == warning), "{result:?}");
    assert!(result.artifacts["public"]["client"].is_empty());
    assert!(output.path().join("public/storage").join(SCHEMA).is_file());
}

#[test_case("missing", "settings"; "external templates disabled")]
#[test_case("classpath:missing", "generation"; "missing deck after planning migrations")]
fn failed_generation_reports_stage_without_publishing_storage(directory: &str, stage: &str) {
    let output = tempfile::tempdir().unwrap();
    let (build, _traits) = catalog(output.path(), |config| {
        let plugins = &mut config.projections.get_mut("public").unwrap().plugins;
        let storage = plugins.get_mut("smithplates::storage").unwrap();
        storage["python"]["sql"]["templateDirectory"] = directory.into();
    });
    let error = build.build().unwrap_err();
    let prefix = format!("projection public: plugin smithplates::storage: {stage}:");
    assert!(error.starts_with(&prefix), "{error}");
    assert!(!output.path().join("public/storage").exists());
    assert!(output.path().join("public/client").join(CLIENT).is_file());
}

#[test]
fn retries_a_failed_manifest_write_in_the_same_session() {
    let output = tempfile::tempdir().unwrap();
    let (mut build, _traits) = catalog(output.path(), |_| {});
    build.plugin = Some("client".into());
    let mut session = build.session();
    let client = output.path().join("public/client");
    fs::create_dir_all(&client).unwrap();
    let blocked = client.join("src");
    fs::write(&blocked, "occupied").unwrap();
    let error = session.build().unwrap_err();
    assert!(
        error.starts_with("projection public: plugin smithplates::client:"),
        "{error}"
    );
    assert!(error.contains(&blocked.display().to_string()), "{error}");
    assert_eq!(fs::read_to_string(&blocked).unwrap(), "occupied");

    fs::remove_file(blocked).unwrap();
    let result = session.build().unwrap();
    assert!(result.artifacts["public"]["client"].contains(&client.join(CLIENT)));
    assert!(client.join(CLIENT).is_file());
}
