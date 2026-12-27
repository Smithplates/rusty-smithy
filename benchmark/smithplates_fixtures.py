"""Check both Rust host modes against preassembled Smithplates fixtures."""

import argparse
import json
import re
import subprocess
from collections import Counter
from pathlib import Path
from tempfile import TemporaryDirectory

from smoke import compare
from workloads import tree


def expected_failures(name, validator, model):
    if validator == "Target":
        # The projected fixture retains every rejected scalar or union relationship.
        shapes = json.loads(model)["shapes"]
        failures = Counter()
        for shape in shapes.values():
            if shape["type"] != "operation":
                continue
            for role in ("input", "output"):
                if role not in shape:
                    continue
                target = shape[role]["target"]
                if target in ("smithy.api#String", "smithy.api#Boolean") or (
                    shapes.get(target, {}).get("type") == "union"
                ):
                    failures[f"ERROR: invalid operation {role} target {target}"] += 1
        return failures
    if validator == "HttpResponseCodeSemantics":
        operation = {
            "http-fastapi-output-bindings-api": "GetAssetContent",
            "http-fastapi-resource-custom-operations-api": "GetProjectAssetContent",
        }[name]
        message = (
            f"DANGER: {validator} on example#{operation}: "
            "Expected an `http` code in the 2xx range, but found 302"
        )
    elif validator == "TraitTarget":
        trait, target = {
            "http-fastapi-httpx-combined-api": ("uniqueItems", "Packages"),
            "http-httpx-mixed-input-bindings-api": (
                "timestampFormat",
                "AssignShelfSkuInput$windows",
            ),
        }[name]
        message = (
            f"ERROR: trait smithy.api#{trait} cannot be applied to example#{target};"
        )
    elif validator is None:
        message = "Duplicate resolved output path"
    else:
        raise ValueError(f"Unknown validator {validator}")
    return Counter([message])


def matches_failures(stderr, validator, failures):
    blocking = stderr.count(": ERROR: ") + stderr.count(": DANGER: ")
    if not failures or (validator and blocking != failures.total()):
        return False
    if validator == "Target":
        # The host quotes its error string and escapes embedded newlines.
        targets = re.findall(
            r': (ERROR: invalid operation (?:input|output) target [^\s"\\]+)'
            r'(?= \(related: |\\n|"?$)',
            stderr,
            re.MULTILINE,
        )
        return Counter(targets) == failures
    return all(stderr.count(msg) == count for msg, count in failures.items())


def check(host, binary, root, key, validator, sources=None):
    language, name = key.split("/")
    fixture = root / "rust/target/fixtures" / key
    settings = fixture / "settings.json"
    model = root / "templates" / language / "tests" / name / "smithy"
    collision = name == "http-additional-templates-path-collision"
    projected = (fixture / "model.json").read_bytes()
    failures = (
        expected_failures(name, validator, projected)
        if validator or collision
        else None
    )
    with TemporaryDirectory() as temp:
        work = Path(temp).resolve()
        command = [str(binary), "--settings", str(settings)]
        result = subprocess.run(
            [*command, "--output", work / "reference"],
            cwd=root,
            input=projected,
            capture_output=True,
            check=False,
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

        options = json.loads(settings.read_bytes())
        if sources is not None and language == "python":
            options["python"].update(
                enableExternalTemplates=True, templateSourcesDirectory=str(sources)
            )
            settings = work / "runtime.json"
            settings.write_text(json.dumps(options))
            command = [str(binary), "--settings", str(settings)]
            runtime = subprocess.run(
                [*command, "--output", work / "runtime"],
                cwd=root,
                input=projected,
                capture_output=True,
                check=False,
            )
            if (runtime.returncode, runtime.stdout, runtime.stderr) != (
                result.returncode,
                result.stdout,
                result.stderr,
            ):
                raise ValueError(
                    f"{key}: runtime diagnostics differ: {runtime.stderr!r}"
                )
            compare(reference, tree(work / "runtime"))
        modes = {
            "smithplates": options,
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
            result = subprocess.run(
                [host, build], cwd=root, capture_output=True, check=False
            )
            actual = tree(output)
            if failures is not None:
                stderr = result.stderr.decode()
                if (
                    result.returncode
                    and matches_failures(stderr, validator, failures)
                    and not actual
                ):
                    continue
                raise ValueError(
                    f"{key} {mode}: expected {failures} without output, got {stderr}"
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
    parser.add_argument("--template-sources", type=Path)
    args = parser.parse_args()
    root = args.checkout.resolve(strict=True)
    invalid = {}
    for line in (root / "scripts/rust-java/invalid.txt").read_text().splitlines():
        key, validator = line.split()
        invalid[key] = validator
    totals = Counter()
    for path in sorted((root / "templates").glob("*/tests/*/smithy")):
        key = f"{path.parents[2].name}/{path.parent.name}"
        status = check(
            args.host.resolve(),
            args.smithplates.resolve(),
            root,
            key,
            invalid.get(key),
            args.template_sources.resolve(strict=True)
            if args.template_sources
            else None,
        )
        print(status, key)
        totals[status] += 1
    print(dict(totals))
    if totals != {"match": 29, "invalid": 25, "collision": 1}:
        raise ValueError("Unexpected fixture coverage")


if __name__ == "__main__":
    main()
