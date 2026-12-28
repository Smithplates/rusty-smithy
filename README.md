# rusty-smithy

Validate [Smithy](https://smithy.io/2.0/spec/idl.html) models and build
projections from the command line or your Rust application. The first build
below turns a Smithy file into a JSON model with the built-in plugins.
You need neither Java nor a separate generator.

## Install from source

Use Git, a POSIX shell, a native linker and current stable Rust with Cargo
(tested with Rust 1.100.1). Allow Cargo to fetch dependencies and put its
install directory, usually `$HOME/.cargo/bin`, on `PATH`.

Keep this README open on Forgejo or in your documentation checkout. The
revision tested here predates `docs/`, `CONTRIBUTING.md` and the documentation
checker. From an empty directory outside that checkout, make a separate
clone of the [repository](https://git.jacoby6000.com/JayKobe6k/rusty-smithy):

```sh
git clone https://git.jacoby6000.com/JayKobe6k/rusty-smithy.git
cd rusty-smithy
git checkout --detach c21ad01f0bdf1eb3e8479971028d5953db49d021
cargo install --locked --path crates/rusty-smithy-cli
rusty-smithy --version
```

For an optional allocator, add `--features mimalloc` to `cargo install`.
It needs a C compiler and can trade higher peak memory for shorter builds.
To stage and test a local Linux archive, see the
[Linux CLI dry run](CONTRIBUTING.md#linux-cli-dry-run).

## Build your first model

From the checkout, create a new project beside it. Run the block in order.
The model uses Smithy IDL 2.0. The separate `version` in `smithy-build.json`
selects the build configuration format.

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
rusty-smithy build
grep -F '"example.weather#Forecast"' build/smithy/source/model/model.json
```

`validate` checks the model without running plugins. Both commands can
succeed silently. Look for `"example.weather#Forecast"` in the `shapes`
object of `build/smithy/source/model/model.json`. Its `city` member now
targets `smithy.api#String`. The `source` projection also contains build
details in `build-info/` and copies of the inputs in `sources/`.

**Build only trusted projects.** A build can run commands and load providers
with your permissions. For untrusted models, limit validation time:
`@pattern` uses a backtracking engine without a match timeout.

## Dependency storage

Rust applications can [browse GitHub registries](docs/reference.md#github-catalogs),
[verify an exact release](crates/rusty-smithy-build-github/README.md#verify-a-release)
and record pins in `rusty-smithy.lock`. The Linux
[dependency cache](crates/rusty-smithy-dependency-cache) stores and rechecks
local files for offline replay. A Rust host can
[validate cached models without a host executable](docs/reference.md#validate-cached-models).
The CLI rejects GitHub dependencies. It does
not download release assets or prompt for permission to run them. See
[what the caller must provide](docs/reference.md#github-release-verification-and-offline-replay).

## Next steps

- [Parse and assemble multiple files in Rust](docs/model.md) or
  [run a build in your application](docs/embedded.md).
- [Look up CLI flags and build settings](docs/reference.md), check
  [GitHub and Maven dependency support](docs/reference.md#dependency-requests) or
  [choose and run a plugin](docs/plugins.md).
- In a Rust host, [register a verified local executable](docs/plugins.md#register-a-local-executable)
  with the [`smithy-run-v1` adapter](crates/rusty-smithy-build-executable).
  The stock CLI supports [explicit `run::` commands](docs/plugins.md#run-a-subprocess).
- Check [current Smithy support and Java differences](docs/semantics.md),
  [architecture](DESIGN.md) and the [historical delivery plan](PLAN.md).
- [Contribute](CONTRIBUTING.md), including [local checks](CONTRIBUTING.md#checks),
  [code search](CONTRIBUTING.md#local-code-search) and [releases](CONTRIBUTING.md#forgejo-releases).
  Return to the root of the checkout containing this README.
  Run `python3 scripts/check-docs.py` there to check
  the examples and links. CI runs the same check on the commit under test.

Open [issues](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues)
and pull requests on Forgejo. GitHub mirrors branches and tags.
