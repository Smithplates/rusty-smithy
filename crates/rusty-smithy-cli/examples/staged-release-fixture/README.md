# Staged release fixture

Linux x86-64 test support. From the host workspace, build the helper and run it
once per measurement:

```sh
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
host=x86_64-unknown-linux-gnu
cargo build --locked --offline --target "$host" -p rusty-smithy-cli --example staged-release-fixture
fixture="$CARGO_TARGET_DIR/$host/debug/examples/staged-release-fixture"
"$fixture" --cache-dir "$cache" online --dist "$dist" --structs "$types_executable"
"$fixture" --cache-dir "$cache" offline
```

Use an empty disposable cache outside the consumer checkout for a cold run.
`--cache-dir` may be absolute or relative to the working directory. Like the
stock CLI, the fixture rejects paths with `..` components.
Repeat `online` against the same cache and inputs for a warm run.
`offline` reads only the verified cache, so it needs no staged paths.
Use separate caches for different staged bytes or `--structs` variants.

`--dist` is the staged Smithplates distribution with the original
`rusty-smithy.json`, its host executable and its five model assets. The fixture
preserves their bytes and the manifest's publisher metadata. It presents
the staged release at the **synthetic** `example/tools:v1.0.0` coordinate.
The independent `other/checks:v1.0.0` registers the supplied
`smithy-benchmark-types` as `structs` with arguments `rust --capture`. Without
`--structs`, that release supplies only a small synthetic model. Both
coordinates are registered in the **synthetic** `fixture=example/catalog@db`
catalog. The preparer makes no network requests and writes only cache state.

On success stdout is one JSON object (`schema_version: 1`). Copy its `github`
object into the consumer's build config and pass `trust_registry` to
`--trust-registry` where required. Discover and fetch with the stock CLI in
offline mode. The consumer starts without a project lock or approved plan.

`resolution_ns` measures `ReleaseStore::resolve`, excluding fixture setup,
cache opening and report generation. The `metrics` object reports `requests`,
response body `bytes` read and `cache_hits` by category:

- `catalog`: Git metadata, indexes and package requests. Offline hits count
  the two index files and both package receipts. Warm online reads still
  refresh the catalog.
- `publisher_api`: publisher repository, tag, release and inventory responses.
- `manifest`, `model`, `executable`: release payloads. Hits count verified file
  references whose blobs were already in the cache at the start of the call.
