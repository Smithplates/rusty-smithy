# Run a Smithy build from Rust

Use `SmithyBuild` to validate a local model and write its JSON AST to
`build/smithy/source/model/model.json`. This example uses only built-in Rust
plugins.

Use Rust 1.100.1 and [check out revision `2cdc22aa`](../README.md#install-from-source)
in a directory named `rusty-smithy`. Start in its parent directory.

## Create the project and build configuration

```sh
mkdir -p build-demo/src
cd build-demo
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

`1.0` selects the build configuration format. The model declares its own
Smithy version. Source paths resolve relative to `smithy-build.json`; the
default output directory is `build/smithy` under the working directory.

Save this as `Cargo.toml` in `build-demo`:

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

`session.validate()` returns the base model and warnings without running
plugins. `session.build()` runs the default plugins on the `source` projection.
The result groups absolute output paths by projection and artifact name.
Check the current build's manifest before reading the file so a leftover
`model.json` cannot satisfy the check on its own.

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

    let (model, warnings) = session.validate()?;
    assert!(warnings.is_empty(), "{warnings:?}");
    assert_eq!(model.shapes["example.places#City"].keyword(), "string");

    let result = session.build()?;
    assert!(result.warnings.is_empty(), "{:?}", result.warnings);
    let path = Path::new("build/smithy/source/model/model.json");
    assert!(result.artifacts["source"]["model"].contains(&absolute(path)?));
    let document = parse_json_value(&fs::read_to_string(path)?)?;
    assert_eq!(document["smithy"], "2.0");
    assert_eq!(document["shapes"]["example.places#City"]["type"], "string");
    println!("{}: example.places#City is a string", path.display());
    Ok(())
}
```

## Run and check the result

```sh
cargo run
```

Expect `build/smithy/source/model/model.json: example.places#City is a string`.
The path is relative to `build-demo`.

## Reuse a session

Keep the session for repeated calls in the same process. Each call rediscovers
and rereads inputs, including model resources listed in JAR manifests. If
paths, source and import roles, order, bytes and discovery warnings match,
the session reuses the validated base model and its JSON encodings. A change
triggers fresh assembly and validation.

Each build loads projection-specific imports at execution time and reruns
transforms and plugins with fresh manifests. Reload the configuration and
create a new build and session when settings or providers change. Separate
CLI invocations do not share a session.

Only build trusted configurations: commands run with your privileges.
See the [build reference](reference.md) for configuration and selection,
and the [plugin guide](plugins.md) for plugin settings.
