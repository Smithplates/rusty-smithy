# Register build providers in Rust

Use a Rust host when you have a verified local executable or want to read
the projected model directly from Rust. A `plugins` entry configures a
provider; it doesn't teach the stock CLI how to load your implementation.
For CLI alternatives, [choose a build plugin](plugins.md).

To see an existing generator in action, [run the Smithplates Catalog
example](../crates/rusty-smithy-smithplates/README.md#run-the-example).
It links the generator into a Rust host, imports its trait models and runs
two aliases to produce a Python client and a SQLite repository. It doesn't
need a GitHub plugin registry.

## Register a local executable

Use the [executable adapter](../crates/rusty-smithy-build-executable/README.md#register-a-local-executable)
for `smithy-run-v1`. **The child runs with your permissions.** The adapter
checks the invocation format and file type, not the publisher or digest.

1. Select the host executable from the manifest, verify its bytes and
   arguments and obtain permission to run it. For GitHub pins, first
   [verify the releases and their prerequisites](github-releases.md)
   across all registries. Keep the file and path stable. If you
   [materialize a cached copy](../crates/rusty-smithy-dependency-cache/README.md#user-cache),
   retain its guard through the build.
2. Construct `ExecutablePlugin` from `ExecutableInput`. Call
   `try_register_plugin` once per base ID. Configure aliases such as
   `report::client` and `report::server` for separate invocations.
3. Call `build()` and check the returned artifact manifests. With the
   adapter's test provider and `report::client`, check for the model JSON
   in `build/smithy/source/client/a-valid.txt`. `validate()` never starts
   the executable.

Unlike [a `run::` command](plugins.md#subprocess-contract), the adapter
clears the environment except for the five Smithy variables, sets
`SMITHY_INCLUDES_PRELUDE=false` and runs in fresh staging. It sends the
projected JSON on stdin. Only whole `{settings}` and `{output}` arguments
expand. There's no shell or `PATH` lookup.

The adapter checks staged files before publishing through `FileManifest`.
A later filesystem failure can leave earlier writes in place. See
[publication limits](../crates/rusty-smithy-build-executable/README.md#publication-and-trust).

## Register a native Rust provider

To write `shapes.txt` from Rust model types, continue in `build-demo` from
the [embedded tutorial](embedded.md). Keep `Cargo.toml` and `places.smithy`.
Save any changes to the tutorial config and `src/main.rs` before replacing
them. You don't need an executable provider or the CLI for this example.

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
``multiple plugins use artifact `client` ``. See
[plugin selection and output](build-config.md#plugin-precedence-and-selection).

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
- Register custom transforms with `SmithyBuild::register_transform`.
