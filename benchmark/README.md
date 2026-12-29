# Smithy generation benchmarks

Compare the cost of producing **the same files** on four hosts. Each invocation
starts a new CLI, builds the `source` projection and writes one output tree.
Compare hosts within one suite, size and generator.

| Goal | Procedure | What a pass means |
| --- | --- | --- |
| Check a local build | [Prepare](#prepare-once), then [run smoke](#run-offline) | Each host reproduced the reference once. No speedup claim. |
| Compare time and memory | [Full paired runs](#full-paired-runs) | A complete run yields 24 paired observations per case. |
| Audit an existing comparison | [Replay](#replay-and-interpretation) | The raw records support the report. No CLI required. |
| Check the packaged CLI and Rust Smithplates | [Registered measurements](REGISTERED.md) | Separate comparison of three paths and two template variants. Never pool with the four hosts. |

The [Forgejo workflow is deferred](OPERATIONS.md#activation-blockers).
Neither a local comparison nor the registered CI smoke publishes results.

## Choose a workload

`smithy-jvm` runs the official CLI on OpenJDK. `smithy-graalvm-jvm` uses the
same JARs and arguments with the Graal JIT. `smithy-graalvm-native` links
those providers into a standalone Native Image CLI. `rusty-smithy` runs the
release Rust CLI. Only provider rows start its Java bridge.

| Suite | Artifact | Generation path | Preflight checks |
| --- | --- | --- | --- |
| Both | `model` | Built-in, separate control per suite | Projected JSON AST, service, routes, inputs and responses |
| `standard` | `types` | `run::types` on every host | Rust structs, field types and counts, `rustc` |
| `standard` | `types-ts` | `run::types-ts` on every host | Interfaces only, `tsc --strict` |
| `standard` | `openapi` | Java provider | Paths, labels, response schemas and complete document |
| `standard` | `typescript-client-codegen` | Java provider | Command count, client tree and `tsc` against its project |
| `smithplates` | `smithplates-python` | Scala provider | Async `httpx` bindings, responses and Python syntax |
| `smithplates` | `smithplates-rust` | Scala provider | Async `reqwest` bindings, responses and `cargo check --locked --offline` |
| `smithplates` | `smithplates-typescript` | Scala provider | `fetch` bindings, responses and `tsc --strict` |

The two `types` cases feed the projected JSON to one prebuilt
[fixture generator](../crates/rusty-smithy-benchmark). Its type mapping only
covers these fixtures. The upstream TypeScript client also generates commands,
protocol serialization and runtime configuration. Rust pays for Java generation
on that row. Python syntax checks do not import client dependencies.

`--size small` (default), `multi` and `large` select 1, 8 and 128 operations;
`all` runs all three. [Workloads](workloads.py) expands the
[Catalog seed](models/catalog.smithy) into one file, route, input and output
per operation. Each `restJson1` GET has a required path label, a required
`name` and an optional `note`. Every host imports the protocol model.
Smithplates adds `@tags(["items"])` and spells out
`@httpService(serialization: "json")` because the Java trait provider inserts
that default. This sweep varies operation count, not service complexity.
It does not establish performance for shared types, modeled errors,
transformed projections or Smithy 2.1 features. A broader comparison needs
a common reference first. Record unsupported cases rather than timing
skipped or failed work. The [large-workload JVM comparison](REGISTERED.md#evidence-and-the-10-target)
still lacks matching files and diagnostics.

## Prepare once

Use trusted code and binaries: local runs execute as your user. Start at the
suite workspace root on Linux with pidfds, Python 3.11+, Git, stable Rust,
OpenJDK, GraalVM 25 with Native Image and a C toolchain, Node.js 20+ and npm.
Preparation needs network access. Use a separate, clean target checkout with
`rusty-smithy-cli`. Never substitute a binary from another ref.

Adjust the paths. Keep these variables in the same shell. OpenJDK 21 is an
example; prefer matching JDK versions for comparisons. Record both Git SHAs,
compiler versions and binary hashes. When changing the target, hold the
suite, fixtures, generators, JVMs and bridge mode fixed.

```sh
export JAVA_HOME=/usr/lib/jvm/java-21-openjdk
export PATH="$JAVA_HOME/bin:$PATH"
graal_home=/usr/lib/jvm/java-25-graalvm
target_repo=../rusty-smithy-build
git rev-parse HEAD
target_sha=$(git -C "$target_repo" rev-parse HEAD)
printf '%s\n' "$target_sha"
rustc -Vv
(cd "$target_repo" && rustc -Vv && cargo build --locked --release \
  --target-dir target -p rusty-smithy-cli --bin rusty-smithy)
cli=$(realpath "$target_repo/target/release/rusty-smithy")
sha256sum "$cli"
npm ci --prefix benchmark --ignore-scripts --no-audit --no-fund
```

Stop on any failed step. For `standard` (default), build the suite's generator,
fetch the pinned classpath and compile `target/benchmark/smithy-native`:

```sh
cargo build --locked --release --target-dir target -p rusty-smithy-benchmark
python3 benchmark/dependencies.py
python3 benchmark/native_image.py --graal-home "$graal_home"
```

[dependencies.py](dependencies.py) checks Maven Central downloads under
`target/benchmark/jars` against [jars.sha256](jars.sha256). Smithy CLI,
model, build, OpenAPI and protocol libraries use **1.71.0**. TypeScript and
AWS TypeScript providers use **0.31.1**, with codegen dependencies from
**1.58.0**. Each artifact appears once. These released binaries have a
separate pin from the [IDL loader comparison](../docs/semantics.md#versions-and-controls).
The [npm lock](package-lock.json)
supplies the compiler and client dependencies for offline checks.

### Smithplates preparation

For `--suite smithplates`, use this block instead of the standard build.
It includes the common JARs, adds [Smithplates 0.12.0](https://github.com/Jacoby6000/smithplates/releases/tag/v0.12.0)
and its [dependencies](smithplates.sha256), primes the [Rust client
check](rust-check/Cargo.toml) and builds `target/benchmark/smithplates-native`.
The standard classpath never loads the Scala or template libraries.

```sh
python3 benchmark/dependencies.py --smithplates
cargo fetch --locked --manifest-path benchmark/rust-check/Cargo.toml
python3 benchmark/native_image.py --graal-home "$graal_home" --smithplates
```

For either suite, [native_image.py](native_image.py) traces the eight-operation
cases for reflection and resources, then links the providers. Rebuild after
changing a workload or provider. Native Image cannot discover arbitrary new
JARs at runtime. Keep the adjacent JSON manifest: the runner checks the image
and JAR locks and records the Native Image compiler separately from the JVMs.

### Choose the bridge

Omit `--bridge-classes` to measure the default Java source launch. For a
target that supports precompiled classes, compile its bridge with the baseline
JDK after fetching the JARs. Use a fresh directory for each target:

```sh
cp=$(cd benchmark && python3 -c 'import os, dependencies; print(os.pathsep.join(map(str, dependencies.jars().values())))')
bridge=$(mktemp -d "$PWD/target/bridge.XXXXXXXX")
"$JAVA_HOME/bin/javac" -proc:none -cp "$cp" -d "$bridge" \
  "$target_repo/crates/rusty-smithy-build-jvm/src/SmithyBridge.java"
```

Pass `--bridge-classes "$bridge"` for that mode only. The report records
the mode and, for precompiled runs, the class hash. Do not mix modes.

### Use native Smithplates from Rust

This optional **smoke-only** host runs the Scala 0.12.0 provider as a
native subprocess, not the [Rust adapter](../crates/rusty-smithy-smithplates)
or [registered plugin](REGISTERED.md). After Smithplates preparation, build
the separate [stdin adapter](SmithplatesRun.java):

```sh
python3 benchmark/native_image.py --graal-home "$graal_home" --smithplates-run
```

The builder checks the three bundled clients against the eight-operation
pins. It also compares Python sync, Python OpenTelemetry and TypeScript Axios
with the JVM adapter at build time only. Rebuild after changing the source,
recipe, tracing inputs or seed. Smoke checks the fingerprints and records
them with the locks and executable digest under `native_plugin`.

To use the adapter outside the suite, copy `target/benchmark/smithplates-run`
to the CLI machine. Keep the model sources and imported trait JARs in
`smithy-build.json`. Replace `smithplates::client` under `plugins` with
this entry, using the actual absolute executable path:

```json
{
  "run::client": {
    "command": ["/opt/bin/smithplates-run", "smithplates.json"]
  }
}
```

Save the original settings object as `smithplates.json` under
`SMITHY_ROOT_DIR` (project root). For Catalog, for example:

```json
{
  "rust": {
    "http": {
      "rootNamespace": "catalog",
      "client": {"mode": "async", "httpLibrary": "reqwest"},
      "outputs": [{
        "services": ["benchmark.example#Catalog"],
        "sourceOutputDir": "src/generated",
        "testOutputDir": "tests"
      }]
    }
  }
}
```

Run `"$cli" build --projection source --plugin client --output out` from
that project. Keep `sendPrelude` at its default `false`. Rust reads the
trait archives and sends the projected JSON on stdin. The adapter runs in
`out/source/client/`, reassembles with Smithy 1.71.0 and invokes Smithplates.
Missing settings, invalid models and empty generation fail. Set
`SMITHPLATES_LOG_LEVEL` in the `run` entry's `env` to override `WARNING`.
This image supports bundled HTTP clients, not external Scala templates or
runtime plugin loading.

## Run offline

Use [cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html) and a
systemd user manager with `DelegateSubgroup`. The manager
may have a different `PATH`. Forward it and `JAVA_HOME` explicitly. Check
that the service finds the baseline OpenJDK for both Smithy and Rust's bridge:

```sh
systemd-run --user --wait --pipe --quiet --same-dir \
  --setenv="PATH=$PATH" --setenv="JAVA_HOME=$JAVA_HOME" \
  sh -c 'test "$(command -v java)" -ef "$JAVA_HOME/bin/java" && java -version'
```

Require a successful exit and the intended OpenJDK version. Remove injected
`JAVA_TOOL_OPTIONS`, `_JAVA_OPTIONS` and `JDK_JAVA_OPTIONS` from the run
environment. [Smoke](smoke.py) rejects identical launchers, unexpected JVM
vendors or compiler flags, disabled JITs and injected options. It records
versions, launcher hashes and JVMCI selection. Its own `JDK_JAVA_OPTIONS`
sets `SEVERE` logging for both JVMs and the bridge. Expect one options notice
per Java launch, not per-file provider logs.

Run the standard cases with memory accounting:

```sh
systemd-run --user --wait --pipe --quiet --same-dir \
  --setenv="PATH=$PATH" --setenv="JAVA_HOME=$JAVA_HOME" \
  -p Delegate=memory -p DelegateSubgroup=runner \
  python3 benchmark/smoke.py --rust-cli "$cli" --graal-home "$graal_home" --size all
```

Or run Smithplates with the precompiled bridge:

```sh
systemd-run --user --wait --pipe --quiet --same-dir \
  --setenv="PATH=$PATH" --setenv="JAVA_HOME=$JAVA_HOME" \
  -p Delegate=memory -p DelegateSubgroup=runner \
  python3 benchmark/smoke.py --rust-cli "$cli" --graal-home "$graal_home" \
    --suite smithplates --size all --bridge-classes "$bridge"
```

Append `--smithplates-run` to the second command for `rusty-smithy-native-plugin`.
Only client rows gain a fifth sample. Rust shares its model control, gets an
empty search path, no `JAVA_HOME` and no classpath. The clock includes Rust
assembly, serialization, process launch, reassembly and generation.

Without delegation, check wiring only:

```sh
python3 benchmark/smoke.py --rust-cli "$cli" --graal-home "$graal_home" --time-only
```

This stops at CLI exit and checks for a leftover process group. It cannot
track detached descendants. A dash for peak means **unmeasured**, not zero.
Successful smoke prints a fresh `target/benchmark/smoke-*/` with `README.md`
and `smoke.json` (inputs, tools, artifact identities and one sample per host).

### What gates a sample

1. For each size, [verify the model](test_workloads.py) first. Preflight runs
   each host in a fresh directory. Check operations, routes and fields.
   For stdin generators, `--capture` must reproduce the verified projection.
   Measured invocations omit that extra write.
2. Require successful exits and run each row's offline checks on every host.
   Compare all paths and bytes. Only model and OpenAPI JSON ignore whitespace
   and object key order; duplicate keys fail. Reject empty, stray or symlinked
   artifacts. The reference must also match [outputs.json](outputs.json):
   every host could share the same missing file.
3. Compare each subsequent output with that reference outside the clock.
   On mismatch, inspect the changed files and fixture settings. Recheck
   request and response patterns on template upgrades. Only change affected
   pins after reviewing the diff across every applicable host.

## Full paired runs

Reserve an exclusive Linux runner. Fix affinity, CPU quota, memory, swap,
cache policy, tool versions and JVM settings. Use a clean suite and immutable
binaries from [preparation](#prepare-once). Match `$target_sha` to the build
record. The runner hashes binaries; it cannot prove their origin or detect
other tenants. `--exclusive`, `--runner-class` and `--target-sha` are your
declarations.

Check CPU and memory delegation before sampling. Require **no skips**:
the [measurement tests](test_measure.py) cover short-lived children,
concurrent versus sequential allocations, missing controllers, cleanup,
timeouts and OOM. The guest canary needs bubblewrap and user namespaces.

```sh
systemd-run --user --wait --pipe --quiet --same-dir \
  --setenv="PATH=$PATH" --setenv="JAVA_HOME=$JAVA_HOME" \
  -p 'Delegate=cpu memory' -p DelegateSubgroup=runner \
  python3 -B -m unittest discover -s benchmark -v
```

Replace `lab-a` with the actual runner class. Run one suite at a time.
Add `--suite smithplates` or the chosen bridge option as needed.
`--time-only` and `--smithplates-run` do not apply.

```sh
systemd-run --user --wait --pipe --quiet --same-dir \
  --setenv="PATH=$PATH" --setenv="JAVA_HOME=$JAVA_HOME" \
  -p 'Delegate=cpu memory' -p DelegateSubgroup=runner \
  python3 benchmark/full.py --rust-cli "$cli" --graal-home "$graal_home" \
    --target-sha "$target_sha" --exclusive --runner-class lab-a --size all --seed 31
```

[Full](full.py) prints a fresh `target/benchmark/full-*/` before sampling.
After each case's preflight it times two diagnostic warm-up rounds, then
runs all 24 orders of the four hosts once each. The seed, size and case
determine the shuffle. Processes run sequentially with primed filesystem
caches, no flush and no persistent JVM. This measures startup too, not
steady-state JIT performance.

[Measurement](measure.py) starts a monotonic clock before launch. The child
enters a fresh delegated leaf before `exec`; the harness stays outside.
Success requires the leader to exit and the leaf to empty within 120 seconds.
Timeout kills the group. The interval includes the launch gate, discovery,
assembly, transforms, descendants, serialization and writes. It excludes
fixture setup, tool builds, verification, reporting and HTTP requests.

- `memory.peak` measures concurrent cgroup charges, including descendant,
  file-cache and kernel memory. It is neither RSS nor heap. Cached pages
  may remain charged elsewhere.
- `cpu.stat` records leaf CPU time and throttling. Ancestor limits can
  throttle the run without incrementing leaf counters.

### Replay and interpretation

Keep both schema 1 raw files together. `environment.json` records revisions,
run ID, tools, locks, image, bridge, inputs, policy and runner limits from
the delegated parent upwards. `samples.jsonl` binds each record to the
environment digest. Inspect `preflight`, `warmup`, `sample` and the final
identity check (`finish`) in order. A timed success needs the scheduled
host, one-based round and position, elapsed ns, peak bytes, CPU counters,
memory events and matching artifact count, normalized bytes and SHA-256.

Use the recorded suite commit and Python version. Set `run_directory` to
the printed directory or a clean copy containing only the two raw files.
Replay needs no JVM, cgroup, network or target checkout:

```sh
python3 -B benchmark/report.py "$run_directory"
```

[Replay](report.py) removes its own previous reports **even if inputs are
missing**. It refuses unrelated files with the same names. Keep notes
separate. Check `summary.json` and the rendered `README.md`, `time.svg` and
`memory.svg`. Only `complete` yields comparisons. Invalid environments,
incompatible records, missing rounds, a failed warm-up or sample, or changed
final identity stop comparison and return nonzero.

Inspect the first failure before rerunning. `verification_exit` and
`verification_timeout` mean a checker failed after generation. Keep available
failure evidence; never retry individual samples, trim outliers or pool runs.
Do not compare across suite, fixture, tool, bridge or runner changes.

Counts exclude warm-ups and failures. Read failures separately. Wall time
shows median, IQR (Q3 − Q1) and p95 in ms; peak shows median and maximum
in MiB. Quantiles interpolate at `(n − 1) × p`.

For time and peak memory separately, divide Rust by each comparator
(OpenJDK, GraalVM JVM, Native Image) **in the same round** and take the
median of 24 ratios. A ratio below 1 favors Rust. Do not divide or subtract
host medians to estimate component costs. The seeded bootstrap
resamples 24 paired rounds with replacement 2,000 times. The 2.5th and
97.5th percentiles of those medians describe within-run variation, not
system drift or performance on another machine.
