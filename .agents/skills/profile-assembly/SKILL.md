---
name: profile-assembly
description: Compare Rust assembly allocations, elapsed time and process-tree memory against a retained release CLI.
---

1. Build each revision with the same toolchain and `cargo build --release
   --locked -p rusty-smithy-cli`. Copy `target/release/rusty-smithy` to a
   distinct absolute path per revision. Record `sha256sum`, `rustc -Vv`,
   input hashes and CPU affinity.
2. Start with real service source roots and pinned imports. Record the source
   revision, input tree digest, dependency digests, shape and operation counts.
   Include a multi-file service, a small service with JAR imports and a copy
   with a changed API member. Check that the edit changes the emitted model.
3. From a fixture directory, set `cli` to one binary. Profile validation
   separately from timing. On Linux with profiling-enabled jemalloc:

   ```sh
   profile=$(mktemp -d)
   LD_PRELOAD=/usr/lib/libjemalloc.so \
     MALLOC_CONF="prof:true,prof_accum:true,prof_final:true,lg_prof_sample:0,prof_prefix:$profile/cli" \
     "$cli" validate --config smithy-build.json --quiet &
   pid=$!
   wait "$pid" || exit 1
   heap="$profile/cli.$pid.0.f.heap"
   jeprof --text --cum --alloc_space --show_bytes "$cli" "$heap"
   jeprof --text --cum --alloc_objects "$cli" "$heap"
   ```

4. Repeat for `build --projection source` with a fresh `--output` directory.
   Use only the CLI PID for heap comparisons. Inclusive stack totals overlap.
   Exercise small and large inputs on both sides of any storage threshold.
5. Check diagnostics with warnings enabled, including an invalid edit.
   Compare complete output trees, including external plugin files. Measure
   `validate`, `--plugin model`, standard builds and actual client generation
   separately. Start a new process with empty outputs for every measurement.
   Alternate revision order on the same idle CPUs. Exclude two warm-up pairs.
   Retain 48 measured pairs per workload.

   Run from the service directory. Set `repo` to the checkout with this
   skill and `PYTHONPATH` to the `benchmark/` directory from `origin/main`.
   Use a scratch directory outside every model root. Set `cpu` to one
   available CPU, then repeat with a fixed set of comparable cores, e.g.
   `cpu=1-4`. Use new report filenames for each run. The runner needs
   Linux and Python 3.11+.

   ```sh
   export PYTHONPATH="$main/benchmark"
   runner="$repo/.agents/skills/profile-assembly/compare.py"
   args=("$before" "$after" smithy-build.json build --projection source --scratch "$scratch")
   taskset -c "$cpu" python3 "$runner" "${args[@]}" --report "$scratch/time.json"
   systemd-run --user --wait --pipe --quiet --same-dir --setenv="PATH=$PATH" \
     --setenv="PYTHONPATH=$PYTHONPATH" -p Delegate=memory -p DelegateSubgroup=runner \
     taskset -c "$cpu" python3 "$runner" "${args[@]}" --peak --report "$scratch/peak.json"
   ```

   Replace `build --projection source` with `validate` for validation or
   append `--plugin NAME` for a single artifact. Use a pinned offline
   configuration. Check that both reports have the same `tree_sha256`.
6. Report wall and CPU medians, paired wall ratios with bootstrap intervals,
   and per-run cgroup v2 `memory.peak` including descendants. Measure wall
   time separately without cgroup setup. Report cumulative allocations
   separately. Report alternate allocators separately with the host's
   transparent huge page setting. Never count retained-session gains toward
   a fresh-build target.
