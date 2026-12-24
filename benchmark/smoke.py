"""Run local, single-pair smoke checks. These samples are not a baseline."""

import argparse
import json
import subprocess
import tempfile
from hashlib import sha256
from pathlib import Path

from dependencies import LOCK, WORK, jars
from measure import measure
from workloads import (
    CASES,
    GENERATOR,
    SIZES,
    artifacts,
    commands,
    config,
    digest,
    fixtures,
    verify,
)


def memory_parent():
    # Require the dedicated subgroup created by the documented systemd-run command.
    entries = Path("/proc/self/cgroup").read_text().splitlines()
    path = next((line[3:] for line in entries if line.startswith("0::")), "")
    if not path.endswith("/runner") or ".." in Path(path).parts:
        raise ValueError("Use the documented delegated runner or pass --time-only")
    parent = (Path("/sys/fs/cgroup") / path.lstrip("/")).parent
    (parent / "cgroup.subtree_control").write_text("+memory")
    return parent


def invoke(command, settings, inputs, case, parent, reference=None, stdin_digest=None):
    with tempfile.TemporaryDirectory(dir=WORK) as tmp:
        cwd = Path(tmp)
        (cwd / "model").mkdir()
        for name, data in inputs.items():
            (cwd / "model" / name).write_bytes(data)
        (cwd / "smithy-build.json").write_text(json.dumps(settings))
        wall_ns, peak = measure(command, cwd, parent)
        files = artifacts(cwd / "out", case, stdin_digest)
        if reference is None:
            verify(case, files, cwd / "out/source" / case, len(inputs))
        else:
            compare(reference, files)
        return files, {"wall_ns": wall_ns, "peak_bytes": peak}


def compare(expected, actual):
    if expected != actual:
        changed = sorted(
            name
            for name in expected.keys() | actual.keys()
            if expected.get(name) != actual.get(name)
        )
        raise ValueError(f"Artifact mismatch: {', '.join(changed[:10])}")


def pair(case, inputs, paths, rust_cli, parent, model_digest=None):
    settings = config(case, paths)
    hosts = commands(case, paths, rust_cli)
    stdin_digest = None
    if case in ("types", "types-ts"):
        if model_digest is None:
            raise ValueError("Run the model control before stdin workloads")
        stdin_digest = model_digest
        settings["plugins"][f"run::{case}"]["command"].append("--capture")
    # Check both outputs independently before timing either host.
    java, rust = [
        invoke(cmd, settings, inputs, case, parent, stdin_digest=stdin_digest)[0]
        for cmd in hosts.values()
    ]
    compare(java, rust)
    settings = config(case, paths)
    samples = {}
    for host, cmd in hosts.items():
        _, samples[host] = invoke(cmd, settings, inputs, case, parent, java)
    return {
        "case": case,
        "artifacts": len(java),
        "output_sha256": digest(java),
        "samples": samples,
    }


def markdown(report):
    lines = [
        "# Smithy generation smoke check",
        "",
        "One verified pair per case. Fresh CLI processes; no performance conclusions.",
        "Peak is cgroup memory including descendants. A dash means unmeasured.",
        "",
        "| Model | Artifact | Files | Smithy ms | Rust ms | Smithy peak MiB | Rust peak MiB |",
        "|---|---|---:|---:|---:|---:|---:|",
    ]
    for row in report["rows"]:
        values = [row["size"], row["case"], str(row["artifacts"])]
        for metric, divisor in (("wall_ns", 1e6), ("peak_bytes", 1024**2)):
            for host in ("smithy", "rusty-smithy"):
                value = row["samples"][host][metric]
                values.append("—" if value is None else f"{value / divisor:.1f}")
        lines.append("| " + " | ".join(values) + " |")
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rust-cli", required=True, type=Path)
    parser.add_argument("--size", choices=[*SIZES, "all"], default="small")
    parser.add_argument(
        "--time-only", action="store_true", help="Skip cgroup accounting"
    )
    args = parser.parse_args()
    rust_cli = args.rust_cli.resolve(strict=True)
    paths = jars()
    parent = None if args.time_only else memory_parent()
    report = {
        "profile": "smoke",
        "rust_cli": subprocess.check_output([rust_cli, "--version"], text=True).strip(),
        "java": subprocess.check_output(
            ["java", "-version"], stderr=subprocess.STDOUT, text=True
        ).splitlines()[0],
        "smithy": paths["smithy-cli"].name,
        "digests": {
            p.name: sha256(p.read_bytes()).hexdigest()
            for p in (LOCK, rust_cli, GENERATOR)
        },
        "models": {},
        "rows": [],
    }
    for size in SIZES if args.size == "all" else [args.size]:
        inputs = {k: v.encode() for k, v in fixtures(size).items()}
        report["models"][size] = {
            "operations": SIZES[size],
            "files": len(inputs),
            "bytes": sum(map(len, inputs.values())),
            "sha256": digest(inputs),
        }
        model_digest = None
        for case in CASES:
            print(f"Checking {size}/{case}", flush=True)
            row = pair(case, inputs, paths, rust_cli, parent, model_digest)
            if case == "model":
                model_digest = row["output_sha256"]
            report["rows"].append({"size": size, **row})
    output = Path(tempfile.mkdtemp(prefix="smoke-", dir=WORK))
    (output / "smoke.json").write_text(json.dumps(report, indent=2) + "\n")
    (output / "README.md").write_text(markdown(report))
    print(markdown(report), output)


if __name__ == "__main__":
    main()
