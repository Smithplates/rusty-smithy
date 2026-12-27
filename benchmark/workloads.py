"""Shared fixtures, commands and artifact checks for paired CLI builds."""

import json
import os
import subprocess
from hashlib import sha256
from pathlib import Path

from dependencies import HERE
from rust_check import check_rust

CLIENT = "typescript-client-codegen"
SMITHPLATES = {
    "smithplates-python": ("python", "httpx"),
    "smithplates-rust": ("rust", "reqwest"),
    "smithplates-typescript": ("typescript", "fetch"),
}
CASES = ("model", "types", "types-ts", "openapi", CLIENT)
SMITHPLATES_CASES = ("model", *SMITHPLATES)
NATIVE_PLUGIN_HOST = "rusty-smithy-native-plugin"
SIZES = {"small": 1, "multi": 8, "large": 128}
SERVICE = "benchmark.example#Catalog"
GENERATOR = HERE.parent / "target/release/smithy-benchmark-types"
JAVA_MAIN = "software.amazon.smithy.cli.SmithyCli"


def fixtures(size, *, smithplates=False):
    return catalog_files(SIZES[size], smithplates=smithplates)


def catalog_files(count, *, smithplates=False):
    """Keep the seed operation and clone it into distinct files, routes and types."""
    seed = (HERE / "models/catalog.smithy").read_text()
    if smithplates:
        # The Java trait provider materializes this default in the model AST.
        seed = seed.replace(
            "@restJson1",
            '@smithplates.codegen.http#httpService(serialization: "json")\n@restJson1',
        )
        seed = seed.replace("@http(method:", '@tags(["items"])\n@http(method:')
    header, operation = seed.split("@readonly\n")
    files = {}
    names = ["GetItem"]
    for i in range(1, count):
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
    if "smithplates-http-ir" in jars:
        settings["imports"].append(str(jars["smithplates-http-ir"]))
    if case in SMITHPLATES:
        language, library = SMITHPLATES[case]
        client = {"httpLibrary": library}
        if language != "typescript":
            client["mode"] = "async"
        http = {
            "rootNamespace": "catalog" if language == "rust" else "generated",
            "client": client,
            "outputs": [
                {
                    "sourceOutputDir": "src/generated",
                    "testOutputDir": "tests",
                    "services": [SERVICE],
                }
            ],
        }
        settings["plugins"] = {f"smithplates::{case}": {language: {"http": http}}}
    elif case in ("types", "types-ts"):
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


def commands(
    case, jars, rust_cli, native_cli, jvms, bridge_classes=None, *, native_plugin=False
):
    # Both JVMs run the same main class and providers as the linked image.
    cp = os.pathsep.join(map(str, jars.values()))
    args = ["--projection", "source", "--plugin", case, "--output", "out"]
    java_args = ["build", "--quiet", *args]
    rust = [str(rust_cli), "build", *args]
    if case in ("openapi", CLIENT) or case in SMITHPLATES:
        rust.extend(["--classpath", cp])
        if bridge_classes is not None:
            rust.extend(["--bridge-classes", str(bridge_classes)])
    hosts = {
        host: [str(java), "-cp", cp, JAVA_MAIN, *java_args]
        for host, java in jvms.items()
    }
    hosts["smithy-graalvm-native"] = [str(native_cli), *java_args]
    hosts["rusty-smithy"] = rust
    if native_plugin and case in SMITHPLATES:
        hosts[NATIVE_PLUGIN_HOST] = [str(rust_cli), "build", *args]
    return hosts


def tree(root):
    return {
        file.relative_to(root).as_posix(): file.read_bytes()
        for file in root.rglob("*")
        if file.is_file()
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
    if case != CLIENT and case not in SMITHPLATES:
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
    routes = {}
    for i in range(count):
        suffix = f"{i:03}" if i else ""
        routes[f"/items{suffix}/{{id}}"] = f"GetItem{suffix}"
    if case == "model":
        verify_model_document(data, routes)
    else:
        verify_openapi_document(data, routes)


def verify_model_document(data, routes):
    shapes = data["shapes"]
    service = shapes.get(SERVICE, {})
    operations = service.get("operations", [])
    namespace = SERVICE.split("#")[0]
    expected = {f"{namespace}#{name}": route for route, name in routes.items()}
    if (
        service.get("type") != "service"
        or "aws.protocols#restJson1" not in service.get("traits", {})
        or len(operations) != len(expected)
        or {ref.get("target") for ref in operations} != expected.keys()
    ):
        raise ValueError("Wrong service or operation count/references")
    for shape_id, route in expected.items():
        operation = shapes.get(shape_id, {})
        if operation.get("type") != "operation" or operation.get("traits", {}).get(
            "smithy.api#http"
        ) != {"method": "GET", "uri": route, "code": 200}:
            raise ValueError(f"Incorrect model operation: {shape_id}")
        for direction in ("input", "output"):
            target = f"{shape_id}{direction.title()}"
            if (
                operation.get(direction) != {"target": target}
                or shapes.get(target, {}).get("type") != "structure"
            ):
                raise ValueError(f"Incorrect model {direction}: {shape_id}")
        member = shapes[f"{shape_id}Input"].get("members", {}).get("id", {})
        if member.get("target") != "smithy.api#String" or not {
            "smithy.api#httpLabel",
            "smithy.api#required",
        }.issubset(member.get("traits", {})):
            raise ValueError(f"Incorrect model input label: {shape_id}Input.id")
        if shapes[f"{shape_id}Output"].get("members") != {
            "name": {
                "target": "smithy.api#String",
                "traits": {"smithy.api#required": {}},
            },
            "note": {"target": "smithy.api#String"},
        }:
            raise ValueError(f"Incorrect model response: {shape_id}Output")


def verify_openapi_document(data, routes):
    paths = data["paths"]
    if paths.keys() != routes.keys():
        raise ValueError("Incorrect OpenAPI routes")
    schemas = data.get("components", {}).get("schemas", {})
    for route, name in routes.items():
        path = paths[route]
        if path.keys() != {"get"} or path["get"].get("operationId") != name:
            raise ValueError(f"Incorrect OpenAPI operation: {route}")
        operation = path["get"]
        if not any(
            parameter.get("name") == "id"
            and parameter.get("in") == "path"
            and parameter.get("required") is True
            and parameter.get("schema", {}).get("type") == "string"
            for parameter in operation.get("parameters", [])
        ):
            raise ValueError(f"Incorrect OpenAPI path parameter: {route}")
        schema_name = f"{name}ResponseContent"
        try:
            content = operation["responses"]["200"]["content"]
            response = content["application/json"]["schema"]
        except KeyError as error:
            raise ValueError(f"Missing OpenAPI response schema: {route}") from error
        schema = schemas.get(schema_name, {})
        if (
            response.get("$ref") != f"#/components/schemas/{schema_name}"
            or schema.get("type") != "object"
            or schema.get("required") != ["name"]
            or schema.get("properties")
            != {"name": {"type": "string"}, "note": {"type": "string"}}
        ):
            raise ValueError(f"Incorrect OpenAPI response schema: {route}")


def verify_response(language, files, suffix):
    """Require the pinned template's declarations inside the named response."""
    base = "src/generated/benchmark/example"
    name = f"GetItem{suffix}Output"
    if language == "python":
        path = f"{base}/get_item{suffix}_output.py"
        declaration = (
            f"class {name}(BaseModel):\n"
            "    name: str = Field(...)\n"
            "    note: str | None = Field(default=None)\n"
        )
    elif language == "rust":
        path = "src/generated/catalog/models.rs"
        declaration = (
            f"pub struct {name} {{\n"
            '    #[serde(rename = "name")]\n'
            "    pub name: String,\n"
            '    #[serde(rename = "note", default, skip_serializing_if = "Option::is_none")]\n'
            "    pub note: Option<String>,\n}"
        )
    else:
        path = f"{base}/getItem{suffix}Output.ts"
        declaration = (
            f"export interface {name} {{\n  name: string;\n  note?: string | null;\n}}"
        )
    if ("\n" + declaration).encode() not in files.get(path, b""):
        raise ValueError(f"Incorrect {language} response: {name}")


def verify_smithplates(case, files, directory, count):
    """Check the generated API and each operation's method, label and route."""
    language, _ = SMITHPLATES[case]
    base = "src/generated/benchmark/example"
    if language == "python":
        client = f"{base}/catalog/client/items_client.py"
        method = "async def get_item"
        request = (
            "\n        _encoded_id_ = _encode_path_label(id_)\n"
            '        request_url = f"{self._base_url}/items@N@/{_encoded_id_}"\n'
            "        response = await self._client.request(\n"
            '            "GET",\n            request_url,\n'
        )
    elif language == "rust":
        client = "src/generated/catalog/client.rs"
        method = "pub async fn get_item"
        request = (
            "\n        let spec = runtime::RequestSpec {\n"
            '            method: "GET",\n'
            '            path: "/items@N@/{id}",\n'
            '            bindings: &[\n                runtime::Binding::Label("id", "id"),\n'
        )
    else:
        client = f"{base}/catalog/clients/itemsClient.ts"
        method = "async getItem"
        request = (
            "\n    const requestUrl = `${this.baseUrl}/items@N@/${encodeRfc3986(String(id))}`"
            ' + (queryString ? "?" + queryString : "");\n'
            "    const response = await this.fetchFn(\n"
            '      requestUrl,\n      {\n        method: "GET",\n'
        )
    bodies = files[client].decode().split(method)[1:]
    if len(bodies) != count:
        raise ValueError(f"Wrong number of {language} client methods")
    for i, body in enumerate(bodies):
        suffix = f"{i:03}" if i else ""
        if (
            not body.startswith(f"{suffix}(")
            or request.replace("@N@", suffix) not in body
            or f"GetItem{suffix}Output" not in body
        ):
            raise ValueError(f"Incorrect {language} binding for GetItem{suffix}")
        verify_response(language, files, suffix)
    if language == "python":
        for name, source in files.items():
            compile(source, name, "exec")
    elif language == "rust":
        check_rust(directory)
    else:
        subprocess.run(
            [
                HERE / "node_modules/.bin/tsc",
                "--noEmit",
                "--strict",
                "--target",
                "ES2022",
                "--module",
                "commonjs",
                "--baseUrl",
                "src",
                *sorted(files),
            ],
            cwd=directory,
            check=True,
            timeout=120,
        )


def verify(case, files, directory, count):
    """Check the reference independently of cross-host equality, outside timing."""
    if case in ("model", "openapi"):
        verify_document(case, json.loads(next(iter(files.values()))), count)
        return
    if case in SMITHPLATES:
        verify_smithplates(case, files, directory, count)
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
