# Registered Smithplates measurements

## Run the smoke or full comparison

Use trusted staged binaries on x86-64 GNU/Linux. The ordinary Forgejo CI smoke
uses Python 3.11+ with `jsonschema==4.26.0`, the workspace Rust toolchain,
and the stock CLI extracted from the package produced in the preceding CI step:

```sh
bash scripts/package-linux-cli.sh
bash benchmark/smoke-smithplates-registered.sh
```

The smoke first runs the [installed CLI walkthrough](../docs/github-plugins.md)
and writes `installed.json` alongside the measurement report. It then
checks a 1-operation case in all six generation cells, verifies an
actual rendered template edit and exercises cold, warm and offline resolution.
It has no timing thresholds and does not require delegated cgroups. The
benchmark publication workflow remains [inactive](OPERATIONS.md).

For reuse, `bash benchmark/stage-smithplates.sh "$checkout"` fetches the host
adapter's exact Smithplates pin into a new directory and stages the executable,
five model assets and upstream manifest in `"$checkout/rust/target/dist"`.
Set `PYTHON` to the Python environment containing `jsonschema` if needed.

The smoke prints the report path. Its parent directory contains the
`Smithplates` checkout and extracted `rusty-smithy-*` package directory.
Set `artifacts` to that absolute parent directory to reuse these inputs:

```sh
checkout="$artifacts/Smithplates"
revision=$(git rev-parse HEAD)
package=rusty-smithy-$(python3 scripts/release-tag.py)-x86_64-unknown-linux-gnu
mkdir -p target/tmp
export CARGO_BUILD_JOBS=2 CARGO_INCREMENTAL=0 TMPDIR="$PWD/target/tmp"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
host=x86_64-unknown-linux-gnu
helpers="$CARGO_TARGET_DIR/$host/release"
cargo build --release --locked --target "$host" -p rusty-smithy-smithplates --example catalog
cargo build --release --locked --target "$host" -p rusty-smithy-cli --example staged-release-fixture
cargo build --release --locked --target "$host" -p rusty-smithy-benchmark --bin smithy-benchmark-types
systemd-run --user --wait --pipe --collect --working-directory="$PWD" \
  -p 'Delegate=cpu memory' -p DelegateSubgroup=runner \
  --setenv=TMPDIR="$PWD/target/tmp" /usr/bin/python3 -B \
  benchmark/smithplates_registered.py --scratch /var/tmp --rounds 24 \
  --linked "$helpers/examples/catalog" --linked-revision "$revision" \
  --cli "$artifacts/$package/rusty-smithy" --cli-revision "$revision" \
  --fixture "$helpers/examples/staged-release-fixture" --fixture-revision "$revision" \
  --structs "$helpers/smithy-benchmark-types" --structs-revision "$revision" \
  --checkout "$checkout" --dist "$checkout/rust/target/dist" \
  --smithplates-revision "$(git -C "$checkout" rev-parse HEAD)" \
  > target/registered-smithplates.json
```

Use the revisions that actually produced your artifacts. Use the same
binaries, toolchain, scratch filesystem and CPU affinity across repeats.
The CLI requires measurement scratch outside the Git checkout so the
consumer has a private cache and staging area outside its project. Build
scratch can stay under `target`.

## What the report measures

- The [staged release fixture](../crates/rusty-smithy-cli/examples/staged-release-fixture)
  resolves **two** publishers: the real local Smithplates bytes at
  `example/tools:v1.0.0` and the independent executable at
  `other/checks:v1.0.0`. Each round starts with an empty application cache,
  reuses it online, then replays it offline. This does not flush the OS page
  cache. The process wall clock includes fixture setup; `resolution_ns`
  isolates `ReleaseStore::resolve`. The transport counts requests, response
  body bytes and verified cache hits by category. It uses local bytes;
  public network latency is unknown.
- Generation uses **one** publisher, `example/tools:v1.0.0`. The stock CLI
  prepares a fresh project lock offline, plans `public` / `client`, then runs
  the approved offline locked build. These are separate processes and samples.
  The build sample includes launch, lock and plan verification, model
  assembly, execution and output writes. `--version` measures a separate
  fresh stock CLI invocation; do not subtract it from generation medians.
- Linked, stdin and registered paths use the same 1- and 1,000-operation
  HTTP fixtures. The linked host and external generator use the same source
  pin in CI. The stdin executable and registered lock match by executable
  and model hashes. The runtime cells use a consumer copy with an edited
  structure template. Every edited sample must render the new comment
  containing the expanded `GetItemInput` template value. Bundled samples
  must omit it.
- Each generation sample uses a fresh output and validates byte-for-byte
  output parity within its template variant. Unexpected diagnostics fail the
  run; the registered CLI's expected review and digest notices are checked
  separately. Two warmup rounds are discarded. A six-round schedule balances
  position and predecessor across generation cells. The JSON includes tools,
  revisions, input/output hashes, raw wall time, cgroup v2 peak memory and CPU
  counters, ancestor limits and the same wall and memory summaries as the
  paired reports.

## Evidence and the 10× target

The six-round delegated validation used the staged Smithplates preview
`cfe1daaf`, matching linked host `718e191a`, stock CLI `ecc8ebe1` and the #84
fixture. The three paths agreed within each template variant. Median
generation wall ms / cgroup peak MiB on the shared validation host:

| Operations | Templates | Linked | Stdin | Registered |
| ---: | --- | ---: | ---: | ---: |
| 1 | Bundled | 47 / 7.9 | 52 / 4.8 | 75 / 10.4 |
| 1 | Edited | 53 / 4.6 | 58 / 5.8 | 90 / 11.5 |
| 1,000 | Bundled | 807 / 79.3 | 876 / 97.6 | 1,089 / 95.2 |
| 1,000 | Edited | 889 / 75.1 | 853 / 91.3 | 1,359 / 95.6 |

At 1 operation, stock startup was 20 ms and registered lock creation and
planning added separate medians of 53–71 ms and 26–28 ms. Registered
generation took longer at both sizes in this validation.
[#60](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/60) tracks
the 24-round comparison with the linked host and executable pinned to
the same merged Smithplates commit.

The cold fixture made 39 requests and served about 7.8 MB of response bodies.
Warm made 14 catalog requests and reused both manifests, five models and
two executables. Offline made no requests. Resolver medians were 570 ms
cold, 249 ms warm and 158 ms offline in the validation fixture build.

The pinned Scala control remains the [Smithplates suite](README.md#full-paired-runs):
Smithy 1.71.0 with Smithplates 0.12.0, including the JVM bridge and GraalVM
paths. Its historical 24-round report (suite `507c452a648f`) recorded bundled
Python client generation on OpenJDK at 1,804 ms / 175.5 MiB for 1 operation
and 2,264 ms / 216.6 MiB for 128 operations. That control generates clients
only, at different pins and without the FastAPI output or consumer edits;
it has no 1,000-operation point. Retain the 10× large-workload target against
an applicable JVM baseline, but require the same workload, files and
diagnostics before making a speedup claim.

The [separate JVM comparison](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/60#issuecomment-37800)
used the bundled 1- and 1,000-operation inputs above. At 1,000 operations,
all 2,024 paths matched. Five files differed from Scala 0.12.1 and nine
from 0.12.0. The JVM also emitted SLF4J warnings. The 3,000 HTTPX calls
passed, but those byte and diagnostic differences prevent a speedup claim.
