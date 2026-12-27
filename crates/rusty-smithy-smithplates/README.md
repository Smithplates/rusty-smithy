# Generate a client and repository in process

The `smithplates` provider links the [Rust generator and trait definitions](https://github.com/Jacoby6000/Smithplates/tree/689ccbb8d7da0ed024e095c184ec2df99612adc8/rust)
into your own Rust host. The stock CLI does not register this provider.
Java Smithy projects use the [stdin command](https://github.com/Jacoby6000/Smithplates/blob/689ccbb8d7da0ed024e095c184ec2df99612adc8/docs/usage/rust-run.md).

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
[Smithplates executable](https://github.com/Jacoby6000/Smithplates/blob/689ccbb8d7da0ed024e095c184ec2df99612adc8/docs/usage/rust-install.md).
From the workspace root, after building the release example:

```sh
systemd-run --user --wait --pipe --quiet --same-dir \
  --setenv="PATH=$PATH" -p Delegate=memory -p DelegateSubgroup=runner \
  python3 benchmark/smithplates_adapter.py --host target/release/examples/catalog \
  --smithplates /absolute/path/to/smithplates --samples 7
```

For timing alone, run the `python3` command directly with `--time-only`.
The [script](../../benchmark/smithplates_adapter.py) starts the same host
in fresh directories with an empty `PATH`, alternating order. The stdin
configuration replaces each provider with `run::` and the corresponding
settings file. Timing includes startup, trait staging, assembly, filtering,
generation and writes. The script compares every relative path and byte
outside the timed interval. Memory is the cgroup peak including children.

On Linux x86-64 (Core Ultra 9 285H, Rust 1.100.1, Smithplates preview
`689ccbb8`), all 19 files matched across seven runs per mode:

| Mode | Median elapsed | Median peak |
| --- | ---: | ---: |
| In process | 37.3 ms | 3.0 MiB |
| Two stdin invocations | 39.6 ms | 4.4 MiB |

Timing ranges overlapped (27–40 ms and 34–47 ms). This small example
establishes output equivalence; measure your own model before estimating savings.
