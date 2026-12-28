# Smithy generation benchmarks

What does it cost to generate the **same files** on different hosts?

- `smithy-jvm`: official Smithy CLI launched by OpenJDK on `PATH`.
- `smithy-graalvm-jvm`: the same JARs and CLI arguments launched by
  `--graal-home/bin/java` with the Graal JIT enabled.
- `smithy-graalvm-native`: the same CLI compiled ahead of time with GraalVM
  Native Image. The executable contains the providers and starts without Java.
- `rusty-smithy`: release Rust binary. Only SPI workloads use the JVM bridge.
- `rusty-smithy-native-plugin` (optional): Rust passes the projected JSON
  model to a native Smithplates executable. No JVM starts.

The local smoke suite runs one verification and one measured invocation per
host and case. Compare hosts within a workload. A single sample
cannot establish a speedup. Use the [paired runner](#full-paired-runs) for
repeated samples. The [Forgejo template](OPERATIONS.md) is inactive.

| Artifact | OpenJDK and GraalVM JVMs | GraalVM Native Image | rusty-smithy | Check |
| --- | --- | --- | --- | --- |
| `model` | Built-in | Built-in | Built-in | Projected JSON AST, service and operation count |
| `types` | `run::types` | `run::types` | `run::types` | Generated Rust structs, `rustc` |
| `types-ts` | `run::types-ts` | `run::types-ts` | `run::types-ts` | Generated TypeScript interfaces, `tsc --strict` |
| `openapi` | Java SPI | Linked provider | JVM bridge | OpenAPI paths, response schema and complete document |
| `typescript-client-codegen` | Java SPI | Linked provider | JVM bridge | Entire client source tree, commands and `tsc` |
| `smithplates-python` | Scala SPI | Linked provider | JVM bridge | Async `httpx` client, Python bytecode compilation |
| `smithplates-rust` | Scala SPI | Linked provider | JVM bridge | Async `reqwest` client, `cargo check --locked --offline` |
| `smithplates-typescript` | Scala SPI | Linked provider | JVM bridge | `fetch` client, `tsc --strict` |

The default `standard` suite runs the first five rows. `--suite smithplates`
runs its own `model` control and the last three rows. Each row times one CLI
build including startup, assembly, generation and writes. The client language
is the output, not the generator runtime. These measurements do not time
compilation or HTTP requests.

## Prepare once

Use Linux with pidfds, Python 3.11+, stable Rust, OpenJDK, GraalVM 25
with Native Image and its C toolchain, Node.js 20+ and npm. Run from the
workspace root. Build the target **separately**
from the suite; use a revision containing `rusty-smithy-cli`. The suite has no
dependency on the target's Rust crates. Adjust both JDK paths below.
The examples use OpenJDK 21 for the baseline; prefer matching JDK versions
for full comparisons. Repeat the environment setup in each new shell.

```sh
export JAVA_HOME=/usr/lib/jvm/java-21-openjdk
export PATH="$JAVA_HOME/bin:$PATH"
graal_home=/usr/lib/jvm/java-25-graalvm

cargo build --locked --release -p rusty-smithy-benchmark
python3 benchmark/dependencies.py
npm ci --prefix benchmark --ignore-scripts --no-audit --no-fund
python3 benchmark/native_image.py --graal-home "$graal_home"

# Point this at the checkout under test.
target_repo=../rusty-smithy-build
cargo build --locked --release --manifest-path "$target_repo/Cargo.toml" -p rusty-smithy-cli
cli=$(realpath "$target_repo/target/release/rusty-smithy")
```

Preparation downloads Maven Central JARs to `target/benchmark/jars` and checks
[SHA-256 pins](jars.sha256). The Java CLI, model, build, OpenAPI and protocol
libraries are **1.71.0**. The TypeScript and AWS TypeScript providers are
**0.31.1**, with additional codegen libraries from **1.58.0**. Only one copy of
each JAR goes on the classpath. This tests released binaries, independently
of the [IDL conformance pin](../PLAN.md). The [npm lock](package-lock.json)
supplies the generated client's dependencies and compiler for offline checks.

The [image builder](native_image.py)
traces each suite's workloads for reflection and resources, then links its locked
classpath. Rebuild when changing providers or workloads. Native Image cannot
discover arbitrary new plugin JARs at runtime. The runner checks the executable
and JAR digests and records the compiler separately from `java -version`.
Keep OpenJDK first on `PATH` for both the baseline and Rust's Java bridge.
The runner rejects identical JVM launchers, disabled JITs and injected options
(`JAVA_TOOL_OPTIONS`, `_JAVA_OPTIONS`, `JDK_JAVA_OPTIONS`). It checks JVMCI
compiler selection before timing and records both versions and launcher hashes.
For each build, the runner sets its own `JDK_JAVA_OPTIONS` to apply the same
`SEVERE` Java logging level to both JVMs and Rust's bridge. Each Java launcher
prints one options notice. This avoids timing per-file provider logs on Rust.
The timings include fresh JVM startup;
they do not isolate steady-state JIT performance.

For Rust targets supporting precompiled bridge classes, build them once
with the same JDK as the JVM baseline. Pass `--bridge-classes target/bridge`
to the runner. Omitting that option measures the CLI's default source launch.
The report identifies the mode; keep them separate in historical comparisons.

```sh
cp=$(cd benchmark && python3 -c 'import os, dependencies; print(os.pathsep.join(map(str, dependencies.jars().values())))')
javac -proc:none -cp "$cp" -d target/bridge \
  "$target_repo/crates/rusty-smithy-build-jvm/src/SmithyBridge.java"
```

### Smithplates preparation

For [Smithplates 0.12.0](https://github.com/Jacoby6000/smithplates/releases/tag/v0.12.0),
prepare the [extra Maven dependencies](smithplates.sha256), the
[Rust client check](rust-check/Cargo.toml) and a separate Native Image.
This keeps Scala and template libraries off the standard suite's classpath.
If running only Smithplates, skip the standard image and stdin generator builds.

```sh
python3 benchmark/dependencies.py --smithplates
cargo fetch --locked --manifest-path benchmark/rust-check/Cargo.toml
python3 benchmark/native_image.py --graal-home "$graal_home" --smithplates
```

### Use native Smithplates from Rust

For the Rust generator, see the [in-process adapter and paired stdin benchmark](../crates/rusty-smithy-smithplates).
For the installed Linux CLI, see [registered Smithplates measurements](REGISTERED.md).
The following instructions measure the older Scala provider compiled with GraalVM.

Build the [stdin adapter](SmithplatesRun.java) after preparing the JARs. This
target works independently of the full native Smithy CLI (`--smithplates`).

```sh
python3 benchmark/native_image.py --graal-home "$graal_home" --smithplates-run
```

The builder traces the bundled Python, Rust and TypeScript HTTP clients and
checks each native output against the eight-operation reference. It also
compares Python sync, Python OpenTelemetry and TypeScript Axios against the
JVM adapter. These extra checks run at image build time only. Copy
`target/benchmark/smithplates-run` to the machine running the Rust CLI.
Use an absolute executable path in your project's `smithy-build.json`.
Keep the model sources and trait imports. Replace the `smithplates::client`
entry under `plugins` with:

```json
{
  "run::client": {
    "command": ["/opt/bin/smithplates-run", "smithplates.json"]
  }
}
```

Put the original plugin settings object in `smithplates.json` relative to
`SMITHY_ROOT_DIR` (the project root). For example, for the Catalog service:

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

Run `"$cli" build --projection source --plugin client --output out`.
Rust reads any imported trait JARs as model archives. It starts the executable
in `out/source/client/` and sends the projected Smithy JSON AST on stdin.
The executable reassembles it with Smithy 1.71.0 and invokes Smithplates
0.12.0. Use the default `sendPrelude: false`. Missing settings, invalid
models or zero generated files fail the build. Set `SMITHPLATES_LOG_LEVEL`
in the `run` entry's `env` to override `WARNING`. This image targets the
bundled HTTP clients; external Scala templates and runtime plugin loading
are outside its scope.

## Run offline

Use trusted local binaries. The smoke runner executes them as your user.
Use a systemd user session supporting `DelegateSubgroup`. The user manager
can have a different `PATH` from your shell. Setting `PATH` only before
`systemd-run` can leave GraalVM first inside the service. Pass `PATH`
explicitly with `--setenv` and forward `JAVA_HOME` for tools that consult it.
Keep GraalVM separate via `--graal-home`.

Check the service resolves `java` to the selected OpenJDK before running.
The command must print the OpenJDK version and exit successfully:

```sh
systemd-run --user --wait --pipe --quiet --same-dir \
  --setenv="PATH=$PATH" --setenv="JAVA_HOME=$JAVA_HOME" \
  sh -c 'test "$(command -v java)" -ef "$JAVA_HOME/bin/java" && java -version'
```

Run the standard smoke suite in its own delegated cgroup v2 subtree:

```sh
systemd-run --user --wait --pipe --quiet --same-dir \
  --setenv="PATH=$PATH" --setenv="JAVA_HOME=$JAVA_HOME" \
  -p Delegate=memory -p DelegateSubgroup=runner \
  python3 benchmark/smoke.py --rust-cli "$cli" --graal-home "$graal_home" --size all
```

Run all three Smithplates languages with the precompiled bridge:

```sh
systemd-run --user --wait --pipe --quiet --same-dir \
  --setenv="PATH=$PATH" --setenv="JAVA_HOME=$JAVA_HOME" \
  -p Delegate=memory -p DelegateSubgroup=runner \
  python3 benchmark/smoke.py --rust-cli "$cli" --graal-home "$graal_home" \
    --suite smithplates --size all --bridge-classes target/bridge
```

Append `--smithplates-run` to that command to compare the native subprocess
alongside the four hosts. Only the three client rows gain a fifth measurement;
the Rust model control is shared. For this host the runner removes `JAVA_HOME`,
uses an empty search path and passes no classpath. Preflight compares stdin
with the verified model. The clock includes Rust assembly, serialization,
process launch, reassembly and generation. `smoke.json` records the adapter
source, build recipe, dependency locks and executable digests under
`native_plugin`. Rebuild after changing the adapter, tracing code or Catalog
seed. The runner rejects images without a matching recipe fingerprint.

Smithplates uses the same Catalog routes with `@tags(["items"])` and
`@httpService(serialization: "json")`. The Java trait provider fills in the
serialization default; specifying it explicitly keeps the projected JSON
identical on every host. The runner checks request construction and response
declarations against the pinned templates before timing. Recheck those patterns
when upgrading Smithplates. Python compilation checks syntax without importing
runtime dependencies.

Without delegated memory accounting, run a timing-only check. This mode
stops when the CLI exits and cannot track detached descendants:

```sh
python3 benchmark/smoke.py --rust-cli "$cli" --graal-home "$graal_home" --time-only
```

`--size` accepts `small` (default), `multi`, `large` or `all`. The
[Catalog seed](models/catalog.smithy) uses `restJson1` with a path label,
required response field and optional field. The larger fixtures generate
8 or 128 operations, each with its own file, route, input and output.
This measures scaling with operation count, not service complexity.

The runner selects `source` and exactly one artifact, with fresh inputs and
empty output directories per process. All hosts import the same protocol
model explicitly. Both JVMs use the Native Image build classpath.
The stdin cases send the projected JSON AST to the same
[prebuilt executable](../crates/rusty-smithy-benchmark). Its type mapping
is deliberately limited to these fixtures. `types-ts` generates interfaces
only. `typescript-client-codegen` runs the upstream Java generator, including
commands, protocol serialization and client runtime configuration. On Rust,
that row includes the JVM bridge and Java generation.

During preflight, `--capture` saves the generator's stdin for comparison
against the verified model. Measured runs omit that extra write. The runner
checks every measured output against the verified reference. Model and
OpenAPI JSON ignore whitespace and object key order and reject duplicate keys.
Source trees must match byte for byte, including paths. The complete reference
tree must also match [the expected digests](outputs.json) before sampling.
This catches missing files even when every host runs the same faulty plugin.
When changing a fixture or generator, inspect the output diff and update only
the affected pins after checking the new trees across all applicable hosts.
Compilation and comparison are outside the clock. On success, the command
prints a fresh `target/benchmark/smoke-*/` directory containing a Markdown
table and `smoke.json` with raw measurements and input/output identities.

## Full paired runs

Reserve an exclusive Linux runner. Fix CPU affinity, quotas, memory and swap
limits and keep caches, JVM settings and tool versions consistent. Use a clean
suite checkout, trusted immutable binaries and the preparation steps above.
Check the target revision against the binary's build record. `--target-sha`,
`--runner-class` and `--exclusive` are operator declarations. The runner
records binary hashes but cannot prove their source or detect other tenants.

First verify CPU and memory delegation, including cgroup cleanup, timeout and
OOM. Require the delegated tests to run without skips:

```sh
systemd-run --user --wait --pipe --quiet --same-dir \
  --setenv="PATH=$PATH" --setenv="JAVA_HOME=$JAVA_HOME" \
  -p 'Delegate=cpu memory' -p DelegateSubgroup=runner \
  python3 -m unittest discover -s benchmark
```

Run one suite at a time. Replace `lab-a` with the runner class. `--size`
defaults to `small`. For Smithplates add `--suite smithplates`. Use
`--bridge-classes` as in smoke. `--time-only` and `--smithplates-run` are
smoke options.

```sh
systemd-run --user --wait --pipe --quiet --same-dir \
  --setenv="PATH=$PATH" --setenv="JAVA_HOME=$JAVA_HOME" \
  -p 'Delegate=cpu memory' -p DelegateSubgroup=runner \
  python3 benchmark/full.py --rust-cli "$cli" --graal-home "$graal_home" \
    --target-sha "$(git -C "$target_repo" rev-parse HEAD)" \
    --exclusive --runner-class lab-a --size all --seed 31
```

Each case runs the same pinned preflight as smoke, then two warm-up rounds
and all 24 permutations of the four hosts once each. The shuffle uses the
seed, size and case. Processes run one at a time in fresh directories with
primed filesystem caches. No cache flush or persistent JVM. Warm-ups use
the same checks and accounting for diagnostics and never enter statistics.

The monotonic interval starts before launching the CLI and ends when the
leader has exited and the delegated cgroup is empty. It includes the launch
gate, assembly, generator descendants, serialization and writes. Setup,
compilation, artifact checks and reporting are outside it. Each invocation
gets a new leaf and a 120 s timeout. `memory.peak` includes concurrent
charges for descendants, file cache and kernel memory. It measures neither
RSS nor heap. Already cached pages may be charged elsewhere. `cpu.stat`
reports leaf CPU time and throttling; limits on ancestors can throttle work
without incrementing the leaf counters.

### Replay and interpretation

The runner prints a fresh `target/benchmark/full-*/` directory before
sampling. Keep its two raw files together. Replay with the same suite and
Python version. No JVM, cgroup, network or target checkout is needed:

```sh
python3 benchmark/report.py "$run_directory"
```

Schema 1:

- `environment.json` identifies the run, revisions, tools, dependency locks,
  native image, bridge, inputs, runner and policy. Limits start at the
  delegated parent and proceed up the hierarchy.
- `samples.jsonl` binds each record to the environment digest. A case starts
  with `preflight`, followed by `warmup` and `sample` records in execution
  order. Each identifies a one-based pair (round), position, host and status.
  Success requires elapsed ns, peak bytes, CPU counters, memory events and
  verified artifact count, normalized bytes and SHA-256. Failures retain
  available evidence; they are never retried or trimmed. `verification_exit`
  and `verification_timeout` identify a failed compiler or type checker
  after successful generation. `finish` records the final identity check.
- Replay replaces its generated `summary.json`, `README.md`, `time.svg` and
  `memory.svg`. It removes those reports if either raw input is missing.
  Keep notes under separate filenames.
  Only `complete` runs show comparisons. Failed, interrupted or incompatible
  runs exit nonzero. Invalid environments are rejected. Never pool runs or
  compare different suite, runner, fixture, tool or bridge configurations.

Counts cover successful measured invocations, with failures shown separately.
Quantiles use linear interpolation at `(n - 1) × p`; IQR is Q3 minus Q1.
For wall time and peak memory separately, divide Rust by each comparator
in the same round, then take the median of the 24 ratios. Values below one
favor Rust. The 95% interval uses the 2.5th and 97.5th percentiles of 2,000
bootstrap medians. Each draw resamples 24 paired rounds with replacement
using the recorded seed. Intervals describe within-run variation; they
cannot account for system drift or predict a different machine.
