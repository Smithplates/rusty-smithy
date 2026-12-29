# Registered Smithplates measurements

Use this runbook to compare three ways to generate Python HTTP clients and
FastAPI servers: link the Rust provider, send the projection to its executable
on stdin, or run that executable through the packaged CLI's GitHub registry
support. The fixture serves local bytes. It measures neither GitHub latency
nor live release availability.

**Ordinary CI checks parity and cache behavior, not speed.** The
[Forgejo benchmark workflow](OPERATIONS.md) remains inactive. The historical
validation below does not establish a 10× speedup.

## Run the smoke or full comparison

### Reproduce the CI check

Start at a clean workspace root on native x86-64 GNU/Linux. Use trusted
sources, the workspace Rust toolchain, Git, Python 3.11+ with `venv`, GNU
packaging tools and binutils. The [packager](../scripts/package-linux-cli.sh)
uses `chroot` and, for non-root users, `unshare --map-root-user`. Allow
network access for dependency and source preparation. Use writable
`/var/tmp` outside any Git checkout for disposable consumer projects.

```sh
bash scripts/package-linux-cli.sh
python3 -m venv target/registered-ci
target/registered-ci/bin/python -m pip install 'jsonschema==4.26.0'
PYTHON="$PWD/target/registered-ci/bin/python" bash benchmark/smoke-smithplates-registered.sh
```

Stop on any error. The [smoke script](smoke-smithplates-registered.sh)
compares the archived CLI with the release build, then extracts the stock
binary. It builds debug helpers for this check. It does not require cgroups.

The [stager](stage-smithplates.sh) requires the same Git source and revision
for `smithplates` and `smithplates-traits` in the [linked host manifest](../crates/rusty-smithy-smithplates/Cargo.toml).
The pin here is `f72a554fa5ed57ab21ae1e649582dbcdb310b97a`. It fetches that
commit, checks HEAD and stages a release executable, five model assets and
the upstream manifest under `Smithplates/rust/target/dist`. For staging
alone, set `PYTHON` as above and run `bash benchmark/stage-smithplates.sh "$checkout"`
with a **new** checkout path.

Expect two printed paths under one `target/smithplates-registered.*/`:

- `installed.json` covers the [installed CLI walkthrough](../docs/github-plugins.md)
  and offline replay. Smoke does not request `installed_plugins.py --full`
  (sandboxed template and Petstore checks).
- `report.json` must have `smoke: true`, one measured round at one operation,
  six generation combinations and cold, warm and offline resolver observations.
  No timing threshold applies. Do not use smoke times as a baseline.

### Collect a delegated comparison

Use the same clean revision that produced the archive. Set `artifacts` to
the **absolute parent directory of `report.json`** printed above. Confirm it
contains `Smithplates` and the extracted `rusty-smithy-*` directory.
The revision flags are build records you supply, not proof of provenance.
If reusing binaries from other builds, supply their actual revisions.

Use a reserved host with the [delegated tests](README.md#full-paired-runs)
passing. Keep affinity, limits, tools, binaries and scratch filesystem fixed.
Build release helpers instead of reusing the debug helpers:

```sh
checkout="$artifacts/Smithplates"
revision=$(git rev-parse HEAD)
host=x86_64-unknown-linux-gnu
package=rusty-smithy-$(python3 scripts/release-tag.py)-$host
mkdir -p target/tmp
export CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0 TMPDIR="$PWD/target/tmp"
export CARGO_TARGET_DIR="$PWD/target"
helpers="$CARGO_TARGET_DIR/$host/release"
cargo build --release --locked --target "$host" -p rusty-smithy-smithplates --example catalog
cargo build --release --locked --target "$host" -p rusty-smithy-cli --example staged-release-fixture
cargo build --release --locked --target "$host" -p rusty-smithy-benchmark --bin smithy-benchmark-types
```

Build scratch may stay under `target`. Measurement scratch must sit outside
Git checkouts so the CLI can keep private cache and staging data outside the
consumer project. The [runner](smithplates_registered.py) defaults to six
rounds and accepts positive multiples of six. Use 24 for the planned comparison:

```sh
report=$(mktemp "$PWD/target/registered-smithplates.XXXXXXXX")
systemd-run --user --wait --pipe --quiet --collect --working-directory="$PWD" \
  -p 'Delegate=cpu memory' -p DelegateSubgroup=runner \
  --setenv="TMPDIR=$TMPDIR" "$(command -v python3)" -B \
  benchmark/smithplates_registered.py --scratch /var/tmp --rounds 24 \
  --linked "$helpers/examples/catalog" --linked-revision "$revision" \
  --cli "$artifacts/$package/rusty-smithy" --cli-revision "$revision" \
  --fixture "$helpers/examples/staged-release-fixture" --fixture-revision "$revision" \
  --structs "$helpers/smithy-benchmark-types" --structs-revision "$revision" \
  --checkout "$checkout" --dist "$checkout/rust/target/dist" \
  --smithplates-revision "$(git -C "$checkout" rev-parse HEAD)" \
  > "$report" && printf 'Report: %s\n' "$report"
```

Require exit zero. Redirection can leave an empty file after failure.
Check `schema_version: 1`, `smoke: false`, 24 entries in `generation_order`,
both sizes in `generation.http_operations` and 24 rows per measured phase.
Keep the whole JSON with the build record. This is not input to `report.py`.

## What the report measures

### Resolution: two publishers

The [staged release fixture](../crates/rusty-smithy-cli/examples/staged-release-fixture)
serves Smithplates as `example/tools:v1.0.0` and an independent executable
as `other/checks:v1.0.0` through `example/catalog@db`. These are synthetic
coordinates, not the generator version. Each round starts with a new
application cache, not a flushed OS page cache.

| Phase | Required traffic and reuse |
| --- | --- |
| Cold online | Catalog and publisher API traffic; fetch two manifests, five models and two executables with no asset hits. |
| Warm online | Refresh the catalog; no publisher API or asset requests. Verify all nine cached items. |
| Offline | No requests or response bytes. Reuse four catalog entries and all nine items. |

Inspect `resolution.samples` for per-category requests, response body bytes
and cache hits. Process wall time includes setup; `resolution_ns` isolates
`ReleaseStore::resolve`. `cli_version` times a separate fresh `--version`
process. Do not subtract startup or resolver medians from generation.

### Generation: one publisher

[HTTP inputs](smithplates_adapter.py) expand Catalog to 1 and 1,000 public
operations. The `public` projection drops the internal operation. Each path
runs with bundled templates and again with an edited consumer copy.

- **Linked:** the `catalog` host calls the provider in process.
- **Stdin:** the same host uses `run::client` and the staged executable.
- **Registered:** the stock CLI uses only `example/tools:v1.0.0` from a
  primed cache. [Preparation](registered.py) creates a fresh lock with
  `fetch --offline`, checks the review source, plugin arguments, executable
  and model hashes, then plans `public` / `client`. It checks the notices
  and passes the plan digest to `build --offline --locked` via `--approve-plan`.
  Fetch, plan and generation are separate processes. Generation includes
  launch, lock and plan verification, assembly, execution and writes.

Every invocation gets fresh output. The runner checks Python syntax, HTTPX
bindings and FastAPI routes on the reference, then compares all paths and
bytes within each size and template variant. The edit to `py_models/structure.py`
must render `# registered-benchmark GetItemInput` in `get_item_input.py` only
for edited samples. Unexpected diagnostics fail, including missing or changed
review and digest notices. The runner rechecks executable, manifest and
edited-template hashes before emitting JSON.

Two warm-up rounds do not enter the report's sample rows. Each six-round
cycle balances position and predecessor across the six combinations. Inspect
`tools`, input and output hashes, `environment.runner` and raw rows before
comparing like variants. Delegated runs record wall time, cgroup peak, CPU
and memory counters and ancestor limits. They use the [same descriptive
statistics](README.md#replay-and-interpretation) as paired runs, not their
four-host ratios or bootstrap intervals.

## Evidence and the 10× target

**Historical validation, not the current pin.** Six delegated rounds on a
shared host used Smithplates preview `cfe1daaf`, linked host `718e191a`,
stock CLI `ecc8ebe1` and the #84 fixture. The three paths agreed within
each variant. Median generation wall ms / cgroup peak MiB:

| Operations | Templates | Linked | Stdin | Registered |
| ---: | --- | ---: | ---: | ---: |
| 1 | Bundled | 47 / 7.9 | 52 / 4.8 | 75 / 10.4 |
| 1 | Edited | 53 / 4.6 | 58 / 5.8 | 90 / 11.5 |
| 1,000 | Bundled | 807 / 79.3 | 876 / 97.6 | 1,089 / 95.2 |
| 1,000 | Edited | 889 / 75.1 | 853 / 91.3 | 1,359 / 95.6 |

Registered generation took longer at both sizes in that run. At one operation
the separate medians were 20 ms for startup, 53–71 ms for lock creation and
26–28 ms for planning. Cold resolution made 39 requests for about 7.8 MB of
response bodies. Warm made 14 catalog requests and reused both manifests,
five models and two executables. Offline made none. Resolver medians were
570 ms cold, 249 ms warm and 158 ms offline in that fixture build.

[#60](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/60) tracks
the 24-round comparison with the linked provider and executable at the same
merged Smithplates commit.
The large-workload 10× target needs an applicable JVM baseline with the same
work, files and diagnostics. Neither observation below qualifies:

- The [paired Scala control](README.md#full-paired-runs) uses Smithy 1.71.0
  and Smithplates 0.12.0, including bridge and GraalVM paths. Historical
  suite `507c452a648f` recorded 24 rounds of bundled OpenJDK Python client
  generation: 1,804 ms / 175.5 MiB at one operation and 2,264 ms / 216.6 MiB
  at 128. Different pins, no FastAPI, no edits, no 1,000-operation point.
- The [separate JVM comparison](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/60#issuecomment-37800)
  used the bundled 1- and 1,000-operation inputs. At 1,000, all 2,024 paths
  matched, but five files differed from Scala 0.12.1 and nine from 0.12.0.
  The JVM emitted SLF4J warnings. Passing 3,000 HTTPX calls did not resolve
  those byte or diagnostic differences.
