# rusty-smithy-build-jvm

Run Java Smithy build plugins and projection transformers from the stock
CLI or an embedded Rust build. If you only need the native plugins, omit
`--classpath` and skip the JDK.

**Discovery runs Java constructors with your permissions**, even before
you select a plugin to run. Review the JARs, service registrations and
dependencies first. Use a compatible JDK on `PATH` and set `cp` to a
classpath of absolute paths containing Smithy Build, your providers, their
dependencies and `META-INF/services` resources.

## Run a Java plugin

In a project with `smithy-build.json`, add the provider's advertised name
under `plugins`. For example, `"my-plugin::client": {}` runs `my-plugin`
with empty settings and names its artifact `client`.

```sh
rusty-smithy build --classpath "$cp"
```

Check the provider's expected files in `build/smithy/source/client/` for
the default projection and output directory. `model`, `sources`, `build-info`,
`nullabilityReport` and `run` stay native. For other names Rust rejects
duplicate plugins before installing any registrations from this JVM. Use
the reported class names to remove the conflict. Smithy Java `4a9450b`
instead takes the first match.

### Resolve Maven dependencies

For a config with `maven.dependencies`, set `smithy_cli_cp` to a trusted
classpath that also includes Smithy CLI and its dependencies:

```sh
rusty-smithy build --classpath "$smithy_cli_cp" --resolve-maven
```

This can **download and execute code**. A separate JVM invokes
`MavenDependencyResolver` first. Rust adds the resolved JARs both as
model imports and to the discovery classpath. The GitHub lock does not
pin them. `validate` and offline builds cannot resolve Maven dependencies;
use local imports for models instead.

`SMITHY_MAVEN_CACHE` selects the cache. `SMITHY_MAVEN_REPOS` supplies
pipe-separated URLs before configured repositories. Maven Central is the
default if neither source supplies repositories and the variable is unset.

## Embed the bridge

Add this crate and `rusty-smithy-build` as path dependencies. For a local
configuration without unresolved dependencies, combine classpath entries
with `std::env::join_paths` and pass the result to `generate`:

```rust
use rusty_smithy_build::{BuildConfig, SmithyBuild};
use std::{ffi::OsStr, path::Path};

fn generate(classpath: &OsStr) -> Result<(), String> {
    let config = BuildConfig::load(Path::new("smithy-build.json"))?;
    let mut build = SmithyBuild::new(config);
    rusty_smithy_build_jvm::register(&mut build, classpath)?;
    for warning in build.build()?.warnings {
        eprintln!("{warning}");
    }
    Ok(())
}
```

By default `java` compiles a temporary source file once per registration.
To reuse compiled classes across starts, set `project` to your project's
absolute directory and compile from the workspace root:

```sh
javac -proc:none -cp "$cp" -d target/bridge \
  crates/rusty-smithy-build-jvm/src/SmithyBridge.java
bridge="$PWD/target/bridge"
(cd "$project" && rusty-smithy build --classpath "$cp" --bridge-classes "$bridge")
```

The class directory precedes `cp`; trust it as code. Recompile when the
JDK, Smithy dependencies or bridge changes.
In Rust call `register_with_classes(&mut build, classpath, Some(directory))`.

### Logging

The CLI sets the root Java Util Logging (JUL) logger and its handlers to
`WARNING` unless the JVM specifies a logging config file, class or manager.
`register` and `register_with_classes` leave JVM defaults alone. To match
the CLI use `register_with_logging` with `JavaLogging::SmithyDefault`.

```sh
rusty-smithy build --classpath "$cp" --logging FINE
rusty-smithy build --classpath "$cp" --quiet
```

`--logging` accepts `OFF`, `SEVERE`, `WARNING`, `INFO`, `CONFIG`, `FINE`,
`FINER`, `FINEST`, `ALL` or an integer threshold (`FINE` is `500`).
`--quiet` selects `SEVERE` and hides CLI warnings on success.
A later `--logging` changes the threshold, not that CLI behavior. Neither
option filters direct writes, other logging frameworks or provider-installed
handlers. Even `OFF` leaves build errors visible.

### Protocol

One JVM handles discovery, transforms, projection validation and plugins
serially. Static state can persist. Transformers may queue more projections.
Java receives the source roots, but rebuilding from JSON loses exact file
and span information. Original source entries use the first root for
classification. The bridge exchanges manifest entries rather than scanning
for output.

Java validates reconstructed projections before generation. Broken models
skip plugins requiring valid input, including native ones. Java plugins and
`build-info` receive those events. `removeTraitDefinitions` preserves uses
of deliberately removed traits; other unresolved traits still fail.
`filterSuppressions` uses the original model's Java validation events.

Discovery has a 60-second timeout. The bridge redirects provider stdout
to stderr. Send JVM logs to stderr or a file too: stdout carries framed
replies (`RSB2`, signed length, UTF-8 JSON or an error). Rust never retries
a broken connection. Dropping the last adapter stops the child.

## Local verification

The reference setup uses JDK 25 and Smithy
`4a9450b5a32d46e16cec876c0c1c0ec0948d593a`. With the two classpaths above,
run these opt-in tests from the workspace root. The first compiles and
registers the [probe](fixtures/Probe.java) in a temporary service directory.

```sh
SMITHY_TEST_CLASSPATH="$cp" cargo test --locked -p rusty-smithy-build-jvm -- --include-ignored
SMITHY_CLI_CP="$smithy_cli_cp" cargo test --locked -p rusty-smithy-cli local_maven -- --ignored
SMITHY_CLI_CP="$smithy_cli_cp" cargo test --locked -p rusty-smithy-cli java_provider_logging -- --ignored
```
