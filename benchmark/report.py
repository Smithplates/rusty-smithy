"""Reproduce one full generation report offline from environment.json and samples.jsonl."""

import argparse
import json
import random
import re
from hashlib import sha256
from itertools import permutations
from pathlib import Path
from statistics import median, quantiles

from charts import GENERATOR, MARKER, write_charts
from dependencies import HERE
from measure import CPU_FIELDS
from native_image import checksum
from smoke import validate_jvm
from workloads import CASES, SIZES, SMITHPLATES_CASES, unique_object

SCHEMA = 1
HOSTS = ("smithy-jvm", "smithy-graalvm-jvm", "smithy-graalvm-native", "rusty-smithy")
POLICY = {"warmups": 2, "rounds": 24, "bootstrap": 2000, "timeout_s": 120}
SUITES = {"standard": CASES, "smithplates": SMITHPLATES_CASES}


def fingerprint(environment):
    return sha256(
        json.dumps(environment, sort_keys=True, allow_nan=False).encode()
    ).hexdigest()


def schedule(seed, size, case):
    orders = list(permutations(HOSTS))
    random.Random(f"{seed}/{size}/{case}").shuffle(orders)
    for phase, rounds in (("warmup", orders[: POLICY["warmups"]]), ("sample", orders)):
        for pair, order in enumerate(rounds, 1):
            for position, host in enumerate(order, 1):
                yield {"phase": phase, "pair": pair, "position": position, "host": host}


def interval(ratios, seed):
    rng = random.Random(seed)
    draws = [
        median(rng.choices(ratios, k=len(ratios))) for _ in range(POLICY["bootstrap"])
    ]
    cuts = quantiles(draws, n=40, method="inclusive")
    return {"median": median(ratios), "ci95": [cuts[0], cuts[-1]]}


def paired(rows, seed):
    # The validated schedule puts each host's observations in pair order.
    return {
        host: {
            metric: interval(
                [
                    rust[key] / other[key]
                    for rust, other in zip(
                        rows["rusty-smithy"], rows[host], strict=True
                    )
                ],
                seed,
            )
            for metric, key in (("wall", "wall_ns"), ("peak", "peak_bytes"))
        }
        for host in HOSTS[:-1]
    }


def statistics(rows):
    if not rows:
        return {"count": 0, "wall_ms": None, "peak_mib": None, "throttled": 0}
    wall = [row["wall_ns"] / 1e6 for row in rows]
    peak = [row["peak_bytes"] / 2**20 for row in rows]
    cuts = quantiles(wall, n=100, method="inclusive") if len(rows) > 1 else wall * 99
    return {
        "count": len(rows),
        "throttled": sum(row["cpu_stat"]["nr_throttled"] > 0 for row in rows),
        "wall_ms": {
            "median": median(wall),
            "q1": cuts[24],
            "q3": cuts[74],
            "iqr": cuts[74] - cuts[24],
            "p95": cuts[94],
        },
        "peak_mib": {"median": median(peak), "max": max(peak)},
    }


def integer(value, minimum=0):
    return type(value) is int and minimum <= value < 2**63


def accounted(row):
    cpu = row.get("cpu_stat", {})
    events = row.get("memory_events", {})
    return (
        integer(row.get("wall_ns"), 1)
        and integer(row.get("peak_bytes"), 1)
        and CPU_FIELDS <= cpu.keys()
        and {"oom", "oom_kill"} <= events.keys()
        and all(integer(n) for n in (*cpu.values(), *events.values()))
        and not any(events.get(k) for k in ("oom", "oom_kill", "oom_group_kill"))
    )


def nonblank(value):
    return isinstance(value, str) and bool(value.strip())


def validate_runner(runner):
    affinity = runner["affinity"]
    limits = runner["limits"]
    if (
        not all(nonblank(runner[k]) for k in ("kernel", "machine", "python"))
        or not isinstance(affinity, list)
        or not affinity
        or not all(integer(cpu) for cpu in affinity)
        or affinity != sorted(set(affinity))
        or not isinstance(limits, list)
        or not limits
    ):
        raise ValueError("Invalid runner identity")
    for limit in limits:
        if not re.fullmatch(r"(max|[1-9][0-9]*) [1-9][0-9]*", limit["cpu.max"]):
            raise ValueError("Invalid cpu.max")
        for key in ("memory.max", "memory.swap.max"):
            if not re.fullmatch(r"max|0|[1-9][0-9]*", limit[key]):
                raise ValueError(f"Invalid {key}")


def validate_environment(env):
    try:
        return _validate_environment(env)
    except (KeyError, TypeError, AttributeError) as error:
        raise ValueError(f"Malformed full-run environment: {error}") from error


def _validate_environment(env):
    if (
        type(env["schema"]) is not int
        or env["schema"] != SCHEMA
        or env["profile"] != "full"
        or env["policy"] != POLICY
        or not integer(env["seed"])
        or env["suite"] not in SUITES
        or env["size"] not in (*SIZES, "all")
        or not all(
            re.fullmatch("[a-f0-9]{40}", env[key])
            for key in ("target_sha", "suite_sha")
        )
    ):
        raise ValueError("Unsupported full-run environment")
    sizes = list(SIZES) if env["size"] == "all" else [env["size"]]
    validate_runner(env["runner"])
    native = env["native_image"]
    pins = env["digests"]
    bridge = env["bridge"]
    validate_jvm(env["jvms"]["smithy-jvm"], graal=False)
    validate_jvm(env["jvms"]["smithy-graalvm-jvm"], graal=True)
    if pins["outputs.json"] != checksum(HERE / "outputs.json"):
        raise ValueError("Incompatible outputs.json lock")
    if (
        env["models"].keys() != set(sizes)
        or not re.fullmatch("[a-f0-9]{32}", env["run_id"])
        or not nonblank(env["runner_class"])
        or not nonblank(env["rust_cli"])
        or not re.fullmatch(r"smithy-cli-[\w.+-]+\.jar", env["smithy"])
        or env["java_logging"] != "SEVERE"
        or not nonblank(native["compiler"])
        or not isinstance(native["flags"], list)
        or not native["flags"]
        or not all(re.fullmatch(r"-\S+", flag) for flag in native["flags"])
        or native["jars_sha256"] != pins["jars.sha256"]
        or bridge["mode"] not in ("source", "precompiled")
    ):
        raise ValueError("Missing or inconsistent full-run identity")
    hashes = [env["rust_cli_sha256"], native["image_sha256"], *pins.values()]
    hashes.extend(env["jvms"][host]["launcher_sha256"] for host in HOSTS[:2])
    for size, model in env["models"].items():
        if not integer(model["bytes"], 1) or not all(
            integer(model[k]) and model[k] == SIZES[size]
            for k in ("operations", "files")
        ):
            raise ValueError(f"Invalid model counts: {size}")
        hashes.append(model["sha256"])
    if bridge["mode"] == "precompiled":
        hashes.append(bridge["sha256"])
    required = {"package-lock.json"}
    if env["suite"] == "standard":
        required.add("smithy-benchmark-types")
    else:
        required.add("Cargo.lock")
        if native["smithplates_sha256"] != pins[
            "smithplates.sha256"
        ] or not re.fullmatch(r"smithplates-plugin-[\w.+-]+\.jar", env["smithplates"]):
            raise ValueError("Incompatible Smithplates lock")
    if not required <= pins.keys() or not all(
        re.fullmatch("[0-9a-f]{64}", value) for value in hashes
    ):
        raise ValueError("Invalid tool or input digest")
    return sizes


def summary(env, records):
    sizes = validate_environment(env)
    run = fingerprint(env)
    suite = env["suite"]
    expected = json.loads((HERE / "outputs.json").read_text())[suite]
    result = {k: env[k] for k in ("schema", "suite", "target_sha", "suite_sha", "seed")}
    result.update(environment_sha256=run, status="complete", cases=[])
    samples = []
    stream = iter(records)
    missing = object()

    def take(**fields):
        row = next(stream, missing)
        if row is missing:
            if result["status"] == "complete":
                result["status"] = "incomplete"
            return None
        for key, value in dict(schema=SCHEMA, environment_sha256=run, **fields).items():
            if type(row.get(key)) is not type(value) or row[key] != value:
                raise ValueError(f"Incompatible sample: {key}")
        if row["status"] != "ok":
            result["status"] = "failed"
        elif (
            "exit_code" in row
            or "verifier_exit_code" in row
            or (
                fields["phase"] in ("preflight", "finish")
                and ("memory_events" in row or "host" in row)
            )
        ):
            raise ValueError("Contradictory success record")
        return row

    for size in sizes:
        for case in SUITES[suite]:
            group = {"size": size, "case": case}
            hosts = {host: {"failed": 0, "warmup_failed": 0} for host in HOSTS}
            rows = {host: [] for host in HOSTS}
            result["cases"].append(dict(**group, hosts=hosts, ratios={}))
            samples.append(rows)
            reference = take(**group, phase="preflight")
            if reference and reference["status"] == "ok":
                output = {
                    key: reference[key]
                    for key in ("artifacts", "output_bytes", "output_sha256")
                }
                if (
                    not integer(output["artifacts"], 1)
                    or not integer(output["output_bytes"], 1)
                    or output["output_sha256"] != expected[size][case]
                ):
                    raise ValueError("Incompatible preflight output")
                for slot in schedule(env["seed"], size, case):
                    row = take(**group, **slot)
                    if row is None:
                        break
                    host = slot["host"]
                    warmup = slot["phase"] == "warmup"
                    if row["status"] != "ok":
                        hosts[host]["warmup_failed" if warmup else "failed"] += 1
                    elif not accounted(row) or any(
                        type(row.get(k)) is not type(v) or row[k] != v
                        for k, v in output.items()
                    ):
                        raise ValueError("Missing accounting or unverified output")
                    elif not warmup:
                        rows[host].append(row)
            for host in HOSTS:
                hosts[host].update(statistics(rows[host]))
    take(phase="finish")
    if next(stream, missing) is not missing:
        raise ValueError("Extra records")
    if result["status"] == "complete":
        for group, rows in zip(result["cases"], samples, strict=True):
            group["ratios"] = paired(rows, env["seed"])
    return result


def is_generated(path):
    if not path.is_file() or path.is_symlink():
        return False
    if path.name == "summary.json":
        try:
            data = json.loads(path.read_bytes(), object_pairs_hook=unique_object)
        except ValueError:
            return False
        return isinstance(data, dict) and data.get("generator") == GENERATOR
    with path.open("rb") as source:
        return source.read(len(MARKER)) == MARKER.encode()


def render(directory):
    # Withdraw only our own reports, even when the raw inputs disappeared.
    conflicts = []
    for name in ("summary.json", "README.md", "time.svg", "memory.svg"):
        path = directory / name
        if is_generated(path):
            path.unlink()
        elif path.exists() or path.is_symlink():
            conflicts.append(name)
    if conflicts:
        raise ValueError(f"Refusing to replace unrelated files: {conflicts}")
    if (
        not (directory / "environment.json").is_file()
        or not (directory / "samples.jsonl").is_file()
    ):
        raise ValueError("Expected a full run with environment.json and samples.jsonl")
    env = json.loads(
        (directory / "environment.json").read_text(), object_pairs_hook=unique_object
    )
    validate_environment(env)
    try:
        with (directory / "samples.jsonl").open() as source:
            result = summary(
                env,
                (json.loads(line, object_pairs_hook=unique_object) for line in source),
            )
    except (ValueError, TypeError, KeyError, AttributeError) as error:
        result = {
            k: env[k] for k in ("schema", "suite", "target_sha", "suite_sha", "seed")
        }
        result.update(status="incompatible", cases=[])
        print(f"Cannot compare these samples: {error}")
    return write_report(directory, result)


def write_report(directory, result):
    write_charts(directory, result)
    result["generator"] = GENERATOR
    (directory / "summary.json").write_text(
        json.dumps(result, indent=2, allow_nan=False) + "\n"
    )
    return result["status"]


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    status = render(parser.parse_args().directory)
    if status != "complete":
        raise SystemExit(status)
