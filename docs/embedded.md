# Run a Smithy build from Rust

Call `SmithyBuild` from your application to turn a local `places.smithy`
file into `model.json`. You'll validate a `City` shape and check that the
JSON you read came from this build.

Use a POSIX shell, current stable Rust with Cargo and a native linker.
Start in the **parent** of the trusted `rusty-smithy/` checkout containing
this guide. This example uses built-in Rust plugins. You don't need the
CLI, a JVM or a plugin download.

**Build only trusted projects.** Commands and providers run with your
permissions. If you only need the base model, stop after `validate()`.
It skips projection transforms and plugins.

## Create the project and build configuration

Create a new `build-demo/` beside `rusty-smithy/`. Copy the checkout's
lockfile to start with the same dependency versions. Cargo updates the
copy and fetches any missing crates when you run the program.

```sh
mkdir build-demo
cd build-demo
mkdir src
cp ../rusty-smithy/Cargo.lock .

cat > places.smithy <<'SMITHY'
$version: "2.0"
namespace example.places

string City
SMITHY

cat > smithy-build.json <<'JSON'
{
  "version": "1.0",
  "sources": ["places.smithy"]
}
JSON
```

`"1.0"` selects the build configuration format. `$version: "2.0"` selects
the Smithy syntax. The build reads `places.smithy` relative to the config
file and writes `build/smithy/` relative to your working directory.

Save this as `Cargo.toml` in `build-demo/`:

```toml
[workspace]

[package]
name = "build-demo"
version = "0.1.0"
edition = "2024"

[dependencies]
rusty-smithy-build = { path = "../rusty-smithy/crates/rusty-smithy-build" }
```

## Validate, build and read the artifact

`session.validate()` returns references to the model and its warnings.
Check the shape before you call `session.build()`. The default `source`
projection runs the `model` plugin, which records the absolute path to
`model.json` in its file manifest.

Save this as `src/main.rs`:

```rust
use std::error::Error;
use std::fs;
use std::path::{Path, absolute};

use rusty_smithy_build::{BuildConfig, SmithyBuild, parse_json_value};

fn main() -> Result<(), Box<dyn Error>> {
    let config = BuildConfig::load(Path::new("smithy-build.json"))?;
    let build = SmithyBuild::new(config);
    let mut session = build.session();

    let id = "example.places#City";
    let (model, warnings) = session.validate()?;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(model.shapes[id].keyword(), "string");
    println!("Validated {id}");

    let result = session.build()?;
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    let expected = "build/smithy/source/model/model.json";
    let files = &result.artifacts["source"]["model"];
    let path = files
        .get(&absolute(expected)?)
        .ok_or("this build did not write model.json")?;

    let json = fs::read_to_string(path)?;
    let document = parse_json_value(&json)?;
    assert_eq!(document["smithy"], "2.0");
    assert_eq!(document["shapes"][id]["type"], "string");
    println!("{expected}: {id} is a string");
    Ok(())
}
```

## Run and check the result

From `build-demo/`, run:

```sh
cargo run
```

Look for `Validated example.places#City` followed by
`build/smithy/source/model/model.json: example.places#City is a string`.
The first line confirms the in-memory shape. The second confirms both
the manifest entry and the JSON contents. A file left over from a previous
build can't pass the manifest check on its own.

## Reuse a session

Keep the session while you edit model files. Each call rediscovers and
rereads the inputs, including model resources in JAR manifests. If paths,
source and import roles, order, bytes and discovery warnings match, the
session reuses the validated base model and its cached JSON encodings.
Changed inputs trigger fresh assembly and validation.

Each build still loads projection-specific imports, reruns selected
transforms and plugins, and creates fresh manifests. If you change the
configuration or providers, reload the config and create a new build
and session. Separate CLI invocations don't share this cache.

## Next steps

- Keep `build-demo/` to [register a native Rust provider](providers.md#register-a-native-rust-provider)
  and write your own artifact. The stock CLI can't load a Rust implementation
  by name from your config.
- `BuildConfig::load` rejects GitHub and Maven dependencies. Check the
  [Rust loaders](dependencies.md#rust-loaders) before adding dependency resolution
  to your application.
- To work entirely in memory, [parse and exchange Smithy models](model.md).
