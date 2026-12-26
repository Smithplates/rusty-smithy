//! Executable coverage of reserved-looking JSON keys introduced by expansion.

use std::fs;
use std::process::Command;

#[test]
fn passes_expanded_literal_keys_to_transform_validation() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("smithy-build.json"),
        r#"{
            "version": "1.0",
            "ignoreMissingPlugins": true,
            "plugins": {"custom": {"${MARKER}": "123"}},
            "projections": {
                "custom": {
                    "transforms": [{
                        "name": "flattenAndRemoveMixins",
                        "args": {"${MARKER}": "123"}
                    }]
                }
            }
        }"#,
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_rusty-smithy"))
        .current_dir(dir.path())
        .env("MARKER", "$serde_json::private::Number")
        .args(["build", "--projection", "custom"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("unsupported argument: $serde_json::private::Number"),
        "{stderr}"
    );
}
