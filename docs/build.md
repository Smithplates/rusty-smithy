# Require a city in one Weather build

Build a `strict` projection where `Forecast$city` has `@required`. Keep
`city` optional in the default `source` projection without editing
`model/weather.smithy` or `smithy-build.json`.

Start in the [README's Weather project](../README.md#build-your-first-model)
with `rusty-smithy` on `PATH`. Run this in a POSIX shell. It creates a new
`strict/` directory outside `model/` so the default build won't pick up the
extra Smithy file.

```sh
(
set -eu
mkdir strict
cat > strict/require-city.smithy <<'SMITHY'
$version: "2.0"
namespace example.weather

apply Forecast$city @required
SMITHY

cat > strict/build.json <<'JSON'
{
  "version": "1.0",
  "sources": ["../model"],
  "projections": {
    "strict": {"imports": ["require-city.smithy"]}
  }
}
JSON

rusty-smithy build --offline --projection source
rusty-smithy build --offline -c strict/build.json --projection strict

base=build/smithy/source/model/model.json
strict=build/smithy/strict/model/model.json
grep -Fq '"city"' "$base"
test "$(grep -Fc '"smithy.api#required"' "$base")" = 0
grep -Fq '"city"' "$strict"
grep -F '"smithy.api#required": {}' "$strict"
)
```

Expect this line only in the strict model, under `example.weather#Forecast`
→ `members` → `city` → `traits`:

```text
            "smithy.api#required": {}
```

`-c strict/build.json` replaces the default config. `--projection strict`
selects the projection that imports the `apply` statement. `validate`
skips projection imports, so rerun the second `build` command after edits.

The CLI resolves `sources` and `imports` relative to the file that declares
them. It resolves `-c` and the output directory relative to where you run
the command. If the check fails, compare the two paths above and see
[troubleshooting](troubleshooting.md).

## Use your own model

In a trusted project, add `strict` to your existing `projections` and
adjust the namespace and member in `apply`. If you keep the extra file in
`strict/` and use the root `smithy-build.json`, set the import to
`strict/require-city.smithy` and omit `-c`.

Put your project's files in `sources`. The `source` projection copies
those files. `imports` participate in model assembly but aren't copied as
source files. Use top-level imports for shared models and projection
imports for changes that belong to one build.

See [build configuration](build-config.md) and [CLI flags](reference.md)
for other settings, [dependencies](dependencies.md) for packaged inputs,
or [plugins](plugins.md) to pass the projected model to a generator.
