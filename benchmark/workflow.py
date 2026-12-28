"""Trusted Forgejo entry points. Only the disposable guest checks out the target."""

import fcntl
import json
import os
import shutil
import subprocess
import sys
import tempfile
from dataclasses import asdict
from hashlib import sha256
from pathlib import Path

import publish
import selection
from evidence import DISK, render
from publish import Run

ROOT = Path("/opt/bench")
SPOOL = Path("/var/lib/bench/inbox")
REPO = "https://git.jacoby6000.com/JayKobe6k/rusty-smithy"


def guest(directory, run):
    # Two raw data disks. Never share or mount a guest filesystem on the host.
    length = (directory / "target.bundle").stat().st_size
    if not 0 < length <= 256 * 1024**2:
        raise ValueError("Invalid source bundle size")
    request = {
        "target_sha": run.target_sha,
        "suite_sha": run.suite_sha,
        "profile": run.profile,
        "length": length,
    }
    with (directory / "input").open("xb") as disk:
        disk.write(json.dumps(request).encode() + b"\n")
        with (directory / "target.bundle").open("rb") as source:
            shutil.copyfileobj(source, disk)
        disk.truncate((disk.tell() + 511) // 512 * 512)
    result = directory / "output"
    with result.open("xb") as disk:
        disk.truncate(DISK)
    subprocess.run(
        [
            "/usr/bin/qemu-system-x86_64",
            "-nodefaults",
            "-no-user-config",
            "-display",
            "none",
            "-nic",
            "none",
            "-no-reboot",
            "-accel",
            "kvm",
            "-cpu",
            "host",
            "-smp",
            "4",
            "-m",
            "8192",
            "-sandbox",
            "on,obsolete=deny,elevateprivileges=deny,spawn=deny,resourcecontrol=deny",
            "-drive",
            "file=/opt/bench/guest.raw,if=virtio,format=raw,snapshot=on",
            "-drive",
            "file=input,if=virtio,format=raw,readonly=on",
            "-drive",
            "file=output,if=virtio,format=raw",
        ],
        cwd=directory,
        env={"PATH": "/usr/bin:/bin"},
        check=True,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        timeout=6 * 3600,
    )
    return result.read_bytes()


def measure(run_id, attempt, event, *inputs):
    with (SPOOL / "lock").open("a") as lock, tempfile.TemporaryDirectory() as tmp:
        fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
        directory = Path(tmp)
        target = selection.select(REPO + ".git", directory, event, *inputs)
        if target is None:
            return
        run = Run(run_id, attempt, event, suite_sha(), *target)
        data = json.dumps(asdict(run)).encode() + b"\n" + guest(directory, run)
        # Atomic, create-only handoff. The publisher mounts the inbox read-only.
        with tempfile.NamedTemporaryFile(dir=SPOOL) as file:
            file.write(data)
            file.flush()
            os.fchmod(file.fileno(), 0o640)
            os.link(file.name, SPOOL / f"{run_id}-{attempt}")
        print(f"attempt={attempt}")
        print("digest=" + sha256(data).hexdigest())


def suite_sha():
    return subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=Path(__file__).parent, text=True
    ).strip()


def publish_result(run_id, attempt, number, digest):
    with (SPOOL / f"{run_id}-{attempt}").open("rb") as file:
        data = file.read(DISK + 4096)
    if len(data) >= DISK + 4096 or sha256(data).hexdigest() != digest:
        raise ValueError("Wrong measurement handoff")
    metadata, disk = data.split(b"\n", 1)
    run = Run.parse(metadata)
    if (run.run_id, run.attempt, run.suite_sha) != (run_id, attempt, suite_sha()):
        raise ValueError("Wrong attempt or suite revision")
    pins = json.loads((ROOT / "environment.json").read_bytes())
    files = render(run, disk, pins)
    files["provenance.json"] = metadata + b"\n"
    files["README.md"] += (
        f"\n[Target]({REPO}/commit/{run.target_sha}) · "
        f"[Workflow]({REPO}/actions/runs/{positive(number)}) · "
        f"[Inputs](provenance.json) · "
        f"[Reproduce]({REPO}/src/commit/{run.suite_sha}/benchmark/OPERATIONS.md)\n"
    ).encode()
    publish.publish(REPO + ".git", files)


def positive(value):
    number = int(value)
    if not 0 < number < 2**63:
        raise ValueError("Expected positive workflow ID")
    return number


if __name__ == "__main__":
    _, action, identifier, attempt, *args = sys.argv
    commands = {"measure": measure, "publish": publish_result}
    commands[action](positive(identifier), positive(attempt), *args)
