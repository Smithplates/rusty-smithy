"""Run sequential, verified four-host comparisons on an exclusive Linux runner."""

import argparse
import json
import os
import platform
import subprocess
import tempfile
import uuid
from pathlib import Path

import smoke
from dependencies import HERE, WORK
from measure import OutOfMemory
from native_image import checksum
from report import POLICY, SCHEMA, fingerprint, render, schedule, validate_environment
from workloads import config


def runner(parent):
    limits = []
    for directory in (parent, *parent.parents):
        if directory == Path("/sys/fs/cgroup"):
            break
        limits.append(
            {
                name: (directory / name).read_text().strip()
                for name in ("cpu.max", "memory.max", "memory.swap.max")
            }
        )
    return {
        "kernel": platform.release(),
        "machine": platform.machine(),
        "python": platform.python_version(),
        "affinity": sorted(os.sched_getaffinity(0)),
        "limits": limits,
    }


def environment(args, parent):
    tools, paths, builds = smoke.prepare(args)
    revision = subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=HERE, text=True
    ).strip()
    if subprocess.check_output(["git", "status", "--porcelain", "--", "."], cwd=HERE):
        raise ValueError("Use a clean benchmark checkout")
    env = {
        **tools,
        "schema": SCHEMA,
        "profile": "full",
        "policy": POLICY,
        "size": args.size,
        "seed": args.seed,
        "suite_sha": revision,
        "target_sha": args.target_sha,
        "rust_cli_sha256": checksum(args.rust_cli),
        "runner_class": args.runner_class,
        "runner": runner(parent),
        "run_id": args.run_id,
    }
    validate_environment(env)
    return env, paths, builds


def failure(error, row):
    # invoke records the artifact digest only after the CLI has succeeded.
    if "output_sha256" in row:
        if isinstance(error, subprocess.CalledProcessError):
            row["verifier_exit_code"] = error.returncode
            return "verification_exit"
        if isinstance(error, subprocess.TimeoutExpired):
            return "verification_timeout"
    events = row.get("memory_events", {})
    if isinstance(error, subprocess.CalledProcessError):
        row["exit_code"] = error.returncode
    if isinstance(error, OutOfMemory) or (
        isinstance(error, subprocess.CalledProcessError)
        and (events.get("oom") or events.get("oom_kill"))
    ):
        return "oom"
    if isinstance(error, subprocess.CalledProcessError):
        return "exit"
    if isinstance(error, subprocess.TimeoutExpired):
        return "timeout"
    if isinstance(error, ValueError) and "cpu_stat" in row:
        return "invalid"
    return "error"


def collect(env, paths, builds, parent, emit):
    model_digest = None
    for size, case, inputs, hosts, expected in builds:
        print(f"Checking {size}/{case}", flush=True)
        group = {"size": size, "case": case}
        row = {**group, "phase": "preflight"}
        try:
            reference = smoke.preflight(
                case,
                inputs,
                paths,
                hosts,
                parent,
                expected,
                model_digest,
                failure_record=row,
            )
        except Exception as error:
            row["status"] = failure(error, row)
            emit(row)
            raise
        row.update(status="ok", **smoke.output_identity(reference))
        emit(row)
        if case == "model":
            model_digest = expected
        settings = config(case, paths)
        for slot in schedule(env["seed"], size, case):
            row = {**group, **slot}
            try:
                smoke.invoke(
                    hosts[slot["host"]],
                    settings,
                    inputs,
                    case,
                    parent,
                    reference,
                    accounting=row,
                )
                row["status"] = "ok"
            except Exception as error:
                row["status"] = failure(error, row)
                emit(row)
                if row["status"] == "error":
                    raise
                continue
            emit(row)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    smoke.arguments(parser)
    parser.set_defaults(smithplates_run=False)
    parser.add_argument(
        "--target-sha", required=True, help="Full commit used to build --rust-cli"
    )
    parser.add_argument("--runner-class", required=True)
    parser.add_argument(
        "--exclusive",
        action="store_true",
        required=True,
        help="Confirm that this runner is reserved for this run",
    )
    parser.add_argument("--seed", type=int, default=31)
    args = parser.parse_args()
    args.run_id = uuid.uuid4().hex
    parent = smoke.memory_parent(cpu=True)
    env, paths, builds = environment(args, parent)
    directory = Path(tempfile.mkdtemp(prefix="full-", dir=WORK))
    print(directory, flush=True)
    (directory / "environment.json").write_text(json.dumps(env, indent=2) + "\n")
    run = fingerprint(env)
    try:
        with (directory / "samples.jsonl").open("x") as stream:

            def emit(row):
                record = {"schema": SCHEMA, "environment_sha256": run, **row}
                print(json.dumps(record), file=stream, flush=True)

            collect(env, paths, builds, parent, emit)
            # Recheck immutable inputs after the last invocation, before closing the run.
            final, _, _ = environment(args, parent)
            emit({"phase": "finish", "status": "ok" if env == final else "changed"})
    finally:
        status = render(directory)
    if status != "complete":
        raise SystemExit(status)
    print(directory / "README.md")


if __name__ == "__main__":
    main()
