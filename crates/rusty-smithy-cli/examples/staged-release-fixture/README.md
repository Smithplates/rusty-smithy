# Staged release fixture

Preload a disposable Linux CLI cache to test discovery, fetching and replay
without contacting GitHub. `online` answers requests from local files;
`offline` has no transport. Neither mode runs a generator, edits a project,
writes a project lock or grants execution approval.

The catalog `fixture=example/catalog@main` and both coordinates are **synthetic**.
They do not establish a public release, registry review or publisher identity.

- `example/tools:v1.0.0` serves the original staged `rusty-smithy.json`,
  one `smithplates` host executable and five model assets. The helper checks
  their SHA-256 digests against the manifest. Verify the distribution's
  origin separately.
- `other/checks:v1.0.0` serves a small model. To test two executables
  instead, append `--structs /absolute/path/to/smithy-benchmark-types` to
  both `online` commands. That registers `structs` with `rust --capture`.

## Prepare and replay the cache

Use x86-64 GNU/Linux with procfs, stable Rust, Cargo and a trusted
[staged distribution](../../../../benchmark/REGISTERED.md) matching the
[Smithplates pin](../../../rusty-smithy-smithplates/Cargo.toml) (`f72a554f`).
Set `DIST` to its absolute `rust/target/dist` path. From the workspace root:

```sh
host=x86_64-unknown-linux-gnu
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
cargo build --locked --target "$host" -p rusty-smithy-cli --example staged-release-fixture
fixture="$CARGO_TARGET_DIR/$host/debug/examples/staged-release-fixture"
cache=$(mktemp -d /var/tmp/smithy-fixture.XXXXXXXX)
"$fixture" --cache-dir "$cache" online --dist "$DIST"
"$fixture" --cache-dir "$cache" online --dist "$DIST"
"$fixture" --cache-dir "$cache" offline
```

The first run is cold, the second warm. Keep the private cache outside the
consumer checkout. Relative paths work, but `..` components do not. Use a
new cache if any staged bytes or the `--structs` choice changes.

## Check the report

Each successful invocation prints one JSON object with `schema_version: 1`.
`resolution_ns` times only `ReleaseStore::resolve`, excluding fixture setup,
opening the cache and writing the report. `metrics` counts simulated requests,
response bytes read and cache hits, not public network traffic.

- Cold: expect two manifest requests, six model requests and one executable
  request (five models and two executables with `--structs`).
- Warm: `catalog` still refreshes. For manifests, models and executables,
  expect hits instead of requests. Hits count verified references to blobs
  present before resolution.
- Offline: expect zero requests and bytes in every category, including
  `publisher_api`. Four catalog hits represent two indexes and two package
  receipts.

To test both releases, copy the report's `github` object into the consumer
config. Pass `--cache-dir "$cache"` immediately after `rusty-smithy`, use
`--offline`, and supply `trust_registry` to `--trust-registry` when required.
To test adding just Smithplates, start with only the registry as in the
[CLI walkthrough](../../../../docs/github-plugins.md). Review the edit and
execution plan independently.

The [CI smoke test](../../../../benchmark/smoke-smithplates-registered.sh)
checks parity and cache behavior. Only a matching version tag push can
publish the [Forgejo CLI release](../../../../CONTRIBUTING.md#forgejo-releases).
[Benchmark publication](../../../../benchmark/OPERATIONS.md) is inactive.
