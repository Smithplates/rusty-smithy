"""Measure local staged resolution and equivalent Smithplates generation."""

import argparse
import json
import os
import platform
import shutil
from pathlib import Path
from secrets import token_hex
from statistics import median
from subprocess import CompletedProcess, check_output
from tempfile import TemporaryDirectory, TemporaryFile

from dependencies import HERE
from measure import measure
from native_image import checksum
from registered import COORDINATE, HOST, REGISTRY, Registered
from report import POLICY, statistics
from smithplates_adapter import inputs_for, project_config, template_files, verify
from smoke import compare, memory_parent, output_identity
from workloads import digest, tree

MODES = ("linked", "stdin", "registered")
CELLS = tuple((mode, runtime) for runtime in (False, True) for mode in MODES)
PHASES = ("cold", "warm", "offline")
SECOND_PUBLISHER = "other/checks:v1.0.0"
WARMUPS = POLICY["warmups"]


def measured(command, cwd, parent):
    sample = {}
    with TemporaryFile() as stdout, TemporaryFile() as stderr:
        try:
            wall, _ = measure(
                command,
                cwd,
                parent,
                timeout=POLICY["timeout_s"],
                env={"PATH": "", "TMPDIR": str(cwd.parent)},
                stdout=stdout,
                stderr=stderr,
                accounting=sample if parent is not None else None,
            )
        except Exception as error:
            stderr.seek(0)
            error.add_note(f"{command[0]} stderr: {stderr.read(8192)!r}")
            raise
        stdout.seek(0)
        stderr.seek(0)
        return CompletedProcess(command, 0, stdout.read(), stderr.read()), {
            **sample,
            "wall_ns": wall,
        }


def diagnostics(result, *, stdout=b"", stderr=b""):
    if result.stdout != stdout or result.stderr != stderr:
        raise ValueError(
            f"Unexpected diagnostics from {result.args!r}: "
            f"stdout={result.stdout[:8192]!r} stderr={result.stderr[:8192]!r}"
        )


def resolve_fixture(args, cwd, cache, phase, parent):
    command = [str(args.fixture), "--cache-dir", str(cache)]
    online = phase != "offline"
    command.append("online" if online else "offline")
    if online:
        command.extend(["--dist", str(args.dist), "--structs", str(args.structs)])
    result, sample = measured(command, cwd, parent)
    diagnostics(result, stdout=result.stdout)
    setup = json.loads(result.stdout)
    metrics = setup["metrics"]
    if (
        setup["schema_version"] != 1
        or setup["fixture"] != "synthetic"
        or setup["mode"] != ("online" if online else "offline")
        or setup["github"]
        != {
            "repositories": [REGISTRY],
            "dependencies": [COORDINATE, SECOND_PUBLISHER],
        }
    ):
        raise ValueError(f"Unexpected fixture identity: {setup}")
    for name, count in (("manifest", 2), ("model", 5), ("executable", 2)):
        traffic = metrics[name]
        if phase == "cold":
            valid = (
                traffic["requests"] == count
                and traffic["bytes"] > 0
                and traffic["cache_hits"] == 0
            )
        else:
            valid = traffic == {"requests": 0, "bytes": 0, "cache_hits": count}
        if not valid:
            raise ValueError(f"Unexpected {phase} {name} traffic: {traffic}")
    catalog = metrics["catalog"]
    publisher = metrics["publisher_api"]
    if phase == "offline":
        catalog_ok = catalog == {"requests": 0, "bytes": 0, "cache_hits": 4}
    else:
        catalog_ok = catalog["requests"] > 0 and catalog["bytes"] > 0
    if phase == "cold":
        publisher_ok = publisher["requests"] > 0 and publisher["bytes"] > 0
    else:
        publisher_ok = publisher["requests"] == publisher["bytes"] == 0
    if not catalog_ok or not publisher_ok:
        raise ValueError(f"Unexpected {phase} catalog or publisher traffic: {metrics}")
    return dict(sample, resolution_ns=setup["resolution_ns"], traffic=metrics)


def resolution(args, root, parent, rounds):
    samples = {"cli_version": [], **{phase: [] for phase in PHASES}}
    version = None
    for index in range(-WARMUPS, rounds):
        with TemporaryDirectory(dir=root) as tmp:
            cwd = Path(tmp)
            result, startup = measured([str(args.cli), "--version"], cwd, parent)
            if version is None:
                version = result.stdout
                if not version.strip():
                    raise ValueError("Missing stock CLI version")
            diagnostics(result, stdout=version)
            cache = cwd / "cache"
            row = {
                phase: resolve_fixture(args, cwd, cache, phase, parent)
                for phase in PHASES
            }
        if index >= 0:
            for phase, sample in dict(row, cli_version=startup).items():
                samples[phase].append(sample)
    return version.decode().strip(), samples


def generate(root, parent, mode, args, registered, inputs, sources):
    with TemporaryDirectory(dir=root) as tmp:
        cwd = Path(tmp)
        config = project_config(
            cwd, inputs, args.smithplates if mode == "stdin" else None, sources
        )
        build = cwd / "smithy-build.json"
        samples = {}
        notices = b""
        if mode == "registered":

            def run(action, command):
                result, samples[action] = measured(command, cwd, parent)
                if action == "fetch":
                    diagnostics(result)
                return result

            command, notices = registered.prepare(
                build, config, "client", cwd, runner=run
            )
        else:
            build.write_text(json.dumps(config))
            command = [str(args.linked), str(build)]
        result, samples["generation"] = measured(command, cwd, parent)
        diagnostics(result, stderr=notices)
        return tree(cwd / "out"), samples


def cell_name(cell):
    mode, runtime = cell
    return f"{mode}_{'runtime' if runtime else 'bundled'}"


def order(index):
    # In six rounds every cell occupies each slot and follows each peer once.
    return [CELLS[(index + offset) % len(CELLS)] for offset in (0, 1, -1, 2, -2, 3)]


def generation(args, root, parent, registered, operations, rounds, source, templates):
    inputs = inputs_for("http", operations)
    template_hash = digest(templates)
    reference = None
    samples = {cell_name(cell): {} for cell in CELLS}
    for index in range(-WARMUPS, rounds):
        for mode, runtime in order(index):
            files, row = generate(
                root, parent, mode, args, registered, inputs, source if runtime else None
            )
            if reference is None:
                verify("http", files, operations)
                reference = files
            else:
                compare(reference, files)
            if index >= 0:
                for phase, sample in row.items():
                    phases = samples[cell_name((mode, runtime))]
                    phases.setdefault(phase, []).append(sample)
        if digest(template_files(source)) != template_hash:
            raise ValueError("Runtime template inputs changed")

    # Exercise a real template expression in a throwaway consumer copy.
    with TemporaryDirectory(dir=root) as tmp:
        edited = shutil.copytree(source, Path(tmp) / "templates")
        page = edited / "py_models/structure.py"
        marker = f"registered-benchmark-{token_hex(8)}"
        page.write_bytes(page.read_bytes() + f"\n# {marker} {{{{ class }}}}\n".encode())
        changed = None
        for mode in MODES:
            files, _ = generate(root, None, mode, args, registered, inputs, edited)
            expected = f"# {marker} GetItemInput".encode()
            if not any(expected in data.splitlines() for data in files.values()):
                raise ValueError(f"{mode} did not render the edited structure template")
            if changed is None:
                changed = files
            else:
                compare(changed, files)

    return {
        "input_sha256": digest(inputs),
        **output_identity(reference),
        "runtime_edit": "py_models/structure.py rendered GetItemInput in all modes",
        "samples": {
            cell: {phase: summarize(rows) for phase, rows in phases.items()}
            for cell, phases in samples.items()
        },
    }


def summarize(rows):
    summary = statistics(rows) if "peak_bytes" in rows[0] else {}
    if "resolution_ns" in rows[0]:
        summary["resolution_ms_median"] = median(
            row["resolution_ns"] / 1e6 for row in rows
        )
    return {"summary": summary, "rows": rows}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("linked", "cli", "fixture", "checkout", "dist", "structs"):
        parser.add_argument(f"--{option}", type=Path, required=True)
    for tool in ("linked", "cli", "smithplates", "fixture", "structs"):
        parser.add_argument(f"--{tool}-revision", required=True)
    parser.add_argument("--rounds", type=int, default=6, help="positive multiple of 6")
    parser.add_argument("--smoke", action="store_true", help="one small round, no cgroups")
    parser.add_argument(
        "--scratch", required=True, type=Path, help="directory outside Git checkouts"
    )
    args = parser.parse_args()
    if args.rounds < 6 or args.rounds % 6:
        parser.error("--rounds must be a positive multiple of 6")
    for name, value in vars(args).items():
        if isinstance(value, Path):
            setattr(args, name, value.resolve(strict=True))
    if any(
        (directory / ".git").exists()
        for directory in (args.scratch, *args.scratch.parents)
    ):
        parser.error("--scratch must be outside Git checkouts for the stock CLI")
    args.smithplates = args.dist / f"smithplates-{HOST}"
    source = args.checkout / "rust/generator/templates"
    templates = template_files(source)
    parent = None if args.smoke else memory_parent(cpu=True)
    rounds = 1 if args.smoke else args.rounds
    with TemporaryDirectory(dir=args.scratch) as tmp:
        root = Path(tmp).resolve()
        version, resolution_samples = resolution(args, root, parent, rounds)
        cache = root / "cache"
        resolve_fixture(args, root, cache, "cold", None)
        registered = Registered.from_checkout(
            args.cli, cache, args.smithplates, args.checkout
        )
        workloads = {
            count: generation(args, root, parent, registered, count, rounds, source, templates)
            for count in ((1,) if args.smoke else (1, 1000))
        }
    revision = check_output(["git", "rev-parse", "HEAD"], cwd=HERE, text=True).strip()
    tools = {
        name: {
            "sha256": checksum(getattr(args, name)),
            "revision": getattr(args, f"{name}_revision"),
        }
        for name in ("linked", "cli", "smithplates", "fixture", "structs")
    }
    tools["cli"]["version"] = version
    report = {
        "schema_version": 1,
        "smoke": args.smoke,
        "warmup_rounds": WARMUPS,
        "generation_order": [
            [cell_name(cell) for cell in order(i)] for i in range(rounds)
        ],
        "environment": {
            "platform": platform.platform(),
            "python": platform.python_version(),
            "cpu_affinity": sorted(os.sched_getaffinity(0)),
            "load_average": os.getloadavg(),
            "cgroup_limits": {
                name: (parent / name).read_text().strip()
                for name in ("cpu.max", "memory.max", "memory.swap.max")
            } if parent is not None else None,
            "checkout_revision": revision,
        },
        "tools": tools,
        "template_sources_sha256": digest(templates),
        "staged_manifest_sha256": checksum(args.dist / "rusty-smithy.json"),
        "model_sha256": registered.models,
        "resolution": {
            "transport": "local synthetic GitHub",
            "publishers": [COORDINATE, SECOND_PUBLISHER],
            "samples": {phase: summarize(rows) for phase, rows in resolution_samples.items()},
        },
        "generation": {
            "registered_publishers": [COORDINATE],
            "projection": "public",
            "plugin": "client",
            "http_operations": workloads,
        },
    }
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
