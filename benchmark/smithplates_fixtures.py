"""Check both Rust host modes against preassembled Smithplates fixtures."""

import argparse
import json
import re
import shutil
import subprocess
import sys
import tomllib
from collections import Counter
from pathlib import Path
from secrets import token_hex
from tempfile import TemporaryDirectory

from smoke import compare
from workloads import tree


def generate(command, root, work, model=None):
    return subprocess.run(
        command,
        cwd=root,
        input=model,
        capture_output=True,
        env={"PATH": "", "TMPDIR": str(work)},
        check=False,
    )


def builds(host, binary, root, model, options):
    with TemporaryDirectory() as temp:
        work = Path(temp).resolve()
        settings = work / "settings.json"
        settings.write_text(json.dumps(options))
        modes = {
            "smithplates": options,
            "run": {"command": [str(binary), "--settings", str(settings)]},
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
            yield mode, generate([host, build], root, work), output


def use_sources(options, language, sources):
    if sources is not None:
        options[language].update(
            enableExternalTemplates=True, templateSourcesDirectory=str(sources)
        )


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

        def replay(config, output):
            command = [binary, "--settings", config, "--output", work / output]
            return generate(command, root, work, projected)

        result = replay(settings, "reference")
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
        if sources is not None:
            use_sources(options, language, sources)
            settings = work / "runtime.json"
            settings.write_text(json.dumps(options))
            runtime = replay(settings, "runtime")
            if (runtime.returncode, runtime.stdout, runtime.stderr) != (
                result.returncode,
                result.stdout,
                result.stderr,
            ):
                raise ValueError(
                    f"{key}: runtime diagnostics differ: {runtime.stderr!r}"
                )
            compare(reference, tree(work / "runtime"))
        for mode, result, output in builds(host, binary, root, model, options):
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


def matching_outputs(runs):
    reference = None
    for mode, result, output in runs:
        files = tree(output)
        if result.returncode or not files:
            raise ValueError(f"{mode} generation failed: {result.stderr.decode()}")
        if reference is None:
            reference = files
        else:
            compare(reference, files)
        yield output, files


def check_queries(host, binary, root, sources):
    tests = root / "rust/generator/tests"
    model = tests / "query_timestamps.smithy"
    settings = root / "rust/target/fixtures/python/http-httpx2-client-api/settings.json"
    options = json.loads(settings.read_bytes())
    use_sources(options, "python", sources)
    for library in ("httpx", "httpx2"):
        options["python"]["http"]["client"]["httpLibrary"] = library
        runs = builds(host, binary, root, model, options)
        for output, _ in matching_outputs(runs):
            src = output / "public/generated/src"
            subprocess.run(
                [sys.executable, "-B", tests / "query_timestamps.py", library],
                cwd=src,
                env={"PATH": "", "PYTHONPATH": str(src), "PYTHONOPTIMIZE": "0"},
                check=True,
            )
        print("sync and async queries", library)


def check_edits(host, binary, root, sources):
    public = root / "templates/python/tests/http-httpx2-client-api/smithy"
    probes = [
        ("python", "http-httpx2-auth-client-api", "py_models/structure.py"),
        ("typescript", "http-fetch-auth-client-api", "ts_models/structure.ts"),
        ("rust", "http-json-client-api", "reqwest/client.rs.askama"),
    ]
    with TemporaryDirectory() as temp:
        pages = shutil.copytree(sources, Path(temp).resolve() / "pages")
        for language, name, page in probes:
            settings = root / "rust/target/fixtures" / language / name / "settings.json"
            options = json.loads(settings.read_bytes())
            use_sources(options, language, pages)
            comment = "#" if language == "python" else "//"
            subject = "client" if language == "rust" else "{{ class }}"
            edit = f"{comment} {token_hex(16)} {subject}"
            expected = edit.replace("{{ class }}", "WidgetOutput").encode()
            with (pages / page).open("a") as file:
                file.write(f"\n{edit}\n")
            runs = builds(host, binary, root, public, options)
            for output, files in matching_outputs(runs):
                if not any(expected in data.splitlines() for data in files.values()):
                    raise ValueError(f"{output.name} ignored {page}")

            protected = root / "templates" / language / "tests" / name / "smithy"
            for mode, result, output in builds(host, binary, root, protected, options):
                error = result.stderr.decode()
                if (
                    not result.returncode
                    or page not in error
                    or "unmodified bundled HTTP" not in error
                    or tree(output)
                ):
                    raise ValueError(f"{mode} expected rejection of {page}: {error}")
            print("edited and protected", language, page)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("host", "smithplates", "checkout"):
        parser.add_argument(f"--{option}", required=True, type=Path)
    parser.add_argument("--template-sources", type=Path)
    parser.add_argument(
        "--check-queries",
        action="store_true",
        help="Execute generated clients and the checkout's Python timestamp tests",
    )
    args = parser.parse_args()
    root = args.checkout.resolve(strict=True)
    host = args.host.resolve(strict=True)
    binary = args.smithplates.resolve(strict=True)
    sources = (
        args.template_sources.resolve(strict=True) if args.template_sources else None
    )
    manifest = (
        Path(__file__).resolve().parents[1]
        / "crates/rusty-smithy-smithplates/Cargo.toml"
    )
    dependencies = tomllib.loads(manifest.read_text())["dependencies"]
    revision = (root / "rust/target/fixtures/revision").read_text().strip()
    for package in ("smithplates", "smithplates-traits"):
        if dependencies[package]["rev"] != revision:
            raise ValueError(
                f"{package} pin differs from projected fixtures {revision}"
            )
    invalid = {}
    for line in (root / "scripts/rust-java/invalid.txt").read_text().splitlines():
        key, validator = line.split()
        invalid[key] = validator
    totals = Counter()
    for path in sorted((root / "templates").glob("*/tests/*/smithy")):
        key = f"{path.parents[2].name}/{path.parent.name}"
        status = check(host, binary, root, key, invalid.get(key), sources)
        print(status, key)
        totals[status] += 1
    print(dict(totals))
    if totals != {"match": 29, "invalid": 25, "collision": 1}:
        raise ValueError("Unexpected fixture coverage")
    if args.check_queries:
        check_queries(host, binary, root, sources)
    if sources is not None:
        check_edits(host, binary, root, sources)


if __name__ == "__main__":
    main()
