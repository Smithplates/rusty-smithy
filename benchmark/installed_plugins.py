"""Exercise a packaged Linux CLI with two synthetic, pre-cached releases."""

import argparse
import json
import re
import shlex
import shutil
import subprocess
import tarfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from tempfile import TemporaryDirectory

from native_image import checksum
from registered import COORDINATE, HOST
from smithplates_adapter import CATALOG
from smithplates_registered import check_resolution
from smoke import compare, output_identity
from workloads import SMITHPLATES, tree

CONFIG = "smithy-build.json"
TYPES = """$version: "2.0"
namespace benchmark.example
structure Visible { @required name: String }
@tags(["internal"])
structure Hidden { name: String }
"""


def verify_archive(archive):
    expected = archive.with_name(archive.name + ".sha256").read_text().split()
    if expected != [checksum(archive), archive.name]:
        raise ValueError(f"{archive} checksum mismatch")


def install(archive, work):
    verify_archive(archive)
    with tarfile.open(archive) as package:
        (member,) = [entry for entry in package if not entry.isdir()]
        if (
            not member.isfile()
            or member.name != archive.name.removesuffix(".tar.gz") + "/rusty-smithy"
        ):
            raise ValueError(f"Unexpected CLI archive member: {member.name}")
        cli = work / "rusty-smithy"
        with package.extractfile(member) as source, cli.open("xb") as output:
            shutil.copyfileobj(source, output)
    cli.chmod(0o700)
    return cli


def unpack_pages(dist, project):
    (archive,) = dist.glob("smithplates-*-src.tar.gz")
    verify_archive(archive)
    prefix = archive.name.removesuffix(".tar.gz") + "/generator/templates/"
    with tarfile.open(archive) as package:
        for member in package:
            if member.isfile() and member.name.startswith(prefix):
                relative = Path(member.name.removeprefix(prefix))
                if relative.is_absolute() or ".." in relative.parts:
                    raise ValueError(f"Unexpected template path: {member.name}")
                page = project / "pages" / relative
                page.parent.mkdir(parents=True, exist_ok=True)
                with package.extractfile(member) as source, page.open("xb") as output:
                    shutil.copyfileobj(source, output)


def sandbox(project, cache, cli, generator, structs):
    command = [
        shutil.which("bwrap") or "bwrap",
        "--unshare-all",
        "--die-with-parent",
        "--clearenv",
        "--setenv",
        "PATH",
        "/empty",
        "--setenv",
        "XDG_CACHE_HOME",
        "/cache",
        "--dir",
        "/empty",
        "--proc",
        "/proc",
        "--dev",
        "/dev",
        "--tmpfs",
        "/tmp",
    ]
    libraries = {"/lib64/ld-linux-x86-64.so.2"}
    for exe in (cli, generator, structs):
        lines = subprocess.check_output(["ldd", exe], text=True)
        libraries.update(re.findall(r"=> (/[^\s()]+) \(0x", lines))
    for lib in sorted(libraries):
        command += ["--ro-bind", lib, lib]
    return [
        *command,
        "--bind",
        project,
        "/project space",
        "--chdir",
        "/project space",
        "--ro-bind",
        cache,
        "/cache/rusty-smithy",
        "--ro-bind",
        cli,
        "/cli",
        "--",
        "/cli",
    ]


def client(command, project, cache):
    def run(*args, reject=None, with_stderr=False):
        result = subprocess.run(
            [*command, *args],
            cwd=project,
            env={"PATH": "", "XDG_CACHE_HOME": str(cache.parent)},
            text=True,
            capture_output=True,
            timeout=60,
            check=False,
        )
        if reject is None:
            if result.returncode == 0:
                stdout = result.stdout.strip()
                return (stdout, result.stderr) if with_stderr else stdout
        elif result.returncode == 1 and reject in result.stderr:
            return result.stderr
        raise ValueError(f"{args}: exit {result.returncode}: {result.stderr}")

    return run


def guide_commands(text):
    for block in re.findall(r"^```console\n(.*?)^```$", text, re.MULTILINE | re.DOTALL):
        for line in block.splitlines():
            prompt, cli, *command = shlex.split(line)
            if (prompt, cli) != ("$", "rusty-smithy"):
                raise ValueError(f"Unexpected guide command: {line}")
            yield command


def walkthrough_reviews(generator):
    metadata = generator.with_name("rusty-smithy.json")
    manifest = json.loads(metadata.read_bytes())
    version = manifest["version"]
    commit = "a" * 40
    discovery = [
        f"Registry fixture: example/catalog (ID 42, ref main, commit {commit})",
        f"  Authors: {', '.join(manifest['authors'])}",
        f"  Languages: {', '.join(manifest['languages'])}",
    ]
    source = f"example/catalog@main ({commit})"
    info = [
        *discovery,
        "Repository: https://github.com/example/tools (ID 100)",
        f"{COORDINATE} ({version}, active, 2026-01-02T00:00:00Z, release ID 200)",
        "  Plugin: smithplates (smithy-run-v1)",
        f"    {HOST}: {generator.name}",
        (
            f"  Manifest: {metadata.stat().st_size} bytes, SHA-256 {checksum(metadata)}"
            " (uploaded asset ID 300)"
        ),
    ]
    edit = [
        f"Edit destination: {CONFIG}",
        f"  registry fixture: {source}",
        "  plugin smithplates (smithy-run-v1)",
    ]
    # The fixture assigns asset IDs in filename order.
    assets = {generator: checksum(generator)}
    for model in manifest["models"]:
        path = metadata.with_name(model["asset"])
        assets[path] = checksum(path)
    for index, (path, digest) in enumerate(sorted(assets.items()), 301):
        size = path.stat().st_size
        kind = HOST if path == generator else "model"
        info.append(f"  Asset {path.name} (ID {index}): {size} bytes, SHA-256 {digest}")
        edit.append(
            f"  {kind}: {path.name} (asset ID {index}, {size} bytes, sha256 {digest})"
        )
    release = f"{COORDINATE} (repository ID 100, release ID 200)"
    return {
        "search": [
            *discovery,
            f"{COORDINATE} [fixture] Smithplates ({version}, active)",
            "  compatible CLI; supported platform",
            f"  smithplates: {HOST}",
        ],
        "info": info,
        "add": [f"Add {release}", *edit],
        "remove": [f"Remove {release}", *edit],
        "plan": [
            f"{COORDINATE}: reviewed by {source}",
            f"  smithplates ({HOST}): {generator.name} sha256 {assets[generator]}",
        ],
    }


def walkthrough_edit(run, project, plan, command, notices):
    build = project / CONFIG
    config = json.loads(build.read_bytes())
    plugin = config["projections"]["public"]["plugins"]["smithplates::python"]
    plugin["python"].update(
        enableExternalTemplates=True, templateSourcesDirectory="pages"
    )
    build.write_text(json.dumps(config))
    output = project / "output"
    shutil.rmtree(output)
    run(*command, reject="execution plan changed")
    approval, stderr = run(*plan, with_stderr=True)
    if (
        output.exists()
        or not re.fullmatch("[a-f0-9]{64}", approval)
        or not set(notices).issubset(stderr.splitlines())
    ):
        raise ValueError("Unexpected plan after enabling external templates")
    command[command.index("--approve-plan") + 1] = approval
    page = project / "pages/py_models/structure.py"
    original = page.read_bytes()
    with page.open("a") as stream:
        stream.write("\n# Generated model: {{ class }}\n")
    run(*command)
    (item,) = (output / "public/python/src").rglob("item.py")
    if "# Generated model: Item" not in item.read_text().splitlines():
        raise ValueError("Missing walkthrough template edit")
    page.write_bytes(original)


def walkthrough(run, project, generator, *, check_edit=False):
    guide = Path(__file__).resolve().parents[1] / "docs/github-plugins.md"
    text = guide.read_text()
    (config,) = re.findall(r"^```json\n(.*?)^```$", text, re.MULTILINE | re.DOTALL)
    shutil.copyfile(CATALOG / "model.smithy", project / "model.smithy")
    build = project / CONFIG
    lock = project / "rusty-smithy.lock"
    build.write_text(config)
    steps = (
        "search",
        "info",
        "add",
        "add",
        "fetch",
        "validate",
        "plan",
        "build",
        "remove",
        "remove",
    )

    def snapshot():
        return build.read_bytes(), lock.read_bytes() if lock.exists() else None

    # Approve only the immediately preceding preview in this disposable project.
    reviews = walkthrough_reviews(generator)
    previous = ""
    plan = None
    for verb, command in zip(steps, guide_commands(text), strict=True):
        if verb not in command:
            raise ValueError(f"Expected {verb} in {command}")
        edit = verb in {"add", "remove"}
        preview = edit and "--approve-edit" not in command
        if preview and verb == "remove":
            current = json.loads(build.read_bytes())
            current["projections"]["public"]["plugins"].pop("smithplates::python")
            build.write_text(json.dumps(current))
        if verb == "build" or (edit and not preview):
            token = "$APPROVED_EDIT" if edit else "$APPROVED_PLAN"
            if not re.fullmatch("[a-f0-9]{64}", previous):
                raise ValueError(f"Missing {token} digest")
            command[command.index(token)] = previous
        before = snapshot()
        if edit and not preview:
            bad = command.copy()
            bad[bad.index("--approve-edit") + 1] = "0" * 64
            run(*bad, reject="approval does not match")
            if before != snapshot():
                raise ValueError("Rejected edit changed project files")
        previous, stderr = run(*command, with_stderr=True)
        if plan is None and (project / "output").exists():
            raise ValueError(f"Unexpected output during {verb}")
        if verb == "plan":
            plan = command
        if preview or verb in {"search", "info", "plan"}:
            review = previous if verb in {"search", "info"} else stderr
            missing = set(reviews[verb]).difference(review.splitlines())
            if missing or "Advisory:" in review:
                raise ValueError(f"Unexpected {verb}: missing {missing}\n{review}")
        if preview and before != snapshot():
            raise ValueError("Preview changed project files")
        if edit and not preview:
            wanted = [COORDINATE] if verb == "add" else []
            actual = json.loads(build.read_bytes())["github"].get("dependencies", [])
            if (
                actual != wanted
                or list(json.loads(lock.read_bytes())["packages"]) != wanted
            ):
                raise ValueError(f"Incorrect {verb} result")
        if verb == "build":
            path = (
                project
                / "output/public/python/src/example/catalog/client/items_client.py"
            )
            client = path.read_text()
            if "async def read_item(" not in client or "read_secret" in client:
                raise ValueError("Unexpected Catalog client operations")
            if check_edit:
                walkthrough_edit(run, project, plan, command, reviews["plan"])
    shutil.rmtree(project / "output")
    lock.unlink()


def catalog(project):
    (project / "types.smithy").write_text(TYPES)
    config = json.loads((CATALOG / CONFIG).read_bytes())
    config["sources"].append("types.smithy")
    config["outputDirectory"] = "output"
    plugins = {"structs::details": {}}
    for language, library in SMITHPLATES.values():
        http = {
            "client": {"httpLibrary": library},
            "outputs": [{"sourceOutputDir": "src", "testOutputDir": "tests"}],
        }
        plugins["smithplates::" + language] = {language: {"http": http}}
    config["projections"]["public"]["plugins"] = plugins
    return config


def discover(run, project, github):
    def search(*args):
        data = json.loads(run("plugin", "-c", CONFIG, "--offline", *args, "--json"))
        if not data["offline"]:
            raise ValueError("Expected offline discovery")
        return [row["release"] for row in data["releases"]]

    releases = search("list")
    if sorted(f"{r['repository']}:{r['tag']}" for r in releases) != sorted(
        github["dependencies"]
    ):
        raise ValueError(f"Unexpected catalog: {releases}")
    (result,) = search(
        "search", "smithplates", "--language", "python", "--platform", HOST
    )
    if (
        "smithplates" not in result["plugins"]
        or (project / "rusty-smithy.lock").exists()
    ):
        raise ValueError("Expected Smithplates discovery without a project lock")


def verify_catalog(output):
    public = output / "public"
    model = json.loads((public / "model/model.json").read_bytes())
    captured = json.loads((public / "details/stdin.json").read_bytes())
    if (
        captured != model
        or "smithplates.codegen.http#httpService" not in model["shapes"]
    ):
        raise ValueError("Expected projected stdin including release imports")
    types = (public / "details/types.rs").read_text()
    if types != "pub struct Visible {\n    pub name: String,\n}\n":
        raise ValueError(f"Unexpected independent generator output: {types}")
    files = {}
    for language, _ in SMITHPLATES.values():
        artifacts = tree(public / language)
        if not artifacts:
            raise ValueError(f"Missing {language} output")
        files.update({f"{language}/{key}": value for key, value in artifacts.items()})
    rust = files.get("rust/src/generated/client.rs", b"").decode()
    if (
        re.findall(r"^\s*pub async fn (\w+)\(", rust, re.MULTILINE) != ["read_item"]
        or 'method: "GET",\n            path: "/item",' not in rust
        or 'operation_id: "example#ReadItem",' not in rust
    ):
        raise ValueError("Expected only read_item (GET /item) in the Rust client")
    return files


def consumer(run, project, cache, fixture, generator, structs, full):
    walkthrough(run, project, generator, check_edit=bool(full))
    config = catalog(project)
    config["github"] = fixture["github"]
    build = project / CONFIG
    build.write_text(json.dumps(config))
    lock = project / "rusty-smithy.lock"
    output = project / "output"
    discover(run, project, config["github"])
    trust = ["--trust-registry", fixture["trust_registry"]]
    with ThreadPoolExecutor(4) as pool:
        tasks = [pool.submit(run, "fetch", "--offline", *trust) for _ in range(4)]
        for task in tasks:
            task.result()
    saved = lock.read_bytes()
    entries = json.loads(saved)["packages"]
    actual = {
        plugin["name"]: plugin["targets"][HOST]["sha256"]
        for entry in entries.values()
        for plugin in entry["pin"]["manifest"]["plugins"]
    }
    if actual != {"smithplates": checksum(generator), "structs": checksum(structs)}:
        raise ValueError(f"Unexpected locked binaries: {actual}")
    if set(entries) != set(config["github"]["dependencies"]) or not all(
        entry["review"]["source"]["id"] == "fixture" for entry in entries.values()
    ):
        raise ValueError("Expected both reviewed fixture releases")
    run("fetch", "--locked", "--offline", *trust)
    run("validate", reject="registry trust required")
    run("validate", *trust)
    options = [*trust, "--projection", "public"]

    def plan(*select):
        digest = run("plan", *options, *select)
        if not re.fullmatch("[a-f0-9]{64}", digest):
            raise ValueError(f"Unexpected plan: {digest}")
        return digest

    def generate(digest, *select, reject=None):
        run(
            "build",
            "--locked",
            "--offline",
            *options,
            *select,
            "--approve-plan",
            digest,
            reject=reject,
        )
        if reject and tree(output):
            raise ValueError("Rejected invocation wrote output")

    approval = plan()
    if output.exists():
        raise ValueError("Unexpected output before first build")
    generate("0" * 64, reject="execution plan changed")
    if full:
        blob = cache / "github/releases" / actual["smithplates"]
        data = blob.read_bytes()
        blob.write_bytes(data[:-1] + bytes([data[-1] ^ 1]))
        run("validate", *trust)
        generate(approval, reject="SHA-256 mismatch")
        blob.write_bytes(data)
        conflict = json.loads(build.read_bytes())
        conflict["github"]["dependencies"].append("Example/Tools:v2.0.0")
        build.write_text(json.dumps(conflict))
        run("fetch", "--offline", *trust, reject="conflicting GitHub release tags")
        build.write_text(json.dumps(config))
        if lock.read_bytes() != saved:
            raise ValueError("Failed verification changed the lock")
    generate(approval)
    files = verify_catalog(output)
    shutil.rmtree(output)
    generate(approval)
    compare(files, verify_catalog(output))
    report = {"catalog": output_identity(files), "executables": actual}
    if full:
        shutil.rmtree(output)
        check_templates(project, config, files, plan, generate)
        report["petstore"] = check_petstore(
            project, config["github"], full, generator, plan, generate
        )
    if lock.read_bytes() != saved:
        raise ValueError("Locked replay changed the lock")
    return report


def check_templates(project, config, files, plan, generate):
    plugins = config["projections"]["public"]["plugins"]
    for language, _ in SMITHPLATES.values():
        plugins["smithplates::" + language][language].update(
            enableExternalTemplates=True, templateSourcesDirectory="pages"
        )
    (project / CONFIG).write_text(json.dumps(config))
    output = project / "output"
    approval = plan()
    generate(approval)
    compare(files, verify_catalog(output))
    shutil.rmtree(output)
    edits = {
        "python": (
            "py_models/structure.py",
            "item.py",
            "# Edited {{ class }}",
            b"# Edited Item",
        ),
        "typescript": (
            "ts_models/structure.ts",
            "item.ts",
            "// Edited {{ class }}",
            b"// Edited Item",
        ),
        "rust": (
            "reqwest/client.rs.askama",
            "client.rs",
            "// Edited {{ rust.quote(service) }}",
            b'// Edited "example#Catalog"',
        ),
    }
    for page, _, text, _ in edits.values():
        with (project / "pages" / page).open("a") as stream:
            stream.write(f"\n{text}\n")
    generate(approval)
    edited = verify_catalog(output)
    changed = {key for key in files if edited.get(key) != files[key]}
    if files.keys() != edited.keys() or len(changed) != len(edits):
        raise ValueError(f"Unexpected edited files: {changed}")
    for language, (_, name, _, expected) in edits.items():
        (key,) = (k for k in changed if k.startswith(language + "/"))
        if Path(key).name != name or expected not in edited[key].splitlines():
            raise ValueError(f"Missing {language} template edit in {key}")
    shutil.rmtree(output)
    for language, (page, _, _, _) in edits.items():
        field = f"unknown_{language}_field"
        with (project / "pages" / page).open("a") as stream:
            stream.write("{% if false %}{{ " + field + " }}{% endif %}")
        select = ["--plugin", language]
        generate(plan(*select), *select, reject=field)


def check_petstore(project, github, checkout, generator, plan, generate):
    example = checkout / "example"
    shutil.copytree(example / "petstore-smithy-spec/petstore", project / "petstore")
    counts = {"python": 107, "typescript": 56}
    plugins = {}
    for language in counts:
        template = example / language / "smithy-build.json.template"
        plugins["smithplates::" + language] = json.loads(template.read_bytes())[
            "plugins"
        ]["smithplates"]
    config = {
        "version": "1.0",
        "github": github,
        "sources": ["petstore"],
        "outputDirectory": "output",
        "projections": {"public": {"plugins": plugins}},
    }
    (project / CONFIG).write_text(json.dumps(config))
    generate(plan())
    public = project / "output/public"
    report = {}
    for language, count in counts.items():
        settings = project / "settings.json"
        settings.write_text(json.dumps(plugins["smithplates::" + language]))
        expected = project / ("stdin-" + language)
        subprocess.run(
            [generator, "--settings", settings, "--output", expected],
            cwd=project,
            input=(public / "model/model.json").read_bytes(),
            check=True,
            env={"PATH": ""},
        )
        files = tree(public / language)
        compare(tree(expected), files)
        if len(files) != count:
            raise ValueError(f"Expected {count} {language} files, got {len(files)}")
        report[language] = output_identity(files)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("archive", "fixture", "dist", "structs"):
        parser.add_argument("--" + key, type=Path, required=True)
    parser.add_argument(
        "--full",
        type=Path,
        metavar="SMITHPLATES",
        help="Isolate the CLI with Bubblewrap and check template edits and Petstore",
    )
    args = parser.parse_args()
    generator = (args.dist / ("smithplates-" + HOST)).resolve(strict=True)
    with TemporaryDirectory(prefix="installed plugins ") as directory:
        work = Path(directory).resolve()
        cli = install(args.archive, work)
        cache = work / "cache/rusty-smithy"
        project = work / "project"
        project.mkdir()

        def resolve(*args):
            return json.loads(subprocess.check_output([*resolver, *args]))

        resolver = [args.fixture, "--cache-dir", cache]
        setup = ["online", "--dist", args.dist, "--structs", args.structs]

        if args.full:
            with ThreadPoolExecutor(4) as pool:
                tasks = [pool.submit(resolve, *setup) for _ in range(4)]
                fixtures = [task.result() for task in tasks]
            unpack_pages(args.dist, project)
            command = sandbox(project, cache, cli, generator, args.structs)
        else:
            fixtures = [resolve(*setup)]
            check_resolution(fixtures[0], "cold")
            command = [cli]
        fixture = fixtures[0]
        if any(f["github"] != fixture["github"] for f in fixtures):
            raise ValueError("Concurrent installers selected different releases")
        report = consumer(
            client(command, project, cache),
            project,
            cache,
            fixture,
            generator,
            args.structs,
            args.full,
        )
        replay = resolve("offline")
        check_resolution(replay, "offline")
        report.update(
            cli=checksum(cli),
            isolated=bool(args.full),
            installers=[f["metrics"] for f in fixtures],
            offline_resolver=replay["metrics"],
        )
        print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
