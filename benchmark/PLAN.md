# Benchmark architecture

Deliver three independently testable steps. Keep fixture preparation, execution,
verification, measurement and publication separate. A ref without a build CLI
is unsupported; never substitute a different binary.

## 1. Matched workloads · [#30](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/30)

The [smoke suite](README.md) compares the official CLI on OpenJDK and the
GraalVM JVM, the independently compiled GraalVM Native Image CLI and Rust.
It establishes a known output for each case. Keep the suite revision,
input bytes, generator binaries, Java runtimes and settings
fixed when changing the target Rust revision. Build release binaries ahead
of time. Record both revisions and exact tool identities.

- Verify model equivalence before comparing generators. Keep specification
  generation and the model-only control separate from source generation.
- Run the standard and Smithplates suites separately. Smithplates uses its own
  classpath, image and model control. Time Python, Rust and TypeScript HTTP
  client generation in separate processes on all four hosts. The optional
  [native plugin](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/34)
  adds a fifth smoke measurement per client: Rust runs Smithplates as a native
  subprocess. Keep that comparison separate from the four-host permutations.
- Require fresh outputs, successful exits, expected operations and matching
  artifacts. Compile or type-check every host's code offline. Check timed
  artifacts against the same reference outside the timed interval.
- Extend the operation-count sweep with a representative multi-file service,
  shared types, errors, a transformed projection and compatible 2.1 features.
  Document unsupported combinations instead of timing failed or skipped work.

## 2. Measurement and reports · [#31](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/31)

Use an exclusive Linux runner with fixed CPU, memory and swap limits and
identical JVM settings. The unit is one fresh CLI process with primed filesystem
caches. Include startup, discovery, assembly, transforms, bridge JVM launches,
serialization, child execution and writes. Exclude fixture setup, downloads,
tool compilation, artifact checks and rendering.

1. Put a gated launcher in a new delegated cgroup v2 leaf before `exec`. Keep
   the harness outside it. Time with a monotonic clock through the last
   descendant's exit. Read `memory.peak`, `memory.events` and `cpu.stat` before
   removing the leaf. Kill the group on timeout. Peak is concurrent charged
   memory including file cache and kernel memory, not RSS or JVM heap.
2. Verify timing, concurrent versus sequential allocations, short-lived
   children, timeout cleanup, OOM and unavailable delegation. Require complete
   accounting for every published measurement.
3. For full runs use two untimed warm-up rounds and 24 measured rounds per case.
   Run each of the 24 host orders once with a recorded shuffle seed. Keep both
   JVM vendors, versions, compiler selections, launcher digests,
   Native Image compiler, binary digest and bridge mode in the comparison key.
   Run sequentially. Capture failures, throttling and outliers; do not trim
   or silently replace samples.
4. Record case, pair, order, host, elapsed ns, peak bytes, CPU time, status,
   file count, bytes and normalized digest. Record toolchain and image pins,
   generator and fixture digests, sampling policy, kernel, runner class and
   quotas. Version the schema. Reproduce reports offline from fixed samples.
5. Show median, IQR and p95 wall ms; median and maximum peak MiB; counts and
   failures. Compute separate paired Rust/OpenJDK, Rust/GraalVM JVM and
   Rust/Native Image ratios within each round. Report their medians and seeded
   paired bootstrap 95% intervals. Below 1 means less time or memory. Suppress ratios on failed
   or incomplete comparisons. Do not infer generator time by subtracting medians.

## 3. Forgejo automation · [#32](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/32)

Add `.forgejo/workflows/benchmark.yml` separately from
[release CI](../.forgejo/workflows/ci.yml). Dispatch trusted workflow code
from `main` with `target_ref` (branch, tag or full SHA, default `main`) and
`profile` (smoke/full). Run full on every non-deletion tag push. Resolve
the request once, reject ambiguous or missing refs, and peel the exact event
object for tags. Record both ref and commit. Do not create a release to test
the workflow; use synthetic events or a disposable repository.

Run the trusted suite against an isolated target checkout without write
credentials, shared writable caches or host Docker access. Verify delegated
runner capacity, protected workflow/tag provenance and branch permissions
before rollout. Use bounded execution and serialize full measurements.

In a separate trusted job, validate bounded data, render escaped Markdown and
static SVG with accessible tables, and push automatically to Forgejo's
`benchmark-results` branch. Never run code from target artifacts. Keep
secrets, logs, generated source and caches out of results.

```text
README.md
runs/<target-sha>/<run-id>-<attempt>/
  README.md
  environment.json
  samples.jsonl
  summary.json
  time.svg
  memory.svg
```

Link the index from `main`. Link each report to its commit, workflow run,
inputs and reproduction instructions. Advance the latest full tag pointer
only on success. Compare historical results only for matching runner, suite,
toolchain, fixture and measurement identities. Append immutably: identical
retries are no-ops, differing collisions fail. On conflict, fetch, rebuild the
index and retry a fast-forward push. Read back the published report.
Test concurrent publication, target isolation, reruns and recursion prevention.

References: [Linux cgroup v2](https://docs.kernel.org/admin-guide/cgroup-v2.html),
[Smithy run plugin](https://smithy.io/2.0/guides/smithy-build-json.html#run-plugin),
[Forgejo Actions](https://forgejo.org/docs/latest/user/actions/reference/).
