//! Executable contract: configuration discovery, projections and plugin outputs.
use serde_json::{Value, json};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use tempfile::TempDir;
use test_case::test_case;

const MODEL: &str = "$version: \"2.1\"\nmetadata demo = 1\nnamespace example\nstructure User { @required name: String, flag: Boolean }\n";

fn project(mut config: Value) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("model")).unwrap();
    fs::write(root.join("model/user.smithy"), MODEL).unwrap();
    config["version"] = json!("1.0");
    config["sources"] = json!(["model"]);
    fs::write(root.join("smithy-build.json"), config.to_string()).unwrap();
    dir
}

fn cli(dir: &TempDir) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_rusty-smithy"));
    let _ = command.current_dir(dir.path());
    command
}

#[test_case(&["validate"], true; "default validation warns")]
#[test_case(&["validate", "--logging", "OFF"], true; "logging off preserves native warnings")]
#[test_case(&["--quiet", "validate"], false; "quiet validation hides warnings")]
#[test_case(&["build", "--quiet"], false; "quiet build hides warnings")]
fn native_warning_output(args: &[&str], visible: bool) {
    let dir = project(json!({}));
    fs::write(dir.path().join("unsupported.txt"), "ignored").unwrap();
    let output = cli(&dir)
        .args(args)
        .arg("unsupported.txt")
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        String::from_utf8_lossy(&output.stderr).contains("Omitting unsupported model file"),
        visible
    );
}

#[test_case(&["--quiet"], "unknown plugin"; "quiet preserves build errors")]
#[test_case(&["--logging", "OFF"], "unknown plugin"; "logging off preserves build errors")]
#[test_case(&["--logging", "INVALID"], "unknown JUL level"; "rejects an invalid JUL level")]
fn logging_errors(args: &[&str], expected: &str) {
    let dir = project(json!({"plugins":{"missing":{}}}));
    let output = cli(&dir).arg("build").args(args).output().unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(expected), "{stderr}");
}

fn compile_logging_probe(root: &Path) -> (std::ffi::OsString, PathBuf) {
    let cp = std::env::var_os("SMITHY_CLI_CP").unwrap();
    let classes = root.join("classes");
    let services = classes.join("META-INF/services");
    fs::create_dir_all(&services).unwrap();
    fs::write(
        services.join("software.amazon.smithy.build.SmithyBuildPlugin"),
        "LoggingProbe\n",
    )
    .unwrap();
    fs::write(
        services.join("software.amazon.smithy.build.ProjectionTransformer"),
        "LoggingProbe$CheckMarker\n",
    )
    .unwrap();
    let bridge = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../rusty-smithy-build-jvm/src/SmithyBridge.java");
    let compiled = Command::new("javac")
        .arg("-cp")
        .arg(&cp)
        .arg("-d")
        .arg(&classes)
        .arg("tests/LoggingProbe.java")
        .arg(bridge)
        .output()
        .unwrap();
    assert!(compiled.status.success(), "{compiled:?}");
    let bridge_classes = root.join("bridge");
    fs::create_dir(&bridge_classes).unwrap();
    fs::rename(
        classes.join("SmithyBridge.class"),
        bridge_classes.join("SmithyBridge.class"),
    )
    .unwrap();
    let classpath = std::env::join_paths(std::env::split_paths(&cp).chain([classes])).unwrap();
    (classpath, bridge_classes)
}

#[test]
#[ignore = "requires JDK and SMITHY_CLI_CP with the pinned Smithy dependencies"]
fn java_provider_logging() {
    let dir = project(json!({"plugins":{"logging-probe":{}}}));
    let root = dir.path();
    let (classpath, bridge_classes) = compile_logging_probe(root);
    let run = |before: &[&str], after: &[&str], precompiled: bool, config: Option<&str>| {
        let mut command = cli(&dir);
        let _ = command
            .env_remove("JAVA_TOOL_OPTIONS")
            .env_remove("_JAVA_OPTIONS")
            .env_remove("JDK_JAVA_OPTIONS")
            .args(before)
            .arg("build")
            .args(after)
            .arg("--classpath")
            .arg(&classpath);
        if precompiled {
            let _ = command.arg("--bridge-classes").arg(&bridge_classes);
        }
        if let Some(config) = config {
            let _ = command.env("JDK_JAVA_OPTIONS", config);
        }
        let output = command.output().unwrap();
        assert!(output.stdout.is_empty(), "{output:?}");
        (
            output.status.success(),
            String::from_utf8(output.stderr).unwrap(),
        )
    };
    let check = |before, after, precompiled, config, levels| {
        let (success, stderr) = run(before, after, precompiled, config);
        assert!(success, "{stderr}");
        assert_provider_levels(&stderr, levels);
    };
    check(&[], &[], false, None, [false, false, true, true]);
    check(
        &["--quiet"],
        &["--logging", "FINE"],
        false,
        None,
        [true, true, true, true],
    );
    check(
        &["--logging", "FINE"],
        &["--quiet"],
        true,
        None,
        [false, false, false, true],
    );
    check(
        &[],
        &["--logging", "OFF"],
        true,
        None,
        [false, false, false, false],
    );
    check(
        &[],
        &["--logging", "OFF", "--logging", "800"],
        true,
        None,
        [false, true, true, true],
    );

    fs::write(
        root.join("logging.properties"),
        "handlers=java.util.logging.ConsoleHandler\n.level=SEVERE\njava.util.logging.ConsoleHandler.level=SEVERE\n",
    )
    .unwrap();
    let config = Some("-Djava.util.logging.config.file=logging.properties");
    check(&[], &[], true, config, [false, false, false, true]);
    check(
        &[],
        &["--logging", "FINE"],
        true,
        config,
        [true, true, true, true],
    );
    assert_eq!(
        fs::read_to_string(root.join("build/smithy/source/logging-probe/result.txt")).unwrap(),
        "success"
    );

    fs::write(
        root.join("smithy-build.json"),
        r#"{"version":"1.0","sources":["model"],"plugins":{"logging-probe":{"fail":true}}}"#,
    )
    .unwrap();
    let (success, stderr) = run(&[], &["--quiet", "--logging", "OFF"], true, None);
    assert!(
        !success && stderr.contains("logging probe failed"),
        "{stderr}"
    );
    assert_provider_levels(&stderr, [false, false, false, false]);
}

fn assert_provider_levels(stderr: &str, visible: [bool; 4]) {
    for phase in ["discovery", "execution"] {
        for (level, expected) in ["fine", "info", "warning", "severe"]
            .into_iter()
            .zip(visible)
        {
            assert_eq!(
                stderr.contains(&format!("probe {phase} {level}")),
                expected,
                "{stderr}"
            );
        }
    }
    assert!(stderr.contains("probe direct stdout"), "{stderr}");
    assert!(stderr.contains("probe direct stderr"), "{stderr}");
}

#[test]
#[ignore = "requires JDK and SMITHY_CLI_CP with the Smithy CLI and its dependencies"]
fn local_maven_model_jar() {
    let dir = project(json!({"maven":{"dependencies":["test:model:1.0"]}}));
    let root = dir.path();
    let artifact_dir = root.join("repo/test/model/1.0");
    fs::create_dir_all(&artifact_dir).unwrap();
    let content = root.join("content/META-INF/smithy");
    fs::create_dir_all(&content).unwrap();
    fs::write(content.join("manifest"), "test.smithy\n").unwrap();
    fs::write(
        content.join("test.smithy"),
        "$version: \"2.0\"\nnamespace demo\nstring FromJar\n",
    )
    .unwrap();
    fs::write(artifact_dir.join("model-1.0.pom"), "<project><modelVersion>4.0.0</modelVersion><groupId>test</groupId><artifactId>model</artifactId><version>1.0</version></project>").unwrap();
    assert!(
        Command::new("jar")
            .current_dir(root)
            .arg("cf")
            .arg(artifact_dir.join("model-1.0.jar"))
            .args(["-C", "content", "."])
            .status()
            .unwrap()
            .success()
    );
    assert!(
        cli(&dir)
            .env(
                "SMITHY_MAVEN_REPOS",
                format!("file://{}/repo", root.display())
            )
            .env("SMITHY_MAVEN_CACHE", root.join("cache"))
            .args(["build", "--resolve-maven", "--classpath"])
            .arg(std::env::var_os("SMITHY_CLI_CP").unwrap())
            .status()
            .unwrap()
            .success()
    );
    let model = artifact(&dir, "build/smithy/source/model/model.json");
    assert_eq!(model["shapes"]["demo#FromJar"]["type"], "string");
}

fn artifact(dir: &TempDir, path: &str) -> Value {
    serde_json::from_slice(&fs::read(dir.path().join(path)).unwrap()).unwrap()
}

fn java_build(dir: &TempDir, classpath: &OsStr) -> Output {
    fs::write(dir.path().join("Probe.java"), include_str!("Probe.java")).unwrap();
    Command::new("java")
        .current_dir(dir.path())
        .arg("-cp")
        .arg(classpath)
        .arg("Probe.java")
        .output()
        .unwrap()
}

fn java_build_with_logging_probe(dir: &TempDir) -> Output {
    let pinned = std::env::var_os("SMITHY_BUILD_JAVA_CP").unwrap();
    let classpath =
        std::env::join_paths(std::env::split_paths(&pinned).chain([dir.path().join("classes")]))
            .unwrap();
    java_build(dir, &classpath)
}

const PROJECTION_GUARD_MODEL: &str = r#"$version: "2.0"
metadata validators = [
    {
        name: "EmitEachSelector"
        id: "ProjectionGuard"
        severity: "SEVERITY"
        message: "Guard triggered"
        configuration: { selector: "[id='example#User']" }
    }
]
metadata suppressions = [{ id: "ProjectionGuard", namespace: "example", reason: "Allow the source model" }]
namespace example
string User
"#;

#[test_case("WARNING", false; "warning permits generation")]
#[test_case("DANGER", true; "danger blocks generation")]
#[ignore = "requires JDK, SMITHY_CLI_CP, and pinned SMITHY_BUILD_JAVA_CP"]
fn java_provider_projection_validation(severity: &str, broken: bool) {
    let mut config = json!({
        "outputDirectory": "java",
        "plugins": {"logging-probe": {}},
        "projections": {
            "unsuppressed": {"transforms": [
                {"name": "excludeMetadata", "args": {"keys": ["suppressions"]}}
            ]}
        }
    });
    if cfg!(unix) {
        config["plugins"]["run::native"] = json!({"command":["sh","-c","touch generated"]});
    }
    let dir = project(config);
    let root = dir.path();
    fs::write(
        root.join("model/user.smithy"),
        PROJECTION_GUARD_MODEL.replace("SEVERITY", severity),
    )
    .unwrap();
    let (classpath, bridge_classes) = compile_logging_probe(root);
    let reference = java_build_with_logging_probe(&dir);
    let rust = cli(&dir)
        .args(["build", "-o", "rust", "--classpath"])
        .arg(&classpath)
        .output()
        .unwrap();

    for (output, directory) in [(reference, "java"), (rust, "rust")] {
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.success(), !broken, "{directory}: {stderr}");
        if broken {
            assert!(stderr.contains("ProjectionGuard"), "{directory}: {stderr}");
            assert!(stderr.contains("Guard triggered"), "{directory}: {stderr}");
        }
        let artifacts = root.join(directory);
        assert!(artifacts.join("source/logging-probe/result.txt").is_file());
        assert_eq!(
            artifacts.join("unsuppressed/model/model.json").is_file(),
            !broken,
            "{directory}: {stderr}"
        );
        if cfg!(unix) {
            assert!(artifacts.join("source/native/generated").is_file());
            assert_eq!(
                artifacts.join("unsuppressed/native/generated").exists(),
                !broken,
                "{directory}: {stderr}"
            );
        }
        assert_eq!(
            artifacts
                .join("unsuppressed/logging-probe/result.txt")
                .exists(),
            !broken,
            "{directory}: {stderr}"
        );
    }
    let info = artifact(&dir, "rust/unsuppressed/build-info/smithy-build-info.json");
    assert!(
        info["validationEvents"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| {
                event["id"] == "ProjectionGuard"
                    && event["severity"] == severity
                    && event["message"] == "Guard triggered"
            }),
        "{info}"
    );
    if broken {
        let native_only = cli(&dir)
            .args([
                "build",
                "-o",
                "native-only",
                "--projection",
                "unsuppressed",
                "--plugin",
                "model",
                "--classpath",
            ])
            .arg(classpath)
            .arg("--bridge-classes")
            .arg(bridge_classes)
            .output()
            .unwrap();
        let stderr = String::from_utf8_lossy(&native_only.stderr);
        assert!(
            !native_only.status.success() && stderr.contains("ProjectionGuard"),
            "{stderr}"
        );
        assert!(
            !root
                .join("native-only/unsuppressed/model/model.json")
                .exists()
        );
    }
}

#[test_case(false; "preserves a marker without its removed definition")]
#[test_case(true; "rejects an unrelated missing definition")]
#[ignore = "requires JDK, SMITHY_CLI_CP, and pinned SMITHY_BUILD_JAVA_CP"]
fn java_provider_after_removing_trait_definitions(add_unknown: bool) {
    let dir = project(json!({
        "outputDirectory": "java",
        "projections": {
            "stripped": {
                "transforms": [
                    {"name": "removeTraitDefinitions"},
                    {"name": "check-marker", "args": {"addUnknown": add_unknown}},
                    {"name": "check-marker"}
                ],
                "plugins": {"logging-probe": {"checkMarker": true}}
            }
        }
    }));
    fs::write(
        dir.path().join("model/user.smithy"),
        "$version: \"2.0\"\nnamespace example\n@trait\nstructure marker {}\n@marker\nstring User\n",
    )
    .unwrap();
    let (classpath, _) = compile_logging_probe(dir.path());
    if !add_unknown {
        let reference = java_build_with_logging_probe(&dir);
        assert!(reference.status.success(), "{reference:?}");
        assert!(
            dir.path()
                .join("java/stripped/logging-probe/result.txt")
                .is_file()
        );
    }
    let output = cli(&dir)
        .args([
            "build",
            "-o",
            "rust",
            "--projection",
            "stripped",
            "--classpath",
        ])
        .arg(classpath)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.success(), !add_unknown, "{stderr}");
    assert_eq!(
        dir.path()
            .join("rust/stripped/logging-probe/result.txt")
            .is_file(),
        !add_unknown,
        "{stderr}"
    );
    if add_unknown {
        assert!(
            stderr.contains("Unable to resolve trait `example#unexpected`"),
            "{stderr}"
        );
    }
}

#[cfg(unix)]
#[test]
#[ignore = "requires SMITHY_BUILD_JAVA_CP with pinned smithy-build and model resources"]
fn compare_all_builtin_plugins_with_java() {
    let dir = project(json!({
        "outputDirectory":"java",
        "plugins":{
            "model::full":{"includePreludeShapes":true},
            "nullabilityReport":{},
            "run::gen":{"command":["sh","-c","cat > input.json"]}
        },
        "projections":{
            "public":{"transforms":[{"name":"excludeMetadata","args":{"keys":["demo"]}}]},
            "limited":{"transforms":[{"name":"excludeTraits","args":{"traits":["smithy.api#internal"]}}]},
            "plain":{"transforms":[{"name":"removeTraitDefinitions"}]}
        }
    }));
    let result = java_build(&dir, &std::env::var_os("SMITHY_BUILD_JAVA_CP").unwrap());
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        cli(&dir)
            .args(["build", "-o", "rust"])
            .status()
            .unwrap()
            .success()
    );
    assert_eq!(
        tree(&dir.path().join("java")),
        tree(&dir.path().join("rust"))
    );
}

#[cfg(unix)]
fn tree(path: &Path) -> Value {
    if path.is_dir() {
        let mut result = json!({});
        for file in fs::read_dir(path).unwrap() {
            let file = file.unwrap();
            result[file.file_name().to_str().unwrap()] = tree(&file.path());
        }
        result
    } else {
        let contents = fs::read_to_string(path).unwrap();
        if path.extension().is_some_and(|ext| ext == "json") {
            serde_json::from_str(&contents).unwrap()
        } else {
            Value::String(contents)
        }
    }
}

#[test]
fn projected_sources_exclude_imports_and_keep_original_bytes() {
    let dir = project(
        json!({"imports":["import.smithy"],"projections":{"public":{}},
        "plugins":{"model::full":{"includePreludeShapes":true},"nullabilityReport":{}}}),
    );
    fs::write(
        dir.path().join("import.smithy"),
        "namespace other\nstructure Imported { id: String }",
    )
    .unwrap();
    assert!(
        cli(&dir)
            .args(["build", "--output", "out"])
            .status()
            .unwrap()
            .success()
    );
    let source = dir.path().join("out/source/sources");
    assert_eq!(
        fs::read_to_string(source.join("manifest")).unwrap(),
        "user.smithy\n"
    );
    assert_eq!(
        fs::read_to_string(source.join("user.smithy")).unwrap(),
        MODEL
    );
    let projected = artifact(&dir, "out/public/sources/model.json");
    assert_eq!(projected["shapes"].as_object().unwrap().len(), 1);
    assert_eq!(projected["shapes"]["example#User"]["type"], "structure");
    let full = artifact(&dir, "out/public/full/model.json");
    assert_eq!(full["shapes"]["smithy.api#String"]["type"], "string");
    assert_eq!(full["shapes"]["other#Imported"]["type"], "structure");
    let report = artifact(&dir, "out/source/nullabilityReport/nullability-report.json");
    assert_eq!(report["example#User"]["name"]["v2-client"], false);
    assert!(report.get("other#Imported").is_none());
    let info = artifact(&dir, "out/public/build-info/smithy-build-info.json");
    assert_eq!(info["projectionName"], "public");
    assert_eq!(info["metadata"]["demo"], 1);
}

#[cfg(unix)]
#[test]
fn plugin_aliases_keep_projection_imports_transforms_and_prelude_isolated() {
    let dir = project(json!({
        "plugins": {
            "run::compact": {"command":["sh","-c","cat > input.json"]},
            "run::full": {"command":["sh","-c","cat > input.json"],"sendPrelude":true},
            "model::withPrelude": {"includePreludeShapes":true}
        },
        "projections": {
            "expanded":{"imports":["extra.smithy"]},
            "public":{"transforms":[{"name":"excludeMetadata","args":["demo"]}]}
        }
    }));
    fs::write(
        dir.path().join("extra.smithy"),
        "namespace other\nstring Extra",
    )
    .unwrap();
    let output = cli(&dir).args(["build", "-o", "out"]).output().unwrap();
    assert!(output.status.success(), "{output:?}");
    let read = |projection: &str, path: &str| artifact(&dir, &format!("out/{projection}/{path}"));
    let source = read("source", "compact/input.json");
    assert_eq!(source["metadata"]["demo"], 1);
    assert!(source["shapes"].get("other#Extra").is_none());
    assert!(source["shapes"].get("smithy.api#String").is_none());
    let expanded = read("expanded", "compact/input.json");
    assert_eq!(expanded["shapes"]["other#Extra"]["type"], "string");
    assert_eq!(expanded, read("expanded", "model/model.json"));
    let public = read("public", "full/input.json");
    assert!(public.get("metadata").is_none());
    assert!(public["shapes"].get("other#Extra").is_none());
    assert_eq!(public["shapes"]["smithy.api#String"]["type"], "string");
    assert_eq!(public, read("public", "withPrelude/model.json"));
}

#[cfg(unix)]
#[test]
fn executable_receives_only_selected_transformed_model() {
    let dir = project(json!({
        "plugins":{"run::gen":{
            "command":["sh","-c", "cat > input.json; printf '%s\\n' \"$SMITHY_PROJECTION_NAME\" \"$SMITHY_ARTIFACT_NAME\" \"$SMITHY_INCLUDES_PRELUDE\" \"$EXTRA\" \"$1\" > env; test \"$SMITHY_PLUGIN_DIR\" = \"$PWD\" && test -f \"$SMITHY_ROOT_DIR/smithy-build.json\"","sh","one arg"],
            "env":{"EXTRA":"test"},"sendPrelude": true}},
        "projections":{"strip":{"abstract":true,"transforms":[{"name":"excludeMetadata","args":["demo"]}]},
          "public":{"transforms":[{"name":"apply","args":["strip"]}]}}
    }));
    assert!(cli(&dir).arg("validate").status().unwrap().success());
    assert!(!dir.path().join("build").exists());
    assert!(
        cli(&dir)
            .args(["build", "--projection", "public", "--plugin", "gen"])
            .status()
            .unwrap()
            .success()
    );
    let root = dir.path().join("build/smithy");
    assert!(!root.join("source").exists());
    assert!(!root.join("strip").exists());
    assert!(!root.join("public/model").exists());
    assert_eq!(
        fs::read_to_string(root.join("public/gen/env")).unwrap(),
        "public\ngen\ntrue\ntest\none arg\n"
    );
    let input = artifact(&dir, "build/smithy/public/gen/input.json");
    assert!(input.get("metadata").is_none());
    assert_eq!(input["shapes"]["smithy.api#String"]["type"], "string");
    assert_eq!(input["shapes"]["example#User"]["type"], "structure");
}

#[test_case(r#""${PROVIDER}":{"dependencies":["a/b:v1"]},"github":{}"#, "Duplicate github key"; "expanded provider")]
#[test_case(r#""${PROVIDER}":{"${FIELD}":["a/b:v1"],"dependencies":[]}"#, "Duplicate github key"; "expanded field")]
#[test_case(r#""${PROVIDER}":{"dependencies":["a/b:v1"]},"${PROVIDER}":{}"#, "Duplicate github key"; "repeated variable provider")]
#[test_case(r#""${PROVIDER}":{"dependencies":["a/b:v1"],"dependencies":[]}"#, "Duplicate github key"; "raw duplicate under variable provider")]
#[test_case(r#""maven":{"dependencies":["a:b:1"]},"\u0024{M}":{}"#, "validation cannot resolve Maven"; "escaped dollar does not activate expansion")]
#[test_case(r#""${M}":{"dependencies":["${MISSING_CHILD}"]},"maven":{}"#, "MISSING_CHILD"; "visit overwritten Maven child")]
#[test_case(r#""${M}":{},"maven":{"dependencies":["a:b:1"]},"${M}":{}"#, "validation cannot resolve Maven"; "coalesce raw keys before expansion")]
#[test_case(r#""${MISSING_KEY}":{"setting":"${MISSING_CHILD}"}"#, "MISSING_CHILD"; "expand opaque child before key")]
fn validates_expanded_config_keys(fields: &str, expected: &str) {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("smithy-build.json"),
        format!(r#"{{"version":"1",{fields}}}"#),
    )
    .unwrap();
    let output = cli(&dir)
        .arg("validate")
        .env("PROVIDER", "github")
        .env("FIELD", "dependencies")
        .env("M", "maven")
        .env_remove("MISSING_CHILD")
        .env_remove("MISSING_KEY")
        .output()
        .unwrap();
    assert!(!output.status.success());
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains(expected), "{message}");
}

#[test_case(&["validate"], "validation cannot resolve Maven"; "validation")]
#[test_case(&["build"], "--resolve-maven"; "native build")]
#[test_case(&["build", "--classpath", "missing"], "--resolve-maven"; "before JVM discovery")]
#[cfg_attr(target_os = "linux", test_case(&["build", "--resolve-maven", "--classpath", "missing"], "--approve-plan"; "before Maven resolution"))]
#[cfg_attr(not(target_os = "linux"), test_case(&["build", "--resolve-maven", "--classpath", "missing"], "require Linux"; "unsupported host before Maven resolution"))]
fn checks_mixed_dependencies_before_resolution(args: &[&str], reason: &str) {
    let dir = project(json!({
        "github":{"dependencies":["owner/repo:v1.2.3"]},
        "maven":{"dependencies":["example:model:1"], "repositories":[{"httpCredentials":"secret"}]}
    }));
    let output = cli(&dir).args(args).env("PATH", "").output().unwrap();
    assert!(!output.status.success());
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains(reason), "{message}");
    assert!(!message.contains("secret"));
    assert!(!dir.path().join("build").exists());
}

#[cfg_attr(target_os = "linux", test_case(json!({"github":{"dependencies":["owner/repo:v1.2.3"]}}),"--approve-plan";"github only"))]
#[cfg_attr(not(target_os = "linux"), test_case(json!({"github":{"dependencies":["owner/repo:v1.2.3"]}}),"require Linux";"github only unsupported host"))]
#[test_case(json!({"outputDirectory":"."}),"inside the build output";"overlap must not discard inputs")]
#[test_case(json!({"maven":{"dependencies":["example:untrusted:1"]}}),"--resolve-maven";"maven requires explicit authorization")]
#[test_case(json!({"plugins":{"absent":{}}}),"unknown plugin";"missing plugin")]
#[test_case(json!({"plugins":{"model::sources":{}}}),"multiple plugins";"collision with default")]
#[test_case(json!({"plugins":{"run":{}}}),"artifact name";"missing alias")]
#[test_case(json!({"plugins":{"run::empty":{"command":[]}}}),"missing command";"empty command")]
#[test_case(json!({"plugins":{"run::bad":{"command":["no-such-smithy-command-580782"]}}}),"no-such-smithy-command";"spawn failure")]
#[cfg_attr(unix,test_case(json!({"plugins":{"run::bad":{"command":["sh","-c","exit 13"]}}}),"13";"nonzero exit"))]
#[test_case(json!({"projections":{"test":{"transforms":[{"name":"missing"}]}}}),"missing";"unknown transform")]
fn reports_failure(config: Value, reason: &str) {
    let dir = project(config);
    let output = cli(&dir).arg("build").output().unwrap();
    assert!(!output.status.success());
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains(reason), "{message}");
}

#[cfg(unix)]
#[test]
fn output_root_symlink_is_rejected() {
    let dir = project(json!({"outputDirectory":"out"}));
    let other = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(other.path(), dir.path().join("out")).unwrap();
    let output = cli(&dir).arg("build").output().unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("symlink"));
    assert!(!other.path().join("source").exists());
}

#[test]
fn rebuilding_does_not_truncate_hard_linked_files() {
    let dir = project(json!({"outputDirectory":"out"}));
    let model = dir.path().join("out/source/model/model.json");
    fs::create_dir_all(model.parent().unwrap()).unwrap();
    let original = dir.path().join("other");
    fs::write(&original, "untouched").unwrap();
    fs::hard_link(&original, &model).unwrap();
    assert!(cli(&dir).arg("build").status().unwrap().success());
    assert_eq!(fs::read_to_string(original).unwrap(), "untouched");
    assert_eq!(
        artifact(&dir, "out/source/model/model.json")["smithy"],
        "2.0"
    );
}

#[test_case(&json!({"name":"excludeShapesBySelector","args":{"selector":"union"}}), true; "exclude empty union")]
#[test_case(&json!({"name":"includeClosures","args":{"closures":["example#KeptClosure"]}}), true; "include closure without empty union")]
#[test_case(&json!({"name":"excludeShapesBySelector","args":{"selector":"boolean"}}), false; "reject unrepaired empty union")]
fn selectors_can_inspect_an_empty_intermediate_union(next: &Value, repaired: bool) {
    let dir = project(json!({"projections":{"filtered":{"transforms":[
        {"name":"excludeShapesBySelector","args":{"selector":"[id|name = Text]"}},
        next
    ]}}}));
    fs::write(
        dir.path().join("model/user.smithy"),
        r#"$version: "2.0"
metadata shapeClosures = [{id: "example#KeptClosure", includeBySelector: "[id|name = Kept]"}]
namespace example
string Text
union Choice { value: Text }
string Kept
"#,
    )
    .unwrap();
    let output = cli(&dir)
        .args(["build", "--projection", "filtered"])
        .output()
        .unwrap();
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    let model_path = "build/smithy/filtered/model/model.json";
    assert_eq!(output.status.success(), repaired, "{diagnostic}");
    if repaired {
        assert_eq!(
            artifact(&dir, model_path)["shapes"],
            json!({"example#Kept":{"type":"string"}})
        );
    } else {
        assert!(
            diagnostic.contains(
                "invalid projected model: union example#Choice requires at least one member"
            ),
            "{diagnostic}"
        );
        assert!(!dir.path().join(model_path).exists());
    }
}

#[test]
fn broken_projection_runs_only_diagnostic_plugins() {
    let dir = project(json!({"projections":{"broken":{"transforms":[
        {"name":"changeTypes","args":{"shapeTypes":{"example#User":"union"}}}
    ]}}}));
    let output = cli(&dir)
        .args(["build", "--projection", "broken"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    let diagnostic = String::from_utf8_lossy(&output.stderr);
    assert!(
        diagnostic.contains("invalid projected model"),
        "{diagnostic}"
    );
    let info = artifact(
        &dir,
        "build/smithy/broken/build-info/smithy-build-info.json",
    );
    assert_eq!(info["validationEvents"][0]["severity"], "ERROR");
    assert!(
        !dir.path()
            .join("build/smithy/broken/model/model.json")
            .exists()
    );
}
