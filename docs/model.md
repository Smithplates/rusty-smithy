# Resolve a Smithy reference across files in Rust

What does `city: City` mean when `City` lives in another file? You'll
locate the unresolved reference, supply the missing definition and check
that the target survives conversion to JSON and back to Smithy IDL.

Use a POSIX shell, current stable Rust with Cargo and a native linker.
Start in the **parent** of the trusted `rusty-smithy/` checkout containing
this guide. You don't need the CLI or a `smithy-build.json` file.

## Create the project and inputs

Create a new `model-demo/` beside `rusty-smithy/`. Copy the checkout's
lockfile to start with the same dependency versions. Cargo will update
the copy for your project and fetch any missing crates.

```sh
mkdir model-demo
cd model-demo
mkdir src
cp ../rusty-smithy/Cargo.lock .

cat > weather.smithy <<'SMITHY'
$version: "2.1"
namespace example.weather

use example.places#City

structure Forecast {
    city: City
    alerts: [String]
}
SMITHY

cat > places.smithy <<'SMITHY'
$version: "2.0"
namespace example.places

string City
SMITHY
```

Each file selects its own IDL version. You need 2.1 for the inline list
`[String]` in `weather.smithy`. The string definition in `places.smithy`
works in 2.0.

Save this as `Cargo.toml` in `model-demo/`:

```toml
[workspace]

[package]
name = "model-demo"
version = "0.1.0"
edition = "2024"

[dependencies]
rusty-smithy-parser = { path = "../rusty-smithy/crates/rusty-smithy-parser" }
rusty-smithy-interpreter = { path = "../rusty-smithy/crates/rusty-smithy-interpreter" }
rusty-smithy-serialization = { path = "../rusty-smithy/crates/rusty-smithy-serialization" }
```

## Inspect the missing target, then supply its definition

`use example.places#City` lets you write `City` in the weather file. It
doesn't load `places.smithy`. Pass just the parsed weather document to
`assemble_with_diagnostics` first, then call `assemble` with both documents.

Save this as `src/main.rs`:

```rust
use std::error::Error;

use rusty_smithy_interpreter::{DiagnosticKind, Severity, assemble, assemble_with_diagnostics};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{
    Version, from_json_ast, to_idl, to_idl_with_version, to_json_ast,
};

fn main() -> Result<(), Box<dyn Error>> {
    let text = include_str!("../weather.smithy");
    let weather = parse_document(text)?;
    let city_id = "example.places#City";

    let report = assemble_with_diagnostics(&[("weather.smithy", &weather)]);
    assert!(report.model.is_none());
    let [import, target] = report.diagnostics.as_slice() else {
        return Err(format!("unexpected diagnostics: {:?}", report.diagnostics).into());
    };
    assert_eq!(import.kind, DiagnosticKind::UnknownImport(city_id.into()));
    assert_eq!(import.severity(), Severity::Warning);
    assert_eq!(target.kind, DiagnosticKind::UnknownTarget(city_id.into()));
    assert_eq!(target.severity(), Severity::Error);
    assert_eq!(target.related.as_ref(), Some(&import.primary));
    let at = &target.primary;
    assert_eq!(text.get(at.span.clone()), Some("City"));
    println!("{}:{:?}: {:?}", at.source, at.span, target.kind);

    let places = parse_document(include_str!("../places.smithy"))?;
    let model = assemble(&[("weather.smithy", &weather), ("places.smithy", &places)])?;
    let forecast = &model.shapes["example.weather#Forecast"];
    let city = forecast
        .members()
        .iter()
        .find(|member| member.name == "city")
        .ok_or("Forecast has no city member")?;
    assert_eq!(city.target, city_id);
    println!("example.weather#Forecast$city -> {}", city.target);

    let json = to_json_ast(&model)?;
    let restored = from_json_ast(&json)?;
    assert_eq!(restored, model);
    println!("JSON round-trip passed");

    let default = to_idl(&restored)?;
    assert_eq!(default, to_idl_with_version(&restored, Version::V2_0)?);
    assert!(default["example.weather.smithy"].contains("list "));

    let files = to_idl_with_version(&restored, Version::V2_1)?;
    let weather_idl = &files["example.weather.smithy"];
    assert!(weather_idl.contains("city: example.places#City"));
    assert!(weather_idl.contains("alerts: [smithy.api#String]"));
    for (name, contents) in &files {
        assert!(contents.starts_with("$version: \"2.1\""));
        println!("{name}:\n{contents}");
    }

    let weather = parse_document(weather_idl)?;
    let places = parse_document(&files["example.places.smithy"])?;
    let reloaded = assemble(&[
        ("example.weather.smithy", &weather),
        ("example.places.smithy", &places),
    ])?;
    assert_eq!(reloaded, model);
    println!("IDL 2.1 round-trip passed");
    Ok(())
}
```

## Run and check the result

From `model-demo/`, run:

```sh
cargo run
```

1. Expect `UnknownTarget("example.places#City")` first. The unresolved import
   triggers a warning. Using `City` as a target blocks assembly. `primary`
   locates `City` in `city: City` by file name and UTF-8 byte range
   (end excluded). `related` points back to the `use` statement.
2. Look for `example.weather#Forecast$city -> example.places#City`.
   Supplying both documents resolves the reference without changing either
   file. `JSON round-trip passed` confirms that reading the Smithy JSON
   AST produced an equal model.
3. Inspect the two generated documents on stdout. The last line should
   read `IDL 2.1 round-trip passed`. The program reparses the strings
   in memory, leaving your original files untouched.

## Choose the IDL output version

`to_idl` returns the same text as `to_idl_with_version` with `Version::V2_0`.
Look at `alerts` to see the difference: 2.0 needs a separate `list`
declaration. With `Version::V2_1`, you get `alerts: [smithy.api#String]`
here and a 2.1 header in **both** documents.

The writer groups shapes by namespace and spells out the full target
instead of preserving the import. Compare models rather than source text.
See [interchange rules](interchange.md#when-collections-stay-named) for collections that
must stay named and generated IDs that can change on reload.

## Next steps

[Run a build from Rust](embedded.md) to read sources from a configuration
file and write the JSON model to disk. Then [register a native Rust provider](providers.md#register-a-native-rust-provider)
or [look up build settings](build-config.md).
