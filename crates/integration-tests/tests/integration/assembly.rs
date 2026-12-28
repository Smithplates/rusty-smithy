//! Compare actual serialized definitions, not an unordered subset of names.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use rusty_smithy_ast::StatementKind;
use rusty_smithy_interpreter::{
    DiagnosticKind, MetadataValue, Model, ResolvedShape, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{
    Version, from_json_ast, to_idl, to_idl_with_version, to_json_ast,
};
use serde_json::Value;
use test_case::test_case;

const FIXTURES: &str = "fixtures/assembly";
const EXPECTED: &str = include_str!("../../fixtures/assembly/expected/model.json");
const TRAITS: &str = include_str!("../../fixtures/assembly/traits/model.json");
const OPERATIONS: &str = include_str!("../../fixtures/operations/model.json");
const DEFAULTS: &str = include_str!("../../fixtures/defaults/expected/model.json");
const ENTITIES: &str = include_str!("../../fixtures/entities/model.json");
const ENTITY_MIXINS: &str = "fixtures/entities/mixins";
const MIXED: &str = include_str!("../../fixtures/compatibility/model.json");
const BINDINGS: &str = include_str!("../../fixtures/bindings/expected/model.json");
const COMPOSITION: &str = include_str!("../../fixtures/bindings/composition.smithy");
const COMPOSED: &str = "fixtures/bindings/composed";
const DIAGNOSTIC: &str = include_str!("../../fixtures/assembly/rejected/diagnostic.txt");
type Files = Vec<(String, String)>;

#[derive(Debug, Clone, Copy)]
enum Fixture {
    Weather,
    Mixed,
}

impl Fixture {
    fn inputs(self, reverse: bool) -> Files {
        let names: &[&str] = match self {
            Self::Weather => &["assembly/weather.smithy", "assembly/types.smithy"],
            Self::Mixed => &[
                "compatibility/api.smithy",
                "compatibility/types.smithy",
                "protocol-index/indexed.smithy",
            ],
        };
        let mut files: Files = names
            .iter()
            .map(|name| {
                let path = Path::new("fixtures").join(name);
                (
                    path.file_name().unwrap().to_str().unwrap().to_owned(),
                    fs::read_to_string(path).unwrap(),
                )
            })
            .collect();
        if reverse {
            files.reverse();
        }
        files
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Origin {
    Input,
    Rust(Version),
    Java,
}

const RUST_HEADER: &str = "$version: \"2.0\"\n";
const JAVA_HEADER: &str = "$version: \"2.1\"\n";

pub(super) fn load_idl(files: &[(String, String)], origin: Origin) -> Model {
    let documents: Vec<_> =
        files
            .iter()
            .map(|(name, source)| {
                match origin {
                    Origin::Input => {}
                    Origin::Rust(Version::V2_0) => assert!(
                        source.starts_with(RUST_HEADER),
                        "expected Rust 2.0 header in {name}"
                    ),
                    Origin::Java | Origin::Rust(Version::V2_1) => assert!(
                        source.starts_with(JAVA_HEADER),
                        "expected 2.1 header in {name}"
                    ),
                }
                let document = parse_document(source).unwrap();
                if origin != Origin::Input {
                    let names = document
                        .statements
                        .iter()
                        .filter_map(|statement| match &statement.kind {
                            StatementKind::Shape(shape) => {
                                Some((shape.name.value.to_ascii_lowercase(), &shape.name.value))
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
        Self::with_version(model, Version::V2_0)
    }

    fn with_version(model: &Model, version: Version) -> Self {
        Self {
            origin: Origin::Rust(version),
            json: to_json_ast(model).unwrap(),
            idl: to_idl_with_version(model, version)
                .unwrap()
                .into_iter()
                .collect(),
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

#[test_case(false; "weather first")]
#[test_case(true; "types first")]
fn matches_java_in_either_file_order(reverse: bool) {
    Output::read(&Path::new(FIXTURES).join("expected")).verify(EXPECTED);
    let files = Fixture::Weather.inputs(reverse);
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
    let source_order = expected.replace(
        r#"{"target":"example.types#BadRequest"},{"target":"example.types#Failure"}"#,
        r#"{"target":"example.types#Failure"},{"target":"example.types#BadRequest"}"#,
    );
    Output::from_model(&load_idl(&files, Origin::Input)).verify(&source_order);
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
    let model = load_idl(&files, Origin::Input);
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
    Output::from_model(&model).verify(&java.json);
}

#[test]
fn effective_traits_match_java() {
    let inputs = ["definitions.smithy", "applications.smithy"].map(|name| {
        (
            name.to_owned(),
            fs::read_to_string(format!("{FIXTURES}/traits/{name}")).unwrap(),
        )
    });
    Output::from_model(&load_idl(&inputs, Origin::Input)).verify(TRAITS);
}

fn colliding_namespace() -> Output {
    let source = include_str!("../../fixtures/assembly/metadata-namespace.smithy");
    let model = load_idl(&[("input.smithy".into(), source.into())], Origin::Input);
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

fn load_mixed_projection() -> Model {
    let model = from_json_ast(MIXED).unwrap();
    assert_eq!(
        model.metadata["signature"],
        MetadataValue::String("w6k=".into())
    );
    model
}

#[test]
fn reloads_mixed_version_java_projection_without_rewriting_headers() {
    let model = load_mixed_projection();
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
    assert_eq!(from_json_ast(&output.json).unwrap(), model);
    assert_eq!(load_idl(&output.idl, output.origin), model);
}

// Follow matching member positions from authored roots. Only generated
// collection suffixes may differ; shared targets must stay shared.
fn compare_inline(mut actual: Model, expected: &Model) {
    let generated = |model: &Model, id: &str| {
        model
            .traits
            .get(id)
            .is_some_and(|t| t.contains_key("smithy.api#synthetic"))
            && matches!(
                model.shapes[id],
                ResolvedShape::List(_) | ResolvedShape::Map(_)
            )
    };
    let mut pending: Vec<_> = expected
        .shapes
        .keys()
        .filter(|id| !generated(expected, id))
        .map(|id| (id, id))
        .collect();
    let mut names = BTreeMap::new();
    while let Some((left, right)) = pending.pop() {
        let shape = &actual.shapes[left];
        let reference = &expected.shapes[right];
        assert_eq!(shape.keyword(), reference.keyword());
        for (a, b) in shape.members().iter().zip(reference.members()) {
            if generated(expected, &b.target) {
                assert!(generated(&actual, &a.target));
                assert_eq!(
                    a.target.split_once("#_Synthetic").unwrap().0,
                    b.target.split_once("#_Synthetic").unwrap().0
                );
                if let Some(previous) = names.insert(a.target.clone(), b.target.clone()) {
                    assert_eq!(previous, b.target);
                } else {
                    pending.push((&a.target, &b.target));
                }
            }
        }
    }
    for (id, mut shape) in std::mem::take(&mut actual.shapes) {
        if let ResolvedShape::Structure(members)
        | ResolvedShape::Union(members)
        | ResolvedShape::List(members)
        | ResolvedShape::Map(members) = &mut shape
        {
            for member in members {
                if let Some(name) = names.get(&member.target) {
                    member.target.clone_from(name);
                }
            }
        }
        let key = names.get(&id).cloned().unwrap_or(id);
        assert!(actual.shapes.insert(key, shape).is_none());
    }
    for (id, traits) in std::mem::take(&mut actual.traits) {
        let key = names.remove(&id).unwrap_or(id);
        assert!(actual.traits.insert(key, traits).is_none());
    }
    assert_eq!(&actual, expected);
}

fn loader_fixture(name: &str) -> PathBuf {
    PathBuf::from(std::env::var_os("SMITHY_LOADER").unwrap()).join(name)
}

#[test_case("2/inline-collections"; "bare major collections")]
#[test_case("2/tagged-literals"; "bare major tags")]
#[test_case("2.1/inline-collections"; "lists maps and nested collections")]
#[test_case("2.1/inline-collections-grouping"; "shared targets")]
#[test_case("2.1/inline-collections-local-target"; "local targets")]
#[test_case("2.1/inline-collections-nested-local-target"; "nested local targets")]
#[test_case("2.1/inline-collections-union"; "union members")]
#[test_case("2.1/inline-collections-use"; "imported target")]
#[test_case("2.1/tagged-literals"; "quoted tags")]
#[test_case("2.1/tagged-literals-textblock"; "block tags")]
#[test_case("2.1/enums"; "enum members")]
#[test_case("2.1/inline-io"; "operation input and output")]
#[test_case("2.1/mixins"; "mixins")]
#[test_case("2.1/resource-properties"; "resource properties")]
#[test_case("2.1/simple-shapes"; "simple shapes")]
#[ignore = "requires pinned Java loader resources; see fixtures/compatibility"]
fn upstream_model(name: &str) {
    let base = loader_fixture("valid").join(name);
    let idl = fs::read_to_string(base.with_extension("smithy")).unwrap();
    let mut json = fs::read_to_string(base.with_extension("json")).unwrap();
    let mut files = vec![("input.smithy".into(), idl)];
    // The Java loader fixture leaves the imported target unresolved.
    if name == "2.1/inline-collections-use" {
        files.push((
            "widget.smithy".into(),
            "namespace foo.example\nstring Widget".into(),
        ));
        json = json.replacen(
            r#""shapes": {"#,
            r#""shapes": {"foo.example#Widget":{"type":"string"},"#,
            1,
        );
    }
    check_model_roundtrip(&files, &from_json_ast(&json).unwrap());
}

#[test_case("inline-io/inline-io-in-implicit-1-0"; "inline operation input")]
#[test_case("mixins/mixins-trait-in-implicit-1-0"; "mixin declaration")]
#[test_case("version/properties-v2-only"; "resource properties")]
#[ignore = "requires pinned Java loader resources; see fixtures/compatibility"]
fn upstream_omitted_version(name: &str) {
    let source = fs::read_to_string(
        loader_fixture("invalid")
            .join(name)
            .with_extension("smithy"),
    )
    .unwrap();
    let explicit = [("input.smithy".into(), format!("{RUST_HEADER}{source}"))];
    let expected = load_idl(&explicit, Origin::Input);
    check_model_roundtrip(&[("input.smithy".into(), source)], &expected);
}

#[test_case("list"; "list element")]
#[test_case("map-key"; "map key")]
#[test_case("map-value"; "map value")]
#[ignore = "requires pinned Java loader resources; see fixtures/compatibility"]
fn upstream_unresolved_target(role: &str) {
    let file = loader_fixture(&format!(
        "invalid/2.1/inline-collection-unresolved-target-{role}.smithy"
    ));
    let source = fs::read_to_string(file).unwrap();
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected one target error: {report:?}");
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::UnknownTarget("smithy.example#Missing".into())
    );
    assert_eq!(error.primary.span.start, source.rfind("Missing").unwrap());
    assert_eq!(&source[error.primary.span.clone()], "Missing");
}

#[test_case("2", &DiagnosticKind::IndexGap("smithy.protocols#Indexed$inherited".into(), 2, 2); "bare major gap")]
#[test_case("2.1", &DiagnosticKind::IndexRange("smithy.protocols#Indexed$index2147483644".into()); "protocol range")]
#[ignore = "requires pinned Java loader resources; see fixtures/compatibility"]
fn upstream_protocol_difference(version: &str, first: &DiagnosticKind) {
    let source = fs::read_to_string(loader_fixture(&format!(
        "valid/{version}/member-indexes.smithy"
    )))
    .unwrap();
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(&report.diagnostics[0].kind, first);
}

fn check_model_roundtrip(files: &[(String, String)], expected: &Model) {
    let model = load_idl(files, Origin::Input);
    let output = Output::from_model(&model);
    assert_eq!(from_json_ast(&output.json).unwrap(), model);
    assert_eq!(load_idl(&output.idl, output.origin), model);
    compare_inline(model, expected);
}

#[test_case(false, false; "api first")]
#[test_case(true, false; "definitions first")]
#[test_case(false, true; "bare major api first")]
#[test_case(true, true; "bare major api last")]
fn assembles_mixed_service(reverse: bool, bare: bool) {
    let mut files = Fixture::Mixed.inputs(false);
    if bare {
        let body = files[0].1.strip_prefix("$version: \"2.1\"").unwrap();
        files[0].1 = format!("$version: \"2\"{body}");
    }
    if reverse {
        files.reverse();
    }
    let expected = load_mixed_projection();
    let [filters, query] = expected.shapes["example.api#SearchInput"].members() else {
        panic!("expected two request members");
    };
    let [results] = expected.shapes["example.api#SearchOutput"].members() else {
        panic!("expected one response member");
    };
    assert_eq!(
        [filters.name.as_str(), query.name.as_str()],
        ["searchFilters", "query"]
    );
    assert_eq!(query.target, "example.types#Label");
    assert_eq!(results.name, "results");
    let map = &expected.shapes[&filters.target];
    let list = &expected.shapes[&results.target];
    assert_eq!(map.keyword(), "map");
    assert_eq!(map.members()[0].target, "smithy.api#String");
    assert_eq!(map.members()[1].target, results.target);
    assert_eq!(list.keyword(), "list");
    assert_eq!(list.members()[0].target, "example.types#Label");
    check_model_roundtrip(&files, &expected);
}

#[test_case("SearchInput$searchFilters", "2"; "map precedes lower index")]
#[test_case("SearchInput$query", "1"; "elided resource identifier")]
#[test_case("SearchOutput$results", "1"; "shared output list")]
fn mixed_wire_index(member: &str, index: &str) {
    let model = load_idl(&Fixture::Mixed.inputs(false), Origin::Input);
    assert_eq!(
        model.traits[&format!("example.api#{member}")]["smithy.protocols#idx"],
        MetadataValue::Number(index.into())
    );
}

#[test_case(Version::V2_0, false; "default bytes from mixed IDL")]
#[test_case(Version::V2_0, true; "default bytes from Java JSON")]
#[test_case(Version::V2_1, false; "inline mixed IDL")]
#[test_case(Version::V2_1, true; "inline Java JSON")]
fn mixed_idl_output(version: Version, from_java: bool) {
    let model = if from_java {
        load_mixed_projection()
    } else {
        load_idl(&Fixture::Mixed.inputs(false), Origin::Input)
    };
    let files = to_idl_with_version(&model, version).unwrap();
    match version {
        Version::V2_0 => {
            assert_eq!(files, to_idl(&model).unwrap());
        }
        Version::V2_1 => {
            let api = &files["example.api.smithy"];
            assert!(api.contains("2. searchFilters: {smithy.api#String: [example.types#Label]}"));
            assert!(api.contains("1. query: example.types#Label"));
            assert!(api.contains("1. results: [example.types#Label]"));
            assert!(!api.contains("@smithy.protocols#idx"));
            assert!(!api.contains("_Synthetic"));
            assert!(files["metadata.smithy"].contains("metadata \"signature\" = \"w6k=\""));
        }
    }
    let files: Files = files.into_iter().collect();
    let restored = load_idl(&files, Origin::Rust(version));
    assert!(
        to_idl_with_version(&restored, version)
            .unwrap()
            .into_iter()
            .eq(files)
    );
    compare_inline(restored, &model);
}

#[test_case(Version::V2_0; "explicit 2.0")]
#[test_case(Version::V2_1; "native 2.1")]
fn rejects_invalid_constructed_index(version: Version) {
    let mut model = load_mixed_projection();
    *model
        .traits
        .get_mut("example.api#SearchInput$query")
        .unwrap()
        .get_mut("smithy.protocols#idx")
        .unwrap() = MetadataValue::Number("0".into());
    let error = to_idl(&model).unwrap_err();
    assert!(error.contains("example.api#SearchInput$query"), "{error}");
    assert_eq!(to_idl_with_version(&model, version).unwrap_err(), error);
}

fn check_native_idl(model: &Model, namespace_file: &str) -> String {
    let files: Files = to_idl_with_version(model, Version::V2_1)
        .unwrap()
        .into_iter()
        .collect();
    assert_eq!(&load_idl(&files, Origin::Rust(Version::V2_1)), model);
    files
        .into_iter()
        .find(|(name, _)| name == namespace_file)
        .unwrap()
        .1
}

const BOX_SELECTOR: &str = r#"@trait(selector: "member:not(> list [id|name *= 'ListOf'] > member > [trait|box])")
structure field {}
structure S { @field items: [Integer] }"#;
const QUALIFIED_BOX_SELECTOR: &str = r#"@trait(selector: "member:not(> list [id|name *= 'ListOf'] > member > [trait|smithy.api#box])")
structure field {}
structure S { @field items: [Integer] }"#;

#[test_case("@length(min: 1) list Names { member: String }\nstructure S { x: Names }", "list Names"; "named constrained list")]
#[test_case("@synthetic list _SyntheticCustom { member: String }\nstructure S { x: _SyntheticCustom }", "list _SyntheticCustom"; "custom identity")]
#[test_case("@synthetic list _SyntheticListOf__String { member: String }", "list _SyntheticListOf__String"; "no incoming edges")]
#[test_case("@synthetic @sparse list _SyntheticListOf__String { member: String }\nstructure S { x: _SyntheticListOf__String }", "list _SyntheticListOf__String"; "extra shape trait")]
#[test_case("@synthetic list _SyntheticListOf__String { @documentation(\"element\") member: String }\nstructure S { x: _SyntheticListOf__String }", "list _SyntheticListOf__String"; "member trait")]
#[test_case("string _SyntheticListOf__String\nstructure S { x: [String] }", "list _Syntheticlist_"; "Java name collision")]
#[test_case(r#"service Api { operations: [Read], rename: {"ns#Label": "_syntheticlistof__string"} }
operation Read { output: S }
string Label
structure S { x: [String], y: Label }"#, "list _Syntheticlist_"; "contextual rename collides ignoring case")]
#[test_case(r#"@trait(selector: "member:not(> [id|name *= 'MapOf'])")
structure field {}
structure S { @field x: {String: [String]}, y: [String] }"#, "map _Syntheticmap_"; "selector rejects Java map name")]
#[test_case(r#"@trait(selector: "member:not(> [id|name *= 'internal'])")
structure field {}
structure S { @field x: [String] }"#, "list _Syntheticlist_"; "name filter survives either spelling")]
#[test_case(r#"@trait(selector: "member:not(> [id = 'ns#Hidden'])")
structure field {}
structure S { @field x: [String] }"#, "list _Syntheticlist_"; "direct ID filter")]
#[test_case(BOX_SELECTOR, "list _Syntheticlist_"; "name filter with Java box")]
#[test_case(QUALIFIED_BOX_SELECTOR, "list _Syntheticlist_"; "name filter with qualified Java box")]
#[test_case(r#"@trait(selector: "member:test(> list [trait|synthetic])")
structure field {}
structure S { @field x: [String] }"#, "x: [smithy.api#String]"; "trait presence survives either name")]
#[test_case(r#"@trait(selector: "member:test(> list $target(*))")
structure field {}
structure S { @field x: [String] }"#, "list _Syntheticlist_"; "capture inside a selector predicate")]
#[test_case(r#"@trait(selector: "member:test(> [trait|(keys)|name = synthetic])")
structure field {}
structure S { @field x: [String] }"#, "list _Syntheticlist_"; "trait key projection without captures")]
#[test_case(r#"@trait(selector: "member:not(> [trait|weight = '1.0'])")
structure field {}
structure S { @field x: [String] }"#, "list _Syntheticlist_"; "trait value comparison")]
#[test_case(r#"@trait(selector: "service[service|version = '$target']")
structure checked {}
@checked service Api { version: "$target" }
structure S { x: [String] }"#, "x: [smithy.api#String]"; "dollar in a literal is not a capture")]
#[test_case("structure S { x: [[[String]]] }", "x: [[[smithy.api#String]]]"; "maximum depth")]
fn preserves_collection_declarations(body: &str, expected: &str) {
    let source = format!("{JAVA_HEADER}namespace ns\n{body}");
    let model = load_idl(&[("ns.smithy".into(), source)], Origin::Input);
    let output = check_native_idl(&model, "ns.smithy");
    assert!(output.contains(expected), "{output}");
}

#[test]
fn inlines_shared_list_with_overlapping_mixin_declarations() {
    let source = format!(
        "{JAVA_HEADER}namespace ns
@mixin structure Base {{ flag: String }}
structure S with [Base] {{ flag: String, items: [String] }}
structure Other {{ values: [String] }}"
    );
    let model = load_idl(&[("ns.smithy".into(), source)], Origin::Input);
    let output = Output::with_version(&model, Version::V2_1);
    assert_eq!(output.idl.len(), 1);
    let text = &output.idl[0].1;
    assert!(text.contains("items: [smithy.api#String]"), "{text}");
    assert!(text.contains("values: [smithy.api#String]"), "{text}");
    assert!(!text.contains("_Synthetic"), "{text}");

    let restored = load_idl(&output.idl, output.origin);
    assert_eq!(
        restored.overlapping_declarations["ns#S"],
        model.overlapping_declarations["ns#S"]
    );
    assert_eq!(Output::with_version(&restored, Version::V2_1), output);
}

#[test]
fn retains_java_list_name_used_by_selector() {
    let model = from_json_ast(r#"{"smithy":"2.0","shapes":{
        "example.internal#Label":{"type":"string"},
        "example.internal#Record":{"type":"structure","members":{"labels":{
            "target":"example.internal#_SyntheticListOf_Label","traits":{"example.internal#publicField":{}}
        }}},
        "example.internal#_SyntheticListOf_Label":{"type":"list","member":{"target":"example.internal#Label"},"traits":{"smithy.api#synthetic":{}}},
        "example.internal#publicField":{"type":"structure","members":{},"traits":{
            "smithy.api#trait":{"selector":"member:not(> [id|name *= 'internal'])"}
        }}
    }}"#).unwrap();
    let output = check_native_idl(&model, "example.internal.smithy");
    assert!(output.contains("labels: example.internal#_SyntheticListOf_Label"));
}

fn collection_files(a: &str, b: &str) -> Files {
    vec![
        ("a.smithy".into(), format!("{JAVA_HEADER}namespace a\n{a}")),
        ("b.smithy".into(), format!("{JAVA_HEADER}namespace b\n{b}")),
    ]
}

const SHARED_MIXIN_LIST: &str = "@mixin structure Base { items: [String] }
structure Local { values: [String] }";

#[test_case("", true; "inherited foreign member")]
#[test_case("other: a#_Syntheticlist_tsmithy_dapi_hString", false; "declared foreign member")]
#[test_case("items: a#_Syntheticlist_tsmithy_dapi_hString", false; "redeclared foreign member")]
fn plans_shared_list_from_mixin_declarations(body: &str, inline: bool) {
    let explicit = "@synthetic list _Syntheticlist_tsmithy_dapi_hString { member: String }
@mixin structure Base { items: _Syntheticlist_tsmithy_dapi_hString }
structure Local { values: _Syntheticlist_tsmithy_dapi_hString }";
    let files = collection_files(
        if inline { SHARED_MIXIN_LIST } else { explicit },
        &format!("structure Remote with [a#Base] {{ {body} }}"),
    );
    let model = load_idl(&files, Origin::Input);
    let text = check_native_idl(&model, "a.smithy");
    let target = if inline {
        "[smithy.api#String]"
    } else {
        "a#_Syntheticlist_tsmithy_dapi_hString"
    };
    assert!(text.contains(&format!("items: {target}")), "{text}");
    assert!(text.contains(&format!("values: {target}")), "{text}");
    assert_eq!(text.contains("list _Synthetic"), !inline, "{text}");
}

#[test]
#[ignore = "requires pinned Java classes; run fixtures/assembly/check.sh"]
fn live_shared_mixin_list() {
    let work = PathBuf::from(std::env::var_os("SMITHY_ROUNDTRIP_DIR").unwrap());
    let files = collection_files(SHARED_MIXIN_LIST, "structure Remote with [a#Base] {}");
    let java_model =
        from_json_ast(&Output::read(&java(&work.join("mixin-list-input"), &files)).json).unwrap();
    let rust_model = load_idl(&files, Origin::Input);
    let output = Output::with_version(&rust_model, Version::V2_1);
    assert_eq!(
        Output::with_version(&java_model, Version::V2_1).idl,
        output.idl
    );
    let restored = Output::read(&java(&work.join("mixin-list-output"), &output.idl));
    assert_eq!(from_json_ast(&restored.json).unwrap(), java_model);
}

#[test_case("structure Other { values: {String: a#Label} }", true; "Rust name collision from Java JSON")]
#[test_case("string Label\nstructure Other { values: {String: Label} }", false; "Java name collision from Rust IDL")]
#[ignore = "requires pinned Java classes; run fixtures/assembly/check.sh"]
fn live_service_map_names(other: &str, from_java: bool) {
    let work = PathBuf::from(std::env::var_os("SMITHY_ROUNDTRIP_DIR").unwrap());
    let files = collection_files(
        r#"service S { version: "1", operations: [Read] }
operation Read { output: Result }
structure Result { one: {String: Label}, two: b#Other }
string Label"#,
        other,
    );
    let model = if from_java {
        from_json_ast(&Output::read(&java(&work.join("maps"), &files)).json).unwrap()
    } else {
        load_idl(&files, Origin::Input)
    };
    check_collection_names(&work.join(format!("maps-{from_java}")), &model);
}

#[test_case("closure-selector", r#"shapeClosures = [{id: "ns#API",
    includeBySelector: "structure:test(> member > [id|name *= 'internal'])",
    rename: {"example.internal#Record": "Public"}}]"#; "closure selector loses the renamed record")]
#[test_case("closure-rename", r#"shapeClosures = [{id: "ns#API",
    includeNamespaces: ["example.internal"],
    rename: {"example.internal#Record": "_syntheticlistof_label"}}]"#; "closure rename collides ignoring case")]
#[test_case("validator", r#"validators = [{name: "EmitEachSelector", severity: "DANGER",
    message: "Unexpected list", configuration: {selector: "list [id|name *= 'ListOf']"}}]"#; "validator rejects the generated name")]
#[ignore = "requires pinned Java classes; run fixtures/assembly/check.sh"]
fn live_metadata_list_names(case: &str, directive: &str) {
    let work = PathBuf::from(std::env::var_os("SMITHY_ROUNDTRIP_DIR").unwrap());
    let source = format!(
        "{JAVA_HEADER}metadata {directive}
namespace example.internal
string Label
structure Record {{ labels: [Label] }}"
    );
    let model = load_idl(&[("record.smithy".into(), source)], Origin::Input);
    check_collection_names(&work.join(case), &model);
}

#[test_case("box", &format!("namespace ns\n{BOX_SELECTOR}"); "Java box on Integer")]
#[test_case("qualified-box", &format!("namespace ns\n{QUALIFIED_BOX_SELECTOR}"); "qualified Java box on Integer")]
#[test_case("list-key", r#"metadata "ns#_Syntheticlist_tsmithy_dapi_hString" = true
namespace ns
structure S { items: [String] }"#; "metadata keyed by Rust list ID")]
#[test_case("future-member-key", r#"metadata "ns#_SyntheticListOf__String$member" = true
namespace ns
structure S { items: [String] }"#; "metadata keyed by predicted Java member ID")]
#[test_case("empty-projection", r#"namespace example.internal
string Label
@trait(selector: "member $private(> [trait|private]) $internal(> [id|name *= 'internal']) :not([@: @{var|private|(first)} {=} @{var|internal}])")
structure field {}
structure S { @field x: [Label] }"#; "Java list name empties both selector captures")]
#[test_case("typed-metadata", r#"metadata entry = "ns#S"
namespace ns
@metadata(key: "entry")
@idRef(selector: "structure:not(> member > list [id|name *= 'ListOf'])")
string Entry
structure S { items: [String] }"#; "typed metadata follows the list through a structure")]
#[test_case("trait-validators", r#"namespace ns
@trait(selector: "member")
@traitValidators("CheckList": {selector: "> list [id|name *= 'ListOf']"})
structure checked {}
structure S { @checked items: [String] }"#; "trait validator selects the list from its member")]
#[test_case("example-id-ref", r#"namespace ns
@examples([{title: "Read", input: {ref: "ns#S"}}])
operation Read { input: Request }
structure Request {
    @idRef(selector: "structure:not(> member > list [id|name *= 'ListOf'])")
    ref: String
}
structure S { items: [String] }"#; "operation example uses a member idRef")]
#[test_case("trait-id-ref", r#"namespace ns
@trait
@idRef(selector: "structure:not(> member > list [id|name *= 'ListOf'])")
string ref
@ref("ns#S")
structure S { items: [String] }"#; "ordinary trait value uses a shape idRef")]
#[test_case("severity-override", r#"metadata severityOverrides = [
    {id: "OperationNameAmbiguity", namespace: "ns", severity: "DANGER"}
]
namespace ns
operation _SyntheticListOf_Label {}
string LabelInput
structure S { items: [LabelInput] }"#; "operation name warning promoted to danger")]
#[ignore = "requires pinned Java classes; run fixtures/assembly/check.sh"]
fn live_validation_list_names(case: &str, source: &str) {
    let work = PathBuf::from(std::env::var_os("SMITHY_ROUNDTRIP_DIR").unwrap());
    let files = [("ns.smithy".into(), format!("{JAVA_HEADER}{source}"))];
    let model = load_idl(&files, Origin::Input);
    let explicit = Output::from_model(&model);
    let baseline = Output::read(&java(&work.join(format!("{case}-20")), &explicit.idl));
    let from_java = from_json_ast(&baseline.json).unwrap();
    assert_eq!(from_java, model);
    assert_eq!(
        to_idl_with_version(&from_java, Version::V2_1).unwrap(),
        to_idl_with_version(&model, Version::V2_1).unwrap()
    );
    check_collection_names(&work.join(case), &model);
}

#[test_case("", "structure Other { z: [String] }", "x: [smithy.api#String]"; "separate namespaces without a service")]
#[test_case("service S { operations: [Read] }", "structure Other { z: [String] }", "list _Syntheticlist_"; "two regenerated service list names")]
#[test_case("service S { operations: [Read] }", "@synthetic list _syntheticlistof__string { member: String }\nstructure Other { z: _syntheticlistof__string }", "list _Syntheticlist_"; "declared compatible list ignoring case")]
fn reserves_service_list_names(service: &str, other: &str, expected: &str) {
    let source = format!(
        "{service}
operation Read {{ output: Result }}
structure Result {{ x: [String], y: b#Other }}"
    );
    let files = collection_files(&source, other);
    let output = check_native_idl(&load_idl(&files, Origin::Input), "a.smithy");
    assert!(output.contains(expected), "{output}");
}

#[test_case("mixin-name", r#"service S { version: "1", operations: [Read] }
operation Read { output: Result }
structure Result with [b#_syntheticListOf__String] { items: [String] }"#,
"@mixin structure _syntheticListOf__String {}"; "mixin name ignoring case")]
#[test_case("signed-zero", r#"service S { version: "1", operations: [Read], rename: {"b#Label": "OtherLabel"} }
operation Read { output: Result }
structure Result { x: [Label], y: b#Other }
@range(min: 0.0) double Label"#,
"structure Other { z: [Label] }\n@range(min: -0.0) double Label"; "Java distinguishes signed zero in list element ranges")]
#[ignore = "requires pinned Java classes; run fixtures/assembly/check.sh"]
fn live_service_list_names(case: &str, service: &str, other: &str) {
    let work = PathBuf::from(std::env::var_os("SMITHY_ROUNDTRIP_DIR").unwrap());
    let files = collection_files(service, other);
    check_collection_names(&work.join(case), &load_idl(&files, Origin::Input));
}

fn check_collection_names(directory: &Path, model: &Model) {
    let output = Output::with_version(model, Version::V2_1);
    let restored = load_idl(&output.idl, output.origin);
    assert_eq!(&restored, model);
    assert_eq!(Output::with_version(&restored, Version::V2_1), output);
    let reloaded = Output::read(&java(directory, &output.idl));
    assert_eq!(&from_json_ast(&reloaded.json).unwrap(), model);
}

#[test_case("SearchOutput", ""; "shared Java list ID")]
#[test_case("SearchOutput", "$member"; "shared Java list member ID")]
#[test_case("SearchInput", ""; "Java map ID")]
#[test_case("SearchInput", "$value"; "Java map value ID")]
fn preserves_metadata_lookup_by_collection_id(owner: &str, suffix: &str) {
    let mut model = load_mixed_projection();
    let key = |model: &Model| {
        let target = &model.shapes[&format!("example.api#{owner}")].members()[0].target;
        format!("{target}{suffix}")
    };
    assert!(
        model
            .metadata
            .insert(key(&model), MetadataValue::Boolean(true))
            .is_none()
    );
    let output = Output::with_version(&model, Version::V2_1);
    let restored = load_idl(&output.idl, output.origin);
    assert_eq!(
        restored.metadata.get(&key(&restored)),
        Some(&MetadataValue::Boolean(true))
    );
    assert_eq!(
        Output::with_version(&restored, Version::V2_1).idl,
        output.idl
    );
}

#[test_case("metadata", "metadata ref = \"ns#_SyntheticListOf__String$member\""; "metadata member ID")]
#[test_case("metadata", "metadata ref = \"ns#_Syntheticlist_tsmithy_dapi_hString\""; "metadata spells the regenerated ID")]
#[test_case("metadata", r#"metadata "ns#_Syntheticlist_tsmithy_dapi_hString" = true"#; "metadata key spells the predicted Rust ID")]
#[test_case("metadata", r#"metadata "ns#_Syntheticlist_tsmithy_dapi_hString$member" = true"#; "metadata key spells the predicted Rust member ID")]
#[test_case("other", r#"namespace other
service Api { version: "ns#_SyntheticListOf__String$member" }"#; "service version spells a member ID")]
#[test_case("metadata", r#"metadata shapeClosures = [{id: "ns#API", includeBySelector: "list [id|name *= 'ListOf']"}]"#; "closure selects Java list name")]
#[test_case("metadata", r#"metadata validators = [{name: "EmitEachSelector", severity: "DANGER",
    message: "Unexpected list", configuration: {selector: "list [id|name *= 'smithy']"}}]"#; "validator matches Rust list name")]
#[test_case("metadata", r#"metadata severityOverrides = [{id: "Service", namespace: "*", severity: "DANGER"}]"#; "severity overrides")]
#[test_case("metadata", "metadata entry = \"ns#S\"\nnamespace other\n@metadata(key: \"entry\") string Entry"; "typed metadata")]
#[test_case("other", r#"namespace other
@trait(selector: "structure:test(> member > list [@: @{id|name} != Hidden])")
structure checked {}
apply ns#S @checked"#; "scoped selector on a Java list name")]
#[test_case("other", r#"namespace other
@trait @traitValidators("CheckList": {selector: "> member > list [id|name *= 'smithy']"})
structure checked {}
apply ns#S @checked"#; "trait validator matches Rust list name")]
#[test_case("other", r#"namespace other
@examples([{title: "Read", input: {ref: "ns#S"}}])
operation Read { input: Request }
structure Request { @idRef(selector: "structure:not(> member > list [id|name *= 'smithy'])") ref: String }"#; "example idRef excludes Rust list name")]
#[test_case("other", "namespace other\nstructure T { x: ns#_SyntheticListOf__String }"; "foreign member")]
fn retains_all_uses_of_a_referenced_collection(name: &str, reference: &str) {
    let source = "namespace ns\n@synthetic list _SyntheticListOf__String { member: String }\nstructure S { x: _SyntheticListOf__String }";
    let model = load_idl(
        &[
            ("ns".into(), source.into()),
            (name.into(), reference.into()),
        ],
        Origin::Input,
    );
    assert!(check_native_idl(&model, "ns.smithy").contains("x: ns#_SyntheticListOf__String"));
}

#[test]
fn keeps_inherited_indexes_as_applications() {
    let model = from_json_ast(include_str!("../../fixtures/protocol-index/elided.json")).unwrap();
    let api = check_native_idl(&model, "example.smithy");
    assert!(api.contains("apply example#ReadInput$id @smithy.protocols#idx(1)"));
    assert!(api.contains("1. title: smithy.api#String"));
    assert_eq!(api.matches("@smithy.protocols#idx").count(), 1);
}

#[test_case(false; "bare major last")]
#[test_case(true; "bare major first")]
fn many_mixed_version_consumers_share_nested_collections(reverse: bool) {
    use std::fmt::Write;

    let mut expected = load_mixed_projection();
    let filters = expected.shapes["example.api#SearchInput"].members()[0].clone();
    let mut source =
        String::from("$version: \"2\"\r\nnamespace example.api\r\nuse example.types#Label\r\n");
    for index in (0..1024).rev() {
        writeln!(
            source,
            "structure Batch{index} {{ searchFilters: {{String: [Label]}} }}\r"
        )
        .unwrap();
        assert!(
            expected
                .shapes
                .insert(
                    format!("example.api#Batch{index}"),
                    ResolvedShape::Structure(vec![filters.clone()]),
                )
                .is_none()
        );
    }
    let mut files = Fixture::Mixed.inputs(false);
    files.push(("batches.smithy".into(), source));
    if reverse {
        files.reverse();
    }
    check_model_roundtrip(&files, &expected);
}

#[test_case("fixtures/mixins", true; "diamond json")]
#[test_case("fixtures/mixins", false; "diamond idl")]
#[test_case(ENTITY_MIXINS, true; "service json")]
#[test_case(ENTITY_MIXINS, false; "service idl")]
#[ignore = "requires pinned Java classes; run fixtures/assembly/check.sh"]
fn live_mixin_exchange(fixture: &str, json: bool) {
    let work = PathBuf::from(std::env::var_os("SMITHY_ROUNDTRIP_DIR").unwrap());
    let mut output = Output::read(&Path::new(fixture).join("expected"));
    let expected = output.json.clone();
    for hop in 0..4 {
        output.verify(&expected);
        output = match output.origin {
            Origin::Java if json => Output::from_model(&from_json_ast(&output.json).unwrap()),
            Origin::Java => Output::from_model(&load_idl(&output.idl, Origin::Java)),
            Origin::Rust(_) => {
                let files = if json {
                    vec![("model.json".into(), output.json)]
                } else {
                    output.idl
                };
                let name = fixture.replace('/', "-");
                Output::read(&java(&work.join(format!("{name}-{json}-{hop}")), &files))
            }
            Origin::Input => unreachable!(),
        };
    }
    output.verify(&expected);
}

#[test]
#[ignore = "requires pinned Java classes; run fixtures/assembly/check.sh"]
fn live_interchange() {
    let work = PathBuf::from(std::env::var_os("SMITHY_ROUNDTRIP_DIR").unwrap());
    Output::read(&work.join("traits")).verify(TRAITS);
    let annotated = Output::from_model(&from_json_ast(TRAITS).unwrap());
    Output::read(&java(&work.join("annotated"), &annotated.idl)).verify(TRAITS);
    let operations = Output::from_model(&from_json_ast(OPERATIONS).unwrap());
    Output::read(&java(&work.join("operations"), &operations.idl)).verify(OPERATIONS);
    let defaults = Output::from_model(&from_json_ast(DEFAULTS).unwrap());
    Output::read(&java(&work.join("defaults"), &defaults.idl)).verify(DEFAULTS);
    let entities = Output::from_model(&from_json_ast(ENTITIES).unwrap());
    Output::read(&java(&work.join("entities"), &entities.idl)).verify(ENTITIES);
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
}

#[test_case(Fixture::Weather, false, false, false; "weather rust idl")]
#[test_case(Fixture::Weather, false, false, true; "weather rust json")]
#[test_case(Fixture::Weather, false, true, false; "weather java idl")]
#[test_case(Fixture::Weather, false, true, true; "weather java json")]
#[test_case(Fixture::Weather, true, false, false; "weather reversed rust idl")]
#[test_case(Fixture::Weather, true, false, true; "weather reversed rust json")]
#[test_case(Fixture::Weather, true, true, false; "weather reversed java idl")]
#[test_case(Fixture::Weather, true, true, true; "weather reversed java json")]
#[test_case(Fixture::Mixed, false, false, false; "mixed rust idl")]
#[test_case(Fixture::Mixed, false, false, true; "mixed rust json")]
#[test_case(Fixture::Mixed, false, true, false; "mixed java idl")]
#[test_case(Fixture::Mixed, false, true, true; "mixed java json")]
#[test_case(Fixture::Mixed, true, false, false; "mixed reversed rust idl")]
#[test_case(Fixture::Mixed, true, false, true; "mixed reversed rust json")]
#[test_case(Fixture::Mixed, true, true, false; "mixed reversed java idl")]
#[test_case(Fixture::Mixed, true, true, true; "mixed reversed java json")]
#[ignore = "requires pinned Java classes; run fixtures/assembly/check.sh"]
fn live_round_trip(fixture: Fixture, reverse: bool, start_java: bool, json: bool) {
    round_trip(fixture, reverse, start_java, json, Version::V2_0);
}

#[test_case(false, false; "Rust first")]
#[test_case(true, false; "Rust first reversed")]
#[test_case(false, true; "Java first")]
#[test_case(true, true; "Java first reversed")]
#[ignore = "requires pinned Java classes; run fixtures/assembly/check.sh"]
fn live_mixed_idl_21(reverse: bool, start_java: bool) {
    round_trip(Fixture::Mixed, reverse, start_java, false, Version::V2_1);
}

fn round_trip(fixture: Fixture, reverse: bool, start_java: bool, json: bool, version: Version) {
    let work = PathBuf::from(std::env::var_os("SMITHY_ROUNDTRIP_DIR").unwrap());
    let mut files = fixture.inputs(reverse);
    let mut origin = Origin::Input;
    let mut previous = BTreeMap::new();
    // The first Rust pass sorts trait object keys. If Java starts with
    // authored keys, compare that pass to the fixture, then check four hops.
    let authored = matches!(fixture, Fixture::Mixed) && start_java;
    for hop in 0..4 + usize::from(authored) {
        let use_java = (hop % 2 == 0) == start_java;
        let output = if use_java {
            let path = work.join(format!(
                "{fixture:?}-{reverse}-{start_java}-{json}-{version:?}-{hop}"
            ));
            Output::read(&java(&path, &files))
        } else {
            let model = if hop > 0 && json {
                from_json_ast(&files[0].1).unwrap()
            } else {
                load_idl(&files, origin)
            };
            Output::with_version(&model, version)
        };
        match fixture {
            Fixture::Weather => output.verify(EXPECTED),
            Fixture::Mixed => {
                let native = from_json_ast(&output.json).unwrap();
                compare_inline(load_idl(&output.idl, output.origin), &native);
                compare_inline(native, &load_mixed_projection());
            }
        }
        origin = output.origin;
        files = if json {
            vec![("model.json".into(), output.json.clone())]
        } else {
            output.idl.clone()
        };
        if authored && hop == 0 {
            assert_eq!(output.json, MIXED);
        } else if let Some(first) = previous.insert(use_java, output) {
            assert_eq!(previous[&use_java], first);
        }
    }
}
