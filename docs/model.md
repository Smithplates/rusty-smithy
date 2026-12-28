# Assemble and exchange a Smithy model in Rust

Resolve `example.weather#Forecast$city` across two files, round-trip the
model through the Smithy JSON AST, then write and reload Smithy 2.1 IDL.

Use Rust 1.100.1 and the checkout containing this guide. Name its directory
`rusty-smithy` and start in its parent directory. The [CLI installation
example](../README.md#install-from-source) pins `859f138e`, which predates
`to_idl_with_version`.

## Create the project and inputs

`weather.smithy` uses 2.1 syntax for a list of alerts. It imports `City`
from the 2.0 file `places.smithy`. The `use` statement names a shape.
Your program supplies the files to search.

```sh
mkdir -p model-demo/src
cd model-demo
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

Save this as `Cargo.toml` in `model-demo`:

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

`parse_document` accepts `city: City` before it knows what `City` means.
First assemble `weather.smithy` alone. The missing import produces a warning.
Using it as a member target produces an error, so the report has no model.
The error's `primary` range identifies `City` in the member declaration;
`related` points back to the import. Ranges are half-open UTF-8 byte offsets
in the source you named during assembly.

Save this as `src/main.rs`:

```rust
use std::error::Error;
use std::fs;

use rusty_smithy_interpreter::{DiagnosticKind, Severity, assemble, assemble_with_diagnostics};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{
    Version, from_json_ast, to_idl, to_idl_with_version, to_json_ast,
};

fn main() -> Result<(), Box<dyn Error>> {
    let source = fs::read_to_string("weather.smithy")?;
    let weather = parse_document(&source)?;
    let incomplete = assemble_with_diagnostics(&[("weather.smithy", &weather)]);
    assert!(incomplete.model.is_none());
    let [warning, error] = incomplete.diagnostics.as_slice() else {
        return Err(format!("unexpected findings: {:?}", incomplete.diagnostics).into());
    };
    let city_id = "example.places#City";
    assert_eq!(warning.kind, DiagnosticKind::UnknownImport(city_id.into()));
    assert_eq!(warning.severity(), Severity::Warning);
    assert_eq!(error.kind, DiagnosticKind::UnknownTarget(city_id.into()));
    assert_eq!(error.severity(), Severity::Error);
    assert_eq!(error.related.as_ref(), Some(&warning.primary));
    let location = &error.primary;
    assert_eq!(location.source, "weather.smithy");
    assert_eq!(source.get(location.span.clone()), Some("City"));
    println!(
        "{}: {:?} at {:?}",
        location.source, error.kind, location.span
    );

    let places = parse_document(&fs::read_to_string("places.smithy")?)?;
    let files = [("weather.smithy", &weather), ("places.smithy", &places)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    let model = report.model.ok_or("expected a complete model")?;
    let forecast = &model.shapes["example.weather#Forecast"];
    let city = forecast
        .members()
        .iter()
        .find(|member| member.name == "city")
        .ok_or("missing city")?;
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
    let forecast = &files["example.weather.smithy"];
    assert!(forecast.contains("city: example.places#City"));
    assert!(forecast.contains("alerts: [smithy.api#String]"));
    for (name, text) in &files {
        assert!(text.starts_with("$version: \"2.1\""));
        println!("{name}:\n{text}");
    }

    let weather = parse_document(forecast)?;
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

```sh
cargo run
```

The first `UnknownTarget` is intentional. Look for
`example.weather#Forecast$city -> example.places#City` and
`JSON round-trip passed` after it. The program prints `example.places.smithy`
and `example.weather.smithy`, then `IDL 2.1 round-trip passed`.

## Choose the IDL output version

`to_idl` and `to_idl_with_version(&restored, Version::V2_0)` return
byte-identical files. In 2.0, `alerts` targets a separate `list` declaration.
Pass `Version::V2_1` to get `alerts: [smithy.api#String]` in this example.
Both files now have a 2.1 header, even though `places.smithy` started at 2.0.

The writer groups shapes by namespace and replaces the import with an
absolute target. Model equality checks semantic content; original file
layout, comments and source positions stay outside the interchange formats.
See [interchange rules](semantics.md#interchange) for when a collection
keeps its name and how to compare generated IDs across loaders.
