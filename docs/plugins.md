# Choose and run a build plugin

Choose a provider by what it needs from your build. The stock CLI can
send a projected model to a command, run a reviewed GitHub release on
Linux or load Java providers. Register local `smithy-run-v1` executables
and native Rust plugins in your own Rust host.

| You have | Start here |
| --- | --- |
| A model and no generator | [Use built-in artifacts](#use-built-in-artifacts) |
| A command that reads Smithy JSON on stdin | [Run a subprocess with Weather](#run-a-subprocess) |
| A registry to search or a release to install | [Find and run a GitHub plugin](plugin-install.md) |
| Staged tools to try without contacting GitHub | [Simulate an install with a local catalog](github-plugins.md) |
| A Java SPI plugin or projection transformer | [Use Java providers](#use-java-providers) |
| A verified local `smithy-run-v1` binary | [Register a local executable](providers.md#register-a-local-executable) |
| A Rust implementation that needs direct model access | [Register a native Rust provider](providers.md#register-a-native-rust-provider) |
| A Rust checkout and no registry | [Generate a Python client and SQLite repository with Smithplates](../crates/rusty-smithy-smithplates/README.md#run-the-example) |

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
See [output layout](build-config.md#output-layout) for other projections.

## Run a subprocess

Start in the [Weather project](../README.md#build-your-first-model) with
`rusty-smithy` on `PATH` and `/bin/sh` available. Keep `smithy-build.json`
and `model/weather.smithy`. A second config renames `Forecast` to
`PublicForecast` for the `public` projection without changing the source.

The block writes `weather-client.sh`, `weather-plugins.json` and
`broken.stderr`. Save any existing copies first. It selects `client` to
capture the projected model and environment, then selects `broken` to
check how a command failure reaches the CLI.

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

Configure `run::name`, then [select the artifact](build-config.md#plugin-precedence-and-selection)
with `--plugin name`. The [runner](../crates/rusty-smithy-build/src/plugins/run.rs)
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

## Use Java providers

Use a compatible JDK with `java` on `PATH`. **Review the entire classpath
first.** Discovery runs Java constructors before plugin selection, even if
you request only one artifact.

- **Local JARs:** Set `cp` to absolute classpath entries for Smithy Build,
  the providers with `META-INF/services` and their dependencies. Configure
  a plugin by name under `plugins` or a transformer in the projection's
  `transforms`. Run `rusty-smithy build --classpath "$cp"`. Classpath
  entries alone don't become native model imports.
- **Maven coordinates:** Review the [Maven settings](dependencies.md#maven).
  Include Smithy CLI and its dependencies on the bootstrap classpath and
  add `--resolve-maven`. This can download and run code. GitHub approval
  doesn't pin those JARs.

See the [JVM adapter](../crates/rusty-smithy-build-jvm/README.md) for
setup, Java projection validation, bridge compilation and logging.
