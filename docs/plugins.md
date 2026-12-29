# Choose and run a build plugin

For CLI examples, put a trusted `rusty-smithy` executable on `PATH` or
[install from source](../README.md#install-from-source). The subprocess
example also needs the [Weather project](../README.md#build-your-first-model)
and `/bin/sh`.

Register local executables and native providers in a Rust host, not the CLI.
The native example uses Rust, Cargo and the checkout from the
[embedded tutorial](embedded.md).

Choose by what you have:

| You have | Use |
| --- | --- |
| A model and no generator | [Built-in artifacts](#use-built-in-artifacts) |
| A command that reads a Smithy JSON model on stdin | [Run a subprocess](#run-a-subprocess) |
| A package name or a language in mind | [Browse GitHub plugins](#browse-github-plugins) |
| A reviewed release for your Linux target | [Run a reviewed GitHub plugin](#run-a-reviewed-github-plugin) |
| A verified local `smithy-run-v1` binary and your own Rust host | [Register a local executable](#register-a-local-executable) |
| A Rust implementation that needs direct model access | [Register a native Rust provider](#register-a-native-rust-provider) |
| A Java SPI plugin or transformer | [Use Java providers](#use-java-providers) |

**Build only trusted projects.** Providers and commands run with your
permissions. Neither `--offline` nor a separate working directory is a
sandbox. To check the base model without running plugins, use
[`validate`](reference.md#commands).

## Use built-in artifacts

After [building Weather](../README.md#build-your-first-model), look under
`build/smithy/source/`:

- Read `model/model.json` for the assembled model, including imports.
- Open `sources/manifest` to find the copy of `weather.smithy`.
- Check `build-info/smithy-build-info.json` for projection and validation details.

To check whether clients can omit `city`, add
`"plugins": {"nullabilityReport": {}}` at the top level of `smithy-build.json`.
Run `rusty-smithy build --plugin nullabilityReport`. In
`build/smithy/source/nullabilityReport/nullability-report.json`, find
`example.weather#Forecast` → `city` → `v2-client`. Expect `true`.
See [output layout](reference.md#output-layout) for other projections.

## Run a subprocess

Start in the finished `weather` directory with `/bin/sh` available.
Keep `smithy-build.json` and `model/weather.smithy`. Use a second config
to rename `Forecast` to `PublicForecast` without changing the source.

The block writes `weather-client.sh`, `weather-plugins.json` and
`broken.stderr`. Save any existing copies first.
It runs `run::client`, checks the input and environment, then deliberately
runs `run::broken` to check how a failure reaches the CLI.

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

Open `build/smithy/public/client/input.json` to see the renamed shape.
`context.txt` should contain `public`, `client`, `false` and `compact`,
one per line. The last `grep` prints the expected child exit status, `7`.
Remove `run::broken` before building both configs without `--plugin`.

### Subprocess contract

Configure `run::name`, then select `--plugin name`. The [runner](../crates/rusty-smithy-build/src/plugins/run.rs)
accepts only these settings:

| Setting | What the command receives |
| --- | --- |
| `command` | Required string array: nonempty executable name, then literal arguments. The runner prefers an executable relative to the invocation directory, then uses normal process lookup. Request a shell explicitly if needed. |
| `sendPrelude` | Compact projected JSON AST on stdin, without prelude shapes unless you set this to `true`. |
| `env` | String overrides applied last, even over the five Smithy variables below. |

The child inherits the environment, stdout and stderr. `SMITHY_ROOT_DIR`
names your invocation directory; `SMITHY_PLUGIN_DIR` names the artifact
directory where the child runs. `SMITHY_PROJECTION_NAME`,
`SMITHY_ARTIFACT_NAME` and `SMITHY_INCLUDES_PRELUDE` identify the projection,
alias and prelude choice. Write files there yourself. The runner doesn't
add them to the Rust file manifest.

## Browse GitHub plugins

If you have a catalog, try `rusty-smithy plugin search TERM` followed by
`rusty-smithy plugin info OWNER/REPO`. For a configured catalog, insert
`-c smithy-build.json` **before** `search` or `info`. With no `-c`, discovery
uses the default catalog even inside a project. Check the publisher, exact
tag, target, hashes and advisories. [Discovery](reference.md#browse-github-plugins)
reads metadata, not provider payloads, and grants no permission to run code.

## Run a reviewed GitHub plugin

On Linux, you can use the stock CLI without wrapping a provider in `run::`.
For a working example without a live registry, [generate a Python client](github-plugins.md).
The following names are illustrative, not promises of published releases.

**Choose the release.** In `smithy-build.json`, list every prerequisite
separately under `github.dependencies`. Check that every provider in each
release supports your target. Use the manifest's provider ID, not the
repository name. Here `report` runs twice with separate settings and outputs.
Replace the coordinate, service IDs and settings with yours.

```json,ignore
{
  "version": "1.0",
  "sources": ["model"],
  "github": {"dependencies": ["team/generator:rust-v0.1.0"]},
  "plugins": {
    "report::client": {"service": "example#Api"},
    "report::admin": {"service": "example#Admin"}
  }
}
```

**Verify the registry independently.** The commands below assume you trust
the [implicit catalog](reference.md#github-catalogs). For explicit catalogs,
replace `--trust-registry default` with one flag per trusted source, such as
`--trust-registry team=team/catalog@db`. Don't take trust decisions from
the project config or lockfile.

**Pin the release and inspect the plan.** Run from the project directory:

```console,ignore
$ rusty-smithy fetch --trust-registry default
$ rusty-smithy validate --trust-registry default
$ rusty-smithy plan --trust-registry default
```

1. Check `rusty-smithy.lock` beside the first config. `fetch` verifies and
   caches the manifest, models and host executables outside the checkout.
   Review and commit the lock. Repeat `fetch` to check it, not to change pins.
2. `validate` uses only locked metadata and cached models. GitHub models
   become imports, not source copies or Java classpath entries.
3. Compare the registry commits and host hashes on `plan`'s stderr with
   the releases you reviewed. Inspect the effective settings, inputs and
   provider code separately. None of these three commands runs a provider.

**Approve the build.** Only after review, assign the 64-character digest
on stdout to `APPROVED_PLAN`. Run with the same CLI version, target,
configuration, sources, filters, output and JVM options as `plan`:

```console,ignore
$ rusty-smithy build --trust-registry default --locked --offline --approve-plan "$APPROVED_PLAN"
```

Check the provider's output under `build/smithy/source/client/` and
`build/smithy/source/admin/`. Offline builds check known withdrawals but
can't discover new ones. Omit `--offline` to refresh registry policy and
retrieve missing pinned files. See [lock and cache recovery](reference.md#github-release-consumer).

In CI, run a trusted CLI in a protected step. Supply trust flags and the
approved digest from outside the checkout. Never auto-approve `plan` output.
Use `--locked` and `--approve-plan` even for an empty GitHub dependency set;
create its empty lock with `fetch` first. The [plan](reference.md#execution-approval)
doesn't pin local code, models, templates or Java libraries.

### Add, upgrade or remove a GitHub dependency

To edit the config and lock together instead of declaring dependencies by
hand, start with a valid config and a matching lock for any existing pins.
Preview the change first:

```console,ignore
$ rusty-smithy plugin -c smithy-build.json add team/generator:rust-v0.1.0 --trust-registry default
```

Check the destination, releases, providers and hashes on stderr. Set
`APPROVED_EDIT` to the reviewed digest on stdout, then repeat:

```console,ignore
$ rusty-smithy plugin -c smithy-build.json add team/generator:rust-v0.1.0 --trust-registry default --approve-edit "$APPROVED_EDIT"
```

Compare `github.dependencies` with the lock's `packages` map. To upgrade,
use `add` with the new exact tag and `--replace`. To remove, first clear
references to the provider and use `remove team/generator` instead of
`add team/generator:rust-v0.1.0`. Preview and approve each edit separately.
An edit doesn't authorize execution. See [layered edits and recovery](reference.md#edit-github-dependencies).

## Register a local executable

Use [the executable adapter](../crates/rusty-smithy-build-executable/README.md)
in your Rust host for a local `smithy-run-v1` provider. The stock CLI
registers verified GitHub providers, not arbitrary local manifests.

1. Select the host executable from the manifest, verify its bytes and
   obtain permission to run it. For GitHub pins, [check the release set](reference.md#check-the-release-set)
   across all registries first. Keep the path and file stable. If you
   [materialize a cached copy](../crates/rusty-smithy-dependency-cache/README.md#user-cache),
   retain its guard through the build.
2. Construct `ExecutablePlugin` from `ExecutableInput`. Call
   `try_register_plugin` once per base ID. Configure aliases such as
   `report::client` and `report::server` for separate invocations.
3. Call `build()` and check the returned artifact manifests. `validate()`
   never starts the executable.

Unlike `run::`, the adapter clears the environment except for the five
Smithy variables, sets `SMITHY_INCLUDES_PRELUDE=false` and runs in fresh
staging. It sends the projected JSON on stdin. Only whole `{settings}`
and `{output}` arguments expand. There's no shell or `PATH` lookup.

The adapter discards stdout, captures the first 64 KiB of stderr and
allows five minutes. It checks staged files before publishing through
`FileManifest`. A later filesystem failure can leave earlier writes in
place. See [publication limits](../crates/rusty-smithy-build-executable/README.md#publication-and-trust).

## Register a native Rust provider

To write `shapes.txt` from Rust model types, continue in `build-demo` from
the [embedded tutorial](embedded.md). Keep `Cargo.toml` and `places.smithy`.
Save any changes to the tutorial config and `src/main.rs` before replacing
them. The CLI can't discover a Rust implementation from JSON alone.

Enable `inventory` in the config:

```sh
cat > smithy-build.json <<'JSON'
{
  "version": "1.0",
  "sources": ["places.smithy"],
  "plugins": {"inventory": {}}
}
JSON
```

In `src/main.rs`, implement `SmithyBuildPlugin` and register it before
`build()`. Check the returned manifest so a stale file can't pass the test.

```rust
use rusty_smithy_build::{BuildConfig, PluginContext, SmithyBuild, SmithyBuildPlugin};
use std::path::{Path, absolute};

struct Inventory;

impl SmithyBuildPlugin for Inventory {
    fn name(&self) -> &str {
        "inventory"
    }

    fn execute(&self, ctx: &mut PluginContext<'_>) -> Result<(), String> {
        let ids: Vec<_> = ctx.model.shapes.keys().map(String::as_str).collect();
        ctx.manifest.write("shapes.txt", ids.join("\n"))
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let config = BuildConfig::load(Path::new("smithy-build.json"))?;
    let mut build = SmithyBuild::new(config);
    build.try_register_plugin("inventory crate", Inventory)?;
    let result = build.build()?;
    let path = absolute("build/smithy/source/inventory/shapes.txt")?;
    assert!(result.artifacts["source"]["inventory"].contains(&path));
    Ok(())
}
```

Run the host. Expect `example.places#City` on its own line:

```sh
cargo run
grep -Fx 'example.places#City' build/smithy/source/inventory/shapes.txt
```

### Registration and aliases

Register once per base name. Use `inventory::client` and `inventory::server`
for independent settings and manifests. Ordering uses full IDs. Two plugins
targeting `client` in one projection fail with
``multiple plugins use artifact `client` ``.

Checked registration rejects invalid names and identifies both sides of a
conflict, for example ``duplicate plugin `model`: provided by `built-in` and `inventory crate` ``.
`try_register_plugins` accepts `(source, plugin)` pairs and rejects the
whole batch on error, including duplicates within it. The compatibility
method `register_plugin` replaces even a built-in; later conflicts identify
the replacement by Rust type.

### Inside the plugin

- Borrow the AST shared by aliases with `ctx.projected_document()?`, or
  use `ctx.projected_json()?` for compact JSON. `ctx.original_json()?`
  includes projection imports before transforms.
- Use `ctx.warn(message)` for a `BuildResult` warning with the projection
  and full ID. Return `Err` to fail the build.
- For diagnostics, return `false` from `requires_valid_model` and inspect
  `ctx.invalid` for a native semantic error and the unvalidated document.
- If you never read `ctx.prelude`, return `false` from `requires_prelude`.
  The builder can skip the catalog when nothing else needs it.
- Register custom transforms with `SmithyBuild::register_transform`. See
  [Smithplates](../crates/rusty-smithy-smithplates/README.md) for a host with two aliases.

## Use Java providers

Use a compatible JDK with `java` on `PATH`. Review all classpath entries
first: discovery executes constructors **before** plugin selection, even
if you request only one artifact.

### Discover providers already on the classpath

1. Set `cp` to absolute paths for Smithy Build, its dependencies, model
   resources and provider JARs or directories with `META-INF/services`.
2. Configure a `SmithyBuildPlugin` by name, for example
   `"plugins": {"my-plugin::client": {}}`. Put a `ProjectionTransformer`
   in a projection's `transforms` array.
3. Run `rusty-smithy build --classpath "$cp" --plugin client` and check
   the selected projection's `client/` directory. Classpath entries alone
   neither resolve Maven dependencies nor become native model imports.

### Resolve Maven dependencies explicitly

Maven can download executable code. Check [repository defaults](reference.md#maven)
and your environment first. GitHub trust and locks don't cover Maven.

1. Set `smithy_cli_cp` to a trusted bootstrap classpath with Smithy CLI,
   Smithy Build and their dependencies, including `MavenDependencyResolver`.
2. Add coordinates to `maven.dependencies` and repository objects, if
   needed, to `maven.repositories`. Configure your plugin or transform.
3. Run `rusty-smithy build --classpath "$smithy_cli_cp" --resolve-maven`.
   For a mixed build, also follow the [GitHub approval steps](#run-a-reviewed-github-plugin)
   with the same JVM options on `plan` and `build`, without `--offline`.

A separate JVM resolves JARs once. They join both shared imports and the
classpath before discovery. For `validate` or offline builds, remove Maven
dependencies and use local model JARs in `imports`. Keep `--classpath` on
`build` if you still need Java providers.

### Bridge and validation

Discovery, transforms, projection validation and plugins share a JVM per
registration. The five [standard providers](reference.md#output-layout)
stay native. Discovery skips their Java counterparts. For other plugin
names, Rust rejects conflicts before installing anything from that JVM.
Java validates each reconstructed projection. An invalid projection skips
valid-only plugins, including native generators.

The JDK compiles the bridge at startup unless you pass `--bridge-classes DIR`
with `--classpath`. This trusted directory containing `SmithyBridge.class`
comes first. Recompile if the bridge or dependencies change, or if your
bridge omits provider class names. See the [JVM adapter](../crates/rusty-smithy-build-jvm/README.md)
for compilation, logging and verification.
