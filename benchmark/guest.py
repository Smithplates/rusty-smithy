"""Run one offline benchmark job inside the prepared QEMU guest."""

import json
import os
import re
import shutil
import stat
import subprocess
import sys
import tempfile
from pathlib import Path

from dependencies import HERE, WORK
from smoke import ISOLATION
from workloads import unique_object

SUITE = Path("/opt/bench/suite")
GRAAL_HOME = Path("/opt/bench/graalvm")
INPUT = Path("/dev/vdb")
OUTPUT = Path("/dev/vdc")
OUTPUT_SIZE = 4 * 1024**2
CHUNK = 64 * 1024
REPORTS = {
    "full": ("environment.json", "samples.jsonl"),
    "smoke": ("smoke.json",),
}


def read_request(stream, bundle):
    line = stream.readline(1024)
    if not line.endswith(b"\n"):
        raise ValueError("Missing or oversized input header")
    request = json.loads(line.decode("ascii"), object_pairs_hook=unique_object)
    if not isinstance(request, dict) or request.keys() != {
        "target_sha",
        "suite_sha",
        "profile",
        "length",
    }:
        raise ValueError("Invalid input header fields")
    for key in ("target_sha", "suite_sha"):
        sha = request[key]
        if not isinstance(sha, str) or not re.fullmatch(r"[0-9a-f]{40}", sha):
            raise ValueError(f"Invalid {key}")
    if request["profile"] not in ("full", "smoke"):
        raise ValueError("Invalid profile")
    remaining = request["length"]
    if type(remaining) is not int or remaining <= 0:
        raise ValueError("Invalid bundle length")
    with bundle.open("xb") as destination:
        while remaining:
            chunk = stream.read(min(remaining, CHUNK))
            if not chunk:
                raise ValueError("Truncated bundle")
            destination.write(chunk)
            remaining -= len(chunk)
    for chunk in iter(lambda: stream.read(CHUNK), b""):
        if chunk.strip(b"\0"):
            raise ValueError("Nonzero input padding")
    return request


def verify_head(directory, expected):
    head = subprocess.check_output(
        ["git", "rev-parse", "--verify", "HEAD^{commit}"], cwd=directory
    )
    if head != expected.encode("ascii") + b"\n":
        raise ValueError(f"Unexpected HEAD in {directory}")


def clone_target(bundle, source, expected):
    subprocess.run(
        [
            "git",
            "-c",
            "core.hooksPath=/dev/null",
            "-c",
            "protocol.allow=never",
            "-c",
            "protocol.file.allow=always",
            "clone",
            "--template=",
            "--single-branch",
            "--no-tags",
            "--branch",
            "target",
            "--",
            bundle,
            source,
        ],
        check=True,
        env={
            **os.environ,
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": "/dev/null",
        },
    )
    verify_head(source, expected)


def built_cli(build):
    cli = build / "target/release/rusty-smithy"
    if (
        cli.resolve(strict=True) != cli
        or not stat.S_ISREG(cli.lstat().st_mode)
        or not os.access(cli, os.X_OK)
    ):
        raise ValueError("Expected a regular executable Cargo output")
    return cli


def build_target(source, build):
    build.mkdir()
    cache = Path(os.environ["CARGO_HOME"])
    shutil.copytree(cache / "registry", build / "cargo/registry")
    if (cache / "git").is_dir():
        shutil.copytree(cache / "git", build / "cargo/git")
    subprocess.run(
        [
            *ISOLATION,
            "--chdir",
            source,
            "--setenv",
            "CARGO_HOME",
            "/mnt/cargo",
            "--",
            "cargo",
            "build",
            "--release",
            "--locked",
            "--offline",
            "-p",
            "rusty-smithy-cli",
            "--target-dir",
            "/mnt/target",
        ],
        cwd=build,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=True,
    )
    return built_cli(build)


def run_suite(profile, cli, target_sha):
    pattern = f"{profile}-*"
    previous = set(WORK.glob(pattern))
    args = [
        sys.executable,
        "-B",
        HERE / f"{profile}.py",
        "--rust-cli",
        cli,
        "--graal-home",
        GRAAL_HOME,
        "--suite",
        "standard",
        "--isolate",
    ]
    if profile == "full":
        args.extend(
            [
                "--exclusive",
                "--runner-class",
                "kvm-1",
                "--size",
                "all",
                "--seed",
                "31",
                "--target-sha",
                target_sha,
            ]
        )
    else:
        args.extend(["--size", "small"])
    subprocess.run(args, cwd=SUITE, stdin=subprocess.DEVNULL, check=True)
    reports = set(WORK.glob(pattern)) - previous
    if len(reports) != 1:
        raise ValueError(f"Expected one new {profile} report directory")
    return reports.pop()


def output_frame(directory, profile):
    files = []
    remaining = OUTPUT_SIZE
    for name in REPORTS[profile]:
        with (directory / name).open("rb") as stream:
            data = stream.read(remaining + 1)
        if not data or len(data) > remaining:
            raise ValueError("Empty report or output frame exceeds disk size")
        files.append(data)
        remaining -= len(data)
    header = json.dumps(list(map(len, files))).encode("ascii") + b"\n"
    if len(header) > remaining:
        raise ValueError("Output frame exceeds disk size")
    return header + b"".join(files)


def require_block_device(stream):
    if not stat.S_ISBLK(os.fstat(stream.fileno()).st_mode):
        raise ValueError("Expected a raw block device")


def main():
    if (
        os.getuid() == 0
        or os.geteuid() == 0
        or HERE.parent != SUITE
        or Path.cwd() != SUITE
    ):
        raise ValueError(f"Run as the guest service user from {SUITE}")
    with tempfile.TemporaryDirectory(prefix="guest-", dir=WORK) as tmp:
        work = Path(tmp)
        bundle = work / "target.bundle"
        with INPUT.open("rb") as stream:
            require_block_device(stream)
            request = read_request(stream, bundle)
        verify_head(SUITE, request["suite_sha"])
        source = work / "source"
        clone_target(bundle, source, request["target_sha"])
        cli = build_target(source, work / "build")
        directory = run_suite(request["profile"], cli, request["target_sha"])
        frame = output_frame(directory, request["profile"])
    with OUTPUT.open("r+b") as stream:
        require_block_device(stream)
        if stream.seek(0, os.SEEK_END) != OUTPUT_SIZE:
            raise ValueError("Unexpected output disk size")
        stream.seek(0)
        stream.write(frame)
        stream.flush()
        os.fsync(stream.fileno())


if __name__ == "__main__":
    main()
