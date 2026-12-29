# Benchmark architecture

Check output parity before timing. Require a complete paired run before
comparing hosts. Neither check authorizes publication.

## 1. Matched workloads · [#30](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/30)

**Implemented.** [Smoke](README.md#run-offline) checks one invocation per
host after preflight. Build the suite and target separately. Reject a ref
without the CLI. Record both commits and binary identities. When changing
the target, hold fixtures, suite, generators, JVMs and bridge mode fixed.

1. Choose [one suite and size](README.md#choose-a-workload). Standard and
   Scala Smithplates have different classpaths, native images and model
   controls. Keep model, specification and source generation separate.
2. [Check the projected model](test_workloads.py) before generator inputs.
   Verify operations, routes and fields, not just equal file counts. Require
   successful exits and fresh outputs. Compile or type-check each host's
   sources offline in preflight. Check the complete reference against
   [output pins](outputs.json) and every timed tree against that reference.
3. Compare OpenJDK, GraalVM JVM, Native Image and Rust within one case.
   Smithplates generates Python, Rust and TypeScript HTTP clients in separate
   processes. The [optional native subprocess (#34)](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/34)
   adds a fifth smoke sample per client, never a fifth paired host.

**Separate evidence.** [Registered Smithplates](REGISTERED.md) uses Rust
generator sources, a transformed projection, bundled and edited templates,
and its own resolver fixture. Its six combinations do not extend the
four-host sample set. The ordinary CI smoke checks correctness only.

**Proposed.** Extend the operation-count sweep with a representative
multi-file service, shared types, errors, a transformed projection and
compatible Smithy 2.1 features. Establish a common reference first. List
unsupported combinations rather than timing failed or skipped work.

## 2. Measurement and reports · [#31](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/31)

**Implemented locally.** Use [full paired runs](README.md#full-paired-runs)
on an exclusive Linux host. Fix affinity, CPU, memory and swap limits.
Confirm delegation with [measurement tests](test_measure.py), including
concurrent versus sequential allocations, short-lived children, timeout
cleanup, OOM and unavailable controllers.

Audit these records before accepting a comparison:

- **Environment:** check runner class, kernel, limits, fixtures and generator
  digests. Match JVM vendors, versions, compiler flags and launcher hashes,
  Native Image compiler and binary hash, and bridge mode.
- **Schedule:** expect two timed diagnostic warm-ups, then all 24 orders per
  case. Run sequentially with fresh processes and primed filesystem caches.
  Keep the seed, pair, position, host, status, failures, throttling and outliers.
- **Accounting:** the [launcher](measure.py) enters a new cgroup v2 leaf
  before `exec`. Include startup through the last descendant's exit, not
  preparation or checking. Require elapsed ns, peak bytes, CPU counters,
  memory events, verified file count, normalized bytes and digest. Reject
  changed final identity. Never trim or replace samples.

[Replay offline](README.md#replay-and-interpretation) before interpreting
results. Check counts and failures, median/IQR/p95 wall ms and median/max
peak MiB. Only a complete comparison yields paired Rust/OpenJDK,
Rust/GraalVM JVM and Rust/Native Image ratios. Read their medians and
seeded bootstrap 95% intervals separately for time and memory. Below 1
favors Rust. Subtracting medians does not isolate generator cost.

**Open comparison.** A large-workload JVM claim still needs matching
work, files and diagnostics. See [historical observations and limits](REGISTERED.md#evidence-and-the-10-target)
before choosing a baseline.

## 3. Forgejo automation · [#32](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/32)

**Deferred.** The [template](benchmark.yml) is not a live workflow. Do not
install it or test with a release tag. The [operations runbook](OPERATIONS.md)
lists the missing approvals and deployment checks.

Test selection, handoff and publication with synthetic guest data and
disposable local Git repositories. Run from the workspace root:

```sh
(cd benchmark && python3 -B -m unittest test_selection test_workflow test_publish)
```

These tests cannot prove all-tag coverage. Forgejo can skip discovery before
a runner sees a job. Require trusted admission for both jobs and exclusive,
bounded measurements in a disposable offline guest without write credentials,
host Docker access or shared writable caches.

Only the separate writer may render escaped Markdown, accessible tables and
static SVGs from validated data. Require immutable reports, fast-forward
retries and read-back. Only a successful full tag run may advance the latest
pointer. Link the index from `main` only after activation.

References: [Linux cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html),
[Smithy run plugin](https://smithy.io/2.0/guides/smithy-build-json.html#run-plugin),
[Forgejo Actions](https://forgejo.org/docs/latest/user/actions/reference/).
