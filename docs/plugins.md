# Choose and run a build plugin

The built-in and native walkthroughs apply to `c21ad01f`. Start with the [CLI installation](../README.md#install-from-source)
and [weather project](../README.md#build-your-first-model).

| If you need… | Use |
| --- | --- |
| Plugin publishers, capabilities, targets or release history | [Browse GitHub plugins](#browse-github-plugins) |
| A verified release plugin in the stock Linux CLI | [Run a reviewed GitHub plugin](#run-a-reviewed-github-plugin) |
| A JSON model, original sources, build diagnostics or member nullability | [Built-in artifacts](#use-built-in-artifacts) |
| A command configured with `run::name` in the stock CLI | [A subprocess](#run-a-subprocess) |
| A verified local `smithy-run-v1` executable in a Rust host | [The executable adapter](#register-a-local-executable) |
| Direct access to Rust model types and file manifests | [A native provider](#register-a-native-rust-provider) |
| An existing Java SPI plugin or transformer | [The JVM adapter](#use-java-providers) |

**Build only trusted projects.** Commands, linked Rust providers and Java
providers run with your privileges, without a sandbox. Java discovery
executes constructors even before plugin selection. Maven can download
executable code. Use `validate` to check local base inputs without running
plugins. Native builds need no JVM.

## Browse GitHub plugins

Use `rusty-smithy plugin search TERM` to find packages by repository,
plugin name, author or description. Then use `rusty-smithy plugin info OWNER/REPO`
to inspect targets, hashes and release advisories. Browsing reads metadata;
it does not require build consent, download payloads or run providers.
See the [discovery reference](reference.md#browse-github-plugins).

## Run a reviewed GitHub plugin

For a prebuilt CLI, follow the [offline Python client walkthrough](github-plugins.md)
with a disposable catalog.

From the checkout containing this guide, run
`cargo build --locked -p rusty-smithy-cli`. Use that checkout's
`target/debug/rusty-smithy` for the commands below, from your Smithy project.

Save the adapted example as `smithy-build.json`. Select a reviewed release
that supports your Linux target and declare every prerequisite under
`github.dependencies`. Replace the illustrative settings and shape IDs with
ones for your model. Use the provider ID from the manifest, which can
differ from the repository name. If you wrapped the provider in `run::`,
replace the wrapper with the manifest ID and your artifact alias.

```json
{
  "version": "1.0",
  "sources": ["model"],
  "github": { "dependencies": ["team/generator:rust-v0.1.0"] },
  "plugins": {
    "report::client": { "service": "example#Api" },
    "report::admin": { "service": "example#Admin" }
  }
}
```

Trust the implicit catalog with `--trust-registry default`. For an explicit
registry use `--trust-registry team=team/catalog@db`, using the ID, repository
and ref from a source you trust. Repeat for each configured registry.
The checkout's registry settings and lockfile cannot grant trust.

```console
$ rusty-smithy fetch --trust-registry default
$ rusty-smithy validate --trust-registry default
$ rusty-smithy plan --trust-registry default
$ rusty-smithy build --trust-registry default --locked --offline --approve-plan "$APPROVED_PLAN"
```

1. `fetch` verifies the manifest, models and host executables and caches them
   outside the checkout. It creates `rusty-smithy.lock` beside the first
   config and runs no providers. Review and commit the lock. Repeat `fetch`
   to check it, or use `fetch --update` to replace it after reviewing changes.
2. `validate` uses the locked manifest and cached models without network or
   executables. Model JARs use `META-INF/smithy/manifest` and stay off the JVM
   classpath. Imports contribute to assembly without appearing in `sources`.
3. `plan` verifies the locked cache offline and lists release provenance
   and host executable hashes on stderr. Review the effective config and
   provider settings separately. Set `APPROVED_PLAN` to the reviewed
   64-character digest printed on stdout. Pass matching config paths,
   sources, projection and artifact filters, output and JVM options to
   `plan` and `build`.
4. `build` checks the digest, locked evidence, and known withdrawals before
   starting providers. An online build refreshes registry policy and can
   fill missing pinned files. An offline build needs no Rust toolchain or
   JVM for GitHub-only providers. `--offline` does not sandbox providers.

Run a trusted CLI from a protected CI step. Pass `--locked` and
`--approve-plan "$APPROVED_PLAN"` on every build, even when the checkout
declares no GitHub dependencies. Supply the digest and registry trust flags
from protected configuration; never derive approval from the checkout being
built. Use the same CLI version, target and checkout-relative invocation as
the reviewed plan. Opaque settings are hashed as expanded strings. The plan
does not pin model or template edits, local commands, or JVM library contents.

See the [dependency reference](reference.md#github-release-consumer) for cache
location, publisher-only development tags, and recovering an older lock.

### Add, upgrade or remove a GitHub dependency

On Linux, start with a valid build configuration. Replace the example
coordinate with a reviewed exact tag and declare any prerequisites separately.

```console
$ rusty-smithy plugin -c smithy-build.json add team/generator:rust-v0.1.0 --trust-registry default
$ rusty-smithy plugin -c smithy-build.json add team/generator:rust-v0.1.0 --trust-registry default --approve-edit "$APPROVED_EDIT"
```

Review the preview and set `APPROVED_EDIT` to its digest. To upgrade, preview
`add` with the new exact tag and `--replace`. To remove, preview
`plugin -c smithy-build.json remove team/generator --trust-registry default`
after removing any settings that still reference the provider. Each change
needs its own approval. Editing verifies releases without running code. Follow
the [execution approval steps](#run-a-reviewed-github-plugin) to run a provider.
See the [edit reference](reference.md#edit-github-dependencies) for layered
configs, offline use and recovery.

## Use built-in artifacts

The weather project's first build already wrote three artifacts under
`build/smithy/source/`:

- `model/model.json` contains the assembled model, including dependencies.
- `sources/manifest` lists the copied sources, including `weather.smithy`.
- `build-info/smithy-build-info.json` records projection and validation details.

For member nullability, add `"plugins":{"nullabilityReport":{}}` at the
top level. Illustrative selection: `rusty-smithy build --plugin nullabilityReport`
writes `build/smithy/source/nullabilityReport/nullability-report.json`.
See [output layout](reference.md#output-layout) for other projections.

## Run a subprocess

Start **inside the finished weather project** with `rusty-smithy` on
`PATH` and a POSIX shell at `/bin/sh`. `model/weather.smithy` declares
`example.weather#Forecast` with `city: String`. Leave `smithy-build.json`
as `{"version":"1.0","sources":["model"]}`.

This walkthrough adds a second config and a script. The `public`
projection renames `Forecast` to `PublicForecast`. The `client` command
saves stdin and records its environment. A separate `broken` command
demonstrates failure. Select one alias at a time.

```sh
(
set -eu
cat > weather-client.sh <<'SCRIPT'
set -eu
test "$SMITHY_PLUGIN_DIR" = "$(pwd -P)"
test -f "$SMITHY_ROOT_DIR/model/weather.smithy"
cat > input.json
printf '%s\n' "$SMITHY_PROJECTION_NAME" "$SMITHY_ARTIFACT_NAME" \
  "$SMITHY_INCLUDES_PRELUDE" "$WEATHER_FORMAT" > context.txt
SCRIPT

cat > weather-plugins.json <<'JSON'
{
  "version": "1.0",
  "projections": {
    "public": {
      "transforms": [
        {
          "name": "renameShapes",
          "args": {
            "renamed": {"example.weather#Forecast": "example.weather#PublicForecast"}
          }
        }
      ],
      "plugins": {
        "run::client": {
          "command": ["/bin/sh", "${SMITHY_ROOT_DIR}/weather-client.sh"],
          "env": {"WEATHER_FORMAT": "compact"},
          "sendPrelude": false
        },
        "run::broken": {"command": ["/bin/sh", "-c", "exit 7"]}
      }
    }
  }
}
JSON

rusty-smithy build -c smithy-build.json -c weather-plugins.json \
  --projection public --plugin client
dir=build/smithy/public/client
grep -Fq '"example.weather#PublicForecast"' "$dir/input.json"
grep -Fq '"city"' "$dir/input.json"
test "$(cat "$dir/context.txt")" = "$(printf '%s\n' public client false compact)"

if rusty-smithy build -c smithy-build.json -c weather-plugins.json \
  --projection public --plugin broken 2> broken.stderr
then
  echo 'Expected the broken command to fail' >&2
  exit 1
fi
grep -Fx 'projection public: plugin run::broken: /bin/sh: exit status: 7' broken.stderr
)
```

Expect `input.json` and `context.txt` in `build/smithy/public/client/`.
The final `grep` prints the expected error. The child exits with 7; the
CLI reports build failure. Remove `run::broken` before building both
configs without an artifact filter.

### Subprocess contract

- Use `run::name` and select `--plugin name`. `command` is an argument
  array with a nonempty executable name. The [runner](../crates/rusty-smithy-build/src/plugins/run.rs)
  prefers an executable relative to the invocation directory, then uses
  normal process lookup. It starts no implicit shell. The walkthrough
  invokes `/bin/sh` explicitly.
- Stdin carries the compact projected Smithy JSON AST. `sendPrelude`
  defaults to `false`; set it to `true` to include prelude shapes.
  Stdout and stderr are inherited. Write files in the artifact directory;
  the runner does not record subprocess files in the Rust manifest.
- `SMITHY_ROOT_DIR` is the invocation directory. `SMITHY_PLUGIN_DIR` is
  the child's working directory. `SMITHY_PROJECTION_NAME`,
  `SMITHY_ARTIFACT_NAME` and `SMITHY_INCLUDES_PRELUDE` identify the
  projection, alias and prelude setting. `env` supplies string overrides
  after these variables are set. Unknown settings fail the invocation.

## Register a local executable

In a Rust application, use
[rusty-smithy-build-executable](../crates/rusty-smithy-build-executable/README.md)
to run a local `smithy-run-v1` provider. The stock CLI does not register
these providers. Its `run::` plugin still executes the configured command
directly in the artifact directory.

1. Resolve the manifest, select the host executable and verify its bytes.
   For GitHub releases, [check the full release set](reference.md#check-the-release-set)
   across registries with `validate_release_set`. Obtain permission to run
   the executable. Keep the file and its path stable for the
   build. If you [materialize a cached executable](../crates/rusty-smithy-dependency-cache/README.md#user-cache),
   retain the guard until the build finishes.
2. Construct `ExecutablePlugin` from `ExecutableInput` and call
   `try_register_plugin` once per base ID. For example, register `report`
   and configure `report::client` and `report::server` for separate
   invocations. `validate` never launches the executable.
3. The provider receives the projected JSON AST without prelude shapes on
   stdin. It runs in a fresh staging directory with a cleared environment
   and five Smithy variables. Only whole `{settings}` and `{output}`
   arguments expand. There is no implicit shell or `PATH` lookup.

The adapter discards stdout, captures up to 64 KiB of stderr and enforces
a five-minute timeout. It checks staged files before publishing through
`FileManifest`. Staging provides no sandbox. A filesystem failure during
publication can leave earlier writes in place. See
[output limits and trust](../crates/rusty-smithy-build-executable/README.md#publication-and-trust).

## Register a native Rust provider

Link `rusty-smithy-build` in your executable. Implement `SmithyBuildPlugin`
and call `try_register_plugin` before `build()`. Supply a source label
so that a name conflict identifies both providers. The stock CLI cannot
discover a Rust implementation from the config alone.

Start in `build-demo` from the [embedded build tutorial](embedded.md).
Keep its `Cargo.toml` and `places.smithy`. Add the plugin to the config:

```sh
cat > smithy-build.json <<'JSON'
{
  "version": "1.0",
  "sources": ["places.smithy"],
  "plugins": {"inventory": {}}
}
JSON
```

Replace `src/main.rs` with this host:

```rust
use rusty_smithy_build::{BuildConfig, PluginContext, SmithyBuild, SmithyBuildPlugin};
use std::path::Path;

struct Inventory;

impl SmithyBuildPlugin for Inventory {
    fn name(&self) -> &str {
        "inventory"
    }

    fn execute(&self, ctx: &mut PluginContext<'_>) -> Result<(), String> {
        let ids = ctx
            .model
            .shapes
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>();
        ctx.manifest.write("shapes.txt", ids.join("\n"))
    }
}

fn main() -> Result<(), String> {
    let config = BuildConfig::load(Path::new("smithy-build.json"))?;
    let mut build = SmithyBuild::new(config);
    build.try_register_plugin("inventory crate", Inventory)?;
    build.build()?;
    Ok(())
}
```

Run the host and verify the shape ID in its inventory:

```sh
cargo run
grep -Fx 'example.places#City' build/smithy/source/inventory/shapes.txt
```

### Registration and aliases

Register a provider once by base name. Checked registration rejects invalid
names and collisions, including a conflict with a built-in such as
``duplicate plugin `model`: provided by `built-in` and `inventory crate` ``.
`try_register_plugins` takes `(source, plugin)` pairs and rejects the entire
batch on any error, including duplicates within the batch.
For compatibility, `register_plugin` replaces an existing provider, even
a built-in. A later checked registration identifies the replacement by Rust type.

Configure `inventory::client` and `inventory::server` to run the same provider
with separate settings and manifests. Ordering uses the full IDs. Reusing
an output name in a projection fails during planning with
``multiple plugins use artifact `client` ``.

### Inside the plugin

- `ctx.projected_document()?` borrows the projected `serde_json::Value`
  shared by aliases. `ctx.projected_json()?` returns compact JSON;
  `ctx.original_json()?` gives the input including projection imports
  before transforms.
- `ctx.warn(message)` adds a warning tagged with projection and full
  plugin ID to `BuildResult`. Return `Err` to fail the build.
- Diagnostic plugins can override `requires_valid_model` to return
  `false` and inspect `ctx.invalid` for a native semantic error and its
  unvalidated document. If a plugin never reads `ctx.prelude`, returning
  `false` from `requires_prelude` lets the builder skip loading the
  catalog when no other plugin or transform needs it.
- Use `SmithyBuild::register_transform` for a custom transform. See
  [embedding](embedded.md) and the [Smithplates catalog example](../crates/rusty-smithy-smithplates/README.md)
  for a working host with two aliases.

## Use Java providers

Both modes need a compatible JDK with `java` on `PATH`. Use absolute
classpath entries and include service descriptors and model resources.
The following commands and provider names are illustrative.

### Discover providers already on the classpath

1. Assemble `cp` from trusted JARs and directories containing Smithy Build,
   its dependencies, your providers and their `META-INF/services` entries.
2. Configure a discovered `SmithyBuildPlugin` by name, for example
   `"plugins":{"my-plugin::client":{}}`. Put a `ProjectionTransformer`
   in a projection's `transforms` list.
3. Run `rusty-smithy build --classpath "$cp" --plugin client`.
   Classpath discovery alone does not resolve Maven dependencies or add
   classpath JARs to native model imports.

### Resolve Maven dependencies explicitly

1. Supply a bootstrap classpath `smithy_cli_cp` containing the Smithy CLI,
   Smithy Build and their dependencies, including `MavenDependencyResolver`.
2. Configure coordinates under `maven.dependencies` and any repository
   objects under `maven.repositories`. Configure the desired provider
   under `plugins` or `transforms`.
3. Run `rusty-smithy build --classpath "$smithy_cli_cp" --resolve-maven`.
   A separate JVM resolves dependencies first. The CLI adds resolved JARs
   to shared imports and the classpath before discovery. This flag only
   authorizes Maven. Mixed builds also require the separate
   [GitHub trust and approval](#run-a-reviewed-github-plugin). The GitHub
   lock does not pin Maven contents. For `validate` or `build --offline`,
   remove Maven requests and add the needed model JARs as local `imports`.
   For builds, pass a trusted local `--classpath` if you still need Java
   providers.

`SMITHY_MAVEN_CACHE` selects the cache. `SMITHY_MAVEN_REPOS` supplies
pipe-separated repository URLs before configured repositories. Maven
Central is the default when neither source supplies repositories.

### Bridge and validation

Discovery, transforms, projection validation and plugins share one JVM
per registration. The five standard plugins stay native. Discovery skips
Java plugins with those names. For other names, Rust checks every provider
class and rejects duplicates before installing any plugins, transforms or
validators from that JVM. Recompile bridges that omit provider class names.
Java validates
each reconstructed projection before plugins run. A broken projection
skips valid-only plugins, including native generators.

By default the JDK compiles the bridge at startup. To reuse compiled
classes, pass `--bridge-classes DIR` alongside `--classpath`. The trusted
directory containing `SmithyBridge.class` precedes the supplied classpath.
Recompile when the bridge or dependencies change. See the
[JVM adapter](../crates/rusty-smithy-build-jvm/README.md) for compilation,
logging, protocol limits and local verification.
