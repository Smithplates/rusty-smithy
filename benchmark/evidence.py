"""Accept only complete, pinned standard-suite evidence from an offline guest."""

import json
import re
import tempfile
from pathlib import Path

import report
import smoke
from dependencies import HERE
from workloads import CASES, SIZES, unique_object

DISK = 4 * 1024**2
COMMON = {"schema", "environment_sha256", "phase", "status"}
PREFLIGHT = COMMON | {"size", "case", "artifacts", "output_bytes", "output_sha256"}
SAMPLE = PREFLIGHT | {
    "pair",
    "position",
    "host",
    "wall_ns",
    "peak_bytes",
    "memory_events",
    "cpu_stat",
}
CPU = report.CPU_FIELDS | {
    "nice_usec",
    "core_sched.force_idle_usec",
    "nr_bursts",
    "burst_usec",
}
MEMORY = {"low", "high", "max", "oom", "oom_kill", "oom_group_kill", "sock_throttled"}


def decode(data):
    return json.loads(data.decode("utf-8"), object_pairs_hook=unique_object)


def encode(data):
    return (json.dumps(data, allow_nan=False) + "\n").encode()


def unpack(disk, profile):
    if len(disk) != DISK or b"\n" not in disk[:64]:
        raise ValueError("No result frame")
    header, data = disk.split(b"\n", 1)
    lengths = decode(header)
    if (
        type(lengths) is not list
        or len(lengths) != (2 if profile == "full" else 1)
        or not all(report.integer(n, 1) for n in lengths)
        or lengths[0] > 65536
        or sum(lengths) > len(data)
        or data[sum(lengths) :].strip(b"\0")
    ):
        raise ValueError("Invalid result frame")
    return decode(data[: lengths[0]]), data[lengths[0] : sum(lengths)]


def check_identity(run, env, pins):
    # Match every fixed field (including nested keys and types) to a reviewed
    # full calibration. Only the target and guest execution ID may vary.
    report.validate_environment(pins)
    if (
        pins["suite_sha"] != run.suite_sha
        or pins["suite"] != "standard"
        or pins["size"] != "all"
        or pins["seed"] != 31
        or pins["runner_class"] != "kvm-1"
        or pins["bridge"] != {"mode": "source"}
        or not re.fullmatch(
            r"rusty-smithy [0-9]{1,8}(\.[0-9]{1,8}){2}", env["rust_cli"]
        )
    ):
        raise ValueError("Unsupported calibration or CLI version")
    binary = env["digests"]["rusty-smithy"]
    if not re.fullmatch("[0-9a-f]{64}", binary):
        raise ValueError("Invalid CLI digest")
    expected = dict(
        pins,
        rust_cli=env["rust_cli"],
        rust_cli_sha256=binary,
        digests={**pins["digests"], "rusty-smithy": binary},
        target_sha=run.target_sha,
    )
    if run.profile == "smoke":
        for key in (
            "schema",
            "policy",
            "size",
            "seed",
            "suite_sha",
            "target_sha",
            "rust_cli_sha256",
            "runner_class",
            "runner",
            "run_id",
        ):
            del expected[key]
        expected.update(profile="smoke", models={"small": pins["models"]["small"]})
    else:
        expected["run_id"] = env["run_id"]  # validated by report.summary
    if report.fingerprint(expected) != report.fingerprint(env):
        raise ValueError("Unrecognized measurement environment")


def smoke_report(env, rows):
    outputs = json.loads((HERE / "outputs.json").read_bytes())["standard"]["small"]
    for row, case in zip(rows, CASES, strict=True):
        if (
            row.keys() != {"case", "size", "artifacts", "output_sha256", "samples"}
            or row["case"] != case
            or row["size"] != "small"
            or row["output_sha256"] != outputs[case]
            or not report.integer(row["artifacts"], 1)
            or row["samples"].keys() != set(report.HOSTS)
        ):
            raise ValueError("Invalid smoke case")
        for sample in row["samples"].values():
            if sample.keys() != {"wall_ns", "peak_bytes"} or not all(
                report.integer(n, 1) for n in sample.values()
            ):
                raise ValueError("Missing smoke accounting")
    data = dict(env, rows=rows)
    return {
        "smoke.json": encode(data),
        "README.md": (
            smoke.markdown(data) + "\n[Raw measurements](smoke.json)\n"
        ).encode(),
    }


def samples(data):
    count = (
        len(SIZES)
        * len(CASES)
        * (1 + len(report.HOSTS) * (report.POLICY["warmups"] + report.POLICY["rounds"]))
        + 1
    )
    if data.count(b"\n") != count or not data.endswith(b"\n"):
        raise ValueError("Incomplete schedule")
    for line in data[:-1].split(b"\n"):
        if len(line) > 2048:
            raise ValueError("Oversized measurement")
        row = decode(line)
        keys = {"finish": COMMON, "preflight": PREFLIGHT}.get(row["phase"], SAMPLE)
        if row.keys() != keys or row["status"] != "ok":
            raise ValueError("Unexpected or failed measurement")
        if keys == SAMPLE and (
            not row["cpu_stat"].keys() <= CPU
            or not row["memory_events"].keys() <= MEMORY
        ):
            raise ValueError("Unknown kernel counter")
        yield row


def render(run, disk, pins):
    try:
        env, raw = unpack(disk, run.profile)
        if run.profile == "smoke" and run.event == "workflow_dispatch":
            rows = env.pop("rows")
            check_identity(run, env, pins)
            return smoke_report(env, rows)
        if run.profile != "full":
            raise ValueError("Unsupported profile")
        check_identity(run, env, pins)
        rows = list(samples(raw))
        result = report.summary(env, rows)
        if result["status"] != "complete":
            raise ValueError("Incomplete comparison")
    except (ValueError, KeyError, TypeError, AttributeError, RecursionError):
        # Never echo untrusted JSON or exceptions into workflow commands.
        raise ValueError("Rejected benchmark evidence") from None
    with tempfile.TemporaryDirectory() as tmp:
        directory = Path(tmp)
        report.write_report(directory, result)
        files = {p.name: p.read_bytes() for p in directory.iterdir()}
    files["environment.json"] = encode(env)
    files["samples.jsonl"] = b"".join(map(encode, rows))
    return files
