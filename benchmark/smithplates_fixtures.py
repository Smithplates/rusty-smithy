"""Check both Rust host modes against preassembled Smithplates fixtures."""

import argparse
from collections import Counter
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from smoke import compare


def tree(root):
    return {
        file.relative_to(root).as_posix(): file.read_bytes()
        for file in root.rglob("*")
        if file.is_file()
    }


def check(host, binary, root, key, validator):
    language, name = key.split("/")
    fixture = root / "rust/target/fixtures" / key
    settings = fixture / "settings.json"
    model = root / "templates" / language / "tests" / name / "smithy"
    collision = name == "http-additional-templates-path-collision"
    with TemporaryDirectory() as temp:
        work = Path(temp).resolve()
        command = [str(binary), "--settings", str(settings)]
        result = subprocess.run(
            [*command, "--output", work / "reference"],
            cwd=root,
            input=(fixture / "model.json").read_bytes(),
            capture_output=True,
        )
        reference = tree(work / "reference")
        if collision:
            if (
                not result.returncode
                or b"Duplicate resolved output path" not in result.stderr
                or reference
            ):
                raise ValueError(f"{key}: expected collision without output")
        elif result.returncode or not reference:
            raise ValueError(f"{key}: reference failed: {result.stderr.decode()}")

        modes = {
            "smithplates": json.loads(settings.read_bytes()),
            "run": {"command": command},
        }
        for mode, config in modes.items():
            output = work / mode
            build = work / "smithy-build.json"
            build.write_text(
                json.dumps(
                    {
                        "version": "1.0",
                        "sources": [str(model)],
                        "outputDirectory": str(output),
                        "projections": {
                            "public": {"plugins": {f"{mode}::generated": config}}
                        },
                    }
                )
            )
            result = subprocess.run([host, build], cwd=root, capture_output=True)
            actual = tree(output)
            if validator or collision:
                message = {
                    "TraitTarget": "cannot be applied to",
                    "Target": "invalid operation",
                    None: "Duplicate resolved output path",
                }[validator]
                if (
                    result.returncode
                    and message in result.stderr.decode()
                    and not actual
                ):
                    continue
                raise ValueError(
                    f"{key} {mode}: expected {message}, got {result.stderr.decode()}"
                )
            if result.returncode:
                raise ValueError(f"{key} {mode}: {result.stderr.decode()}")
            compare(
                {f"public/generated/{path}": data for path, data in reference.items()},
                actual,
            )
    return "invalid" if validator else "collision" if collision else "match"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("host", "smithplates", "checkout"):
        parser.add_argument(f"--{option}", required=True, type=Path)
    args = parser.parse_args()
    root = args.checkout.resolve(strict=True)
    # The Rust host accepts the two HttpResponseCodeSemantics cases at this pin.
    invalid = {}
    for line in (root / "scripts/rust-java/invalid.txt").read_text().splitlines():
        key, validator = line.split()
        if validator != "HttpResponseCodeSemantics":
            invalid[key] = validator
    totals = Counter()
    for path in sorted((root / "templates").glob("*/tests/*/smithy")):
        key = f"{path.parents[2].name}/{path.parent.name}"
        status = check(
            args.host.resolve(), args.smithplates.resolve(), root, key, invalid.get(key)
        )
        print(status, key)
        totals[status] += 1
    print(dict(totals))
    if totals != {"match": 31, "invalid": 23, "collision": 1}:
        raise ValueError("Unexpected fixture coverage")


if __name__ == "__main__":
    main()
