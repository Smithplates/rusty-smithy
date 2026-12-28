# Generate a client and repository in process

The `smithplates` provider links the [Rust generator and trait definitions](https://github.com/Jacoby6000/Smithplates/tree/119be6587f55234e02433ea1d69fa3dafc8bcd3e/rust)
into your own Rust host. The stock CLI does not register this provider.
Java Smithy projects use the [stdin command](https://github.com/Jacoby6000/Smithplates/blob/119be6587f55234e02433ea1d69fa3dafc8bcd3e/docs/usage/rust-run.md).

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
    host.try_register_plugin("rusty-smithy-smithplates", Smithplates)?;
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
[Smithplates executable](https://github.com/Jacoby6000/Smithplates/blob/119be6587f55234e02433ea1d69fa3dafc8bcd3e/docs/usage/rust-install.md).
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

## Compare bundled and runtime Python templates

Set `PAGES` to the matching source archive's `generator/templates` or the
checkout's `rust/generator/templates`. For example:

```sh
PAGES=/path/to/Smithplates/rust/generator/templates
systemd-run --user --wait --pipe --quiet --same-dir \
  --setenv="PATH=$PATH" -p Delegate=memory -p DelegateSubgroup=runner \
  taskset -c 4 python3 benchmark/smithplates_adapter.py \
  --host target/release/examples/catalog --smithplates /absolute/path/to/smithplates \
  --template-sources "$PAGES" --workload combined --samples 16
```

The script runs the native provider and stdin with each source mode.
For runtime sources it sets `python.enableExternalTemplates` and
[`python.templateSourcesDirectory`](https://github.com/Jacoby6000/Smithplates/blob/119be6587f55234e02433ea1d69fa3dafc8bcd3e/docs/usage/rust-custom-templates.md#edit-renderer-sources)
per alias. The generator checks and interprets the Python pages and fragments
in process. DDL, static deck files, typed view construction and repository
assembly stay the same. No compiler runs during generation.

Before timing, disposable edits must reach both hosts for each selected
alias. The script discards two warmup rounds, then balances order in groups
of four. Every sample must be silent, exit successfully and match all
output paths and bytes. The report includes binary, input, template and
output hashes. Each ratio is the median of within-round ratios.

Median milliseconds on the same CPU with Smithplates `b57f0857`.
The catalog used 48 measured rounds; each other workload used 16.

| Workload | Provider bundled | Provider runtime | Ratio | Stdin bundled | Stdin runtime | Ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Catalog | 25.31 | 29.42 | 1.16× | 29.75 | 32.81 | 1.13× |
| HTTP 300 | 137.17 | 160.46 | 1.14× | 143.46 | 155.68 | 1.09× |
| HTTP 1,000 | 477.73 | 503.49 | 1.07× | 472.66 | 501.48 | 1.05× |
| SQL | 133.28 | 147.60 | 1.17× | 133.44 | 154.12 | 1.13× |
| Combined 300 | 262.03 | 291.55 | 1.10× | 288.36 | 313.49 | 1.07× |

At 1,000 operations, median peak memory went from 62.4 to 63.2 MiB
in process and 78.7 to 79.5 MiB over stdin. A separate 12-round run
measured 1.05× and 1.04× on this workload. Other jobs ran concurrently.
Small differences varied with load, especially on the catalog. All five
input and output hashes matched the earlier bundled runs.

### Paired rerun on the current pin

Rust host `95fae4bdf1df9d87f0ef40aac165d9223291bcb9`, Smithplates
`119be6587f55234e02433ea1d69fa3dafc8bcd3e` for the linked generator,
traits, release CLI and supplied pages. Same CPU, Rust 1.100.1, CPU 4,
workspace disk for temporary files. Median wall milliseconds over 48
catalog rounds and 16 per other workload. Ratios are runtime / bundled
within each round. All four modes matched byte for byte on every run.

| Workload | Provider bundled | Provider runtime | Ratio | Stdin bundled | Stdin runtime | Ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Catalog | 28.89 | 32.12 | 1.14× | 32.99 | 37.60 | 1.14× |
| HTTP 300 | 183.69 | 187.05 | 1.00× | 174.88 | 182.16 | 0.99× |
| HTTP 1,000 | 709.35 | 667.07 | 0.96× | 733.11 | 676.32 | 0.97× |
| SQL | 172.51 | 186.36 | 1.21× | 170.39 | 179.82 | 1.06× |
| Combined 300 | 362.77 | 380.96 | 1.09× | 346.83 | 454.07 | 1.22× |

At 1,000 operations, median peak memory was 62.7/62.6 MiB in process
and 79.9/80.2 MiB over stdin (bundled/runtime). CPU affinity did not
reserve the core. During each workload the runner's cgroup spent 17–27%
of elapsed time waiting for CPU (`cpu.pressure` `some`). The middle half
of paired HTTP 1,000 ratios spanned 0.85–1.02 in process and 0.80–1.15
over stdin. These runs verify output parity under load. Repeat on an idle
host before drawing timing conclusions.

A separate 24-round combined run measured child CPU time by taking the
change in `getrusage(RUSAGE_CHILDREN)` user plus system time around each
`invoke` call. Median CPU milliseconds were 267/299 in process and 290/321
over stdin. Paired CPU ratios were 1.10× and 1.11×; wall ratios were 1.04×
and 1.09×. CPU time excludes scheduling waits but still depends on clock
speed and shared resources.

## Check the Scala fixtures

Use a trusted Smithplates checkout at `119be6587f55234e02433ea1d69fa3dafc8bcd3e`.
Follow its [parity guide](https://github.com/Jacoby6000/Smithplates/blob/119be6587f55234e02433ea1d69fa3dafc8bcd3e/docs/contributing/rust-parity.md)
to audit the v0.12.1 references, assemble all 55 historical projections and
compare the matching CLI against the 1,050 tracked files and expected
collision. Keep the original IDLs, Scala references and reviewed exceptions.
From this workspace run:

```sh
SP=/path/to/Smithplates
PAGES="$SP/rust/generator/templates"
cargo build --release --locked --manifest-path "$SP/rust/Cargo.toml" --bin smithplates
uv run --locked --project "$SP/language-test-harnesses/python" \
  python benchmark/smithplates_fixtures.py --host target/release/examples/catalog \
  --smithplates "$SP/rust/target/release/smithplates" --checkout "$SP" --check-queries
```

Repeat with `--template-sources "$PAGES"` to compare Python, TypeScript and
Rust runtime sources against the bundled reference. This checks raw CLI
diagnostics and bytes even for projections whose IDLs fail validation.
Each language must render a disposable page edit for a public client.
Authenticated clients must reject the edited page without writing files.
All generator processes run with an empty `PATH`.

`--check-queries` runs the checkout's [Python transport tests](https://github.com/Jacoby6000/Smithplates/blob/119be6587f55234e02433ea1d69fa3dafc8bcd3e/rust/generator/tests/query_timestamps.py)
on clients generated by both hosts. Mock requests check ordered repeated
timestamps, list member format precedence, target formats and defaults for
sync and async HTTPX and HTTPX2. Only use trusted templates: this executes
generated code. Omit the flag to run with plain Python 3.11+ and no `uv`.

The script assembles each original IDL with validation enabled and checks
both host modes against raw stdin output from the preassembled projection.
29 models produce matching files. One case must reject a path collision.
25 historical models must fail validation without writing files, including
both static HTTP 302 operations. Each failure must match the expected
diagnostics, including target IDs and counts. Preassembled generator replay
still covers all 55 cases.
