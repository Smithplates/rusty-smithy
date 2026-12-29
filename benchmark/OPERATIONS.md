# Forgejo benchmarks · inactive

**[#32](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/32) is
deferred.** Keep [benchmark.yml](benchmark.yml) outside `.forgejo/workflows`.
Do not dispatch a live run, create a results branch or use a real tag to
test this design. **A tag also triggers [release CI](../.forgejo/workflows/ci.yml).**
The [registered smoke](REGISTERED.md) in ordinary CI is a separate check.

## Activation blockers

The earlier repository inspection found empty runner and branch-protection
API listings and no results branch. That observation does not establish
current capacity or publication rights. The guest, workflow, manual full
run, tag discovery and remote read-back still need verification.

Forgejo v17.0.3 discovers tag workflows **in the tagged commit's tree**.
It also checks the commit message for skip strings before discovery. A
buildable target can therefore produce no job. Runner admission cannot
recover a missing event.

The requirement to cover every non-deletion tag push remains blocked.
Either route events independently through trusted code or obtain approval
to narrow eligibility. The latter requires an enforced, protected tag
policy that rejects **creates and updates before acceptance** unless:

1. The peeled commit contains the trusted, installed
   `.forgejo/workflows/benchmark.yml`, not merely a file with that name.
2. Its full commit message contains none of the instance's effective
   `[actions].SKIP_WORKFLOW_STRINGS`. Match case-sensitive substrings,
   including configured markers such as `[skip ci]`.

Keep the template inactive until the policy and deployment checks below
pass review. A manual full run could measure an older ref but could never
advance the tag baseline.

## Implementation

From the workspace root, check [selection](test_selection.py),
[handoff](test_workflow.py) and [publication](test_publish.py) with synthetic
guest data and disposable local Git repositories:

```sh
(cd benchmark && python3 -B -m unittest test_selection test_workflow test_publish)
```

These tests cover the local implementation below. They cannot prove
[Forgejo Actions](https://forgejo.org/docs/latest/user/actions/reference/)
discovery, runner admission or [guest isolation](test_guest.py).

| Request reaching the template | Selection and eligibility |
| --- | --- |
| Manual dispatch | Workflow ref must be `refs/heads/main`. `target_ref` defaults to `main`; accept a branch, tag or full 40-hex commit SHA. `profile` defaults to `smoke`; `full` is optional. Never a tag baseline. |
| Non-deletion tag push | Force `full`. Fetch the exact event `after` object and peel to a commit. Never look up a replacement if the tag moves. Only a successful full tag run can advance the pointer. |
| Branch push or tag deletion | Skip. No handoff or publication. |

[Selection](selection.py) resolves names once. Qualify ambiguous names with
`refs/heads/` or `refs/tags/`. Reject ambiguous or missing refs, unfetchable
objects, bare SHAs that do not directly identify commits, and targets without
`crates/rusty-smithy-cli/Cargo.toml`. Do not fall back to another binary.

1. **Measure.** The [controller](workflow.py) takes a nonblocking host lock
   and starts a disposable, sandboxed QEMU snapshot for at most six hours.
   It passes a read-only Git bundle (at most 256 MiB) and a blank 4 MiB
   output disk. No NIC, host mounts, tokens, shared writable cache or host
   service sockets. Never mount guest filesystems on the host.
2. **Build inside the guest.** [guest.py](guest.py) checks both commits,
   clones the bundle and builds the target release CLI locked and offline
   with private scratch. All hosts pay the bubblewrap launch cost. Smoke
   covers `standard` / `small`; full covers every standard size with source
   bridge, seed 31 and class `kvm-1`. Smithplates stays local. Compare only
   within one complete run, not against a historical delta.
3. **Hand off data only.** The controller links metadata and the output disk
   into the inbox as `<run-id>-<measurement-attempt>`. It returns the attempt
   and SHA-256 to the writer job. The writer checks the digest, IDs and
   installed suite. A digest detects substitution; it cannot establish
   honest work by a hostile target or compensate for an untrusted workflow.
4. **Validate and render.** [Evidence checks](evidence.py) bound the frame,
   fields and record sizes, match fixed identities to reviewed calibration
   and require `rusty-smithy X.Y.Z`. Manual smoke needs positive times and
   peaks for all hosts. Full needs the exact schedule, successful checks,
   accounting, output pins and final identity. The installed suite renders
   escaped Markdown, tables and static SVGs. The writer never executes
   target code or accepts guest Markdown.
5. **Append and verify.** [Publication](publish.py) uses bare Git, without a
   checkout. On the `benchmark-results` branch, the root `README.md` indexes
   `runs/<target-sha>/<run-id>-<attempt>/`. Each report has `README.md`,
   `provenance.json` and links to the commit, workflow, inputs and reproduction
   steps. Smoke adds `smoke.json`; full adds `environment.json`, `samples.jsonl`,
   `summary.json`, `time.svg` and `memory.svg`. Keep logs, generated source,
   caches and secrets out. The latest pointer uses the greatest successful
   numeric tag `(run_id, attempt)`, not finish time or repository run number.
   Manual, partial, failed and smoke results cannot advance it.

## Provisioning contract

Block rollout if any control is missing:

- **Admission:** independently verify repository, event, trusted workflow
  content and protected main/tag provenance for **both jobs**. Reject PRs,
  unrelated jobs and unreviewed revisions. Labels, YAML conditions and
  an installed suite cannot enforce admission.
- **Runners:** separate locked-down Linux `benchmark-kvm` (capacity one,
  dedicated physical resources, KVM and sandboxed QEMU) from `benchmark-writer`
  (no guest execution). Reserve four vCPUs, 8 GiB guest RAM, fixed affinity,
  quotas and swap. Bound storage, processes, memory and job lifetime. Reap
  the whole job cgroup on cancellation.
- **Suite:** pin the same clean read-only Git revision at `/opt/bench/suite`
  on both runners and in the image. Install Git and Python 3.11+. Scope Git
  `safe.directory` to that path if needed. Protect and hash the image.
- **Timeouts:** require KVM `runner.timeout` and Forgejo
  `[actions].ENDLESS_TASK_TIMEOUT` of at least `6h30m` each, not the `3h`
  defaults. The 390-minute measurement allows 30 minutes beyond the VM for
  setup and handoff. Reserve another 15 minutes for the writer.
- **Inbox:** require exclusive locks, atomic hard links and setgid group
  inheritance at `/var/lib/bench/inbox`. The controller writes; the publisher
  group reads `0640` files through a read-only mount.
- **Credentials:** use private Git helpers in the jobs' respective `HOME`s:
  `/opt/bench/reader` (read only, fetch by SHA) and `/opt/bench/writer`
  (read and fast-forward results only). Keep credentials out of URLs, the
  checkout, VM and snapshots. Authorize initial branch creation explicitly.
  Protect against other writers, deletion and force pushes.

### Guest and calibration

1. The proposed `/opt/bench/guest.raw` is an x86-64 BIOS Linux disk with
   virtio block support, systemd, cgroup v2, unprivileged user namespaces,
   `/mnt` and non-setuid `/usr/bin/bwrap` with `--disable-userns`.
   [Prepare the standard suite](README.md#prepare-once) with GraalVM at
   `/opt/bench/graalvm`, OpenJDK first on `PATH` and `JAVA_HOME` set.
   Preload the target toolchain and `cargo fetch --locked` registry and Git
   dependencies in a credential-free `CARGO_HOME`. Missing offline inputs fail.
2. Keep inputs and binaries root-owned. Allow snapshot scratch under
   `target/benchmark`. Bubblewrap exposes guest files read-only and inherits
   its environment. Exclude sensitive files and secrets; keep service sockets
   under masked `/run` or `/tmp`.
3. Only a non-root oneshot service may run the guest entry point, **never
   the host**. Start after disk discovery. Device rules give that account
   alone read access to `/dev/vdb` and read/write access to `/dev/vdc`.
   Disconnect stdin. Require `WorkingDirectory=/opt/bench/suite`,
   `ExecStart=/usr/bin/python3 -B benchmark/guest.py`, `Delegate=cpu memory`,
   `DelegateSubgroup=runner`, `TimeoutStartSec=6h`, `SuccessAction=poweroff`
   and `FailureAction=poweroff`. Discard the VM after each job.
4. Calibration requires a reviewed target, this isolated service and the full
   profile. The output frame starts with one JSON line of byte lengths, then
   the environment and samples. Review a successful `environment.json` for
   tools, hashes, fixtures, kernel, limits and affinity. The writer requires
   that file read-only at `/opt/bench/environment.json`. Recalibrate after
   any suite or environment change. Never learn pins from a dispatch.

## Operator checks before rollout

- **Local:** require [delegated tests](README.md#full-paired-runs) with no
  skips. A disposable canary must show that the target cannot access tokens,
  networking, service sockets, disk devices, writable suite files or the
  host. Check OOM, timeout, cancellation, malformed data, missing CLI and
  lock release. Unit tests alone do not prove guest isolation.
- **Authorized disposable project only:** require release CI disabled and
  the fixed repository URL in `workflow.py` and results link redirected to
  that project. Verify forged-job rejection, reader push denial and writer
  confinement. Verify pre-acceptance rejection for missing workflow and skip
  markers on both tag creates and updates. Require evidence of eligible tag
  discovery, annotated-tag `after`, competing events, deletion handling,
  queueing, Forgejo Runner v7+ contexts, outputs and writer-only retries.
- **End to end:** check outer service limits. Require manual smoke and full
  results, a measurement lasting beyond three hours with successful handoff,
  replay and remote read-back. Results pushes must trigger neither recursive
  runs nor releases.
- **Production remains blocked:** installation via reviewed PR, activation
  and measurements need explicit approval. Acceptance would require both
  jobs, the linked report, workflow, index and latest pointer to agree.
  Link the `benchmark-results` index from `main` only after activation.
  A real tag needs separate release approval.

## Reproduce and recover

For a future report, read `provenance.json` first. Match suite and target
commits, ref, event, profile, run ID and measurement attempt. Reproduction
requires the same isolated image and profile. For an offline audit, copy
only `environment.json` and `samples.jsonl` to an empty directory and
[replay](README.md#replay-and-interpretation) at the recorded suite commit.
Compare `summary.json` and both SVGs. Publication adds Markdown navigation.
Never run downloaded code on the writer.

If delivery fails, retain the original inbox file and digest. A push can
succeed before the connection drops. Check the remote report and provenance
first. A writer-only retry requires authorization and the template's original
run ID, **measurement** attempt, repository run number and digest. Identical
content is a no-op. Stop on different content at the same identity.

The writer allows four push attempts for fast-forward races, fetching and
rebuilding the index on conflict. Investigate permission errors, unexpected
history or read-back mismatches. Never force-push. A new measurement needs
a new attempt and both jobs. Expire private inbox files only after verification
under the operator's retention policy.
