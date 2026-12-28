# Forgejo benchmarks · inactive

[Template](benchmark.yml) · [Tracking issue #32](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/32)
· [Results index after activation](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/src/branch/benchmark-results/README.md)

## Activation blockers

The repository runner and branch-protection API listings both returned `[]`.
Ordinary CI runs, but neither exclusive capacity nor permission to publish has
been established. The results branch was absent. No live workflow, prepared
guest image, manual full measurement, test tag or production read-back has
been verified. Keep the template outside `.forgejo/workflows` pending review
and authorization. **A real tag also triggers release CI.**

Forgejo v17.0.3 discovers workflows in the tagged commit's tree. A tag on a
commit without `.forgejo/workflows/benchmark.yml` cannot start a benchmark,
even if the commit can build the CLI. Before rollout, require an authorized
protected tag policy: admission for every matching tag must reject creates
and updates unless the peeled target commit contains the trusted installed
workflow and its full commit message contains none of the instance's effective
`[actions].SKIP_WORKFLOW_STRINGS` (case-sensitive substrings, e.g. `[skip ci]`).
Forgejo applies those markers before workflow discovery. Enforce both checks
before accepting the tag; runner admission cannot catch tags that create no
job. Keep activation blocked until this narrower policy is approved and
enforced. #32's all-tags requirement remains blocked unless tag events are
routed independently through trusted code or an authorized decision narrows
that requirement. A manual full dispatch from `main` can measure an older ref,
but cannot advance the tag baseline.

## Implementation

- Dispatch from `main`. `target_ref` defaults to `main`; pass a branch, tag or
  40-digit commit SHA. Qualify ambiguous names with `refs/heads/` or
  `refs/tags/`. [Selection](selection.py) resolves once, fetches the object
  by ID and checks for the CLI manifest. Tag pushes use the exact event
  `after`, peeled to a commit. Missing objects, including moved tags whose
  original object cannot be fetched, fail. Branch pushes and deletions skip.
- `profile=smoke` (default) runs the small standard cases. `full` runs all
  standard cases and sizes, source bridge, seed 31. Pushes always use full.
  Smithplates remains a separate local suite. The [guest](guest.py) builds
  the target offline in a fresh directory. Every host pays the same bubblewrap
  launch overhead. Compare only within a complete run; no historical deltas.
- The [controller](workflow.py) boots a disposable QEMU snapshot with no NIC,
  host mounts, token, shared cache or host service sockets. It supplies a
  read-only Git bundle and a blank 4 MiB data disk. No guest filesystem is
  mounted on the host. The VM has six hours. A host lock rejects overlap.
- A separate writer receives the run ID, repository run number, and the
  measurement job's attempt and SHA-256 as outputs. A writer-only retry uses
  the original measurement attempt. The digest detects substitutions; trust in
  the measurement job and workflow remains essential. [Replay](evidence.py)
  accepts only the framed raw files, pins fixed identities against calibration,
  checks sizes, fields and schedule, and renders with the installed suite.
  CLI versions must be `rusty-smithy X.Y.Z`. Smoke requires measured peaks.
  Reports cannot prove that a malicious CLI performed honest work.
- [Publication](publish.py) appends `runs/<commit>/<run-id>-<attempt>/`
  on `benchmark-results`, with no checkout. Each report links its inputs,
  commit, workflow and reproduction steps. Full reports include both SVGs and
  the paired summary. The index points to the greatest numeric successful tag
  `(run_id, attempt)` regardless of completion order. Manual, smoke, partial
  and failed measurements cannot advance it.

## Provisioning contract

1. Require independent runner admission controls for **both** jobs: verify
   repository, event, trusted workflow content and protected main/tag provenance
   before accepting work. A tag can supply its own workflow. Reject unreviewed
   workflow revisions and other jobs requesting these labels, including PRs.
   Labels, YAML conditions and an installed suite alone cannot enforce this.
   Keep disabled if the deployment cannot enforce it.
2. Use separate locked-down Linux runners `benchmark-kvm` (capacity one,
   dedicated physical resources, KVM and sandboxed QEMU) and `benchmark-writer`
   (no guest execution). Pin the same clean, read-only Git checkout at
   `/opt/bench/suite` on both and inside the image. Allow Git `safe.directory`
   for that path only where required. Install Python 3.11+ and Git. Limit
   temporary storage, processes, memory and job lifetimes; reap the entire job
   cgroup on cancellation. Reserve four vCPUs, 8 GiB guest RAM, fixed host
   affinity, quotas and swap policy. Lock down the image and record its digest.
   Require an effective `runner.timeout` on `benchmark-kvm` and Forgejo
   `[actions].ENDLESS_TASK_TIMEOUT` of at least `6h30m` each. Their `3h`
   defaults can cut off the six-hour VM before it writes the handoff.
   The workflow's 390-minute `measure` limit leaves 30 minutes for setup and
   handoff; the writer needs its separate 15-minute budget.
3. Supply an inbox at `/var/lib/bench/inbox` with atomic hard links, exclusive
   file locking and setgid group inheritance. Allow the controller to write
   and the publisher group to read `0640` files through a read-only mount.
   Use private Git credential helpers in the respective `HOME`s
   `/opt/bench/reader` (read only, fetch by SHA) and `/opt/bench/writer`
   (read and fast-forward results only). Protect the results branch against
   other writers, force pushes and deletion. Authorize first creation explicitly.
   Keep credentials out of URLs, the VM, snapshots and suite checkout.
4. Prepare `/opt/bench/guest.raw` as a bootable x86-64 BIOS Linux disk with
   virtio block support, systemd, cgroup v2, unprivileged user namespaces,
   non-setuid `/usr/bin/bwrap` supporting `--disable-userns`, and `/mnt`.
   Follow [Prepare once](README.md#prepare-once) for standard workloads.
   Install GraalVM at `/opt/bench/graalvm`, put OpenJDK first on `PATH` and
   set `JAVA_HOME`. Preload the target lock's `cargo fetch --locked` registry
   in a credential-free `CARGO_HOME` and install its Rust toolchain. Missing
   offline dependencies fail the run. Keep secrets and sensitive files out of
   the image: bubblewrap exposes guest files read-only and inherits its environment.
   Keep service sockets under masked `/run` or `/tmp`. Use root-owned inputs
   and binaries, with writable scratch under `target/benchmark` on the snapshot.
5. Boot a non-root oneshot service after the data disks appear. Give only that
   account read access to `/dev/vdb` and read/write access to `/dev/vdc` via
   device rules. Use `WorkingDirectory=/opt/bench/suite`,
   `ExecStart=/usr/bin/python3 -B benchmark/guest.py`, `Delegate=cpu memory`,
   `DelegateSubgroup=runner`, `TimeoutStartSec=6h`, `SuccessAction=poweroff`
   and `FailureAction=poweroff`. Keep stdin disconnected. Discard each VM.
   Never run the guest entry point on a host.
6. Calibrate with a reviewed target inside the isolated image, using the same
   service and full settings. Inspect the successful `environment.json` from
   the output frame (one JSON line of byte lengths, then environment and
   samples). Install that file read-only at `/opt/bench/environment.json` on
   the writer. Review tool versions, hashes, fixtures, kernel, limits and
   affinity. Recalibrate after suite or environment changes. Never learn pins
   automatically from a dispatch.

## Operator checks before rollout

- Run the [delegated tests](README.md#full-paired-runs) with no skips. Prove
  guest isolation using a disposable canary target: no tokens, network,
  service sockets, disk devices, writable suite or host access. Exercise OOM,
  timeouts, a missing CLI, malformed data and cancellation. Check lock release.
- In an authorized **disposable** project with release CI disabled, adapt the
  fixed repository URL in `workflow.py` and the results link. Verify runner
  admission rejects forged jobs, the reader cannot push, and the writer cannot
  change other branches or tags. Verify tag creates and updates are rejected
  for a commit missing the trusted workflow and for a commit with the trusted
  workflow but a configured skip marker. Confirm an eligible tag creates a
  benchmark run. Verify Forgejo Runner v7+ contexts, `after` for annotated
  tags, writer-only retries, outputs and queueing.
  Test a manual full run, smoke, competing tags, deletion, replay and read-back.
  Confirm results pushes cause neither recursive runs nor releases.
- Check the effective runner and server timeout settings on the rollout
  instance, including service-level limits. Keep activation blocked if any
  outer limit cuts either job's budget short. In the disposable project
  verify a measurement can run past three hours and publish its handoff.
- Require separate approval for production activation and measurements.
  Only then install the reviewed template as `.forgejo/workflows/benchmark.yml`
  via PR. Verify Actions → Benchmark → Run workflow on `main` with the desired
  `target_ref` and `profile`. Confirm both jobs succeed and inspect the linked
  report, workflow and latest pointer. An actual tag requires release approval.

## Reproduce and recover

Use `provenance.json` to select the suite and target commits. Repeat the same
profile in the same isolated image. For offline statistics, copy the two raw
full files into an empty directory and follow [Replay](README.md#replay-and-interpretation)
at the recorded suite commit. Compare `summary.json` and both SVGs. Publication
adds navigation links to the Markdown. Never run downloaded code on the writer.

Keep the original inbox file and digest until verification. A failed job may
have pushed before losing its connection. Check the remote report first.
After confirming provenance, an authorized writer can retry the same `publish`
command from the template with the original IDs and digest. Identical content
is a no-op; differing collisions stop. Four push attempts cover fast-forward
races. Investigate permission errors, invalid history or read-back mismatches;
never force-push. A new measurement needs a new attempt and both jobs.
Expire private inbox files under the operator's retention policy.
