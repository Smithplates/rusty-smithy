# Generate a client and repository in process

Use `rusty-smithy-smithplates` to link Smithplates into a Rust build host.
The generator reads the projected model directly, without starting another
process. The [manifest](Cargo.toml) pins both the generator and its five
trait models to [Smithplates `f72a554f`](https://github.com/Jacoby6000/Smithplates/tree/f72a554fa5ed57ab21ae1e649582dbcdb310b97a/rust).

The stock CLI does **not** include this linked provider. To run a prebuilt
executable instead, follow the [registered plugin guide](../../docs/plugin-install.md)
or use the [stdin interface](https://github.com/Jacoby6000/Smithplates/blob/f72a554fa5ed57ab21ae1e649582dbcdb310b97a/docs/usage/rust-run.md).

## Run the example

From the workspace root, use stable Rust, Cargo, a native linker and Git.
Allow the first build to fetch dependencies. With Cargo's default target
directory:

```sh
cargo build --release --locked -p rusty-smithy-smithplates --example catalog
target/release/examples/catalog crates/rusty-smithy-smithplates/examples/catalog/smithy-build.json
```

The [host](examples/catalog.rs) clears global plugins, selects `public` and
runs two aliases on the same [model](examples/catalog/model.smithy).
Check these files under `target/catalog/public/`:

- `client/src/example/catalog/client/items_client.py` should define
  `async def read_item`. There should be no adjacent `internal_client.py`.
- `storage/db/v1_initial_schema.sql` should create `items`, not `secrets`.
- `storage/src/example/sqlite/item_repository_aiosqlite.py` implements the
  SQLite repository.

The missing operation and table confirm the `internal` tag filter ran.
Generation needs only the built host and the two catalog input files.
To use the Python output, install its dependencies and put the selected
alias's `src/` on `PYTHONPATH`. Each alias is a separate project.

## Register the provider

Add `rusty-smithy-build` and `rusty-smithy-smithplates` as path dependencies.
Use a trusted config. Put the language settings directly under each
`smithplates::alias`, as in the [catalog configuration](examples/catalog/smithy-build.json).
For that configuration the host can select `public` like this:

```rust
use rusty_smithy_build::{BuildConfig, SmithyBuild};
use rusty_smithy_smithplates::{Smithplates, import_traits};
use std::path::Path;

fn main() -> Result<(), String> {
    let mut config = BuildConfig::load(Path::new("smithy-build.json"))?;
    let _traits = import_traits(&mut config).map_err(|e| e.to_string())?;
    let mut host = SmithyBuild::new(config);
    host.projection = Some("public".into());
    host.try_register_plugin("rusty-smithy-smithplates", Smithplates)?;
    let result = host.build()?;
    for warning in result.warnings {
        eprintln!("{warning}");
    }
    println!("{:?}", result.artifacts["public"]["client"]);
    Ok(())
}
```

`import_traits` writes the embedded IDLs to a temporary directory and adds
it to the base imports. Keep `_traits` alive through the last build, even
when reusing a session. Skip this step if you already import those models.
Review external templates and resolve their paths from the invocation
directory, not the config file.

Invalid projections skip this provider. Each alias renders before writing,
so a rendering error writes nothing for that alias. `FileManifest` replaces
individual files atomically, not the whole output tree. A write failure can
leave partial results, and removed shapes can leave old files. Use a fresh
output directory when checking changes.

## Compare against stdin

On Linux with Python 3.11+, set `SP` to the absolute path of a trusted
Smithplates checkout at the pin above and `SMITHPLATES` to the path of its matching
[executable](https://github.com/Jacoby6000/Smithplates/blob/f72a554fa5ed57ab21ae1e649582dbcdb310b97a/docs/usage/rust-install.md).
After building the example, run from the workspace root:

```sh
python3 benchmark/smithplates_adapter.py --host target/release/examples/catalog \
  --smithplates "$SMITHPLATES" --workload catalog --samples 5 --time-only
```

The [comparison](../../benchmark/smithplates_adapter.py) runs the same host
in fresh directories, replacing the linked aliases with `run::` commands
for stdin. It checks relative paths and bytes outside the timed interval.
Times include startup, trait imports, assembly, transforms, generation and
writes. Drop `--time-only` in a delegated cgroup v2 memory subtree to
measure peak memory including children.

### Historical provider and stdin comparison

Each column reports median milliseconds over five runs on Linux x86-64,
Core Ultra 9 285H, Rust 1.100.1, pinned with `taskset -c 4`. Each host used
the revision in its column. All input and output hashes matched.

| Workload | Files | Provider `689ccbb8` | Provider `3c48370e` | Stdin `689ccbb8` | Stdin `3c48370e` |
| --- | ---: | ---: | ---: | ---: | ---: |
| Catalog | 19 | 21.0 | 25.2 | 29.6 | 29.2 |
| HTTP 300 | 624 | 636 | 152 | 640 | 171 |
| HTTP 1,000 | 2,024 | 9,255 | 550 | 8,619 | 530 |
| SQL | 176 | 218 | 131 | 229 | 137 |
| Combined 300 | 800 | 921 | 265 | 959 | 281 |

At 1,000 operations on `3c48370e`, median peak memory reached 72.7 MiB
in process and 89.9 MiB over stdin. Separate batches ran alongside other
builds. Recheck small differences such as the catalog slowdown on an idle host.

## Compare bundled and runtime Python templates

```sh
python3 benchmark/smithplates_adapter.py --host target/release/examples/catalog \
  --smithplates "$SMITHPLATES" --workload combined --samples 16 --time-only \
  --template-sources "$SP/rust/generator/templates"
```

This checks that disposable edits reach both hosts, then compares bundled
and [runtime templates](https://github.com/Jacoby6000/Smithplates/blob/f72a554fa5ed57ab21ae1e649582dbcdb310b97a/docs/usage/rust-custom-templates.md#edit-renderer-sources)
for HTTP and SQL. After two warmup rounds the script records four modes.
Check the input revisions separately: matching output hashes establish
parity for that workload only. For a source archive, use `generator/templates`
under its extracted root. For peak memory, omit `--time-only` and prefix
the Python command with `systemd-run --user --wait --pipe --quiet --same-dir
--setenv="PATH=$PATH" -p Delegate=memory -p DelegateSubgroup=runner taskset -c 4`
on a machine with CPU 4 available.

### Historical template comparison on Smithplates `b57f0857`

Both template comparisons below used the same CPU as the provider comparison.
Each table shows median wall milliseconds over 48 measured catalog rounds and
16 rounds per other workload. Divide runtime by bundled milliseconds within
each round, then take the median of those ratios.

| Workload | Provider bundled | Provider runtime | Ratio | Stdin bundled | Stdin runtime | Ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Catalog | 25.31 | 29.42 | 1.16× | 29.75 | 32.81 | 1.13× |
| HTTP 300 | 137.17 | 160.46 | 1.14× | 143.46 | 155.68 | 1.09× |
| HTTP 1,000 | 477.73 | 503.49 | 1.07× | 472.66 | 501.48 | 1.05× |
| SQL | 133.28 | 147.60 | 1.17× | 133.44 | 154.12 | 1.13× |
| Combined 300 | 262.03 | 291.55 | 1.10× | 288.36 | 313.49 | 1.07× |

At 1,000 operations, median peak memory rose from 62.4 to 63.2 MiB in
process and 78.7 to 79.5 MiB over stdin. A separate 12-round run gave
ratios of 1.05× and 1.04×. Load from other jobs particularly affected
the catalog. Input and output hashes matched the earlier bundled runs
for all five workloads.

### Historical paired rerun on Smithplates `119be658`

Host `95fae4bdf1df9d87f0ef40aac165d9223291bcb9` used Smithplates
`119be6587f55234e02433ea1d69fa3dafc8bcd3e` for the linked generator,
traits, CLI and pages. Rust 1.100.1, CPU 4, workspace disk for temporary
files. All four modes matched byte for byte on every run.

| Workload | Provider bundled | Provider runtime | Ratio | Stdin bundled | Stdin runtime | Ratio |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Catalog | 28.89 | 32.12 | 1.14× | 32.99 | 37.60 | 1.14× |
| HTTP 300 | 183.69 | 187.05 | 1.00× | 174.88 | 182.16 | 0.99× |
| HTTP 1,000 | 709.35 | 667.07 | 0.96× | 733.11 | 676.32 | 0.97× |
| SQL | 172.51 | 186.36 | 1.21× | 170.39 | 179.82 | 1.06× |
| Combined 300 | 362.77 | 380.96 | 1.09× | 346.83 | 454.07 | 1.22× |

At 1,000 operations, median peak memory was 62.7/62.6 MiB in process and
79.9/80.2 MiB over stdin (bundled/runtime). The runner spent 17–27% of
each workload waiting for CPU (`cpu.pressure` `some`). The middle half
of HTTP 1,000 paired ratios spanned 0.85–1.02 in process and 0.80–1.15
over stdin. Repeat on an idle host before drawing timing conclusions.

A separate 24-round combined run measured the change in user plus system
time from `getrusage(RUSAGE_CHILDREN)` around each `invoke`. Median CPU
milliseconds were 267/299 in process and 290/321 over stdin. Paired CPU
ratios were 1.10× and 1.11×; wall ratios were 1.04× and 1.09×. CPU time
excludes scheduling waits but still depends on clock speed and shared resources.

## Check the Smithplates fixtures

Use the [fixture checks](../../docs/maintainers/fixtures.md#smithplates-fixtures) for
the 55 historical Scala v0.12.1 cases and three additional SQL cases.
Both hosts should produce 32 matching outputs, reject 25 invalid models
without output and report one path collision. The second pass also checks
runtime Python, TypeScript and Rust templates; Java JPA stays bundled.
The [registered CLI smoke test](../../benchmark/REGISTERED.md) checks a
smaller workload in CI. It does not publish benchmark results or enforce
a timing threshold.
