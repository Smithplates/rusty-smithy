"""Compare two release CLIs on one local service. Put benchmark/ on PYTHONPATH."""

import argparse
import hashlib
import json
import os
import random
import resource
import subprocess
import tempfile
from pathlib import Path
from statistics import median

from measure import measure
from smoke import memory_parent
from workloads import digest


def cpu_ns():
    usage = resource.getrusage(resource.RUSAGE_CHILDREN)
    return round((usage.ru_utime + usage.ru_stime) * 1e9)


def ratio(samples):
    ratios = [row["before"]["wall_ns"] / row["after"]["wall_ns"] for row in samples]
    rng = random.Random(0)
    bootstrap = sorted(
        median(rng.choices(ratios, k=len(ratios))) for _ in range(10_000)
    )
    return {"median": median(ratios), "ci95": [bootstrap[249], bootstrap[9749]]}


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def compare(args):
    config = args.config.resolve(strict=True)
    cwd = Path.cwd()
    binaries = {
        "before": args.before.resolve(strict=True),
        "after": args.after.resolve(strict=True),
    }
    hashes = {k: sha256(v) for k, v in binaries.items()}
    config_hash = sha256(config)
    parent = memory_parent() if args.peak else None
    command = [args.command, "--config", str(config)]
    if args.projection:
        command.extend(["--projection", args.projection])
    if args.plugin:
        command.extend(["--plugin", args.plugin])
    samples = []
    expected = None
    diagnostics = None
    for index in range(-2, args.pairs):
        pair = {}
        for key in reversed(binaries) if index % 2 else binaries:
            with tempfile.TemporaryDirectory(dir=args.scratch) as tmp:
                cmd = [str(binaries[key]), *command]
                if args.command == "build":
                    cmd.extend(["--output", str(Path(tmp).resolve())])
                if index == -2:
                    # Compare warnings before switching to matched quiet logging.
                    run = subprocess.run(cmd, capture_output=True, check=True)
                    streams = (run.stdout, run.stderr)
                    if diagnostics is None:
                        diagnostics = streams
                    elif streams != diagnostics:
                        raise ValueError("CLI diagnostics differ")
                else:
                    start = cpu_ns()
                    wall, peak = measure([*cmd, "--quiet"], cwd, parent)
                    pair[key] = {
                        "wall_ns": wall,
                        "cpu_ns": cpu_ns() - start,
                        "peak_bytes": peak,
                    }
                tree = {
                    path.relative_to(tmp).as_posix(): path.read_bytes()
                    for path in Path(tmp).rglob("*")
                    if path.is_file()
                }
                if expected is None:
                    if not tree and args.command == "build":
                        raise ValueError("build produced no artifacts")
                    expected = tree
                elif tree != expected:
                    raise ValueError(f"artifact mismatch: {key}, pair {index}")
        if index >= 0:
            samples.append(pair)
    if config_hash != sha256(config) or any(sha256(v) != hashes[k] for k, v in binaries.items()):
        raise ValueError("configuration or executable changed during measurement")
    medians = {
        k: {
            metric: median(row[k][metric] for row in samples)
            for metric, value in samples[0][k].items()
            if value is not None
        }
        for k in binaries
    }
    return {
        "command": command,
        "cwd": str(cwd),
        "affinity": sorted(os.sched_getaffinity(0)),
        "binaries": hashes,
        "config_sha256": config_hash,
        "files": len(expected),
        "tree_sha256": digest(expected),
        "wall_speedup": ratio(samples),
        "medians": medians,
        "samples": samples,
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    parser.add_argument("config", type=Path)
    parser.add_argument("command", choices=["validate", "build"])
    parser.add_argument("--projection")
    parser.add_argument("--plugin")
    parser.add_argument("--pairs", type=int, default=48)
    parser.add_argument("--scratch", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--peak", action="store_true")
    options = parser.parse_args()
    if options.command == "validate" and (options.plugin or options.projection):
        parser.error("plugin and projection filters require build")
    if options.pairs < 2 or options.pairs % 2:
        parser.error("use a positive even pair count")
    report = compare(options)
    with options.report.open("x") as output:
        json.dump(report, output, indent=2)
    print(report["medians"], report["wall_speedup"])
