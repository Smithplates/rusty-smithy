use std::env;
use std::ffi::OsStr;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use rusty_smithy_build_github::{AssetEvidence, Metadata, ReleasePin};
use rusty_smithy_dependency_cache::{Blob, Cache, Lock};
use serde_json::{Value, json};

use super::github_fixture::{
    CONFIG, HOST, LOCK, PROJECT_MODEL, RELEASE_MODEL, blob, failure, model_jar, success,
};

const MAVEN: &str = "test:mixed-provider:1.0";
const ARTIFACT: &str = "test/mixed-provider/1.0/mixed-provider-1.0.jar";
const GITHUB: &str = "test/tools:v1";
const EXECUTABLE: &[u8] =
    b"#!/bin/sh\n: > \"$SMITHY_ROOT_DIR/github-started\"\nexec /bin/cat > model.json\n";

fn store_blob(cache: &Cache, raw: &[u8]) -> Blob {
    let blob = blob(raw);
    cache.put_verified(blob, raw).unwrap();
    blob
}

fn seed_publisher(root: &Path, cache: &Path) {
    let releases = Cache::new(cache.join("github/releases")).unwrap();
    let assets = [("report", EXECUTABLE), ("tools.smithy", RELEASE_MODEL)]
        .into_iter()
        .enumerate()
        .map(|(i, (asset, raw))| {
            let asset_id = i as u64 + 1;
            let blob = store_blob(&releases, raw);
            AssetEvidence {
                asset: asset.into(),
                asset_id,
                url: format!("https://api.github.com/repos/test/tools/releases/assets/{asset_id}"),
                size: blob.size,
                sha256: blob.sha256.to_string(),
            }
        })
        .collect::<Vec<_>>();
    let manifest = json!({
        "schemaVersion":1,"name":"Test tools","description":"Exercise mixed providers",
        "version":"1.0.0","authors":["Test Publisher"],
        "plugins":[{"name":"report","protocol":"smithy-run-v1","args":[],
            "targets":{(HOST):{"asset":"report","sha256":assets[0].sha256}}}],
        "models":[{"asset":"tools.smithy","sha256":assets[1].sha256}]
    });
    let blob = store_blob(&releases, &serde_json::to_vec(&manifest).unwrap());
    let pin = ReleasePin {
        repository: "test/tools".into(),
        repository_id: 100,
        tag: "v1".into(),
        release_id: 200,
        published_at: "2026-01-02T00:00:00Z".into(),
        manifest: serde_json::from_value(manifest).unwrap(),
        metadata: Metadata::Tagged {
            commit: "a".repeat(40),
            size: blob.size,
            sha256: blob.sha256.to_string(),
        },
        assets,
    };
    // Seed the private receipt left by a publisher-verified fetch.
    let receipts = Cache::new(cache.join("github/unregistered")).unwrap();
    let _receipt = store_blob(&receipts, &serde_json::to_vec(&pin).unwrap());
    Lock {
        schema_version: 1,
        packages: [(GITHUB.into(), json!({"position":0,"review":null,"pin":pin}))].into(),
    }
    .write(root, None)
    .unwrap();
}

struct Project {
    _temporary: tempfile::TempDir,
    root: PathBuf,
    cache: PathBuf,
}

impl Project {
    fn new() -> Self {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("project");
        let cache = temporary.path().join("private");
        let repository = root.join("repository");
        fs::create_dir_all(&repository).unwrap();
        fs::write(root.join("model.smithy"), PROJECT_MODEL).unwrap();
        model_jar(&root.join("local.jar"));

        // No registries are consulted. A pinned publisher receipt and an
        // explicit opt-in still exercise the ordinary GitHub build path.
        let config = json!({
            "version":"1.0","sources":["model.smithy"],"imports":["local.jar"],
            "outputDirectory":"out",
            "github":{"dependencies":[GITHUB],"repositories":[]},
            "maven":{"dependencies":[MAVEN],
                "repositories":[{"url":format!("file://{}/", repository.display())}]},
            "projections":{"public":{
                "transforms":[{"name":"excludeShapesByTag","args":{"tags":["internal"]}}],
                "plugins":{
                    "report::publisher":{},
                    "mixed-provider::java":{},
                    "run::plain":{"command":["/bin/sh","-ec",
                        ": > \"$SMITHY_ROOT_DIR/run-started\"; exec /bin/cat > projected.json"]},
                    "sources::inputs":{}
                }
            }}
        });
        fs::write(root.join(CONFIG), config.to_string()).unwrap();
        seed_publisher(&root, &cache);
        Self {
            _temporary: temporary,
            root,
            cache,
        }
    }

    fn command(&self, action: &str, path: &OsStr) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_rusty-smithy"));
        let _ = command
            .current_dir(&self.root)
            .env_clear()
            .env("PATH", path)
            .env("SMITHY_MAVEN_CACHE", self.root.join("maven-cache"))
            .arg("--cache-dir")
            .arg(&self.cache)
            .args([action, "--allow-unregistered", GITHUB]);
        command
    }

    fn assert_idle(&self) {
        for path in [
            "out",
            "maven-cache",
            "java-started",
            "java-constructed",
            "github-started",
            "run-started",
        ] {
            assert!(!self.root.join(path).exists(), "{path} was created");
        }
    }
}

#[test]
fn mixed_commands_check_consent_before_starting_java() {
    let project = Project::new();
    let bin = project.root.join("bin");
    fs::create_dir(&bin).unwrap();
    let java = bin.join("java");
    fs::write(&java, "#!/bin/sh\n: > java-started\nexit 1\n").unwrap();
    fs::set_permissions(java, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |action, args: &[&str]| {
        project
            .command(action, bin.as_os_str())
            .args(args)
            .output()
            .unwrap()
    };

    let lock = fs::read(project.root.join(LOCK)).unwrap();
    success(&run("fetch", &["--offline", "--locked"]));
    let classpath = ["--classpath", "trusted-jvm"];
    let approved_maven = ["--classpath", "trusted-jvm", "--resolve-maven"];
    failure(&run("plan", &classpath), "--resolve-maven");
    let plan = run("plan", &approved_maven);
    success(&plan);
    let digest = std::str::from_utf8(&plan.stdout).unwrap().trim();
    failure(
        &run(
            "build",
            &["--classpath", "trusted-jvm", "--approve-plan", digest],
        ),
        "--resolve-maven",
    );
    failure(&run("build", &approved_maven), "--approve-plan");
    failure(
        &run(
            "build",
            &[
                "--offline",
                "--classpath",
                "trusted-jvm",
                "--resolve-maven",
                "--approve-plan",
                digest,
            ],
        ),
        "Maven resolution is unavailable offline",
    );
    failure(&run("validate", &[]), "validation cannot resolve Maven");
    project.assert_idle();
    assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), lock);
}

fn make_maven_provider(root: &Path, classpath: &OsStr) {
    let content = root.join("provider-classes");
    let model = content.join("META-INF/smithy");
    let services = content.join("META-INF/services");
    fs::create_dir_all(&model).unwrap();
    fs::create_dir_all(&services).unwrap();
    fs::write(model.join("manifest"), "extra.smithy\n").unwrap();
    fs::write(
        model.join("extra.smithy"),
        "$version: \"2.0\"\nnamespace maven\nstring Imported\n",
    )
    .unwrap();
    fs::write(
        services.join("software.amazon.smithy.build.SmithyBuildPlugin"),
        "MixedProvider\n",
    )
    .unwrap();
    let mut javac = Command::new("javac");
    let _ = javac
        .arg("-cp")
        .arg(classpath)
        .arg("-d")
        .arg(&content)
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/MixedProvider.java"));
    success(&javac.output().unwrap());

    let jar = root.join("repository").join(ARTIFACT);
    fs::create_dir_all(jar.parent().unwrap()).unwrap();
    fs::write(
        jar.with_extension("pom"),
        "<project><modelVersion>4.0.0</modelVersion><groupId>test</groupId><artifactId>mixed-provider</artifactId><version>1.0</version></project>",
    )
    .unwrap();
    success(
        &Command::new("jar")
            .arg("cf")
            .arg(jar)
            .arg("-C")
            .arg(content)
            .arg(".")
            .output()
            .unwrap(),
    );
}

#[test]
#[ignore = "requires JDK and SMITHY_CLI_CP with the Smithy CLI and its dependencies"]
fn approved_build_combines_maven_github_local_jar_and_plain_run() {
    let project = Project::new();
    let lock = fs::read(project.root.join(LOCK)).unwrap();
    let classpath = env::var_os("SMITHY_CLI_CP").unwrap();
    let path = env::var_os("PATH").unwrap();
    make_maven_provider(&project.root, &classpath);
    let plan = project
        .command("plan", &path)
        .args(["--resolve-maven", "--classpath"])
        .arg(&classpath)
        .output()
        .unwrap();
    success(&plan);
    project.assert_idle();

    let digest = std::str::from_utf8(&plan.stdout).unwrap().trim();
    let build = project
        .command("build", &path)
        .args([
            "--locked",
            "--approve-plan",
            digest,
            "--resolve-maven",
            "--classpath",
        ])
        .arg(&classpath)
        .output()
        .unwrap();
    success(&build);
    assert!(
        String::from_utf8_lossy(&build.stderr).contains("lock does not pin Maven dependencies")
    );
    assert_eq!(
        fs::read(project.root.join("maven-cache").join(ARTIFACT)).unwrap(),
        fs::read(project.root.join("repository").join(ARTIFACT)).unwrap()
    );
    assert_eq!(
        fs::read_to_string(project.root.join("java-constructed")).unwrap(),
        "mixed-provider"
    );
    let output = project.root.join("out/public");
    assert_eq!(
        fs::read_to_string(output.join("java/result.txt")).unwrap(),
        "public"
    );
    let run: Value =
        serde_json::from_slice(&fs::read(output.join("plain/projected.json")).unwrap()).unwrap();
    let publisher: Value =
        serde_json::from_slice(&fs::read(output.join("publisher/model.json")).unwrap()).unwrap();
    assert_eq!(run["shapes"], publisher["shapes"]);
    let shapes = run["shapes"].as_object().unwrap();
    for id in [
        "project#Visible",
        "local#Imported",
        "release#Payload",
        "maven#Imported",
    ] {
        assert!(shapes.contains_key(id), "missing {id}");
    }
    assert!(!shapes.contains_key("project#Hidden"));
    let source: Value =
        serde_json::from_slice(&fs::read(output.join("inputs/model.json")).unwrap()).unwrap();
    assert!(
        source["shapes"]
            .as_object()
            .unwrap()
            .keys()
            .eq(["project#Visible"])
    );
    assert_eq!(fs::read(project.root.join(LOCK)).unwrap(), lock);
}
