"""Check linked, stdin and optional registered generation against Smithplates fixtures."""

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

from registered import Registered
from smoke import compare
from workloads import tree


# The pinned generator emits these warnings for successful fixtures.
FIXTURE_WARNINGS = {
    "python/http-fastapi-httpx-payloads-api": (
        b"HTTP operation 'Store' on service 'example#TransferApi' (input example#StoreInput)"
        b" declares route input members out of order: [quote, str, urlencode]; expected"
        b" headers, then URI path labels in URI order, then queries: [str, quote, urlencode]\n"
    ),
    "rust/http-json-client-api": (
        b"@httpProblem on error structure 'example#NotFound' in service 'example#Catalog'"
        b" uses type 'urn:problem:not-found'; prefer an HTTPS URL to human-readable"
        b" documentation (RFC 9457 recommends a URI reference identifying the problem type)\n"
    ),
}
VARIANT_WARNINGS = {
    "python/http-fastapi-httpx-combined-api": (
        b"HTTP operation 'CreateShelfItem' on service 'example#WarehouseApi' (input"
        b" example#CreateShelfItemInput) declares route input members out of order:"
        b" [idempotencyKey, limit, tags, warehouseId, shelfId]; expected headers, then URI"
        b" path labels in URI order, then queries: [idempotencyKey, warehouseId, shelfId,"
        b" limit, tags]\n"
    ),
}


def generate(command, root, work, model=None):
    return subprocess.run(
        command,
        cwd=root,
        input=model,
        capture_output=True,
        env={"PATH": "", "TMPDIR": str(work)},
        check=False,
    )


def builds(host, binary, root, model, options, registered=None):
    with TemporaryDirectory() as temp:
        work = Path(temp).resolve()
        settings = work / "settings.json"
        settings.write_text(json.dumps(options))
        modes = {
            "smithplates": options,
            "run": {"command": [str(binary), "--settings", str(settings)]},
        }
        build = work / "smithy-build.json"

        def configuration(mode, settings, output):
            return {
                "version": "1.0",
                "sources": [str(model)],
                "outputDirectory": str(output),
                "projections": {
                    "public": {"plugins": {f"{mode}::generated": settings}}
                },
            }

        for mode, config in modes.items():
            output = work / mode
            build.write_text(json.dumps(configuration(mode, config, output)))
            yield mode, generate([host, build], root, work), output
        if registered is not None:

            def run(action, command):
                result = generate(command, root, work)
                if result.returncode or (
                    action == "fetch" and (result.stdout or result.stderr)
                ):
                    raise ValueError(
                        f"Unexpected fixture {action} (exit {result.returncode}): "
                        f"{result.stdout!r} {result.stderr!r}"
                    )
                return result

            output = work / "registered"
            config = configuration("smithplates", options, output)
            command, notices = registered.prepare(
                build, config, "generated", runner=run
            )
            result = generate(command, root, work)
            if not result.stderr.startswith(notices):
                raise ValueError(f"Unexpected registered execution: {result.stderr!r}")
            result.stderr = result.stderr.removeprefix(notices)
            yield "registered", result, output


def use_sources(options, language, sources):
    if sources is None or language not in ("python", "typescript", "rust"):
        return False
    options[language].update(
        enableExternalTemplates=True, templateSourcesDirectory=str(sources)
    )
    return True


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


def check_success_diagnostics(case, mode, result, warning):
    plugin = b"projection public: plugin smithplates::generated: "
    executable = b"smithplates: warning: "
    prefix = {
        "reference": executable,
        "smithplates": plugin,
        "run": executable,
        "registered": plugin + executable,
    }[mode]
    expected = prefix + warning if warning else b""
    if result.stdout != b"" or result.stderr != expected:
        raise ValueError(
            f"{case} {mode}: unexpected success diagnostics: "
            f"stdout={result.stdout!r} stderr={result.stderr!r}; expected stderr={expected!r}"
        )


def check(host, binary, root, key, validator, sources=None, registered=None):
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
    warning = FIXTURE_WARNINGS.get(key, b"")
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
        elif failures is None:
            check_success_diagnostics(key, "reference", result, warning)

        options = json.loads(settings.read_bytes())
        if use_sources(options, language, sources):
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
        for mode, result, output in builds(
            host, binary, root, model, options, registered
        ):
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
            check_success_diagnostics(key, mode, result, warning)
            compare(
                {f"public/generated/{path}": data for path, data in reference.items()},
                actual,
            )
    return "invalid" if validator else "collision" if collision else "match"


def matching_outputs(runs, reference=None, *, case="probe", warning=b""):
    for mode, result, output in runs:
        files = tree(output)
        if result.returncode or not files:
            raise ValueError(f"{mode} generation failed: {result.stderr.decode()}")
        check_success_diagnostics(case, mode, result, warning)
        if reference is None:
            reference = files
        else:
            compare(reference, files)
        yield output, files


def check_variants(report, invalid, host, binary, root, sources, registered):
    cases = {
        p.parent.relative_to(report).as_posix()
        for p in report.glob("*/*/variant.smithy")
    }
    if cases != invalid.keys():
        raise ValueError(
            f"Unexpected Java variant set: {sorted(cases ^ invalid.keys())}"
        )
    count = 0
    for key in sorted(cases):
        case = report / key
        settings = json.loads((case / "settings.json").read_bytes())
        use_sources(settings, key.split("/")[0], sources)
        expected = tree(case / "build/source/generated")
        if not expected:
            raise ValueError(f"Missing Java output for {key}")
        runs = builds(host, binary, root, case / "variant.smithy", settings, registered)
        reference = {f"public/generated/{p}": data for p, data in expected.items()}
        for output, files in matching_outputs(
            runs, reference, case=key, warning=VARIANT_WARNINGS.get(key, b"")
        ):
            print("validated", key, output.name, len(files))
        count += len(expected)
    print(f"Java variants: {len(cases)} matched, {count} files")


def check_queries(host, binary, root, sources, registered=None):
    tests = root / "rust/generator/tests"
    model = tests / "query_timestamps.smithy"
    settings = root / "rust/target/fixtures/python/http-httpx2-client-api/settings.json"
    options = json.loads(settings.read_bytes())
    use_sources(options, "python", sources)
    for library in ("httpx", "httpx2"):
        options["python"]["http"]["client"]["httpLibrary"] = library
        runs = builds(host, binary, root, model, options, registered)
        for output, _ in matching_outputs(runs, case=f"queries {library}"):
            src = output / "public/generated/src"
            subprocess.run(
                [sys.executable, "-B", tests / "query_timestamps.py", library],
                cwd=src,
                env={"PATH": "", "PYTHONPATH": str(src), "PYTHONOPTIMIZE": "0"},
                check=True,
            )
        print("sync and async queries", library)


def check_edits(host, binary, root, sources, registered=None):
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
            marker = f"{comment} {token_hex(16)} "
            if language == "rust":
                expression, value = "{{ rust.quote(service) }}", '"example#WidgetApi"'
            else:
                expression, value = "{{ class }}", "WidgetOutput"
            expected = (marker + value).encode()
            with (pages / page).open("a") as file:
                file.write(f"\n{marker}{expression}\n")
            runs = builds(host, binary, root, public, options, registered)
            for output, files in matching_outputs(runs, case=f"edited {page}"):
                if not any(expected in data.splitlines() for data in files.values()):
                    raise ValueError(f"{output.name} ignored {page}")

            protected = root / "templates" / language / "tests" / name / "smithy"
            for mode, result, output in builds(
                host, binary, root, protected, options, registered
            ):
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
        "--java-variants",
        type=Path,
        metavar="REPORT",
        help="Compare the validated counterparts from Smithplates smoke.py --variants",
    )
    parser.add_argument(
        "--registered",
        nargs=2,
        type=Path,
        metavar=("CLI", "CACHE"),
        help="Also test an installed CLI and trusted disposable fixture cache offline",
    )
    parser.add_argument(
        "--check-queries",
        action="store_true",
        help="Execute generated clients and the checkout's Python timestamp tests",
    )
    args = parser.parse_args()
    root = args.checkout.resolve(strict=True)
    host = args.host.resolve(strict=True)
    binary = args.smithplates.resolve(strict=True)
    registered = (
        Registered.from_checkout(*args.registered, binary, root)
        if args.registered
        else None
    )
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
        status = check(host, binary, root, key, invalid.get(key), sources, registered)
        print(status, key)
        totals[status] += 1
    print(dict(totals))
    if totals != {"match": 32, "invalid": 25, "collision": 1}:
        raise ValueError("Unexpected fixture coverage")
    if args.java_variants:
        check_variants(
            args.java_variants.resolve(strict=True),
            invalid,
            host,
            binary,
            root,
            sources,
            registered,
        )
    if args.check_queries:
        check_queries(host, binary, root, sources, registered)
    if sources is not None:
        check_edits(host, binary, root, sources, registered)


if __name__ == "__main__":
    main()
