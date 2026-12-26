//! CLI projection behavior for removed trait definitions.

use std::fs;
use std::process::Command;

use serde_json::{Value, json};
use test_case::test_case;

#[test_case(&[], "", None; "retain applications after removing definitions")]
#[test_case(&[json!({"name":"includeShapesBySelector","args":{"selector":"[trait|example#Marker]"}})], "", None; "select by retained trait")]
#[test_case(&[json!({"name":"flattenAndRemoveMixins"})], "", None; "flatten with retained trait")]
#[test_case(&[], "@Missing", Some("unknown trait example#Missing"); "reject undeclared traits")]
fn remove_trait_definitions(
    following_transforms: &[Value],
    extra_trait: &str,
    expected_error: Option<&str>,
) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("model.smithy"),
        format!(
            "$version: \"2\"\nnamespace example\n@trait structure Marker {{}}\n@Marker {extra_trait} string Name\n"
        ),
    )
    .unwrap();
    let mut transforms = vec![json!({"name":"removeTraitDefinitions"})];
    transforms.extend_from_slice(following_transforms);
    fs::write(
        root.join("smithy-build.json"),
        json!({
            "version":"1.0",
            "sources":["model.smithy"],
            "projections":{"plain":{"transforms":transforms}}
        })
        .to_string(),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rusty-smithy"))
        .current_dir(root)
        .args(["build", "--projection", "plain"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    if let Some(error) = expected_error {
        assert!(!output.status.success());
        assert!(stderr.contains(error), "{stderr}");
        return;
    }
    assert!(output.status.success(), "{stderr}");
    let model: Value = serde_json::from_slice(
        &fs::read(root.join("build/smithy/plain/model/model.json")).unwrap(),
    )
    .unwrap();
    let shapes = &model["shapes"];
    assert!(shapes.get("example#Marker").is_none());
    assert_eq!(
        shapes["example#Name"]["traits"]["example#Marker"],
        json!({})
    );
}
