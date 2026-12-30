# One Smithplates invocation with installed providers

The [build configuration](smithy-build.json) generates a Python HTTP client,
a typed Rust CLI, a Cap’n Proto crate and an inventory from [one model](model.smithy).
The example uses **synthetic** `v0.1.0` registrations. Run it on x86-64 Linux
with procfs and the prepared cache below. These pins cannot be fetched from
the live registry.

## Generate from a prepared cache

Set `CLI` to the absolute path of the trusted `rusty-smithy` executable and
`CACHE` to the private cache directory. Use a fresh project outside the cache.
From this example directory:

```sh
PROJECT=$(mktemp -d)
cp model.smithy smithy-build.json "$PROJECT"
cd "$PROJECT"
REGISTRY=fixture=example/catalog@main
"$CLI" --cache-dir "$CACHE" plugin -c smithy-build.json --offline search smithplates
"$CLI" --cache-dir "$CACHE" fetch --offline --trust-registry "$REGISTRY"
"$CLI" --cache-dir "$CACHE" validate --trust-registry "$REGISTRY"
"$CLI" --cache-dir "$CACHE" plan --trust-registry "$REGISTRY" --plugin smithplates
```

Review `rusty-smithy.lock`, the release sources, every executable digest
and the selected providers. These programs run with your privileges.
If you approve the whole plan, set `APPROVED_PLAN` to its printed digest:

```sh
"$CLI" --cache-dir "$CACHE" build --locked --offline --trust-registry "$REGISTRY" \
  --plugin smithplates --approve-plan "$APPROVED_PLAN"
find out/source/smithplates -type f
```

| Output under `out/source/smithplates/` | Use |
| --- | --- |
| `python/demo/catalog/client/` | Call the modeled `GET /items/{id}` route. |
| `cli/cli.rs` | Implement `Handler`. Call `run_env` to parse `records put`, `items read` and `items load`. |
| `wire/wire.capnp` and `wire/src/` | Exchange `Record` messages with the generated Rust crate. |
| `inventory/model-report.json` | Check the projected service and operation IDs. |

Generation needs no Rust toolchain, Cap’n Proto compiler or WebAssembly setup.
Building the generated applications is separate. See the
[CLI example](https://github.com/Smithplates/smithplates-cli-rust) and
[codec example](https://github.com/Smithplates/smithplates-capn-proto-rust).

## Configure a different set

1. List every exact release in `github.dependencies`, including the IDL
   packages required by the generators. Use a trusted registry and
   [verify the releases](../../docs/plugin-install.md).
2. Under `plugins.smithplates.providers`, select each executable by its
   base plugin ID. Give it one `output` directory component and a `settings`
   object. Keep the language settings alongside `providers`. Remove entries
   you do not use, including the demonstration inventory.
3. Select the service and operations to expose. This example opts into an
   HTTP GET and a SQLite primary-key lookup. The application supplies the
   client, base URL and database connection. `@command` binds a separate
   operation to a nested verb. In `records put sample -d '{"count":2}' -n`,
   `@arg` binds the positional name, `@option` reads a JSON value for `-d`
   and `@flag` sets `dryRun` for `-n`.
4. Fetch changed pins, review the lock and make a fresh plan before building.
   Use a clean output directory when removing targets. Restore the previous
   configuration and lock to roll back.

The central executable and its selected providers must be registry-reviewed
`smithy-run-v1` releases accepting `{settings}`. An unregistered release
exception only permits standalone execution. Aliases, recursive dispatch,
ordering constraints on nested providers and command paths are rejected.
Each provider gets the same projected JSON and its own settings. The host
checks the files and passes their directories only to Smithplates. Provider
errors and conflicting files stop publication of the composed artifact.
For a write error, the host attempts to restore replaced files and remove
new files. Keep exclusive access to the output tree and use a writable
projection directory on the same filesystem. This rollback cannot recover
from a crash. Other plugins have independent manifests.

## Prepare a disposable cache

These steps are for maintainers testing new executables. Start from the
workspace root. Set `BIN` to a directory of trusted Linux builds of
`smithplates`, `smithplates-cli-rust` and `smithplates-capn-proto-rust`.
The `smithplates` executable must read checked output from `SMITHY_PROVIDER_OUTPUTS`.
Use the [tested dispatcher revision](https://github.com/Smithplates/Smithplates/tree/9199ecea5b87a859050c8a2f3ed64ef4d4413d1d)
or a compatible build. The synthetic version does not identify its source.
Set `MODELS` to a flat directory containing the five `smithplates.codegen.*.smithy`
models from Smithplates, `smithplates.cli.smithy` and `smithplates.capnp.smithy`
from their core packages. Use matching CLI models and providers with `@arg`,
`@option` and `@flag` support. Set `CATALOG` to a registry checkout that pins
`rusty-smithy-registry-impl`. Use absolute paths. See the
[registry staging guide](https://github.com/Smithplates/rusty-smithy-plugin-registry/blob/main/docs/staged.md).

```sh
cargo build --locked --release -p rusty-smithy-cli --bin rusty-smithy \
  --example rusty-smithy-report --example registered-set-fixture
CLI=$(realpath "${CARGO_TARGET_DIR:-target}/release/rusty-smithy")
TOOLS=$(dirname "$CLI")/examples
cp "$TOOLS/rusty-smithy-report" "$BIN/"
WORK=$(mktemp -d)
CACHE="$WORK/cache"
ROOT="$WORK/catalog"
python3 examples/registered-providers/stage.py "$ROOT" --bin-dir "$BIN" --models "$MODELS"
(cd "$CATALOG" && uv run --locked python -I -m registry_tools.rehearse "$ROOT")
"$TOOLS/registered-set-fixture" --cache-dir "$CACHE" --root "$ROOT"
```

Compare the [fixture report](../../crates/rusty-smithy-cli/examples/registered-set-fixture/README.md)
with the example's `github` object. Then change to `examples/registered-providers`
and follow [the consumer steps](#generate-from-a-prepared-cache).
Use fresh directories for changed assets. Keep the simulated evidence and
the private report package out of the public registry.
