# rusty-smithy

![A hammer and a glowing billet on an anvil in a mountain forge.](docs/art/rusty-smithy.png)

Turn [Smithy](https://smithy.io/2.0/spec/idl.html) files into a validated
JSON model from your shell or Rust application. You write `city: String`.
Your generator gets the full target, `smithy.api#String`.

Already have a trusted `rusty-smithy` executable? Put it on `PATH`, check
`rusty-smithy --version` and [build your first model](#build-your-first-model).
You can run that example offline with a POSIX shell. You don't need Rust,
Java or a separate plugin.

[Developer guides](docs/README.md) · [CLI reference](docs/reference.md) ·
[Build settings](docs/build-config.md) · [Troubleshooting](docs/troubleshooting.md)

## Install from source

Use current stable Rust with Cargo, a C compiler and a native linker.
Allow Cargo to fetch uncached dependencies and put its install directory
(usually `$HOME/.cargo/bin`) on `PATH`.

Start at the root of the trusted `rusty-smithy/` checkout containing this
README. If you need a copy, clone the [repository](https://git.jacoby6000.com/JayKobe6k/rusty-smithy)
with Git and review the source before installing.

```sh
cargo install --locked --path crates/rusty-smithy-cli
rusty-smithy --version
```

If your shell can't find `rusty-smithy`, check `PATH` against the install
location Cargo printed.

## Build your first model

**Build only trusted projects.** A build can run commands and providers
with your permissions. `--offline` limits dependency resolution; it doesn't
sandbox those programs. `validate` checks the base model without running
plugins. Limit validation time for untrusted models: `@pattern` has no match
timeout.

Start in `rusty-smithy/` or any directory where you can create `../weather/`.
Check that `../weather/` doesn't already exist. `$version` selects Smithy
IDL 2.0; `version` in `smithy-build.json` selects the build config format.

```sh
mkdir ../weather
cd ../weather
mkdir model
cat > model/weather.smithy <<'SMITHY'
$version: "2.0"
namespace example.weather

structure Forecast {
    city: String
}
SMITHY

cat > smithy-build.json <<'JSON'
{
  "version": "1.0",
  "sources": ["model"]
}
JSON

rusty-smithy validate
rusty-smithy build --offline
cat build/smithy/source/model/model.json
```

Both CLI commands can succeed silently. In the JSON that `cat` prints,
look for this entry under `shapes`:

```json
{
  "example.weather#Forecast": {
    "type": "structure",
    "members": { "city": { "target": "smithy.api#String" } }
  }
}
```

Under `build/smithy/source/`, the default `source` projection also writes
`sources/weather.smithy` and `build-info/smithy-build-info.json`.

## Next steps

- **Keep working on Weather.** [Build a second projection](docs/build.md)
  or [pass the model to a command](docs/plugins.md#run-a-subprocess).
- **Generate code.** [Use a prebuilt plugin](docs/plugin-install.md) or
  [generate a Python client and SQLite repository in Rust](crates/rusty-smithy-smithplates/README.md#run-the-example).
- **Work in Rust.** [Resolve references across files](docs/model.md)
  or [run a build in your application](docs/embedded.md).

[Contribute](CONTRIBUTING.md) · [Report an issue](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues)
