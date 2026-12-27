"""Compare in-process and stdin Smithplates builds with the same Rust host."""

import argparse
import json
from pathlib import Path
from statistics import median
from tempfile import TemporaryDirectory

from dependencies import HERE
from measure import measure
from native_image import checksum
from smoke import compare, memory_parent
from workloads import digest

CATALOG = HERE.parent / "crates/rusty-smithy-smithplates/examples/catalog"
REQUIRED = (
    "public/client/src/example/catalog/client/items_client.py",
    "public/storage/db/v1_initial_schema.sql",
)


def invoke(host, smithplates, inputs, cgroup):
    with TemporaryDirectory() as tmp:
        cwd = Path(tmp).resolve()
        (cwd / "model.smithy").write_bytes(inputs["model.smithy"])
        config = json.loads(inputs["smithy-build.json"])
        config["outputDirectory"] = "out"
        if smithplates is not None:
            plugins = config["projections"]["public"]["plugins"]
            for alias in ("client", "storage"):
                settings = cwd / f"{alias}.json"
                settings.write_text(json.dumps(plugins.pop(f"smithplates::{alias}")))
                plugins[f"run::{alias}"] = {
                    "command": [str(smithplates), "--settings", str(settings)]
                }
        build = cwd / "smithy-build.json"
        build.write_text(json.dumps(config))
        wall, peak = measure([str(host), str(build)], cwd, cgroup, env={"PATH": ""})
        output = cwd / "out"
        files = {
            path.relative_to(output).as_posix(): path.read_bytes()
            for path in output.rglob("*")
            if path.is_file()
        }
        for name in REQUIRED:
            if not files.get(name):
                raise ValueError(f"Missing or empty output: {name}")
        sample = {"wall_ns": wall}
        if peak is not None:
            sample["peak_bytes"] = peak
        return files, sample


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--smithplates", type=Path, required=True)
    parser.add_argument("--samples", type=int, default=5)
    parser.add_argument("--time-only", action="store_true", help="Skip cgroup accounting")
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("--samples must be positive")

    host = args.host.resolve(strict=True)
    smithplates = args.smithplates.resolve(strict=True)
    parent = None if args.time_only else memory_parent()
    inputs = {
        name: (CATALOG / name).read_bytes()
        for name in ("model.smithy", "smithy-build.json")
    }
    modes = {"adapter": None, "stdin": smithplates}
    samples = {mode: [] for mode in modes}
    reference = None
    for index in range(args.samples):
        for mode in reversed(modes) if index % 2 else modes:
            files, sample = invoke(host, modes[mode], inputs, parent)
            if reference is None:
                reference = files
            else:
                compare(reference, files)
            samples[mode].append(sample)

    report = {
        "host_sha256": checksum(host),
        "smithplates_sha256": checksum(smithplates),
        "input_sha256": digest(inputs),
        "output_sha256": digest(reference),
        "artifacts": len(reference),
        "samples": samples,
        "medians": {
            mode: {key: median(row[key] for row in rows) for key in rows[0]}
            for mode, rows in samples.items()
        },
    }
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
