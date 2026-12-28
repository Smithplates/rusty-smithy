"""Run a verified sample per host and workload. These samples are not a baseline."""

import argparse
import json
import os
import shutil
import subprocess
import tempfile
from pathlib import Path

from dependencies import HERE, LOCK, SMITHPLATES_LOCK, WORK, jars, smithplates_jars
from measure import measure
from native_image import IMAGE, RUN_IMAGE, SMITHPLATES_IMAGE, checksum, identity
from workloads import (
    CASES,
    GENERATOR,
    NATIVE_PLUGIN_HOST,
    SIZES,
    SMITHPLATES_CASES,
    artifacts,
    commands,
    config,
    digest,
    fixtures,
    verify,
)

ISOLATION = [
    "/usr/bin/bwrap",
    "--unshare-all",
    "--unshare-user",
    "--unshare-cgroup",
    "--disable-userns",
    "--ro-bind",
    "/",
    "/",
    "--dev",
    "/dev",
    "--proc",
    "/proc",
    "--tmpfs",
    "/run",
    "--tmpfs",
    "/sys",
    "--tmpfs",
    "/tmp",
    "--bind",
    ".",
    "/mnt",
    "--chdir",
    "/mnt",
    "--setenv",
    "TMPDIR",
    "/tmp",
    "--new-session",
    "--die-with-parent",
]


def validate_jvm(jvm, *, graal):
    vendor = jvm.get("vendor")
    version = jvm.get("version")
    expected = {
        "UseCompiler": "true",
        "UseJVMCICompiler": "true" if graal else "false",
        "TieredStopAtLevel": "4",
    }
    if (
        not isinstance(vendor, str)
        or not vendor.strip()
        or not isinstance(version, str)
        or not version.strip()
        or graal != ("graalvm" in version.lower())
        or (not graal and "graalvm" in vendor.lower())
        or jvm.get("flags") != expected
    ):
        name = "GraalVM with the Graal JIT" if graal else "a non-Graal HotSpot JVM"
        raise ValueError(f"Expected {name} with vendor, version and compiler flags")


def jvm_identity(java, graal):
    probe = subprocess.run(
        [
            java,
            "-XshowSettings:properties",
            "-XX:+UnlockExperimentalVMOptions",
            "-XX:+PrintFlagsFinal",
            "-version",
        ],
        check=True,
        capture_output=True,
        text=True,
        timeout=30,
    )
    vendor = next(
        (
            line.split(" = ", 1)[1]
            for line in probe.stderr.splitlines()
            if line.strip().startswith("java.vendor = ")
        ),
        None,
    )
    version = " ".join(
        line
        for line in probe.stderr.splitlines()
        if line and not line[0].isspace() and not line.endswith(":")
    )
    flags = {}
    for line in probe.stdout.splitlines():
        fields = line.split()
        if len(fields) >= 4 and fields[1] in {
            "UseCompiler",
            "UseJVMCICompiler",
            "TieredStopAtLevel",
        }:
            flags[fields[1]] = fields[3]
    jvm = {"vendor": vendor, "version": version, "flags": flags}
    validate_jvm(jvm, graal=graal)
    return {**jvm, "launcher_sha256": checksum(java)}


def runtimes(graal_home):
    for variable in ("JAVA_TOOL_OPTIONS", "JDK_JAVA_OPTIONS", "_JAVA_OPTIONS"):
        if os.environ.get(variable):
            raise ValueError(f"Unset {variable} before benchmarking JVMs")
    baseline = shutil.which("java")
    if not baseline:
        raise ValueError("Put OpenJDK first on PATH for Smithy and the Rust bridge")
    java = Path(baseline).resolve(strict=True)
    graal = (graal_home / "bin/java").resolve(strict=True)
    if java.samefile(graal):
        raise ValueError(
            "Use distinct JVMs: OpenJDK on PATH and GraalVM via --graal-home"
        )
    launchers = {"smithy-jvm": java, "smithy-graalvm-jvm": graal}
    identities = {
        "smithy-jvm": jvm_identity(java, graal=False),
        "smithy-graalvm-jvm": jvm_identity(graal, graal=True),
    }
    return launchers, identities


def memory_parent(*, cpu=False):
    # Require the dedicated subgroup created by the documented systemd-run command.
    entries = Path("/proc/self/cgroup").read_text().splitlines()
    path = next((line[3:] for line in entries if line.startswith("0::")), "")
    if not path.endswith("/runner") or ".." in Path(path).parts:
        raise ValueError("Use the documented delegated runner")
    parent = (Path("/sys/fs/cgroup") / path.lstrip("/")).parent
    (parent / "cgroup.subtree_control").write_text("+memory +cpu" if cpu else "+memory")
    return parent


def native_settings(cwd, settings, case, capture):
    plugin = settings["plugins"][f"smithplates::{case}"]
    (cwd / "smithplates.json").write_text(json.dumps(plugin))
    command = [str(RUN_IMAGE), "smithplates.json"]
    if capture:
        command.append("--capture")
    run = {"command": command, "env": {"SMITHPLATES_LOG_LEVEL": "SEVERE"}}
    return {**settings, "plugins": {f"run::{case}": run}}


def invoke(
    command,
    settings,
    inputs,
    case,
    parent,
    reference=None,
    stdin_digest=None,
    *,
    native_plugin=False,
    accounting=None,
    verify_output=False,
):
    with tempfile.TemporaryDirectory(dir=WORK) as tmp:
        cwd = Path(tmp)
        (cwd / "model").mkdir()
        for name, data in inputs.items():
            (cwd / "model" / name).write_bytes(data)
        if native_plugin:
            settings = native_settings(
                cwd, settings, case, verify_output or reference is None
            )
        (cwd / "smithy-build.json").write_text(json.dumps(settings))
        # --quiet configures the official CLI, but not the JVM started by Rust.
        # Give every Java launcher the same log level and startup diagnostic.
        (cwd / "logging.properties").write_text(
            "handlers=java.util.logging.ConsoleHandler\n.level=SEVERE\n"
            "java.util.logging.ConsoleHandler.level=SEVERE\n"
        )
        env = {
            **os.environ,
            "JDK_JAVA_OPTIONS": "-Djava.util.logging.config.file=logging.properties",
        }
        if native_plugin:
            env["PATH"] = str(cwd / "empty-path")
            env.pop("JAVA_HOME", None)
        options = {} if accounting is None else {"accounting": accounting}
        isolated = command[: len(ISOLATION)] == ISOLATION
        if isolated:
            options.update(stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        wall_ns, peak = measure(command, cwd, parent, env=env, **options)
        directory = cwd / "out/source" / case
        files = artifacts(cwd / "out", case, stdin_digest)
        if accounting is not None:
            accounting.update(output_identity(files))
        if reference is not None:
            compare(reference, files)
        if reference is None or verify_output:
            if isolated:
                # Compilers must see only checked bytes, without adjacent target files.
                with tempfile.TemporaryDirectory(dir=WORK) as checked:
                    clean = Path(checked) / "out/source" / case
                    for name, data in files.items():
                        path = clean / name
                        path.parent.mkdir(parents=True, exist_ok=True)
                        path.write_bytes(data)
                    verify(case, files, clean, len(inputs))
            else:
                verify(case, files, directory, len(inputs))
        return files, {"wall_ns": wall_ns, "peak_bytes": peak}


def compare(expected, actual):
    if expected != actual:
        changed = sorted(
            name
            for name in expected.keys() | actual.keys()
            if expected.get(name) != actual.get(name)
        )
        raise ValueError(f"Artifact mismatch: {', '.join(changed[:10])}")


def output_identity(files):
    return {
        "artifacts": len(files),
        "output_bytes": sum(map(len, files.values())),
        "output_sha256": digest(files),
    }


def preflight(
    case,
    inputs,
    paths,
    hosts,
    parent,
    expected_digest,
    model_digest=None,
    *,
    failure_record=None,
):
    settings = config(case, paths)
    stdin_digest = None
    if case in ("types", "types-ts"):
        if model_digest is None:
            raise ValueError("Run the model control before stdin workloads")
        stdin_digest = model_digest
        settings["plugins"][f"run::{case}"]["command"].append("--capture")
    reference = None
    for host, cmd in hosts.items():
        accounting = {} if failure_record is not None else None
        try:
            native_plugin = host == NATIVE_PLUGIN_HOST
            if native_plugin and model_digest is None:
                raise ValueError("Run the model control before native Smithplates")
            isolated = cmd[: len(ISOLATION)] == ISOLATION
            files, _ = invoke(
                cmd,
                settings,
                inputs,
                case,
                parent,
                reference if isolated else None,
                stdin_digest=model_digest if native_plugin else stdin_digest,
                native_plugin=native_plugin,
                accounting=accounting,
                verify_output=isolated,
            )
            if reference is None:
                reference = files
            elif not isolated:
                compare(reference, files)
        except Exception as error:
            if failure_record is not None:
                failure_record.update(host=host, **accounting)
            error.add_note(f"Preflight failed for {case} on {host}")
            raise
    # Identical hosts can share a generator regression, including missing files.
    actual_digest = digest(reference)
    if actual_digest != expected_digest:
        if failure_record is not None:
            failure_record.update(output_identity(reference))
        raise ValueError(
            f"{case} output differs from outputs.json: expected {expected_digest}, got {actual_digest}"
        )
    return reference


def run_case(case, inputs, paths, hosts, parent, expected_digest, model_digest=None):
    reference = preflight(
        case, inputs, paths, hosts, parent, expected_digest, model_digest
    )
    settings = config(case, paths)
    samples = {}
    for host, cmd in hosts.items():
        _, samples[host] = invoke(
            cmd,
            settings,
            inputs,
            case,
            parent,
            reference,
            native_plugin=host == NATIVE_PLUGIN_HOST,
        )
    return {
        "case": case,
        "artifacts": len(reference),
        "output_sha256": expected_digest,
        "samples": samples,
    }


def markdown(report):
    lines = [
        f"# Smithy generation smoke check: {report['suite']}",
        "",
        "One verified sample per host per case. Fresh CLI processes; no performance conclusions.",
        "Peak is cgroup memory including descendants. A dash means unmeasured.",
        "",
        f"OpenJDK: `{report['jvms']['smithy-jvm']['version']}`  ",
        f"GraalVM JVM: `{report['jvms']['smithy-graalvm-jvm']['version']}`  ",
        f"Native: `{report['native_image']['compiler'].splitlines()[0]}`  ",
        f"Rust Java bridge: `{report['bridge']['mode']}`",
        "",
    ]
    if "smithplates" in report:
        lines.extend(
            [
                f"Plugin: `{report['smithplates']}`. Each language is a separate HTTP client build.",
                "",
            ]
        )
    if "native_plugin" in report:
        lines.extend(
            [
                f"`{NATIVE_PLUGIN_HOST}`: Rust → projected JSON → standalone Smithplates (no JVM).",
                "",
            ]
        )
    lines.extend(
        [
            "| Model | Artifact | Files | Host | Wall ms | Peak MiB |",
            "|---|---|---:|---|---:|---:|",
        ]
    )
    for row in report["rows"]:
        for host, sample in row["samples"].items():
            peak = sample["peak_bytes"]
            memory = "—" if peak is None else f"{peak / 1024**2:.1f}"
            lines.append(
                f"| {row['size']} | {row['case']} | {row['artifacts']} | {host} "
                f"| {sample['wall_ns'] / 1e6:.1f} | {memory} |"
            )
    return "\n".join(lines) + "\n"


def arguments(parser):
    parser.add_argument("--rust-cli", required=True, type=Path)
    parser.add_argument(
        "--graal-home", required=True, type=Path, help="GraalVM JDK for the JIT host"
    )
    parser.add_argument(
        "--bridge-classes",
        type=Path,
        help="Trusted precompiled Rust JVM bridge directory",
    )
    parser.add_argument("--size", choices=[*SIZES, "all"], default="small")
    parser.add_argument(
        "--suite", choices=("standard", "smithplates"), default="standard"
    )
    parser.add_argument(
        "--isolate",
        action="store_true",
        help="Use bubblewrap inside the credential-free guest; exposes guest files and environment",
    )


def cli_version(cli, *, isolate):
    if isolate:
        with (
            tempfile.TemporaryDirectory(dir=WORK) as cwd,
            tempfile.TemporaryFile() as output,
        ):
            subprocess.run(
                [*ISOLATION, "--", cli, "--version"],
                cwd=cwd,
                stdin=subprocess.DEVNULL,
                stdout=output,
                stderr=subprocess.DEVNULL,
                check=True,
                timeout=30,
            )
            output.seek(0)
            version = output.read(129)
            if len(version) > 128:
                raise ValueError("Oversized CLI version")
            return version.decode("ascii").strip()
    return subprocess.check_output([cli, "--version"], text=True, timeout=30).strip()


def prepare(args):
    launchers, identities = runtimes(args.graal_home)
    rust_cli = args.rust_cli.resolve(strict=True)
    bridge_classes = args.bridge_classes
    bridge = {"mode": "source"}
    if bridge_classes:
        bridge_classes = bridge_classes.resolve(strict=True)
        bridge = {
            "mode": "precompiled",
            "sha256": checksum(bridge_classes / "SmithyBridge.class"),
        }
    paths = jars()
    smithplates = args.suite == "smithplates"
    image = SMITHPLATES_IMAGE if smithplates else IMAGE
    outputs = HERE / "outputs.json"
    expected = json.loads(outputs.read_text())[args.suite]
    pins = [LOCK, rust_cli, HERE / "package-lock.json", outputs]
    if smithplates:
        paths = smithplates_jars(paths)
        pins.extend([SMITHPLATES_LOCK, HERE / "rust-check/Cargo.lock"])
    else:
        pins.append(GENERATOR)
    report = {
        "suite": args.suite,
        "java_logging": "SEVERE",
        "native_image": identity(image),
        "bridge": bridge,
        "rust_cli": cli_version(rust_cli, isolate=args.isolate),
        "jvms": identities,
        "smithy": paths["smithy-cli"].name,
        "digests": {p.name: checksum(p) for p in pins},
        "models": {},
    }
    if smithplates:
        report["smithplates"] = paths["smithplates-plugin"].name
    builds = []
    for size in SIZES if args.size == "all" else [args.size]:
        inputs = {
            k: v.encode() for k, v in fixtures(size, smithplates=smithplates).items()
        }
        report["models"][size] = {
            "operations": SIZES[size],
            "files": len(inputs),
            "bytes": sum(map(len, inputs.values())),
            "sha256": digest(inputs),
        }
        for case in SMITHPLATES_CASES if smithplates else CASES:
            hosts = commands(
                case,
                paths,
                rust_cli,
                image,
                launchers,
                bridge_classes,
                native_plugin=args.smithplates_run,
            )
            if args.isolate:
                hosts = {host: [*ISOLATION, "--", *cmd] for host, cmd in hosts.items()}
            builds.append((size, case, inputs, hosts, expected[size][case]))
    return report, paths, builds


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    arguments(parser)
    parser.add_argument(
        "--smithplates-run",
        action="store_true",
        help="Also run native Smithplates from Rust",
    )
    parser.add_argument(
        "--time-only", action="store_true", help="Skip cgroup accounting"
    )
    args = parser.parse_args()
    if args.smithplates_run and args.suite != "smithplates":
        parser.error("--smithplates-run requires --suite smithplates")
    report, paths, builds = prepare(args)
    parent = None if args.time_only else memory_parent()
    report.update(profile="smoke", rows=[])
    if args.smithplates_run:
        report["native_plugin"] = identity(RUN_IMAGE)
    model_digest = None
    for size, case, inputs, hosts, expected in builds:
        print(f"Checking {size}/{case}", flush=True)
        row = run_case(case, inputs, paths, hosts, parent, expected, model_digest)
        if case == "model":
            model_digest = row["output_sha256"]
        report["rows"].append({"size": size, **row})
    output = Path(tempfile.mkdtemp(prefix="smoke-", dir=WORK))
    (output / "smoke.json").write_text(json.dumps(report, indent=2) + "\n")
    (output / "README.md").write_text(markdown(report))
    print(markdown(report), output)


if __name__ == "__main__":
    main()
