//! Compare the current Rust gate with the pinned Java version selection.

use std::fmt::Write;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

use rusty_smithy_interpreter::MetadataValue;
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::from_json_ast;
use test_case::test_case;

use super::{assembly::java, diagnostics::position};

#[derive(Clone, Copy, Debug)]
enum Feature {
    Tagged,
    Inline,
    Index,
}

use Feature::{Index, Inline, Tagged};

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
    let error = parse_document(&source).unwrap_err();
    if version == "2.1" {
        assert_eq!(&source[error.span], "\"2.1\"");
    } else {
        assert_eq!(error.span, offset..offset + token.len());
    }

    let work = PathBuf::from(std::env::var_os("SMITHY_ROUNDTRIP_DIR").unwrap())
        .join(format!("{feature:?}-{version}"));
    if matches!(version, "" | "2.0") {
        fs::create_dir(&work).unwrap();
        let file = work.join("probe.smithy");
        fs::write(&file, &source).unwrap();
        let result = Command::new("java")
            .arg("Diagnostics")
            .arg(file)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(
            String::from_utf8(result.stdout).unwrap(),
            format!("ERROR Model {}\n", position(&source, offset))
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
    let output = java(&work, &inputs);
    let model = from_json_ast(&fs::read_to_string(output.join("model.json")).unwrap()).unwrap();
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
