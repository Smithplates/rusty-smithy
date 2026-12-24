"""Build a standalone Smithy CLI or a Smithplates stdin generator."""

import argparse
import json
import os
import subprocess
import tempfile
from hashlib import file_digest
from pathlib import Path

from dependencies import HERE, LOCK, SMITHPLATES_LOCK, WORK, jars, smithplates_jars
from workloads import (
    CASES,
    GENERATOR,
    JAVA_MAIN,
    SMITHPLATES,
    SMITHPLATES_CASES,
    artifacts,
    config,
    digest,
    fixtures,
)

IMAGE = WORK / "smithy-native"
SMITHPLATES_IMAGE = WORK / "smithplates-native"
RUN_IMAGE = WORK / "smithplates-run"
RUN_SOURCE = HERE / "SmithplatesRun.java"


def checksum(path):
    with path.open("rb") as source:
        return file_digest(source, "sha256").hexdigest()


def identity(image=IMAGE):
    manifest_path = image.with_suffix(".json")
    if not manifest_path.exists() or not image.exists():
        raise ValueError(
            "Missing GraalVM executable; run benchmark/native_image.py first"
        )
    manifest = json.loads(manifest_path.read_text())
    jars_changed = manifest["jars_sha256"] != checksum(LOCK)
    if image in (SMITHPLATES_IMAGE, RUN_IMAGE):
        jars_changed |= manifest["smithplates_sha256"] != checksum(SMITHPLATES_LOCK)
    if image == RUN_IMAGE and manifest["source_sha256"] != checksum(RUN_SOURCE):
        raise ValueError("Smithplates adapter changed; rebuild with --smithplates-run")
    if jars_changed or manifest["image_sha256"] != checksum(image):
        raise ValueError(
            "GraalVM executable or JAR lock changed; rebuild the native image"
        )
    return manifest


def trace(java, classpath, paths, work, image):
    # Trace real builds: ServiceLoader alone does not describe settings reflection
    # or the templates and model resources loaded by providers.
    metadata = work / "metadata"
    metadata.mkdir()
    model = work / "model"
    model.mkdir()
    for name, text in fixtures("multi", smithplates=image != IMAGE).items():
        (model / name).write_text(text)
    agent = f"-agentlib:native-image-agent=config-merge-dir={metadata}"
    cases = CASES if image == IMAGE else SMITHPLATES_CASES
    for case in cases:
        print(f"Tracing {case}", flush=True)
        settings = config(case, paths)
        if image == RUN_IMAGE and case in SMITHPLATES:
            plugin = settings["plugins"][f"smithplates::{case}"]
            (work / f"{case}.json").write_text(json.dumps(plugin))
            run_generator(
                [java, agent, "-cp", classpath, RUN_SOURCE.stem], work, case, "trace"
            )
            continue
        (work / "smithy-build.json").write_text(json.dumps(settings))
        subprocess.run(
            [
                java,
                *([] if image == RUN_IMAGE else [agent]),
                "-cp",
                classpath,
                JAVA_MAIN,
                "build",
                "--quiet",
                "--projection",
                "source",
                "--plugin",
                case,
                "--output",
                "out",
            ],
            cwd=work,
            check=True,
        )
    return metadata


def run_generator(command, work, case, phase):
    output = work / phase / case
    directory = output / "source" / case
    directory.mkdir(parents=True)
    env = dict(os.environ) if phase == "trace" else {"PATH": "", "HOME": str(work)}
    env["SMITHY_ROOT_DIR"] = str(work)
    with (work / "out/source/model/model.json").open("rb") as model:
        subprocess.run(
            [*command, f"{case}.json"],
            cwd=directory,
            stdin=model,
            env=env,
            check=True,
            timeout=120,
        )
    expected = json.loads((HERE / "outputs.json").read_text())["smithplates"]["multi"]
    if digest(artifacts(output, case)) != expected[case]:
        raise ValueError(f"Unexpected {phase} output for {case}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--graal-home", required=True, type=Path)
    group = parser.add_mutually_exclusive_group()
    group.add_argument(
        "--smithplates",
        action="store_true",
        help="Build the separate Smithplates image",
    )
    group.add_argument(
        "--smithplates-run",
        action="store_true",
        help="Build Smithplates for run::artifact",
    )
    args = parser.parse_args()
    tools = args.graal_home.resolve(strict=True) / "bin"
    compiler = tools / "native-image"
    version = subprocess.check_output([compiler, "--version"], text=True).strip()
    image = SMITHPLATES_IMAGE if args.smithplates else IMAGE
    if args.smithplates_run:
        image = RUN_IMAGE
    paths = jars() if image == IMAGE else smithplates_jars(jars())
    classpath = os.pathsep.join(map(str, paths.values()))
    if image == IMAGE:
        GENERATOR.resolve(strict=True)
    flags = ["--no-fallback", "-march=compatibility", "-O2"]
    with tempfile.TemporaryDirectory(dir=WORK) as tmp:
        work = Path(tmp)
        main_class = JAVA_MAIN
        if image == RUN_IMAGE:
            classes = work / "classes"
            subprocess.run(
                [
                    tools / "javac",
                    "-proc:none",
                    "-cp",
                    classpath,
                    "-d",
                    classes,
                    RUN_SOURCE,
                ],
                check=True,
            )
            classpath = os.pathsep.join([str(classes), classpath])
            main_class = RUN_SOURCE.stem
        metadata = trace(tools / "java", classpath, paths, work, image)
        executable = work / image.name
        subprocess.run(
            [
                compiler,
                *flags,
                "-H:+UnlockExperimentalVMOptions",
                f"-H:ConfigurationFileDirectories={metadata}",
                "-H:-UnlockExperimentalVMOptions",
                "-cp",
                classpath,
                "-o",
                executable,
                main_class,
            ],
            cwd=work,
            check=True,
        )
        # A native host must start independently of the runtime JDK.
        if image == RUN_IMAGE:
            for case in SMITHPLATES:
                run_generator([executable], work, case, "native")
        else:
            version_output = subprocess.check_output(
                [executable, "--version"],
                env={"PATH": str(work / "empty-path"), "HOME": str(work)},
                text=True,
                stderr=subprocess.STDOUT,
            )
            if version_output.strip() != paths["smithy-cli"].parent.name:
                raise ValueError(f"Unexpected native Smithy version: {version_output}")
        executable.replace(image)
    manifest = {
        "compiler": version,
        "flags": flags,
        "jars_sha256": checksum(LOCK),
        "image_sha256": checksum(image),
    }
    if image != IMAGE:
        manifest["smithplates_sha256"] = checksum(SMITHPLATES_LOCK)
    if image == RUN_IMAGE:
        manifest["source_sha256"] = checksum(RUN_SOURCE)
    image.with_suffix(".json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(image)


if __name__ == "__main__":
    main()
