//! Compare actual serialized definitions, not an unordered subset of names.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rusty_smithy_ast::StatementKind;
use rusty_smithy_interpreter::{
    DiagnosticKind, Model, ResolvedShape, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use serde_json::Value;
use test_case::test_case;

const FIXTURES: &str = "fixtures/assembly";
const EXPECTED: &str = include_str!("../../fixtures/assembly/expected/model.json");
const TRAITS: &str = include_str!("../../fixtures/assembly/traits/model.json");
const OPERATIONS: &str = include_str!("../../fixtures/operations/model.json");
const DEFAULTS: &str = include_str!("../../fixtures/defaults/expected/model.json");
const ENTITIES: &str = include_str!("../../fixtures/entities/model.json");
const ENTITY_MIXINS: &str = "fixtures/entities/mixins";
const DIAMOND: &str = include_str!("../../fixtures/mixins/expected/model.json");
const MIXED: &str = include_str!("../../fixtures/compatibility/model.json");
const BINDINGS: &str = include_str!("../../fixtures/bindings/expected/model.json");
const COMPOSITION: &str = include_str!("../../fixtures/bindings/composition.smithy");
const COMPOSED: &str = "fixtures/bindings/composed";
const DIAGNOSTIC: &str = include_str!("../../fixtures/assembly/rejected/diagnostic.txt");
type Files = Vec<(String, String)>;

fn inputs() -> [Files; 2] {
    let files: Files = ["weather.smithy", "types.smithy"]
        .map(|name| {
            (
                name.to_owned(),
                fs::read_to_string(Path::new(FIXTURES).join(name)).unwrap(),
            )
        })
        .into();
    [files.clone(), files.into_iter().rev().collect()]
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    Input,
    Rust,
    Java,
}

const RUST_HEADER: &str = "$version: \"2.0\"\n";
const JAVA_HEADER: &str = "$version: \"2.1\"\n";

fn load_idl(files: &Files, origin: Origin) -> Model {
    let documents: Vec<_> =
        files
            .iter()
            .map(|(name, source)| {
                // Pinned Java always writes 2.1. Only this known 2.0 fixture is adapted.
                let compatible;
                let source = match origin {
                    Origin::Input => source,
                    Origin::Rust => {
                        assert!(
                            source.starts_with(RUST_HEADER),
                            "expected Rust 2.0 header in {name}"
                        );
                        source
                    }
                    Origin::Java => {
                        let body = source
                            .strip_prefix(JAVA_HEADER)
                            .expect("expected Java 2.1 header");
                        compatible = format!("{RUST_HEADER}{body}");
                        &compatible
                    }
                };
                let document = parse_document(source).unwrap();
                if origin != Origin::Input {
                    let names = document
                        .statements
                        .iter()
                        .filter_map(|statement| match &statement.kind {
                            StatementKind::Shape(shape) => {
                                let definition = shape.annotations.traits.iter().any(|t| {
                                    matches!(t.id.value.as_str(), "trait" | "smithy.api#trait")
                                });
                                Some((
                                    origin == Origin::Java && !definition,
                                    shape.name.value.to_ascii_lowercase(),
                                    &shape.name.value,
                                ))
                            }
                            _ => None,
                        });
                    assert!(names.is_sorted(), "out-of-order definitions in {name}");
                    let keys = document
                        .statements
                        .iter()
                        .filter_map(|statement| match &statement.kind {
                            StatementKind::Metadata { key, .. } => {
                                Some(key.value.encode_utf16().collect::<Vec<_>>())
                            }
                            _ => None,
                        });
                    assert!(keys.is_sorted(), "out-of-order metadata in {name}");
                }
                (name.as_str(), document)
            })
            .collect();
    let sources: Vec<_> = documents
        .iter()
        .map(|(name, document)| (*name, document))
        .collect();
    assemble(&sources).unwrap()
}

#[derive(Debug, PartialEq, Eq)]
struct Output {
    origin: Origin,
    json: String,
    idl: Files,
}

impl Output {
    fn from_model(model: &Model) -> Self {
        Self {
            origin: Origin::Rust,
            json: to_json_ast(model).unwrap(),
            idl: to_idl(model).unwrap().into_iter().collect(),
        }
    }

    fn read(directory: &Path) -> Self {
        let mut idl: Files = fs::read_dir(directory.join("idl"))
            .unwrap()
            .map(|entry| {
                let path = entry.unwrap().path();
                (
                    path.file_name().unwrap().to_str().unwrap().to_owned(),
                    fs::read_to_string(path).unwrap(),
                )
            })
            .collect();
        idl.sort_by(|a, b| a.0.cmp(&b.0));
        Self {
            origin: Origin::Java,
            json: fs::read_to_string(directory.join("model.json")).unwrap(),
            idl,
        }
    }

    fn verify(&self, expected: &str) {
        // Compact native JSON is order-sensitive even for object properties.
        assert_eq!(self.json, expected);
        let model = from_json_ast(&self.json).unwrap();
        assert_eq!(to_json_ast(&model).unwrap(), expected);
        assert_eq!(load_idl(&self.idl, self.origin), model);
    }
}

#[test]
fn matches_java_in_either_file_order() {
    Output::read(&Path::new(FIXTURES).join("expected")).verify(EXPECTED);
    for files in inputs() {
        let first = Output::from_model(&load_idl(&files, Origin::Input));
        first.verify(EXPECTED);
        assert_eq!(
            Output::from_model(&load_idl(&first.idl, first.origin)),
            first
        );
        assert_eq!(
            Output::from_model(&from_json_ast(&first.json).unwrap()),
            first
        );
    }
}

#[test]
#[should_panic(expected = "expected Rust 2.0 header")]
fn rejects_java_header_on_rust_output() {
    let mut output = Output::from_model(&from_json_ast(EXPECTED).unwrap());
    let source = &mut output.idl[0].1;
    *source = source.replacen(RUST_HEADER, JAVA_HEADER, 1);
    output.verify(EXPECTED);
}

#[test_case("operations", OPERATIONS, ["api.smithy", "types.smithy"]; "operations before definitions")]
#[test_case("operations", OPERATIONS, ["types.smithy", "api.smithy"]; "definitions before operations")]
#[test_case("entities", ENTITIES, ["api.smithy", "types.smithy"]; "service before resources")]
#[test_case("entities", ENTITIES, ["types.smithy", "api.smithy"]; "resources before service")]
#[test_case("bindings", BINDINGS, ["api.smithy", "data.smithy"]; "elisions before resource")]
#[test_case("bindings", BINDINGS, ["data.smithy", "api.smithy"]; "resource before elisions")]
fn relationships_match_java(directory: &str, expected: &str, names: [&str; 2]) {
    let files = names.map(|name| {
        (
            name.to_owned(),
            fs::read_to_string(format!("fixtures/{directory}/{name}")).unwrap(),
        )
    });
    Output::from_model(&load_idl(&files.into(), Origin::Input)).verify(expected);
}

#[test_case("fixtures/operations", OPERATIONS; "operations")]
#[test_case("fixtures/entities", ENTITIES; "entities")]
#[test_case("fixtures/bindings/expected", BINDINGS; "explicit Java targets after elision")]
fn reloads_java_relationships(directory: &str, expected: &str) {
    Output::read(Path::new(directory)).verify(expected);
}

#[test_case(Origin::Input; "resource and mixin elisions")]
#[test_case(Origin::Java; "Java apply overrides on inherited slots")]
fn composed_bindings_match_java(origin: Origin) {
    let java = Output::read(Path::new(COMPOSED));
    let files = if origin == Origin::Input {
        vec![("composition.smithy".into(), COMPOSITION.into())]
    } else {
        java.idl
    };
    let model = load_idl(&files, origin);
    assert_eq!(model, from_json_ast(&java.json).unwrap());
    let input = &model.traits["example.compose#FetchInput$id"];
    assert!(input.contains_key("smithy.api#required"));
    assert!(input.contains_key("smithy.api#documentation"));
    assert!(model.traits["example.compose#Item"].contains_key("smithy.api#tags"));
    Output::from_model(&model).verify(&java.json);
}

#[test_case(["base.smithy", "store.smithy"]; "base before service")]
#[test_case(["store.smithy", "base.smithy"]; "service before base")]
fn effective_entities_match_java(names: [&str; 2]) {
    let files = names.map(|name| {
        (
            name.to_owned(),
            fs::read_to_string(format!("{ENTITY_MIXINS}/{name}")).unwrap(),
        )
    });
    let model = load_idl(&files.into(), Origin::Input);
    let java = Output::read(&Path::new(ENTITY_MIXINS).join("expected"));
    assert_eq!(model, from_json_ast(&java.json).unwrap());
    assert_eq!(model, load_idl(&java.idl, java.origin));
    let ResolvedShape::Service(store) = &model.shapes["example.shop#Store"] else {
        panic!()
    };
    assert_eq!(store.version.as_deref(), Some("regional"));
    assert_eq!(store.rename["example.common#Reply"], "RegionalReply");
    assert_eq!(
        store.operations,
        ["example.common#Ping".into(), "example.shop#Sell".into()].into()
    );
    assert_eq!(
        store.resources,
        ["example.common#Item".into(), "example.shop#Cart".into()].into()
    );
    assert_eq!(
        store.errors,
        ["example.common#Down".into(), "example.shop#Refused".into()].into()
    );
    assert!(model.traits["example.shop#Cart"].contains_key("smithy.api#tags"));
    assert!(!model.is_mixin("example.shop#Cart"));
    let output = Output::from_model(&model);
    assert_eq!(load_idl(&output.idl, output.origin), model);
    assert_eq!(from_json_ast(&output.json).unwrap(), model);
}

#[test]
fn effective_traits_match_java() {
    let inputs = ["definitions.smithy", "applications.smithy"].map(|name| {
        (
            name.to_owned(),
            fs::read_to_string(format!("{FIXTURES}/traits/{name}")).unwrap(),
        )
    });
    Output::from_model(&load_idl(&inputs.into(), Origin::Input)).verify(TRAITS);
}

fn colliding_namespace() -> Output {
    let source = include_str!("../../fixtures/assembly/metadata-namespace.smithy");
    let model = load_idl(&vec![("input.smithy".into(), source.into())], Origin::Input);
    Output::from_model(&model)
}

#[test]
fn namespace_does_not_overwrite_metadata() {
    let output = colliding_namespace();
    assert_eq!(output.idl.len(), 2);
    assert_eq!(
        Output::from_model(&load_idl(&output.idl, output.origin)),
        output
    );
}

#[test]
fn detects_changed_definitions_targets_and_order() {
    let original = from_json_ast(EXPECTED).unwrap();
    for (before, after) in [
        (
            r#""target":"example.types#City""#,
            r#""target":"example.types#Station""#,
        ),
        ("\"type\":\"integer\"", "\"type\":\"string\""),
        ("[false,null,42]", "[42,null,false]"),
        (
            r#""station":{"target":"example.types#Station"},"city":{"target":"example.types#City"}"#,
            r#""city":{"target":"example.types#City"},"station":{"target":"example.types#Station"}"#,
        ),
    ] {
        let changed = from_json_ast(&EXPECTED.replace(before, after)).unwrap();
        assert_ne!(original, changed, "{before}");
        assert_ne!(to_json_ast(&changed).unwrap(), EXPECTED);
    }
}

fn conflict(source: &str) -> String {
    let document = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("conflict.smithy", &document)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected one conflict");
    };
    let DiagnosticKind::MetadataConflict(key) = &error.kind else {
        panic!("unexpected diagnostic {error:?}");
    };
    let first = error.related.as_ref().unwrap();
    assert_eq!(first.source, error.primary.source);
    format!(
        "{} metadata-conflict {key} {} {} {}\n",
        error.severity(),
        error.primary.source,
        super::diagnostics::position(source, first.span.start),
        super::diagnostics::position(source, error.primary.span.start)
    )
}

#[test]
fn matches_java_conflict_and_detects_location_changes() {
    let source = include_str!("../../fixtures/assembly/conflict.smithy");
    assert_eq!(conflict(source), DIAGNOSTIC);
    assert_ne!(conflict(&format!("\n{source}")), DIAGNOSTIC);
}

pub(super) fn java(directory: &Path, inputs: &[(String, String)]) -> PathBuf {
    fs::create_dir(directory).unwrap();
    let mut command = Command::new("java");
    let _ = command.arg("Interchange").arg(directory.join("out"));
    for (name, text) in inputs {
        let path = directory.join(name);
        fs::write(&path, text).unwrap();
        let _ = command.arg(path);
    }
    assert!(command.status().unwrap().success());
    directory.join("out")
}

fn mixed_projection() -> (Model, Output) {
    let model = from_json_ast(MIXED).unwrap();
    let output = Output::from_model(&model);
    let expected: Value = serde_json::from_str(MIXED).unwrap();
    let actual: Value = serde_json::from_str(&output.json).unwrap();
    assert_eq!(actual, expected, "Rust JSON differs from the Java fixture");
    // JSON object equality ignores key order, but Smithy aggregate members are ordered.
    for (id, shape) in expected["shapes"].as_object().unwrap() {
        if let Some(members) = shape["members"].as_object() {
            let actual_members = actual["shapes"][id]["members"].as_object().unwrap();
            assert!(
                actual_members.keys().eq(members.keys()),
                "member order of {id}"
            );
        }
    }
    (model, output)
}

#[test]
fn reloads_mixed_version_java_projection_without_rewriting_headers() {
    let (model, output) = mixed_projection();
    assert_eq!(from_json_ast(&output.json).unwrap(), model);
    assert_eq!(load_idl(&output.idl, output.origin), model);
}

fn mixed_interchange(work: &Path) {
    let (expected, rust) = mixed_projection();
    let java_idl = Output::read(&java(&work.join("mixed-idl"), &rust.idl));
    let java_json = Output::read(&java(
        &work.join("mixed-json"),
        &[("model.json".into(), rust.json)],
    ));
    assert_eq!(java_idl, java_json);
    assert_eq!(from_json_ast(&java_idl.json).unwrap(), expected);
    // Until #39 opens the version gate, only Java consumes the 2.1 spelling.
    let reloaded = Output::read(&java(&work.join("mixed-reload"), &java_idl.idl));
    assert_eq!(reloaded, java_idl);
}

#[test_case(true; "json")]
#[test_case(false; "idl")]
#[ignore = "requires pinned Java classes; run fixtures/assembly/check.sh"]
fn live_mixin_exchange(json: bool) {
    let work = PathBuf::from(std::env::var_os("SMITHY_ROUNDTRIP_DIR").unwrap());
    let mut output = Output::read(Path::new("fixtures/mixins/expected"));
    for hop in 0..4 {
        output.verify(DIAMOND);
        output = match output.origin {
            Origin::Java if json => Output::from_model(&from_json_ast(&output.json).unwrap()),
            Origin::Java => Output::from_model(&load_idl(&output.idl, Origin::Java)),
            Origin::Rust => {
                let files = if json {
                    vec![("model.json".into(), output.json)]
                } else {
                    output.idl
                };
                Output::read(&java(&work.join(format!("diamond-{json}-{hop}")), &files))
            }
            Origin::Input => unreachable!(),
        };
    }
    output.verify(DIAMOND);
}

#[test]
#[ignore = "requires pinned Java classes; run fixtures/assembly/check.sh"]
fn live_interchange() {
    let work = PathBuf::from(std::env::var_os("SMITHY_ROUNDTRIP_DIR").unwrap());
    mixed_interchange(&work);
    Output::read(&work.join("traits")).verify(TRAITS);
    let annotated = Output::from_model(&from_json_ast(TRAITS).unwrap());
    Output::read(&java(&work.join("annotated"), &annotated.idl)).verify(TRAITS);
    let operations = Output::from_model(&from_json_ast(OPERATIONS).unwrap());
    Output::read(&java(&work.join("operations"), &operations.idl)).verify(OPERATIONS);
    let defaults = Output::from_model(&from_json_ast(DEFAULTS).unwrap());
    Output::read(&java(&work.join("defaults"), &defaults.idl)).verify(DEFAULTS);
    let entities = Output::from_model(&from_json_ast(ENTITIES).unwrap());
    Output::read(&java(&work.join("entities"), &entities.idl)).verify(ENTITIES);
    let native = Output::read(&Path::new(ENTITY_MIXINS).join("expected"));
    let entities = Output::from_model(&from_json_ast(&native.json).unwrap());
    Output::read(&java(&work.join("entity-mixins"), &entities.idl)).verify(&entities.json);
    let bindings = Output::from_model(&from_json_ast(BINDINGS).unwrap());
    Output::read(&java(&work.join("bindings"), &bindings.idl)).verify(BINDINGS);
    let source = vec![("composition.smithy".into(), COMPOSITION.into())];
    let composed = Output::read(&java(&work.join("composition"), &source));
    assert_eq!(composed, Output::read(Path::new(COMPOSED)));
    let rust = Output::from_model(&load_idl(&source, Origin::Input));
    Output::read(&java(&work.join("composed-rust"), &rust.idl)).verify(&composed.json);
    let collision = colliding_namespace();
    let loaded = java(&work.join("collision"), &collision.idl);
    assert_eq!(Output::read(&loaded).json, collision.json);
    let conflict = vec![(
        "conflict.smithy".into(),
        include_str!("../../fixtures/assembly/conflict.smithy").into(),
    )];
    let rejected = java(&work.join("invalid"), &conflict);
    assert_eq!(
        fs::read_to_string(rejected.join("diagnostic.txt")).unwrap(),
        DIAGNOSTIC
    );
    for (order, original) in inputs().into_iter().enumerate() {
        for start_java in [true, false] {
            for json in [true, false] {
                let mut files = original.clone();
                let mut origin = Origin::Input;
                let mut previous = BTreeMap::new();
                for hop in 0..4 {
                    let use_java = (hop % 2 == 0) == start_java;
                    let output = if use_java {
                        let path = work.join(format!("{order}-{start_java}-{json}-{hop}"));
                        Output::read(&java(&path, &files))
                    } else {
                        let model = if hop > 0 && json {
                            from_json_ast(&files[0].1).unwrap()
                        } else {
                            load_idl(&files, origin)
                        };
                        Output::from_model(&model)
                    };
                    output.verify(EXPECTED);
                    origin = output.origin;
                    files = if json {
                        vec![("model.json".into(), output.json.clone())]
                    } else {
                        output.idl.clone()
                    };
                    if let Some(first) = previous.insert(use_java, output) {
                        assert_eq!(previous[&use_java], first);
                    }
                }
            }
        }
    }
}
