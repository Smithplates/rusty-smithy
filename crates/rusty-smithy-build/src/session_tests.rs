//! Repeated validation and builds through a single configured session.

use std::cell::Cell;
use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};

use crate::{
    BuildConfig, BuildResult, PluginContext, ProjectionConfig, SmithyBuild, SmithyBuildPlugin,
    TransformConfig,
};
use serde_json::{Value, json};
use zip::{CompressionMethod, ZipWriter, write::SimpleFileOptions};

const ORIGINAL: &str = "$version: \"2.0\"\nnamespace example\nstring Original\n";
const IMPORTED: &str = "example#Imported";
const DOCUMENTATION: &str = "smithy.api#documentation";

fn config(root: &Path, source: PathBuf) -> BuildConfig {
    BuildConfig {
        sources: vec![source],
        output_directory: Some(root.join("out")),
        projections: [("source".into(), ProjectionConfig::default())].into(),
        plugins: [("model".into(), json!({}))].into(),
        ..BuildConfig::default()
    }
}

fn built_model(result: &BuildResult) -> Value {
    let artifact = result.artifacts["source"]["model"].first().unwrap();
    serde_json::from_slice(&fs::read(artifact).unwrap()).unwrap()
}

fn overwrite_same_size(path: &Path, contents: impl AsRef<[u8]>) {
    let contents = contents.as_ref();
    let before = fs::metadata(path).unwrap();
    assert_eq!(contents.len() as u64, before.len());
    let modified = before.modified().unwrap();
    let mut file = File::create(path).unwrap();
    file.write_all(contents).unwrap();
    file.set_modified(modified).unwrap();
    assert_eq!(file.metadata().unwrap().modified().unwrap(), modified);
}

#[test]
fn later_validators_preserve_prior_errors_and_report_their_events() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    fs::write(&source, ORIGINAL).unwrap();
    let mut settings = config(dir.path(), source);
    drop(settings.plugins.insert("build-info".into(), json!({})));
    let mut build = SmithyBuild::new(settings);
    build.register_projection_validator(|_, _| {
        Ok(crate::ProjectionValidation {
            events: vec![json!({"id":"first"})],
            error: Some("validation failed".into()),
        })
    });
    build.register_projection_validator(|_, _| {
        Ok(crate::ProjectionValidation {
            events: vec![json!({"id":"second"})],
            error: None,
        })
    });
    assert!(build.build().unwrap_err().contains("validation failed"));
    let root = dir.path().join("out/source");
    assert!(!root.join("model/model.json").exists());
    let info = fs::read(root.join("build-info/smithy-build-info.json")).unwrap();
    let report: Value = serde_json::from_slice(&info).unwrap();
    assert_eq!(
        report["validationEvents"],
        json!([{"id":"first"},{"id":"second"}])
    );
}

#[test_case::test_case(false; "dangling auth skips generation")]
#[test_case::test_case(true; "later transform repairs auth")]
fn validates_auth_after_all_transforms(repair: bool) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    fs::write(
        &source,
        r#"$version: "2.0"
namespace example
@trait(selector: "service") @authDefinition @internal
structure privateScheme {}
@trait(selector: "service") @authDefinition
structure publicScheme {}
@privateScheme @publicScheme @auth([privateScheme, publicScheme])
service Example { version: "1" }
"#,
    )
    .unwrap();
    let mut settings = config(dir.path(), source);
    drop(settings.plugins.insert("build-info".into(), json!({})));
    let transforms = &mut settings.projections.get_mut("source").unwrap().transforms;
    transforms.push(TransformConfig {
        name: "excludeShapesByTrait".into(),
        args: json!({"traits":["internal"]}),
    });
    if repair {
        transforms.push(TransformConfig {
            name: "excludeShapesBySelector".into(),
            args: json!({"selector":"blob"}),
        });
        transforms.push(TransformConfig {
            name: "excludeTraits".into(),
            args: json!({"traits":["auth"]}),
        });
    }
    let build = SmithyBuild::new(settings);
    assert!(build.validate().is_ok());
    let result = build.build();
    if repair {
        let model = built_model(&result.unwrap());
        assert!(model["shapes"].get("example#privateScheme").is_none());
        assert!(
            model["shapes"]["example#Example"]["traits"]
                .get("smithy.api#auth")
                .is_none()
        );
    } else {
        let error = result.unwrap_err();
        assert!(
            error.contains("AuthTrait") && error.contains("example#privateScheme"),
            "{error}"
        );
        let output = dir.path().join("out/source");
        assert!(!output.join("model/model.json").exists());
        let info = fs::read(output.join("build-info/smithy-build-info.json")).unwrap();
        let report: Value = serde_json::from_slice(&info).unwrap();
        assert!(
            report["validationEvents"][0]["message"]
                .as_str()
                .unwrap()
                .contains("AuthTrait")
        );
    }
}

#[test_case::test_case(false; "assembly warning")]
#[test_case::test_case(true; "provider supplies the same warning")]
fn reports_one_http_response_warning(provider: bool) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    fs::write(
        &source,
        r#"$version: "2"
namespace example
@http(method: "POST", uri: "/", code: 205)
operation Read { output := { data: String } }
"#,
    )
    .unwrap();
    let mut settings = config(dir.path(), source);
    drop(settings.plugins.insert("build-info".into(), json!({})));
    let mut build = SmithyBuild::new(settings);
    if provider {
        build.register_projection_validator(|_, _| {
            Ok(crate::ProjectionValidation {
                events: vec![
                    json!({"id":"HttpResponseCodeSemantics", "shapeId":"example#Read",
                "severity":"WARNING", "message":"provider detail"}),
                ],
                error: None,
            })
        });
    }
    let mut session = build.session();
    let (_, warnings) = session.validate().unwrap();
    assert_eq!(warnings.len(), 1);
    assert!(warnings[0].contains("WARNING: HttpResponseCodeSemantics on example#Read"));
    let result = session.build().unwrap();
    assert_eq!(result.warnings.len(), 1);
    let info = fs::read(
        dir.path()
            .join("out/source/build-info/smithy-build-info.json"),
    )
    .unwrap();
    let report: Value = serde_json::from_slice(&info).unwrap();
    let events = report["validationEvents"].as_array().unwrap();
    assert_eq!(events.len(), 1, "{events:?}");
    assert_eq!(events[0]["severity"], "WARNING");
    assert_eq!(events[0]["message"] == "provider detail", provider);
}

fn build_without_suppressions(root: &Path, source: PathBuf) -> SmithyBuild {
    let mut settings = config(root, source);
    settings
        .projections
        .get_mut("source")
        .unwrap()
        .transforms
        .push(TransformConfig {
            name: "excludeTraits".into(),
            args: json!({"traits":["suppress"]}),
        });
    SmithyBuild::new(settings)
}

#[test_case::test_case(true, "HttpResponseCodeSemantics", "POST", 302; "source rejects redirect")]
#[test_case::test_case(false, "HttpResponseCodeSemantics", "POST", 302; "projection exposes redirect")]
#[test_case::test_case(true, "HttpMethodSemantics.UnexpectedPayload", "GET", 200; "source rejects payload")]
#[test_case::test_case(false, "HttpMethodSemantics.UnexpectedPayload", "GET", 200; "projection exposes payload")]
fn blocks_http_danger(at_source: bool, id: &str, method: &str, code: u16) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    let suppress = if at_source {
        String::new()
    } else {
        format!(r#"@suppress(["{id}"])"#)
    };
    fs::write(
        &source,
        format!(
            r#"$version: "2"
namespace example
{suppress}
@http(method: "{method}", uri: "/", code: {code})
operation Read {{ input := {{ data: String }} }}
"#
        ),
    )
    .unwrap();
    let mut build = build_without_suppressions(dir.path(), source);
    build.register_projection_validator(|ast, _| {
        assert!(ast.contains("example#Read"));
        Ok(crate::ProjectionValidation::default())
    });
    let expected = format!("DANGER: {id} on example#Read");
    if at_source {
        assert!(build.validate().unwrap_err().contains(&expected));
    } else {
        let (_, warnings) = build.validate().unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
    }
    let error = build.build().unwrap_err();
    assert!(error.contains(&expected), "{error}");
    assert!(!dir.path().join("out/source/model/model.json").exists());
}

#[test_case::test_case("httpQuery", "HttpMethodSemantics.UnexpectedPayload", "example#Read",
    None; "query removal exposes document alongside response warning")]
#[test_case::test_case("httpQuery", "HttpMethodSemantics.UnexpectedPayload", "example#Read",
    Some("DANGER"); "provider reports the same payload")]
#[test_case::test_case("httpQuery", "HttpMethodSemantics.UnexpectedPayload", "example#Read",
    Some("WARNING"); "provider warning preserves payload danger")]
#[test_case::test_case("suppress", "HttpResponseCodeSemantics", "example#Redirect",
    None; "suppression removal exposes redirect alongside response warning")]
#[test_case::test_case("suppress", "HttpResponseCodeSemantics", "example#Redirect",
    Some("DANGER"); "provider reports the same redirect")]
#[test_case::test_case("suppress", "HttpResponseCodeSemantics", "example#Redirect",
    Some("WARNING"); "provider warning preserves redirect danger")]
fn projected_http_bindings(removed: &str, id: &str, target: &str, provider_severity: Option<&str>) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    fs::write(
        &source,
        r#"$version: "2"
namespace example
@readonly @http(method: "GET", uri: "/", code: 204)
operation Read {
    input := { @httpQuery("q") q: String }
    output := { data: String }
}
@suppress(["HttpResponseCodeSemantics"])
@http(method: "POST", uri: "/redirect", code: 302)
operation Redirect {}
"#,
    )
    .unwrap();
    let mut settings = config(dir.path(), source);
    drop(settings.plugins.insert("build-info".into(), json!({})));
    settings
        .projections
        .get_mut("source")
        .unwrap()
        .transforms
        .push(TransformConfig {
            name: "excludeTraits".into(),
            args: json!({"traits":[removed]}),
        });
    let mut build = SmithyBuild::new(settings);
    let expected_event = provider_severity.map(|severity| {
        json!({
            "id": id, "shapeId": target, "severity": severity, "message": "provider detail",
            "sourceLocation": {"filename": "model.smithy", "line": 3, "column": 1}
        })
    });
    if let Some(event) = expected_event.clone() {
        build.register_projection_validator(move |_, _| {
            Ok(crate::ProjectionValidation {
                events: vec![event.clone()],
                error: None,
            })
        });
    }
    let error = build.build().unwrap_err();
    assert!(
        error.contains(&format!("DANGER: {id} on {target}")),
        "{error}"
    );
    let root = dir.path().join("out/source");
    assert!(!root.join("model/model.json").exists());
    let info = fs::read(root.join("build-info/smithy-build-info.json")).unwrap();
    let report: Value = serde_json::from_slice(&info).unwrap();
    let events = report["validationEvents"].as_array().unwrap();
    if let Some(event) = expected_event {
        assert!(events.contains(&event), "{events:?}");
    }
    assert!(
        events.iter().any(|e| e["id"] == "HttpResponseCodeSemantics"
            && e["shapeId"] == "example#Read"
            && e["severity"] == "WARNING"),
        "{events:?}"
    );
    assert!(
        events
            .iter()
            .any(|e| e["id"] == id && e["shapeId"] == target && e["severity"] == "DANGER"),
        "{events:?}"
    );
    assert_eq!(
        events.len(),
        if provider_severity == Some("WARNING") {
            3
        } else {
            2
        },
        "{events:?}"
    );
}

#[test_case::test_case("smithy.api", true; "exact prelude namespace")]
#[test_case::test_case("smithy.api.something", false; "nested namespace")]
fn http_response_namespace(namespace: &str, filtered: bool) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    fs::write(
        &source,
        format!(
            r#"$version: "2"
namespace {namespace}
@http(method: "POST", uri: "/", code: 302) operation Read {{}}
@suppress(["HttpResponseCodeSemantics"])
@error("client") @httpError(500) structure Bad {{}}
"#
        ),
    )
    .unwrap();
    let build = build_without_suppressions(dir.path(), source);
    if filtered {
        let (_, warnings) = build.validate().unwrap();
        assert!(warnings.is_empty(), "{warnings:?}");
        let result = build.build().unwrap();
        assert!(result.warnings.is_empty(), "{:?}", result.warnings);
        let model = built_model(&result);
        let traits = &model["shapes"]["smithy.api#Bad"]["traits"];
        assert_eq!(traits["smithy.api#httpError"], 500);
        assert!(traits.get("smithy.api#suppress").is_none());
    } else {
        assert!(
            build
                .validate()
                .unwrap_err()
                .contains("HttpResponseCodeSemantics on smithy.api.something#Read")
        );
    }
}

#[test_case::test_case(|_| {}, "union example#Bad", true; "empty union leaves redirect and payload visible")]
#[test_case::test_case(|m| m["shapes"]["example#Z"] = json!({
    "type":"map", "key":{"target":"smithy.api#Integer"}, "value":{"target":"smithy.api#String"}
}), "union example#Bad", false; "later invalid map key")]
#[test_case::test_case(|m| m["shapes"]["example#Read"]["traits"]["smithy.api#http"]["code"] = json!(99),
    "union example#Bad", false; "later invalid http code")]
#[test_case::test_case(|m| {
    m["shapes"]["example#Bad"] = json!({"type":"string"});
    m["shapes"]["example#Read"]["traits"]["smithy.api#http"]["uri"] = json!("foo");
}, "$.uri", false; "malformed uri blocks generation")]
#[test_case::test_case(|m| m["metadata"]["suppressions"] = json!([{"id":"Other","namespace":"*","reason":false}]),
    "union example#Bad", false; "malformed event rule")]
#[test_case::test_case(|m| m["shapes"]["example#Read"]["output"]["target"] = json!("smithy.api#String"),
    "invalid operation output", false; "invalid operation binding")]
#[test_case::test_case(|m| {
    m["shapes"]["other#Hidden"] = json!({"type":"string","traits":{"smithy.api#private":{}}});
    m["shapes"]["example#Bad"] = json!({"type":"structure","members":{"item":{"target":"other#Hidden"}}});
}, "private shape other#Hidden", true; "private member leaves redirect visible")]
#[test_case::test_case(|m| {
    m["shapes"]["example#Bad"] = json!({"type":"structure","members":{"item":{"target":"other#Missing"}}});
}, "unknown target other#Missing", false; "missing member blocks redirect")]
#[test_case::test_case(|m| {
    m["shapes"]["other#Hidden"] = json!({"type":"structure","traits":{"smithy.api#private":{}}});
    m["shapes"]["example#Read"]["output"]["target"] = json!("other#Hidden");
}, "private shape other#Hidden", true; "private output leaves redirect visible")]
#[test_case::test_case(|m| m["shapes"]["example#Bad"] = json!({
    "type":"resource", "read":{"target":"example#Read"}
}), "invalid read target", true; "missing lifecycle trait")]
#[test_case::test_case(|m| m["shapes"]["example#Bad"] = json!({
    "type":"resource", "identifiers":{"id":{"target":"smithy.api#String"}}, "operations":[{"target":"example#Read"}]
}), "invalid operations target", true; "missing identifier binding")]
#[test_case::test_case(|m| m["shapes"]["example#Bad"] = json!({
    "type":"resource", "read":{"target":"smithy.api#String"}
}), "invalid read target", false; "invalid lifecycle target")]
#[test_case::test_case(|m| m["shapes"]["example#Bad"] = json!({
    "type":"map", "key":{"target":"smithy.api#Unit"}, "value":{"target":"smithy.api#String"}
}), "only union members", false; "unit map key")]
#[test_case::test_case(|m| m["shapes"]["example#Bad"] = json!({
    "type":"structure", "members":{"key":{"target":"smithy.api#Unit"}}
}), "only union members", true; "unit structure member named key")]
#[test_case::test_case(|m| {
    m["shapes"]["other#Hidden"] = json!({"type":"integer","traits":{"smithy.api#private":{}}});
    m["shapes"]["example#Bad"] = json!({"type":"map","key":{"target":"other#Hidden"},"value":{"target":"smithy.api#String"}});
}, "private shape other#Hidden", false; "private integer key")]
#[test_case::test_case(|m| {
    m["shapes"]["other#Hidden"] = json!({"type":"integer","traits":{"smithy.api#private":{}}});
    m["shapes"]["example#Bad"] = json!({"type":"service","operations":[{"target":"other#Hidden"}]});
}, "invalid operations target", false; "private nonoperation")]
#[test_case::test_case(|m| {
    m["shapes"]["example#In"] = json!({"type":"structure","traits":{"smithy.api#input":{}}});
    m["shapes"]["example#Read"]["output"]["target"] = json!("example#In");
}, "invalid operation output", true; "input as output")]
#[test_case::test_case(|m| {
    m["shapes"]["example#Out"] = json!({"type":"structure","traits":{"smithy.api#output":{}}});
    m["shapes"]["example#Bad"] = json!({"type":"structure","members":{"item":{"target":"example#Out"}}});
}, "invalid member target", true; "output as member")]
#[test_case::test_case(|m| {
    m["shapes"]["example#In"] = json!({"type":"structure","traits":{"smithy.api#input":{}}});
    m["shapes"]["example#Bad"] = json!({"type":"structure","members":{"item":{
        "target":"example#In","traits":{"smithy.api#httpHeader":"X"}
    }}});
}, "invalid member target", false; "dedicated input fails header selector")]
#[test_case::test_case(|m| {
    m["shapes"]["example#In"] = json!({"type":"structure","traits":{"smithy.api#input":{}}});
    m["shapes"]["example#Bad"] = json!({"type":"map","key":{"target":"example#In"},"value":{"target":"example#In"}});
}, "invalid member target", false; "dedicated map key")]
#[test_case::test_case(|m| m["shapes"]["example#Bad"] = json!({
    "type":"resource","properties":{"value":{"target":"smithy.api#Unit"}}
}), "invalid properties target", true; "unit property")]
#[test_case::test_case(|m| {
    m["shapes"]["example#In"] = json!({"type":"structure","traits":{"smithy.api#input":{}}});
    m["shapes"]["example#Bad"] = json!({"type":"resource","properties":{"value":{"target":"example#In"}}});
}, "invalid properties target", true; "input property")]
#[test_case::test_case(|m| m["shapes"]["example#Bad"] = json!({
    "type":"resource","identifiers":{"id":{"target":"smithy.api#Unit"}}
}), "invalid identifiers target", false; "unit identifier")]
#[test_case::test_case(|m| m["shapes"]["example#Bad"] = json!({
    "type":"structure","members":{"item":{"target":"smithy.api#Identifier"}}
}), "unknown target smithy.api#Identifier", true; "private prelude member")]
#[test_case::test_case(|m| {
    m["shapes"]["example#Bad"] = json!({"type":"list","member":{"target":"smithy.api#TraitDiffRule"}});
    m["shapes"]["example#M"] = json!({"type":"map","key":{"target":"smithy.api#TraitDiffRule"},"value":{"target":"smithy.api#String"}});
}, "unknown target smithy.api#TraitDiffRule", false; "private prelude key after ordinary member")]
#[test_case::test_case(|m| m["shapes"]["example#Read"]["input"]["target"] = json!("smithy.api#TraitDiffRule"),
    "unknown target smithy.api#TraitDiffRule", true; "private prelude input")]
#[test_case::test_case(|m| {
    let op = &mut m["shapes"]["example#Read"];
    op["output"]["target"] = json!("smithy.api#TraitDiffRule");
    op["traits"]["smithy.api#http"]["code"] = json!(205);
    m["metadata"]["severityOverrides"] = json!([{"id":"HttpResponseCodeSemantics","namespace":"example","severity":"DANGER"}]);
}, "unknown target smithy.api#TraitDiffRule", true; "escalated private prelude body")]
#[test_case::test_case(|m| m["shapes"]["example#Read"]["input"]["target"] = json!("smithy.api#Identifier"),
    "unknown target smithy.api#Identifier", false; "private prelude string input")]
#[test_case::test_case(|m| m["shapes"]["example#Bad"] = json!({
    "type":"resource","identifiers":{"id":{"target":"smithy.api#Identifier"}}
}), "unknown target smithy.api#Identifier", true; "private prelude identifier")]
#[test_case::test_case(|m| m["shapes"]["example#Bad"] = json!({
    "type":"resource","properties":{"value":{"target":"smithy.api#TraitDiffRule"}}
}), "unknown target smithy.api#TraitDiffRule", true; "private prelude property")]
fn projected_http_bindings_after_error(
    extra: fn(&mut Value),
    expected: &str,
    has_http_findings: bool,
) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    fs::write(
        &source,
        r#"$version: "2"
namespace example
@http(method: "POST", uri: "/") operation Read { input := { data: String } }
"#,
    )
    .unwrap();
    let mut settings = config(dir.path(), source);
    drop(settings.plugins.insert("build-info".into(), json!({})));
    settings
        .projections
        .get_mut("source")
        .unwrap()
        .transforms
        .push(TransformConfig {
            name: "redirect".into(),
            args: json!({}),
        });
    let mut build = SmithyBuild::new(settings);
    build.register_transform("redirect", move |ctx| {
        ctx.model["shapes"]["example#Bad"] = json!({"type":"union","members":{}});
        let http = &mut ctx.model["shapes"]["example#Read"]["traits"]["smithy.api#http"];
        http["code"] = json!(302);
        http["method"] = json!("GET");
        extra(ctx.model);
        Ok(Vec::new())
    });
    let error = build.build().unwrap_err();
    assert!(error.contains(expected), "{error}");
    let root = dir.path().join("out/source");
    assert!(!root.join("model/model.json").exists());
    let info = fs::read(root.join("build-info/smithy-build-info.json")).unwrap();
    let report: Value = serde_json::from_slice(&info).unwrap();
    let events = report["validationEvents"].as_array().unwrap();
    assert_eq!(events[0]["severity"], "ERROR");
    assert_eq!(
        events.len(),
        if has_http_findings { 3 } else { 1 },
        "{events:?}"
    );
    if has_http_findings {
        assert_eq!(events[1]["id"], "HttpResponseCodeSemantics");
        assert_eq!(events[1]["severity"], "DANGER");
        assert_eq!(events[1]["shapeId"], "example#Read");
        assert_eq!(events[2]["id"], "HttpMethodSemantics.UnexpectedPayload");
        assert_eq!(events[2]["severity"], "DANGER");
        assert_eq!(events[2]["shapeId"], "example#Read");
    }
}

#[test_case::test_case("suppressions", "reason", json!(false); "invalid reason")]
#[test_case::test_case("severityOverrides", "severity", json!("NOTE"); "invalid severity despite suppression")]
fn malformed_projected_rule_blocks_generation(
    key: &'static str,
    field: &'static str,
    value: Value,
) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    fs::write(
        &source,
        r#"$version: "2"
metadata suppressions = [{id: "HttpResponseCodeSemantics", namespace: "*"}]
namespace example
@http(method: "POST", uri: "/", code: 302) operation Read {}
"#,
    )
    .unwrap();
    let mut settings = config(dir.path(), source);
    drop(settings.plugins.insert("build-info".into(), json!({})));
    settings
        .projections
        .get_mut("source")
        .unwrap()
        .transforms
        .push(TransformConfig {
            name: "breakRule".into(),
            args: json!({}),
        });
    let mut build = SmithyBuild::new(settings);
    build.register_transform("breakRule", move |ctx| {
        let mut rule = ctx.model["metadata"]["suppressions"][0].clone();
        rule[field] = value.clone();
        ctx.model["metadata"][key] = json!([rule]);
        Ok(Vec::new())
    });
    assert!(build.validate().is_ok());
    let error = build.build().unwrap_err();
    assert!(error.contains(key) && error.contains(field), "{error}");
    let root = dir.path().join("out/source");
    assert!(!root.join("model/model.json").exists());
    let info = fs::read(root.join("build-info/smithy-build-info.json")).unwrap();
    let report: Value = serde_json::from_slice(&info).unwrap();
    assert_eq!(report["validationEvents"][0]["severity"], "ERROR");
}

#[test]
fn reloads_same_size_source_edits_and_recovers_from_parse_errors() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    fs::write(&source, ORIGINAL).unwrap();
    let build = SmithyBuild::new(config(dir.path(), source.clone()));
    let mut session = build.session();

    let initial = built_model(&session.build().unwrap());
    assert_eq!(initial["shapes"]["example#Original"]["type"], "string");

    overwrite_same_size(&source, ORIGINAL.replace("Original", "Replaced"));
    let changed = built_model(&session.build().unwrap());
    assert_eq!(changed["shapes"]["example#Replaced"]["type"], "string");
    assert!(changed["shapes"].get("example#Original").is_none());

    overwrite_same_size(&source, ORIGINAL.replace("Original", "?eplaced"));
    let error = session.validate().unwrap_err();
    assert!(error.contains("model.smithy"), "{error}");
    let error = session.build().unwrap_err();
    assert!(error.contains("model.smithy"), "{error}");

    overwrite_same_size(&source, ORIGINAL.replace("Original", "Repaired"));
    let (model, warnings) = session.validate().unwrap();
    assert!(model.shapes.contains_key("example#Repaired"));
    assert!(!model.shapes.contains_key("example#Replaced"));
    assert!(warnings.is_empty(), "{warnings:?}");
    let repaired = built_model(&session.build().unwrap());
    assert_eq!(repaired["shapes"]["example#Repaired"]["type"], "string");
}

#[test]
fn detects_appended_and_truncated_imports_and_rechecks_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    let import = dir.path().join("import.smithy");
    fs::write(&source, ORIGINAL).unwrap();
    let header = "$version: \"2.0\"\nnamespace example\n";
    fs::write(&import, header).unwrap();
    let mut config = config(dir.path(), source);
    config.imports.push(import.clone());
    let build = SmithyBuild::new(config);
    let mut session = build.session();
    assert!(!session.validate().unwrap().0.shapes.contains_key(IMPORTED));
    fs::write(&import, format!("{header}string Imported\n")).unwrap();
    assert!(session.validate().unwrap().0.shapes.contains_key(IMPORTED));
    fs::write(&import, header).unwrap();
    assert!(!session.validate().unwrap().0.shapes.contains_key(IMPORTED));
    fs::write(&import, [header.as_bytes(), &[0xff]].concat()).unwrap();
    assert_eq!(
        session.validate().unwrap_err(),
        build.validate().unwrap_err()
    );
}

#[test]
fn rediscovers_added_and_deleted_sources() {
    let dir = tempfile::tempdir().unwrap();
    let sources = dir.path().join("model");
    fs::create_dir(&sources).unwrap();
    fs::write(sources.join("original.smithy"), ORIGINAL).unwrap();
    let nested = sources.join("nested");
    let extra = nested.join("extra.smithy");
    let build = SmithyBuild::new(config(dir.path(), sources));
    let mut session = build.session();

    let initial = built_model(&session.build().unwrap());
    assert!(initial["shapes"].get("example#Extra").is_none());

    fs::create_dir(&nested).unwrap();
    fs::write(&extra, ORIGINAL.replace("Original", "Extra")).unwrap();
    let added = built_model(&session.build().unwrap());
    assert_eq!(added["shapes"]["example#Extra"]["type"], "string");

    fs::remove_file(extra).unwrap();
    let deleted = built_model(&session.build().unwrap());
    assert!(deleted["shapes"].get("example#Extra").is_none());
    assert_eq!(deleted["shapes"]["example#Original"]["type"], "string");
}

fn model_jar(resource: &str) -> Vec<u8> {
    let mut jar = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Stored);
    jar.start_file("META-INF/smithy/manifest", options).unwrap();
    jar.write_all(b"model.smithy\n").unwrap();
    jar.start_file("META-INF/smithy/model.smithy", options)
        .unwrap();
    jar.write_all(resource.as_bytes()).unwrap();
    jar.finish().unwrap().into_inner()
}

#[test]
fn reloads_changed_jar_resources() {
    let dir = tempfile::tempdir().unwrap();
    let jar = dir.path().join("dependency.jar");
    fs::write(&jar, model_jar(ORIGINAL)).unwrap();
    let source = dir.path().join("model.smithy");
    fs::write(&source, ORIGINAL.replace("Original", "Local")).unwrap();
    let mut config = config(dir.path(), source);
    config.imports.push(jar.clone());
    let build = SmithyBuild::new(config);
    let mut session = build.session();

    let initial = built_model(&session.build().unwrap());
    assert_eq!(initial["shapes"]["example#Original"]["type"], "string");

    overwrite_same_size(&jar, model_jar(&ORIGINAL.replace("Original", "Replaced")));
    let changed = built_model(&session.build().unwrap());
    assert_eq!(changed["shapes"]["example#Replaced"]["type"], "string");
    assert!(changed["shapes"].get("example#Original").is_none());
}

#[cfg(unix)]
#[test_case::test_case(r#"[true, 42, 1.200, 123456789012345678901234567890, {}, [], "é\"\\{}"]"#; "nested literals and escapes")]
#[test_case::test_case("[-0, 2E3, 1e-2]"; "signed zero and exponents")]
fn plugin_formats_match_value_round_trip(node: &str) {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    fs::write(
        &source,
        ORIGINAL.replace("namespace", &format!("metadata m = {node}\nnamespace")),
    )
    .unwrap();
    let mut config = config(dir.path(), source);
    drop(config.plugins.insert(
        "run::compact".into(),
        json!({"command":["sh","-c","cat > input"]}),
    ));
    let build = SmithyBuild::new(config);
    let (model, _) = build.validate().unwrap();
    let raw = rusty_smithy_serialization::to_json_ast(&model).unwrap();
    let ast: Value = serde_json::from_str(&raw).unwrap();
    let result = build.session().build().unwrap();
    let pretty = result.artifacts["source"]["model"].first().unwrap();
    assert_eq!(fs::read_to_string(pretty).unwrap(), format!("{ast:#}\n"));
    let compact = dir.path().join("out/source/compact/input");
    assert_eq!(fs::read_to_string(compact).unwrap(), ast.to_string());
}

#[cfg(unix)]
#[test_case::test_case(false, false; "source")]
#[test_case::test_case(false, true; "source with prelude")]
#[test_case::test_case(true, false; "no op transform")]
fn plugin_formats_preserve_literal_private_number_key(transform: bool, include_prelude: bool) {
    use std::collections::BTreeMap;

    #[derive(serde::Deserialize)]
    struct Output {
        metadata: BTreeMap<String, Vec<BTreeMap<String, String>>>,
    }

    const KEY: &str = "$serde_json::private::Number";
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    fs::write(
        &source,
        ORIGINAL.replace(
            "namespace",
            &format!("metadata m = [{{\"{KEY}\": \"123\"}}]\nnamespace"),
        ),
    )
    .unwrap();
    let mut config = config(dir.path(), source);
    config.plugins = [
        (
            "model".into(),
            json!({"includePreludeShapes":include_prelude}),
        ),
        (
            "run::compact".into(),
            json!({"command":["sh","-c","cat > input"],"sendPrelude":include_prelude}),
        ),
    ]
    .into();
    let projection = if transform {
        drop(config.projections.insert(
            "transformed".into(),
            ProjectionConfig {
                transforms: vec![TransformConfig {
                    name: "noop".into(),
                    args: json!({}),
                }],
                ..ProjectionConfig::default()
            },
        ));
        "transformed"
    } else {
        "source"
    };
    let mut build = SmithyBuild::new(config);
    build.projection = Some(projection.into());
    build.register_transform("noop", |ctx| {
        assert_eq!(ctx.model["metadata"]["m"][0][KEY], "123");
        Ok(Vec::new())
    });

    let result = build.session().build().unwrap();
    let pretty = result.artifacts[projection]["model"].first().unwrap();
    let compact = dir
        .path()
        .join("out")
        .join(projection)
        .join("compact/input");
    let read = |path: &Path| {
        let output: Output = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        output.metadata
    };
    let expected = [("m".into(), vec![[(KEY.into(), "123".into())].into()])].into();
    assert_eq!(read(pretty), expected);
    assert_eq!(read(&compact), expected);
}

#[test]
fn build_info_matches_json_classification_for_mixed_members() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    let text = r#"$version: "2.0"
namespace example
@trait structure marker {}
@mixin structure Base { @required name: String }
structure Input with [Base] {}
apply Input$name @marker
operation Find { input: Input }
service Search { version: "1", operations: [Find] }
"#;
    let mut config = config(dir.path(), source.clone());
    config.plugins = [("build-info".into(), json!({}))].into();
    let build = SmithyBuild::new(config);
    let report = |text: &str| {
        fs::write(&source, text).unwrap();
        let result = build.build().unwrap();
        let file = result.artifacts["source"]["build-info"].first().unwrap();
        serde_json::from_slice::<Value>(&fs::read(file).unwrap()).unwrap()
    };
    let direct = report(text);
    let mut parsed = report(&text.replace("namespace", "metadata force = true\nnamespace"));
    assert_eq!(parsed["metadata"]["force"], true);
    parsed["metadata"] = json!({});
    assert_eq!(direct, parsed);
    assert!(
        direct["traitNames"]
            .as_array()
            .unwrap()
            .contains(&json!("example#marker"))
    );
}

#[cfg(unix)]
#[test]
fn session_formats_match_fresh_outputs_after_an_edit() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    let mut config = config(dir.path(), source.clone());
    config.plugins.extend([
        ("model::full".into(), json!({"includePreludeShapes":true})),
        (
            "run::compact".into(),
            json!({"command":["sh","-c","cat > input"]}),
        ),
        (
            "run::all".into(),
            json!({"command":["sh","-c","cat > input"],"sendPrelude":true}),
        ),
        ("build-info".into(), json!({})),
    ]);
    drop(
        config
            .projections
            .insert("copy".into(), ProjectionConfig::default()),
    );
    let build = SmithyBuild::new(config);
    let mut session = build.session();
    let output = dir.path().join("out");
    let collect = || {
        let files = [
            "source/model/model.json",
            "source/full/model.json",
            "source/compact/input",
            "source/all/input",
            "source/build-info/smithy-build-info.json",
            "copy/build-info/smithy-build-info.json",
        ]
        .map(|path| fs::read(output.join(path)).unwrap());
        fs::remove_dir_all(&output).unwrap();
        files
    };
    let mut compare = |number: &str| {
        let text = ORIGINAL.replace("namespace", &format!("metadata n = {number}\nnamespace"));
        fs::write(&source, text).unwrap();
        let fresh = build.build().unwrap();
        let expected = collect();
        assert_eq!(session.build().unwrap().artifacts, fresh.artifacts);
        assert_eq!(collect(), expected);
        assert_eq!(session.build().unwrap().artifacts, fresh.artifacts);
        assert_eq!(collect(), expected);
    };
    compare("1E3");
    compare("2E3");
}

#[derive(Default)]
struct RecordProjection {
    calls: Cell<u32>,
}

impl SmithyBuildPlugin for RecordProjection {
    fn name(&self) -> &'static str {
        "record"
    }

    fn execute(&self, ctx: &mut PluginContext<'_>) -> Result<(), String> {
        let call = self.calls.get() + 1;
        self.calls.set(call);
        let ast = ctx.projected_document()?;
        assert!(ctx.projected.json.get().is_none());
        let documentation = ast["shapes"][IMPORTED]["traits"][DOCUMENTATION]
            .as_str()
            .ok_or("missing transformed documentation")?;
        ctx.manifest
            .write("record.txt", format!("{documentation} / plugin {call}"))
    }
}

#[test]
fn reruns_custom_steps_with_unchanged_projection_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("model.smithy");
    fs::write(&source, ORIGINAL).unwrap();
    let import = dir.path().join("projection.smithy");
    let imported =
        "$version: \"2.0\"\nnamespace example\n@documentation(\"first\")\nstring Imported\n";
    fs::write(&import, imported).unwrap();
    let mut config = config(dir.path(), source);
    config.plugins.clear();
    drop(config.projections.insert(
        "generated".into(),
        ProjectionConfig {
            imports: vec![import.clone()],
            transforms: vec![TransformConfig {
                name: "annotate".into(),
                args: json!({}),
            }],
            plugins: [("record".into(), json!({}))].into(),
            ..ProjectionConfig::default()
        },
    ));
    let mut build = SmithyBuild::new(config);
    build.projection = Some("generated".into());
    build.register_plugin(RecordProjection::default());
    let calls = Cell::new(0);
    build.register_transform("annotate", move |ctx| {
        let call = calls.get() + 1;
        calls.set(call);
        let documentation = &mut ctx.model["shapes"][IMPORTED]["traits"][DOCUMENTATION];
        let original = documentation.as_str().ok_or("missing projection import")?;
        *documentation = json!(format!("{original} / transform {call}"));
        Ok(Vec::new())
    });
    let mut session = build.session();
    let recorded = |result: &BuildResult| {
        let path = result.artifacts["generated"]["record"].first().unwrap();
        fs::read_to_string(path).unwrap()
    };

    let (base, _) = session.validate().unwrap();
    assert!(!base.shapes.contains_key(IMPORTED));
    assert_eq!(
        recorded(&session.build().unwrap()),
        "first / transform 1 / plugin 1"
    );
    assert_eq!(
        recorded(&session.build().unwrap()),
        "first / transform 2 / plugin 2"
    );

    overwrite_same_size(&import, imported.replace("first", "third"));
    assert_eq!(
        recorded(&session.build().unwrap()),
        "third / transform 3 / plugin 3"
    );
}
