//! Explicit Java SPI support for trusted, already resolved Smithy classpaths.

mod session;

use std::cell::RefCell;
use std::ffi::OsStr;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::str::FromStr;

use rusty_smithy_build::{
    PluginContext, ProjectionConfig, ProjectionValidation, SmithyBuild, SmithyBuildPlugin,
    parse_json_value,
};
use serde::{Deserialize, Serialize};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use session::Session;

const NATIVE_PLUGINS: &[&str] = &["model", "sources", "build-info", "nullabilityReport", "run"];

#[derive(Deserialize)]
struct Provider {
    name: String,
    class: String,
    valid: bool,
    after: Vec<String>,
    before: Vec<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Providers {
    plugins: Vec<Provider>,
    transforms: Vec<String>,
    #[serde(default)]
    logging_configured: bool,
    #[serde(default)]
    projection_validation: bool,
}

#[derive(Deserialize)]
struct Validated {
    events: Vec<Value>,
    error: Option<String>,
}

#[derive(Deserialize)]
struct Transformed<'a> {
    #[serde(borrow)]
    model: &'a RawValue,
    queued: Vec<String>,
}

#[derive(Deserialize)]
struct Generated {
    files: Vec<PathBuf>,
    shared: Vec<PathBuf>,
}

struct JavaPlugin {
    session: Rc<RefCell<Session>>,
    provider: Provider,
}

/// Controls root JUL logging in the Java provider process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum JavaLogging {
    /// Leave JVM logging as configured by the caller or JDK.
    #[default]
    JvmDefault,
    /// Use `WARNING` unless the JVM has an explicit JUL configuration.
    SmithyDefault,
    /// Set the root logger and its handlers to a JUL threshold.
    Level(i32),
}

impl FromStr for JavaLogging {
    type Err = String;

    fn from_str(level: &str) -> Result<Self, Self::Err> {
        let threshold = match level {
            "OFF" => i32::MAX,
            "SEVERE" => 1000,
            "WARNING" => 900,
            "INFO" => 800,
            "CONFIG" => 700,
            "FINE" => 500,
            "FINER" => 400,
            "FINEST" => 300,
            "ALL" => i32::MIN,
            _ => level
                .parse()
                .map_err(|_| format!("unknown JUL level `{level}`"))?,
        };
        Ok(Self::Level(threshold))
    }
}

impl JavaLogging {
    /// Show only JUL `SEVERE` records and above.
    pub const SEVERE: Self = Self::Level(1000);
}

/// Discover and register Java build plugins using `java` on PATH.
///
/// Discovery executes provider code. Only pass a trusted classpath containing
/// Smithy, the plugins and their dependencies. Standard plugins stay native.
///
/// # Errors
/// Returns JDK startup, compilation, SPI discovery, registration and protocol errors.
pub fn register(build: &mut SmithyBuild, classpath: &OsStr) -> Result<(), String> {
    register_with_classes(build, classpath, None)
}

/// Register providers using an optional trusted directory of precompiled bridge classes.
/// Discovery, transforms and plugins share a JVM until their registration is dropped.
///
/// # Errors
/// Returns launch, discovery, registration and protocol errors, including missing bridge classes.
pub fn register_with_classes(
    build: &mut SmithyBuild,
    classpath: &OsStr,
    classes: Option<&Path>,
) -> Result<(), String> {
    register_with_logging(build, classpath, classes, JavaLogging::JvmDefault)
}

/// Register providers with an optional precompiled bridge and a JUL logging policy.
/// The policy applies before discovery and to all invocations in this JVM.
/// Invalid or duplicate plugin names leave all build registrations unchanged.
///
/// # Errors
/// Returns launch, discovery, registration and protocol errors, including bridge classes
/// that do not support the selected logging policy.
pub fn register_with_logging(
    build: &mut SmithyBuild,
    classpath: &OsStr,
    classes: Option<&Path>,
    logging: JavaLogging,
) -> Result<(), String> {
    if classpath.is_empty() {
        return Err("expected an explicit Java classpath".into());
    }
    let (session, output) = Session::start(classpath, classes, logging)?;
    let providers: Providers = serde_json::from_slice(&output)
        .map_err(|e| format!("invalid Java plugin list: {e}; recompile bridge classes"))?;
    if logging != JavaLogging::JvmDefault && !providers.logging_configured {
        return Err("Java plugin bridge does not support logging; recompile bridge classes".into());
    }
    if !providers.projection_validation {
        return Err(
            "Java plugin bridge does not support projection validation; recompile bridge classes"
                .into(),
        );
    }
    let session = Rc::new(RefCell::new(session));
    let plugins = providers.plugins.into_iter().filter_map(|provider| {
        // Older precompiled bridges still report native plugins.
        if NATIVE_PLUGINS.contains(&provider.name.as_str()) {
            return None;
        }
        let source = format!("Java {}", provider.class);
        let plugin = JavaPlugin {
            session: Rc::clone(&session),
            provider,
        };
        Some((source, plugin))
    });
    build.try_register_plugins(plugins)?;
    let validator = Rc::clone(&session);
    build.register_projection_validator(move |model, removed_traits| {
        let input = json!({"validate":true, "model":model, "removedTraits":removed_traits});
        let bytes = validator
            .borrow_mut()
            .invoke(input.to_string().as_bytes())?;
        let Validated { events, error } = serde_json::from_slice(&bytes)
            .map_err(|e| format!("invalid Java validation result: {e}"))?;
        Ok(ProjectionValidation { events, error })
    });
    for name in providers.transforms {
        let session = Rc::clone(&session);
        build.register_transform(name.clone(), move |context| {
            let roots = serde_json::to_value(context.source_roots).map_err(|e| e.to_string())?;
            let input = json!({
                "transform":name, "settings":context.settings, "roots":roots,
                "model":context.model.to_string(), "original":context.original_json,
                "projectionName":context.projection_name, "removedTraits":context.removed_traits
            });
            let bytes = session.borrow_mut().invoke(input.to_string().as_bytes())?;
            let result: Transformed<'_> =
                serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
            *context.model = parse_json_value(result.model.get())?;
            Ok(result.queued)
        });
    }
    Ok(())
}

impl SmithyBuildPlugin for JavaPlugin {
    fn requires_prelude(&self, _settings: &Value) -> bool {
        false
    }

    fn requires_valid_model(&self) -> bool {
        self.provider.valid
    }
    fn name(&self) -> &str {
        &self.provider.name
    }

    fn order(&self) -> rusty_smithy_build::PluginOrder<'_> {
        rusty_smithy_build::PluginOrder {
            after: self.provider.after.iter().map(String::as_str).collect(),
            before: self.provider.before.iter().map(String::as_str).collect(),
        }
    }

    fn execute(&self, context: &mut PluginContext<'_>) -> Result<(), String> {
        let request = request(self.name(), context)?;
        let output = self.session.borrow_mut().invoke(&request)?;
        let generated: Generated =
            serde_json::from_slice(&output).map_err(|e| format!("invalid Java manifest: {e}"))?;
        for path in generated.files {
            context.manifest.add_file(&path)?;
        }
        for path in generated.shared {
            context.shared.add_file(&path)?;
        }
        Ok(())
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Request<'a> {
    plugin: &'a str,
    projection_name: &'a str,
    projection: &'a ProjectionConfig,
    roots: &'a [PathBuf],
    #[serde(skip_serializing_if = "Option::is_none")]
    artifact: Option<&'a str>,
    settings: &'a Value,
    output: &'a Path,
    shared: &'a Path,
    shared_files: &'a std::collections::BTreeSet<PathBuf>,
    sources: String,
    imports: String,
}

fn request(name: &str, context: &PluginContext<'_>) -> Result<Vec<u8>, String> {
    let mut imports = parse_json_value(context.original_json()?)?;
    let mut sources = json!({"smithy": imports["smithy"], "shapes": {}, "metadata": {}});
    for (section, keys) in [
        ("shapes", context.source_ids),
        ("metadata", context.source_metadata),
    ] {
        if let Some(entries) = imports.get_mut(section).and_then(Value::as_object_mut) {
            entries.retain(|key, entry| {
                if keys.contains(key) {
                    sources[section][key] = entry.take();
                    false
                } else {
                    true
                }
            });
        }
    }
    serde_json::to_vec(&Request {
        plugin: name,
        projection_name: context.projection_name,
        projection: context.projection,
        roots: context.source_roots,
        artifact: context.id.split_once("::").map(|(_, alias)| alias),
        settings: context.settings,
        output: context.manifest.base_dir(),
        shared: context.shared.base_dir(),
        shared_files: context.shared.files(),
        sources: sources.to_string(),
        imports: imports.to_string(),
    })
    .map_err(|e| e.to_string())
}

/// Resolve trusted Maven dependencies using the Smithy CLI on the supplied classpath.
/// The returned JARs can contain both models and executable providers.
///
/// # Errors
/// Returns resolution or JVM errors. Does not include repository credentials in diagnostics.
pub fn resolve_maven(
    classpath: &OsStr,
    request: &rusty_smithy_build::MavenConfig,
) -> Result<Vec<PathBuf>, String> {
    if classpath.is_empty() {
        return Err("missing Smithy CLI classpath".into());
    }
    let input = serde_json::to_vec(request).map_err(|e| e.to_string())?;
    let output = run_resolver(classpath, &input).map_err(
        |_| "Maven resolution failed; check the Smithy CLI classpath, repositories and coordinates",
    )?;
    serde_json::from_slice(&output).map_err(|e| format!("invalid Maven resolver response: {e}"))
}

fn run_resolver(classpath: &OsStr, input: &[u8]) -> Result<Vec<u8>, String> {
    let io_error = |e| format!("Java plugin bridge: {e}");
    let directory = tempfile::tempdir().map_err(io_error)?;
    let source = directory.path().join("Resolve.java");
    std::fs::write(&source, include_str!("Resolve.java")).map_err(io_error)?;
    let mut child = Command::new("java")
        .arg("--class-path")
        .arg(classpath)
        .arg(source)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(io_error)?;
    let mut stdin = child.stdin.take().ok_or("missing Java stdin")?;
    // Drain diagnostics while writing large models, even on early JVM failure.
    std::thread::scope(|scope| {
        let writer = scope.spawn(move || stdin.write_all(input));
        let output = child.wait_with_output().map_err(io_error)?;
        if !output.status.success() {
            return Err(format!(
                "Java plugin bridge ({}): {}",
                output.status,
                String::from_utf8_lossy(&output.stderr).trim()
            ));
        }
        writer
            .join()
            .map_err(|_| "Java stdin writer failed")?
            .map_err(io_error)?;
        Ok(output.stdout)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusty_smithy_build::{BuildConfig, TransformConfig};
    use std::{env, fs};

    #[test]
    fn rejects_implicit_current_directory() {
        let mut build = SmithyBuild::new(BuildConfig::default());
        assert!(
            register(&mut build, OsStr::new(""))
                .unwrap_err()
                .contains("classpath")
        );
    }

    fn compile_probe(root: &Path, plugins: &str) -> (std::ffi::OsString, PathBuf) {
        let cp = env::var_os("SMITHY_TEST_CLASSPATH").expect("missing test classpath");
        let services = root.join("META-INF/services");
        fs::create_dir_all(&services).unwrap();
        fs::write(
            services.join("software.amazon.smithy.build.ProjectionTransformer"),
            "Probe$Queue\n",
        )
        .unwrap();
        fs::write(
            services.join("software.amazon.smithy.build.SmithyBuildPlugin"),
            plugins,
        )
        .unwrap();
        assert!(
            Command::new("javac")
                .arg("-cp")
                .arg(&cp)
                .arg("-d")
                .arg(root)
                .arg("fixtures/Probe.java")
                .arg("src/SmithyBridge.java")
                .status()
                .unwrap()
                .success()
        );
        let classes = root.join("bridge");
        fs::create_dir(&classes).unwrap();
        fs::rename(
            root.join("SmithyBridge.class"),
            classes.join("SmithyBridge.class"),
        )
        .unwrap();
        let classpath = env::join_paths(env::split_paths(&cp).chain([root.to_owned()])).unwrap();
        (classpath, classes)
    }

    struct Embedded {
        name: &'static str,
    }

    impl SmithyBuildPlugin for Embedded {
        fn name(&self) -> &'static str {
            self.name
        }

        fn execute(&self, _: &mut PluginContext<'_>) -> Result<(), String> {
            panic!("unexpected embedded plugin execution")
        }
    }

    #[test]
    #[ignore = "requires JDK and SMITHY_TEST_CLASSPATH"]
    fn duplicate_java_names_report_both_classes() {
        let tmp = tempfile::tempdir().unwrap();
        let (classpath, classes) = compile_probe(tmp.path(), "Probe\nProbe$Duplicate\n");
        let mut build = SmithyBuild::new(BuildConfig::default());
        let error = register_with_classes(&mut build, &classpath, Some(&classes)).unwrap_err();
        assert_eq!(
            error,
            "duplicate plugin `fixture`: provided by `Java Probe` and `Java Probe$Duplicate`"
        );
        build
            .try_register_plugin("host", Embedded { name: "fixture" })
            .unwrap();
    }

    #[test]
    #[ignore = "requires JDK and SMITHY_TEST_CLASSPATH"]
    fn java_conflict_preserves_native_build() -> Result<(), String> {
        let tmp = tempfile::tempdir().unwrap();
        let (classpath, classes) = compile_probe(tmp.path(), "Probe\nProbe$Reader\n");
        let source = tmp.path().join("native.smithy");
        // A leaked Java validator would reject this otherwise valid native model.
        fs::write(
            &source,
            r#"$version: "2"
metadata validators = [{name: "EmitEachSelector", id: "Guard", severity: "DANGER",
    message: "unexpected Java validation", configuration: {selector: "[id='test#Local']"}}]
namespace test
string Local
"#,
        )
        .unwrap();
        let projection = ProjectionConfig {
            transforms: vec![TransformConfig {
                name: "queue".into(),
                args: json!({}),
            }],
            ..ProjectionConfig::default()
        };
        let mut build = SmithyBuild::new(BuildConfig {
            sources: vec![source],
            projections: [("sample".into(), projection)].into(),
            output_directory: Some(tmp.path().join("out")),
            ..BuildConfig::default()
        });
        build.register_transform("queue", |_| Ok(Vec::new()));
        build.try_register_plugin("host", Embedded { name: "reader" })?;
        let error = register_with_classes(&mut build, &classpath, Some(&classes)).unwrap_err();
        assert_eq!(
            error,
            "duplicate plugin `reader`: provided by `host` and `Java Probe$Reader`"
        );
        build.try_register_plugin("host", Embedded { name: "fixture" })?;
        let _result = build.build()?;
        Ok(())
    }

    #[test]
    #[ignore = "requires JDK and SMITHY_TEST_CLASSPATH"]
    fn java_service_provider() -> Result<(), String> {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let (classpath, classes) = compile_probe(root, "Probe$Model\nProbe\nProbe$Reader\n");
        let source = root.join("local.smithy");
        let import = root.join("import.smithy");
        fs::write(
            &source,
            "$version: \"2\"\nmetadata tag = {\"$serde_json::private::Number\": \"123\"}\n\
             namespace test\nstring Local\n",
        )
        .unwrap();
        fs::write(
            &import,
            "$version: \"2\"\nmetadata importedTag = {\"$serde_json::private::Number\": \"456\"}\n\
             namespace test\nboolean Imported\n",
        )
        .unwrap();
        let projection = ProjectionConfig {
            transforms: vec![TransformConfig {
                name: "queue".into(),
                args: json!({"next": "strip"}),
            }],
            ..ProjectionConfig::default()
        };
        let config = BuildConfig {
            sources: vec![source],
            imports: vec![import],
            output_directory: Some(root.join("out")),
            projections: [
                ("sample".into(), projection),
                (
                    "strip".into(),
                    ProjectionConfig {
                        is_abstract: true,
                        transforms: vec![TransformConfig {
                            name: "excludeShapesBySelector".into(),
                            args: json!({"selector":"boolean"}),
                        }],
                        ..ProjectionConfig::default()
                    },
                ),
            ]
            .into(),
            plugins: [
                ("fixture::alias".into(), json!({"message": "hello"})),
                ("reader".into(), json!({})),
                ("model".into(), json!({})),
                ("build-info".into(), json!({})),
            ]
            .into(),
            ..BuildConfig::default()
        };
        let mut failing = config.clone();
        failing.output_directory = Some(root.join("failure"));
        failing.plugins.get_mut("fixture::alias").unwrap()["message"] = json!("fail");
        let mut build = SmithyBuild::new(config);
        register(&mut build, &classpath)?;
        let error = build
            .try_register_plugin("host", Embedded { name: "reader" })
            .unwrap_err();
        assert_eq!(
            error,
            "duplicate plugin `reader`: provided by `Java Probe$Reader` and `host`"
        );
        let result = build.build()?;
        assert_eq!(result.artifacts["sample"]["model"].len(), 1);
        assert_eq!(result.artifacts["sample"]["reader"].len(), 1);
        assert!(
            result.artifacts["sample"]["alias"].contains(&root.join("out/sample/alias/result"))
        );
        assert_eq!(
            fs::read_to_string(root.join("out/sample/alias/result")).unwrap(),
            "hello"
        );
        assert_eq!(
            fs::read_to_string(root.join("out/sample/shared/marker")).unwrap(),
            "shared"
        );
        let mut build = SmithyBuild::new(failing);
        register_with_classes(&mut build, &classpath, Some(&classes))?;
        assert!(build.build().unwrap_err().contains("probe failed"));
        assert_eq!(
            fs::read_to_string(root.join("failure/sample/reader/read")).unwrap(),
            "ok"
        );
        Ok(())
    }
}
