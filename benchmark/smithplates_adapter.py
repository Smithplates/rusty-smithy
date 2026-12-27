"""Compare in-process and stdin Smithplates builds with the same Rust host."""

import argparse
import json
import re
from contextlib import contextmanager
from pathlib import Path
from secrets import token_hex
from statistics import median
from tempfile import TemporaryDirectory, TemporaryFile

from dependencies import HERE
from measure import measure
from native_image import checksum
from smoke import compare, memory_parent
from workloads import catalog_files, digest, tree, verify_smithplates

CATALOG = HERE.parent / "crates/rusty-smithy-smithplates/examples/catalog"
HTTP_OPERATIONS = 300
TABLES = 96
TEMPLATE_DIRS = (
    "fastapi",
    "httpx",
    "py_bindings",
    "py_models",
    "sql_models",
    "sql_repo",
    "sql_support",
)
PROBES = {
    "client": (
        "py_models/structure.py",
        "py_bindings/operation_bindings.py",
        "httpx/client_registry.txt",
    ),
    "storage": (
        "sql_models/protocol.py.askama",
        "sql_repo/method.py.askama",
        "sql_support/sqlite_transaction.py.askama",
    ),
}
CRUD = {
    "Insert": "id: Integer",
    "SelectOne": None,
    "Update": "updated: Boolean",
    "Delete": "deleted: Boolean",
}


def http_model(count):
    files = catalog_files(count, smithplates=True)
    # The Rust host imports Smithplates traits, without the Java AWS provider.
    catalog = files.pop("catalog.smithy").replace("use aws.protocols#restJson1", "")
    catalog = catalog.replace("@restJson1", "").replace(
        "[GetItem", "[ReadSecret, GetItem"
    )
    bodies = [text[text.index("@readonly") :] for text in files.values()]
    secret = """@readonly
@tags(["internal"])
@http(method: "GET", uri: "/secret", code: 200)
operation ReadSecret {}"""
    return "\n".join([catalog, *bodies, secret]).replace(
        "@httpLabel", "@httpLabel\n    @length(min: 1, max: 64)"
    )


def sql_model():
    yield '$version: "2.0"\nnamespace example'
    traits = """DerivedStruct sqlService sqlTable sqlPrimaryKey sqlAutoIncrement
        sqlForeignKey sqlColumnIndex sqlCreatedTimestamp sqlUpdatedTimestamp
        sqlDeriveInsert sqlDeriveSelectOne sqlDeriveUpdate sqlDeriveDelete"""
    for trait in traits.split():
        yield f"use smithplates.codegen.sql#{trait}"
    yield """@tags(["internal"])
@sqlTable(name: "secrets")
structure Secret { @required @sqlPrimaryKey id: Integer }"""
    for store in range(TABLES // 4):
        yield f'enum State{store} {{\n ACTIVE = "active"\n DISABLED = "disabled"\n}}'
        operations = []
        for i in range(store * 4, store * 4 + 4):
            parent = ""
            if i % 4:
                parent = f'@sqlForeignKey(references: "example#Entity{i - 1}") parent: Integer'
            yield f"""@sqlTable(name: "entity_{i}")
structure Entity{i} {{
    @sqlPrimaryKey @sqlAutoIncrement id: Integer
    @required label: String
    @sqlUpdatedTimestamp changed: Timestamp
    quantity: Integer
    starts: Timestamp
    state: State{store}
    @required enabled: Boolean
    description: String
    @sqlCreatedTimestamp recorded: Timestamp
    @sqlColumnIndex(index: 2) category: String
    {parent}
}}"""
            for kind, field in CRUD.items():
                name = f"{kind}Entity{i}"
                operations.append(name)
                output = f"Entity{i}"
                if field:
                    output = f"{name}Output"
                    yield f"structure {output} {{ @required {field} }}"
                yield f"""@sqlDerive{kind}(targetTable: "example#Entity{i}")
operation {name} {{
    input: DerivedStruct
    output: {output}
}}"""
        yield f"""@sqlService
service Store{store} {{
    version: "1"
    operations: [{", ".join(operations)}]
}}"""


def inputs_for(workload, operations=HTTP_OPERATIONS):
    build = (CATALOG / "smithy-build.json").read_bytes()
    if workload == "catalog":
        return {
            "model.smithy": (CATALOG / "model.smithy").read_bytes(),
            "smithy-build.json": build,
        }
    config = json.loads(build)
    plugins = config["projections"]["public"]["plugins"]
    files = {}
    if workload in ("http", "combined"):
        files["http.smithy"] = http_model(operations).encode()
        http = plugins["smithplates::client"]["python"]["http"]
        http["rootNamespace"] = "generated"
        http["outputs"][0]["sourceOutputDir"] = "src/generated"
        http["server"] = {"webFramework": "fastapi"}
    else:
        del plugins["smithplates::client"]
    if workload in ("sql", "combined"):
        files["sql.smithy"] = "\n".join(sql_model()).encode()
        sql = plugins["smithplates::storage"]["python"]["sql"]
        sql["postgres"] = {"enable": True, "migrationLocation": "db/postgres"}
    else:
        del plugins["smithplates::storage"]
    config["sources"] = list(files)
    files["smithy-build.json"] = json.dumps(config).encode()
    return files


def verify_http(files, operations=HTTP_OPERATIONS):
    verify_smithplates("smithplates-python", files, None, operations)
    base = "src/generated/benchmark/example"
    api = files.get(f"{base}/catalog/apis/items_api.py", b"").decode()
    routes = api.split("@router.get(")[1:]
    if len(routes) != operations or not files.get(
        f"{base}/catalog/model_validation.py"
    ):
        raise ValueError("Missing FastAPI routes or model validation")
    for i, route in enumerate(routes):
        suffix = f"{i:03}" if i else ""
        if (
            f'"/items{suffix}/{{id}}"' not in route
            or f"async def get_item{suffix}(" not in route
            or 'Path(alias="id", min_length=1, max_length=64)' not in route
            or not files.get(f"{base}/get_item{suffix}_input.py")
        ):
            raise ValueError(f"Incorrect FastAPI binding for GetItem{suffix}")


def verify_sql(files):
    for path, data in files.items():
        if path.endswith(".py"):
            compile(data, path, "exec")
    for dialect, driver, directory, identity in (
        ("sqlite", "aiosqlite", "db", "AUTOINCREMENT"),
        ("postgres", "psycopg", "db/postgres", "GENERATED ALWAYS AS IDENTITY"),
    ):
        ddl = files.get(f"{directory}/v1_initial_schema.sql", b"").decode()
        tables = re.findall(r"^CREATE TABLE (\w+)", ddl, re.MULTILINE)
        if ddl.count(identity) != TABLES or sorted(tables) != sorted(
            f"entity_{i}" for i in range(TABLES)
        ):
            raise ValueError(f"Wrong {dialect} tables")
        for store in range(TABLES // 4):
            path = f"src/example/{dialect}/store{store}_{driver}.py"
            code = files.get(path, b"").decode()
            methods = re.findall(
                r"^    async def (\w+_entity\d+)\(", code, re.MULTILINE
            )
            expected = [
                f"{op}_entity{i}"
                for i in range(store * 4, store * 4 + 4)
                for op in ("insert", "select_one", "update", "delete")
            ]
            if sorted(methods) != sorted(expected):
                raise ValueError(f"Wrong CRUD methods in {path}")


def verify(workload, files, operations=HTTP_OPERATIONS):
    client = {}
    storage = {}
    storage_roots = (
        "public/storage/db/",
        "public/storage/src/example/",
        "public/storage/tests/",
    )
    for name, data in files.items():
        if not data or "/internal_" in name:
            raise ValueError(f"Empty or internal artifact: {name}")
        if name.startswith("public/client/src/") and workload != "sql":
            client[name.removeprefix("public/client/")] = data
        elif name.startswith(storage_roots) and workload != "http":
            storage[name.removeprefix("public/storage/")] = data
        else:
            raise ValueError(f"Unexpected output: {name}")
    if workload == "catalog":
        items = client.get("src/example/catalog/client/items_client.py", b"")
        schema = storage.get("db/v1_initial_schema.sql", b"")
        if (
            b"async def read_item(" not in items
            or b"CREATE TABLE items" not in schema
            or b"secrets" in schema
        ):
            raise ValueError("Incorrect catalog projection")
        return
    if workload != "sql":
        verify_http(client, operations)
    if workload != "http":
        verify_sql(storage)


def output_diagnostics(mode, streams):
    messages = []
    for name, stream in streams.items():
        stream.seek(0)
        if data := stream.read(1024):
            messages.append(f"{mode} wrote to {name}: {data!r}")
    return "\n".join(messages)


@contextmanager
def workload_streams(silent_mode):
    if silent_mode is None:
        yield {}
        return
    with TemporaryFile() as stdout, TemporaryFile() as stderr:
        streams = {"stdout": stdout, "stderr": stderr}
        try:
            yield streams
        except Exception as error:
            if message := output_diagnostics(silent_mode, streams):
                error.add_note(message)
            raise
        if message := output_diagnostics(silent_mode, streams):
            raise ValueError(message)


def invoke(
    host,
    smithplates,
    inputs,
    cgroup,
    sources=None,
    *,
    silent_mode=None,
):
    with TemporaryDirectory() as tmp:
        cwd = Path(tmp).resolve()
        config = json.loads(inputs["smithy-build.json"])
        for source in config["sources"]:
            (cwd / source).write_bytes(inputs[source])
        config["outputDirectory"] = "out"
        plugins = config["projections"]["public"]["plugins"]
        for key, plugin in list(plugins.items()):
            if sources is not None:
                plugin["python"].update(
                    enableExternalTemplates=True,
                    templateSourcesDirectory=str(sources),
                )
            if smithplates is not None:
                alias = key.removeprefix("smithplates::")
                settings = cwd / f"{alias}.json"
                settings.write_text(json.dumps(plugins.pop(key)))
                plugins[f"run::{alias}"] = {
                    "command": [str(smithplates), "--settings", str(settings)]
                }
        build = cwd / "smithy-build.json"
        build.write_text(json.dumps(config))
        command = [str(host), str(build)]
        env = {"PATH": "", "TMPDIR": str(cwd)}
        with workload_streams(silent_mode) as streams:
            wall, peak = measure(command, cwd, cgroup, env=env, **streams)
        sample = {"wall_ns": wall}
        if peak is not None:
            sample["peak_bytes"] = peak
        return tree(cwd / "out"), sample


def template_files(root):
    return {
        f"{directory}/{name}": data
        for directory in TEMPLATE_DIRS
        for name, data in tree(root / directory).items()
        if name.endswith((".py", ".txt", ".askama"))
    }


def selected_probes(inputs):
    config = json.loads(inputs["smithy-build.json"])
    plugins = config["projections"]["public"]["plugins"]
    for key, options in plugins.items():
        alias = key.removeprefix("smithplates::")
        python = options["python"]
        for name in PROBES[alias]:
            yield alias, name
        if "server" in python.get("http", {}):
            yield alias, "fastapi/app_factory.py"
        if python.get("sql", {}).get("postgres", {}).get("enable"):
            yield alias, "sql_support/postgres_transaction.py.askama"


def check_runtime_sources(host, smithplates, inputs, templates, probes):
    with TemporaryDirectory() as tmp:
        root = Path(tmp).resolve()
        for name, data in templates.items():
            path = root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        markers = {}
        for alias, name in probes:
            marker = f"# {alias} {token_hex(16)}".encode()
            (root / name).write_bytes(templates[name] + b"\n" + marker + b"\n")
            markers[alias, name] = marker
        for mode, binary in (("adapter", None), ("stdin", smithplates)):
            files, _ = invoke(host, binary, inputs, None, root, silent_mode=mode)
            for (alias, page), marker in markers.items():
                if not any(
                    name.startswith(f"public/{alias}/src/") and marker in data
                    for name, data in files.items()
                ):
                    raise ValueError(f"{mode} ignored external template: {page}")


def mode_order(modes, index):
    order = list(modes)
    if len(order) == 4:
        # Across four rounds each mode occupies each slot and follows each peer once.
        a, b, c, d = order
        order = [a, b, d, c] if index % 4 < 2 else [b, c, a, d]
    return order[::-1] if index % 2 else order


def median_ratios(samples):
    return {
        f"{left}/{right}": {
            key: median(
                a[key] / b[key]
                for a, b in zip(samples[left], samples[right], strict=True)
            )
            for key in samples[left][0]
        }
        for left, right in (
            ("adapter_external", "adapter"),
            ("stdin_external", "stdin"),
            ("adapter", "stdin"),
            ("adapter_external", "stdin_external"),
        )
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--host", type=Path, required=True)
    parser.add_argument("--smithplates", type=Path, required=True)
    parser.add_argument(
        "--template-sources",
        type=Path,
        metavar="PATH",
        help="Also benchmark runtime sources from Smithplates rust/generator/templates",
    )
    parser.add_argument(
        "--workload", choices=("catalog", "http", "sql", "combined"), default="catalog"
    )
    parser.add_argument("--samples", type=int, default=5)
    parser.add_argument(
        "--operations", type=int, help="HTTP operations (1–1000, default 300)"
    )
    parser.add_argument(
        "--time-only", action="store_true", help="Skip cgroup accounting"
    )
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("--samples must be positive")
    if args.operations is not None and (
        args.workload not in ("http", "combined") or not 1 <= args.operations <= 1000
    ):
        parser.error(
            "--operations requires http or combined and a count from 1 to 1000"
        )
    operations = args.operations or HTTP_OPERATIONS

    host = args.host.resolve(strict=True)
    smithplates = args.smithplates.resolve(strict=True)
    parent = None if args.time_only else memory_parent()
    inputs = inputs_for(args.workload, operations)
    modes = {"adapter": (None, None), "stdin": (smithplates, None)}
    warmups = 0
    sources = args.template_sources
    if sources is not None:
        sources = sources.resolve(strict=True)
        templates = template_files(sources)
        probes = tuple(selected_probes(inputs))
        missing = [name for _, name in probes if name not in templates]
        if missing:
            parser.error(
                "--template-sources is missing selected template pages: "
                + ", ".join(missing)
            )
        sources_hash = digest(templates)
        check_runtime_sources(host, smithplates, inputs, templates, probes)
        modes["adapter_external"] = (None, sources)
        modes["stdin_external"] = (smithplates, sources)
        warmups = 2
    samples = {mode: [] for mode in modes}
    reference = None
    for index in range(-warmups, args.samples):
        for mode in mode_order(modes, index):
            binary, directory = modes[mode]
            files, sample = invoke(
                host,
                binary,
                inputs,
                parent,
                directory,
                silent_mode=mode if sources is not None else None,
            )
            if sources is not None and digest(template_files(sources)) != sources_hash:
                raise ValueError("Template sources changed during benchmark")
            if reference is None:
                verify(args.workload, files, operations)
                reference = files
            else:
                compare(reference, files)
            if index >= 0:
                samples[mode].append(sample)

    report = {
        "workload": args.workload,
        "http_operations": operations if "http.smithy" in inputs else None,
        "host_sha256": checksum(host),
        "smithplates_sha256": checksum(smithplates),
        "input_sha256": digest(inputs),
        "output_sha256": digest(reference),
        "artifacts": len(reference),
        "output_bytes": sum(map(len, reference.values())),
        "samples": samples,
        "medians": {
            mode: {key: median(row[key] for row in rows) for key in rows[0]}
            for mode, rows in samples.items()
        },
    }
    if sources is not None:
        report.update(
            template_sources_sha256=sources_hash,
            warmup_rounds=warmups,
            orders=[mode_order(modes, i) for i in range(args.samples)],
            median_ratios=median_ratios(samples),
        )
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
