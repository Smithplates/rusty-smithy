# Generate a client and repository in process

The `smithplates` provider links the [Rust generator and trait definitions](https://github.com/Jacoby6000/Smithplates/tree/3c48370ecf44fdc79ccc497937561e09198ec9ec/rust)
into your own Rust host. The stock CLI does not register this provider.
Java Smithy projects use the [stdin command](https://github.com/Jacoby6000/Smithplates/blob/3c48370ecf44fdc79ccc497937561e09198ec9ec/docs/usage/rust-run.md).

## Run the example

From the workspace root, build with stable Rust and Cargo. The first build
fetches the pinned Git revision and crates. Only the executable and the two
[catalog inputs](examples/catalog) are needed at runtime.

```sh
cargo build --release --locked -p rusty-smithy-smithplates --example catalog
target/release/examples/catalog crates/rusty-smithy-smithplates/examples/catalog/smithy-build.json
```

The [example host](examples/catalog.rs) selects the `public` projection
and clears global plugins so only the two projection aliases run. The
projection excludes the `internal` operation and table. Under
`target/catalog/public/` look for:

- `client/src/example/catalog/client/items_client.py` — Python HTTPX client.
- `storage/db/v1_initial_schema.sql` — SQLite DDL for `items`.
- `storage/src/example/sqlite/item_repository_aiosqlite.py` — repository.

Each alias is a separate Python project. Put that alias's `src/` on
`PYTHONPATH`. Both settings use an empty `rootNamespace` to match the
`example` package directly under `src/`.

## Register the provider

Add path dependencies on `rusty-smithy-build` and `rusty-smithy-smithplates`
to your host. Load a trusted build configuration and register the provider:

```rust
use rusty_smithy_build::{BuildConfig, SmithyBuild};
use rusty_smithy_smithplates::{Smithplates, import_traits};
use std::path::Path;

fn main() -> Result<(), String> {
    let mut config = BuildConfig::load(Path::new("smithy-build.json"))?;
    let _traits = import_traits(&mut config).map_err(|e| e.to_string())?;
    let mut host = SmithyBuild::new(config);
    host.register_plugin(Smithplates);
    let result = host.build()?;
    for warning in result.warnings {
        eprintln!("{warning}");
    }
    Ok(())
}
```

`import_traits` stages the five embedded IDLs as imports. Keep its directory
alive through the last `build()` call, including calls in a reused session.
Skip it if your configuration already imports them. Put the unwrapped
[language settings](examples/catalog/smithy-build.json) under each
`smithplates::alias`. External templates resolve from the invocation directory.

Aliases borrow the same projected AST. The host's transform and validation
steps can use JSON internally. The plugin receives the checked model directly
without a JSON string or subprocess. Invalid projections skip the provider.
Each invocation plans and renders every file before writing relative paths
through its own `FileManifest`. `result.artifacts["public"]["client"]` holds
absolute paths under `outputDirectory/public/client/`. A rendering error writes
nothing for that alias. A filesystem error can leave earlier files in place:
the manifest replaces individual files atomically. Use a fresh directory for
each build when removing shapes or changing output paths.

## Compare against stdin

Use Python 3.11+, Linux with cgroup v2 and a matching
[Smithplates executable](https://github.com/Jacoby6000/Smithplates/blob/3c48370ecf44fdc79ccc497937561e09198ec9ec/docs/usage/rust-install.md).
From the workspace root, after building the release example:

```sh
systemd-run --user --wait --pipe --quiet --same-dir \
  --setenv="PATH=$PATH" -p Delegate=memory -p DelegateSubgroup=runner \
  python3 benchmark/smithplates_adapter.py --host target/release/examples/catalog \
  --smithplates /absolute/path/to/smithplates --samples 5 --workload combined
```

For timing alone, run the `python3` command directly with `--time-only`.
The [script](../../benchmark/smithplates_adapter.py) starts the same host
in fresh directories with an empty `PATH`, alternating order. The stdin
configuration replaces each provider with `run::` and the corresponding
settings file. Timing includes startup, trait staging, assembly, filtering,
generation and writes. The script compares every relative path and byte
outside the timed interval. Memory is the cgroup peak including children.

Choose `catalog` (the default example), `http` (FastAPI and HTTPX), `sql`
(24 repositories, 96 tables and 384 CRUD operations for both SQLite and
PostgreSQL), or `combined`. For `http` and `combined`, `--operations` sets
the HTTP operation count from 1 to 1,000. The default is 300.

Median milliseconds over five runs per mode on Linux x86-64, Core Ultra 9
285H, Rust 1.100.1, `taskset -c 4` before `python3`. Both the linked provider
and the stdin binary used the indicated Smithplates revision. All input and
output hashes matched between revisions and modes.

| Workload | Files | Provider `689ccbb8` | Provider `3c48370e` | Stdin `689ccbb8` | Stdin `3c48370e` |
| --- | ---: | ---: | ---: | ---: | ---: |
| Catalog | 19 | 21.0 | 25.2 | 29.6 | 29.2 |
| HTTP 300 | 624 | 636 | 152 | 640 | 171 |
| HTTP 1,000 | 2,024 | 9,255 | 550 | 8,619 | 530 |
| SQL | 176 | 218 | 131 | 229 | 137 |
| Combined 300 | 800 | 921 | 265 | 959 | 281 |

At 1,000 operations, median peak memory was 72.7 MiB in process and 89.9 MiB
over stdin on `3c48370e`. Revisions ran in separate batches alongside other
builds. Small timing differences, including the catalog slowdown, need more
samples on an idle machine.

## Check the Scala fixtures

Use a Smithplates checkout at the pinned revision. Follow its
[parity guide](https://github.com/Jacoby6000/Smithplates/blob/3c48370ecf44fdc79ccc497937561e09198ec9ec/docs/contributing/rust-parity.md)
to audit and assemble the original projections and compare the CLI against
all 55 Scala cases. From this workspace run:

```sh
python3 benchmark/smithplates_fixtures.py --host target/release/examples/catalog \
  --smithplates /absolute/path/to/smithplates --checkout /path/to/Smithplates
```

The script assembles each original IDL with validation enabled and checks
both host modes against raw stdin output from the preassembled projection.
31 models produce matching files. One case must reject a path collision.
23 historical models must fail validation without writing files. Java Smithy
1.71.0 also rejects two response-code cases that this host accepts.
