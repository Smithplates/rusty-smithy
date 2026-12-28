# rusty-smithy-build-jvm

Add this crate and `rusty-smithy-build` as path dependencies. Supply an
already resolved, trusted Java classpath containing Smithy Build, its
dependencies, and plugin providers with their `META-INF/services` resources.
Discovery executes provider constructors with the caller's privileges.
Use absolute paths and a JDK on `PATH` compatible with the classpath.

```rust
use rusty_smithy_build::{BuildConfig, SmithyBuild};
use std::{ffi::OsStr, path::Path};

fn generate(classpath: &OsStr) -> Result<(), String> {
    let mut build = SmithyBuild::new(BuildConfig::load(Path::new("smithy-build.json"))?);
    rusty_smithy_build_jvm::register(&mut build, classpath)?;
    build.build()?;
    Ok(())
}
```

Use `std::env::join_paths` to combine local JARs and directories. Configure
providers by name under `plugins`, e.g. `"my-plugin::client": {}`. Java
`ProjectionTransformer` providers can also queue additional projections.
`model`, `sources`, `build-info`, `nullabilityReport`, and `run` stay native.
Discovery skips Java providers with those names. For other names the bridge
reports every provider class. Smithy Java `4a9450b` selects the first match;
Rust rejects conflicts before installing any plugins, transforms or validators
from this JVM. For example, two classes advertising `client` produce
``duplicate plugin `client`: provided by `Java a.Client` and `Java b.Client` ``.
Recompile older bridge classes that omit the provider class from discovery.

```sh
rusty-smithy build --classpath "$cp"
rusty-smithy build --classpath "$smithy_cli_cp" --resolve-maven
```

Only the second command enables Maven resolution. Supply the Smithy CLI,
Build and their dependencies on the classpath. The adapter calls Java's
`MavenDependencyResolver`, adds resolved JARs to imports and discovers
providers on the combined classpath. **This can download and execute code.**
Use `SMITHY_MAVEN_CACHE` for the cache and `SMITHY_MAVEN_REPOS` for
pipe-separated repository URLs. Maven Central is the default when neither
the environment nor the configuration specifies repositories.

Discovery, transformations and plugin calls share one JVM per registration.
The default launches a temporary Java source file once. To avoid compiling it
on each CLI start, compile the matching bridge from the workspace root:

```sh
javac -proc:none -cp "$cp" -d target/bridge \
  crates/rusty-smithy-build-jvm/src/SmithyBridge.java
rusty-smithy build --classpath "$cp" --bridge-classes target/bridge
```

Use the same JDK and Smithy dependencies when compiling and running. Rebuild
when the bridge or dependencies change. For embedded builds use
`register_with_classes(&mut build, classpath, Some(directory))`. The class
directory is trusted code and precedes the supplied classpath. Maven resolution
runs separately before registration because it determines the classpath.

### Logging

Smithy CLI 1.71.0 sets the root Java Util Logging (JUL) logger and its handlers
to `WARNING` after the JVM reads its logging configuration. A stock JDK
defaults both to `INFO`. Smithy CLI `--quiet` sets `SEVERE` and suppresses
non-error CLI presentation separately.

```sh
rusty-smithy build --classpath "$cp" --logging FINE
rusty-smithy build --classpath "$cp" --quiet
```

Rust uses `WARNING` for its CLI unless an explicit JUL config file, config
class, or log manager is configured. For example, set
`JDK_JAVA_OPTIONS=-Djava.util.logging.config.file=/path/to/logging.properties`.
An explicit `--logging` or `--quiet` adjusts the root logger and its handlers'
thresholds while keeping their configured destinations and formatters.
`--logging` accepts named JUL levels (`OFF`, `SEVERE`, `WARNING`, `INFO`,
`CONFIG`, `FINE`, `FINER`, `FINEST`, `ALL`) or an integer JUL threshold. A
`--logging` after `--quiet` overrides `SEVERE` while successful commands
still hide CLI warnings. Failed assembly can include warnings in the
[error message](../../docs/reference.md#diagnostics).

The policy applies to discovery, transforms, and plugins in both launch modes.
It does not filter direct stdout or stderr, separate logging frameworks, or
provider-installed handlers. Provider stdout still goes to stderr, and build
errors still surface with `--logging OFF`. Maven resolver diagnostics remain
captured; failure messages omit repository credentials.

Library APIs `register` and `register_with_classes` honor the JVM's logging
configuration as-is. To opt in, call
`register_with_logging(&mut build, classpath, classes, JavaLogging::SmithyDefault)`
or pass `JavaLogging::Level(500)` for `FINE`.

### Protocol

The child exchanges versioned, length-prefixed UTF-8 JSON with Rust. Discovery
times out after 60 seconds. Java provider stdout goes to stderr. Send JVM
diagnostics such as GC logs to stderr or a file; stdout is reserved for the
protocol. JVM static state can persist across invocations. Plugin errors
are returned as separate frames; broken connections are never retried. Dropping
the last registered adapter terminates the child. Manifest entries are passed
between invocations, not inferred from the filesystem. Java gets the configured
source roots, but JSON AST reconstruction loses exact file and span information.
Original source entries use the first root for source classification. Java
validates each reconstructed projection before plugins run. A broken
projection skips valid-only plugins, including native plugins. Java providers
and `build-info` receive the validation events from that check.
Applications of definitions removed by `removeTraitDefinitions` remain in the
projected model. Other unresolved traits still fail.
`filterSuppressions` uses the original model's Java validation events.

## Local verification

Tested against Smithy `4a9450b5a32d46e16cec876c0c1c0ec0948d593a` with JDK 25.
The opt-in test compiles `fixtures/Probe.java` and registers it in a temporary
service directory. Supply the Smithy classpath with resources, using absolute paths:

```sh
SMITHY_TEST_CLASSPATH="$cp" cargo test -p rusty-smithy-build-jvm -- --include-ignored
SMITHY_CLI_CP="$smithy_cli_cp" cargo test -p rusty-smithy-cli local_maven -- --ignored
SMITHY_CLI_CP="$smithy_cli_cp" cargo test -p rusty-smithy-cli java_provider_logging -- --ignored
```
