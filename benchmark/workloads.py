"""Shared fixtures, commands and artifact checks for paired CLI builds."""

import json
import os
import subprocess
from hashlib import sha256
from pathlib import Path

from dependencies import HERE

CLIENT = "typescript-client-codegen"
CASES = ("model", "types", "types-ts", "openapi", CLIENT)
SIZES = {"small": 1, "multi": 8, "large": 128}
SERVICE = "benchmark.example#Catalog"
GENERATOR = HERE.parent / "target/release/smithy-benchmark-types"
JAVA_MAIN = "software.amazon.smithy.cli.SmithyCli"


def fixtures(size):
    """Keep the seed operation and clone it into distinct files, routes and types."""
    seed = (HERE / "models/catalog.smithy").read_text()
    header, operation = seed.split("@readonly\n")
    files = {}
    names = ["GetItem"]
    for i in range(1, SIZES[size]):
        name = f"GetItem{i:03}"
        names.append(name)
        body = operation.replace("GetItem", name).replace("/items/", f"/items{i:03}/")
        files[f"{name}.smithy"] = (
            '$version: "2.0"\nnamespace benchmark.example\n\n@readonly\n' + body
        )
    files["catalog.smithy"] = header.replace("[GetItem]", f"[{', '.join(names)}]") + (
        "@readonly\n" + operation
    )
    return files


def config(case, jars):
    settings = {
        "version": "1.0",
        "sources": ["model"],
        "imports": [str(jars["smithy-aws-traits"])],
    }
    if case in ("types", "types-ts"):
        language = "rust" if case == "types" else "typescript"
        settings["plugins"] = {f"run::{case}": {"command": [str(GENERATOR), language]}}
    elif case in ("openapi", CLIENT):
        plugin = {"service": SERVICE}
        if case == CLIENT:
            plugin.update(package="@benchmark/catalog", packageVersion="1.0.0")
        settings["plugins"] = {case: plugin}
    elif case != "model":
        raise ValueError(f"Unknown workload: {case}")
    return settings


def commands(case, jars, rust_cli, native_cli, bridge_classes=None):
    # Match the official JVM CLI's classpath to the linked Native Image.
    cp = os.pathsep.join(map(str, jars.values()))
    args = ["--projection", "source", "--plugin", case, "--output", "out"]
    java_args = ["build", "--quiet", *args]
    rust = [str(rust_cli), "build", *args]
    if case in ("openapi", CLIENT):
        rust.extend(["--classpath", cp])
        if bridge_classes is not None:
            rust.extend(["--bridge-classes", str(bridge_classes)])
    return {
        "smithy-jvm": ["java", "-cp", cp, JAVA_MAIN, *java_args],
        "smithy-graalvm-native": [str(native_cli), *java_args],
        "rusty-smithy": rust,
    }


def digest(files):
    entries = [(name, sha256(data).hexdigest()) for name, data in sorted(files.items())]
    return sha256(json.dumps(entries).encode()).hexdigest()


def unique_object(entries):
    obj = {}
    for key, value in entries:
        if key in obj:
            raise ValueError(f"Duplicate JSON key: {key}")
        obj[key] = value
    return obj


def canonical(data):
    return json.dumps(
        json.loads(data, object_pairs_hook=unique_object),
        sort_keys=True,
        separators=(",", ":"),
        allow_nan=False,
    ).encode()


def artifacts(output, case, stdin_digest=None):
    """Check the entire output tree, including files untracked by run manifests."""
    prefix = Path("source") / case
    files = {}
    if output.is_symlink():
        raise ValueError("Symlink output root")
    for path in output.rglob("*"):
        if path.is_symlink():
            raise ValueError(f"Symlink in output: {path}")
        if path.is_dir():
            continue
        name = path.relative_to(output / prefix).as_posix()
        if not path.is_file() or not path.stat().st_size:
            raise ValueError(f"Invalid or empty artifact: {path}")
        files[name] = path.read_bytes()
    if not files:
        raise ValueError(f"No output for {case}")
    if stdin_digest is not None:
        captured = canonical(files.pop("stdin.json"))
        if digest({"model.json": captured}) != stdin_digest:
            raise ValueError(f"{case} stdin differs from the verified projection")
    if case != CLIENT:
        expected = {
            "model": "model.json",
            "openapi": "Catalog.openapi.json",
            "types": "types.rs",
            "types-ts": "types.ts",
        }[case]
        if set(files) != {expected}:
            raise ValueError(f"Expected only {expected}, got {sorted(files)}")
        if case in ("model", "openapi"):
            files[expected] = canonical(files[expected])
    return files


def verify_document(case, data, count):
    if case == "model":
        service = data["shapes"][SERVICE]
        if (
            len(service["operations"]) != count
            or "aws.protocols#restJson1" not in service["traits"]
        ):
            raise ValueError("Wrong service or operation count")
        return
    paths = data["paths"]
    operation = paths["/items/{id}"]["get"]
    response = operation["responses"]["200"]["content"]["application/json"]["schema"]
    schema = data["components"]["schemas"]["GetItemResponseContent"]
    if (
        len(paths) != count
        or operation["operationId"] != "GetItem"
        or response["$ref"] != "#/components/schemas/GetItemResponseContent"
        or schema["required"] != ["name"]
        or schema["properties"]
        != {"name": {"type": "string"}, "note": {"type": "string"}}
    ):
        raise ValueError("Incorrect OpenAPI operation or response schema")


def verify(case, files, directory, count):
    """Check the reference independently of cross-host equality, outside timing."""
    if case in ("model", "openapi"):
        verify_document(case, json.loads(next(iter(files.values()))), count)
        return
    if case == CLIENT:
        if (
            len([p for p in files if p.endswith("Command.ts")]) != count
            or b"export class GetItemCommand"
            not in files["src/commands/GetItemCommand.ts"]
            or b"export class CatalogClient" not in files["src/CatalogClient.ts"]
        ):
            raise ValueError("Missing client or commands")
    else:
        source = next(iter(files.values()))
        rust = case == "types"
        fields = (
            (b"id: String", b"name: String", b"note: Option<String>")
            if rust
            else (b"id: string", b"name: string", b"note?: string")
        )
        if any(source.count(field) != count for field in fields):
            raise ValueError(f"Incorrect {case} field types or count")
    if case == "types":
        command = [
            "rustc",
            "--edition=2024",
            "--crate-type=lib",
            "--emit=metadata",
            "types.rs",
            "--out-dir",
            "..",
        ]
    else:
        modules = HERE / "node_modules"
        command = [str(modules / ".bin/tsc"), "--noEmit", "--incremental", "false"]
        if case == CLIENT:
            # Keep node_modules out of the tree whose digest we compare.
            (directory.parent / "node_modules").symlink_to(
                modules, target_is_directory=True
            )
            command.extend(["--project", "tsconfig.json"])
        else:
            command.extend(["--strict", "types.ts"])
    subprocess.run(command, cwd=directory, check=True, timeout=120)
