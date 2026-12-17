//! Compare the current Rust gate with the pinned Java version selection.

use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use rusty_smithy_interpreter::{MetadataValue, Model};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, from_json_reader, to_json_ast};
use test_case::test_case;

use super::{
    assembly::{Origin, java, load_idl},
    diagnostics::position,
};

#[derive(Clone, Copy, Debug)]
enum Feature {
    Tagged,
    Inline,
    Index,
}

use Feature::{Index, Inline, Tagged};

#[test_case("2"; "major only")]
#[test_case("2.0"; "original minor")]
#[test_case("2.1"; "latest minor")]
fn json_versions_share_the_resolved_model(version: &str) {
    let canonical = include_str!("../../fixtures/assembly/expected/model.json");
    let input = canonical.replacen(
        "\"smithy\":\"2.0\"",
        &format!("\"smithy\":\"{version}\""),
        1,
    );
    assert!(input.starts_with(&format!("{{\"smithy\":\"{version}\"")));
    let model = from_json_reader(input.as_bytes()).unwrap();
    assert_eq!(model, from_json_ast(canonical).unwrap());
    assert_eq!(to_json_ast(&model).unwrap(), canonical);
}

#[test_case(Tagged, "2.0"; "tagged 2.0")]
#[test_case(Tagged, "2.1"; "tagged 2.1")]
#[test_case(Tagged, "2"; "tagged bare")]
#[test_case(Tagged, ""; "tagged omitted")]
#[test_case(Inline, "2.0"; "inline 2.0")]
#[test_case(Inline, "2.1"; "inline 2.1")]
#[test_case(Inline, "2"; "inline bare")]
#[test_case(Inline, ""; "inline omitted")]
#[test_case(Index, "2.0"; "index 2.0")]
#[test_case(Index, "2.1"; "index 2.1")]
#[test_case(Index, "2"; "index bare")]
#[test_case(Index, ""; "index omitted")]
#[ignore = "requires pinned Java classes; run fixtures/assembly/check.sh"]
fn compares_file_gate(feature: Feature, version: &str) {
    let (body, token) = match feature {
        Tagged => ("metadata k = #hex \"61\"", "#"),
        Inline => ("namespace demo\r\nstructure S { x: [String] }", "["),
        Index => ("namespace demo\r\nstructure S { 1. a: String }", "1"),
    };
    let mut source = String::from("// café\r\n");
    if !version.is_empty() {
        write!(source, "$version: \"{version}\"\r\n").unwrap();
    }
    let offset = source.len() + body.find(token).unwrap();
    source.push_str(body);
    let work = PathBuf::from(std::env::var_os("SMITHY_ROUNDTRIP_DIR").unwrap())
        .join(format!("{feature:?}-{version}"));
    if matches!(version, "" | "2.0") {
        let error = parse_document(&source).unwrap_err();
        assert_eq!(error.span, offset..offset + token.len());
        assert_eq!(
            error.message,
            match feature {
                Tagged => "tagged string literals require Smithy 2.1",
                Inline => "inline collections require Smithy 2.1",
                Index => "member indexes require Smithy 2.1",
            }
        );
        let result = java_diagnostics(&work, &source);
        assert!(result.status.success(), "{result:?}");
        assert_eq!(
            String::from_utf8(result.stdout).unwrap(),
            format!("ERROR Model {}\n", position(&source, error.span.start))
        );
        return;
    }
    let mut inputs = vec![("probe.smithy".into(), source)];
    if matches!(feature, Index) {
        inputs.push((
            "indexed.smithy".into(),
            include_str!("../../fixtures/protocol-index/indexed.smithy").into(),
        ));
    }
    check_projection(feature, &load_idl(&inputs, Origin::Input));
    let output = java(&work, &inputs);
    let model = from_json_ast(&fs::read_to_string(output.join("model.json")).unwrap()).unwrap();
    check_projection(feature, &model);
}

fn java_diagnostics(work: &Path, source: &str) -> Output {
    fs::create_dir(work).unwrap();
    let file = work.join("probe.smithy");
    fs::write(&file, source).unwrap();
    Command::new("java")
        .arg("Diagnostics")
        .arg(file)
        .output()
        .unwrap()
}

#[test_case("2", "control", "ERROR Model 1:24"; "bare major later version")]
#[test_case("2.1", "control", "ERROR Model 1:24"; "explicit later version")]
#[test_case("2", "hex", "Invalid character in hex string: `h`"; "bare major hex ID")]
#[test_case("2.1", "hex", "Invalid character in hex string: `h`"; "explicit hex ID")]
#[test_case("2", "b", "Invalid shape ID: demo#"; "bare major binary ID")]
#[test_case("2.1", "b", "Invalid shape ID: demo#"; "explicit binary ID")]
#[ignore = "requires pinned Java classes; run fixtures/assembly/check.sh"]
fn compares_tag_disambiguation(version: &str, case: &str, expected: &str) {
    let header = format!("$version: \"{version}\"\n");
    let source = if case == "control" {
        format!(
            "$operationInputSuffix: #re \"Request\"\n{header}namespace demo\noperation Read {{ input := {{}} }}\n"
        )
    } else {
        format!("{header}metadata x = [demo#{case} \"hello\"]\nnamespace demo\nstring {case}\n")
    };
    let work = PathBuf::from(std::env::var_os("SMITHY_ROUNDTRIP_DIR").unwrap())
        .join(format!("ambiguity-{case}-{version}"));
    let result = java_diagnostics(&work, &source);
    let model = load_idl(&vec![("probe.smithy".into(), source)], Origin::Input);
    if case == "control" {
        assert!(model.shapes.contains_key("demo#ReadRequest"));
        assert!(result.status.success(), "{result:?}");
        assert_eq!(String::from_utf8(result.stdout).unwrap().trim(), expected);
    } else {
        assert_eq!(
            model.metadata["x"],
            MetadataValue::Array(vec![
                MetadataValue::String(format!("demo#{case}")),
                MetadataValue::String("hello".into())
            ])
        );
        assert!(!result.status.success());
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(expected),
            "{result:?}"
        );
    }
}

fn check_projection(feature: Feature, model: &Model) {
    match feature {
        Tagged => assert_eq!(model.metadata["k"], MetadataValue::String("YQ==".into())),
        Inline => {
            let structure = &model.shapes["demo#S"];
            assert_eq!(structure.keyword(), "structure");
            let [member] = structure.members() else {
                panic!("demo#S must have exactly one member");
            };
            assert_eq!(member.name, "x");
            let id = &member.target;
            let list = &model.shapes[id];
            assert_eq!(list.keyword(), "list");
            assert_eq!(list.members()[0].target, "smithy.api#String");
            assert!(model.traits[id].contains_key("smithy.api#synthetic"));
        }
        Index => assert_eq!(
            model.traits["demo#S$a"]["smithy.protocols#idx"],
            MetadataValue::Number("1".into())
        ),
    }
}
