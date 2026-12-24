"""Build a standalone Smithy CLI with the suite's providers linked at image build time."""

import argparse
import json
import os
import subprocess
import tempfile
from hashlib import file_digest
from pathlib import Path

from dependencies import LOCK, SMITHPLATES_LOCK, WORK, jars, smithplates_jars
from workloads import CASES, GENERATOR, JAVA_MAIN, SMITHPLATES_CASES, config, fixtures

IMAGE = WORK / "smithy-native"
SMITHPLATES_IMAGE = WORK / "smithplates-native"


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
    if image == SMITHPLATES_IMAGE:
        jars_changed |= manifest["smithplates_sha256"] != checksum(SMITHPLATES_LOCK)
    if jars_changed or manifest["image_sha256"] != checksum(image):
        raise ValueError(
            "GraalVM executable or JAR lock changed; rebuild the native image"
        )
    return manifest


def trace(java, classpath, paths, work, smithplates):
    # Trace real builds: ServiceLoader alone does not describe settings reflection
    # or the templates and model resources loaded by providers.
    metadata = work / "metadata"
    metadata.mkdir()
    model = work / "model"
    model.mkdir()
    for name, text in fixtures("multi", smithplates=smithplates).items():
        (model / name).write_text(text)
    for case in SMITHPLATES_CASES if smithplates else CASES:
        print(f"Tracing {case}", flush=True)
        (work / "smithy-build.json").write_text(json.dumps(config(case, paths)))
        subprocess.run(
            [
                java,
                f"-agentlib:native-image-agent=config-merge-dir={metadata}",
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


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--graal-home", required=True, type=Path)
    parser.add_argument(
        "--smithplates",
        action="store_true",
        help="Build the separate Smithplates image",
    )
    args = parser.parse_args()
    tools = args.graal_home.resolve(strict=True) / "bin"
    compiler = tools / "native-image"
    version = subprocess.check_output([compiler, "--version"], text=True).strip()
    image = SMITHPLATES_IMAGE if args.smithplates else IMAGE
    paths = smithplates_jars(jars()) if args.smithplates else jars()
    classpath = os.pathsep.join(map(str, paths.values()))
    if not args.smithplates:
        GENERATOR.resolve(strict=True)
    flags = ["--no-fallback", "-march=compatibility", "-O2"]
    with tempfile.TemporaryDirectory(dir=WORK) as tmp:
        work = Path(tmp)
        metadata = trace(tools / "java", classpath, paths, work, args.smithplates)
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
                JAVA_MAIN,
            ],
            cwd=work,
            check=True,
        )
        # A native host must start independently of the runtime JDK.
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
    if args.smithplates:
        manifest["smithplates_sha256"] = checksum(SMITHPLATES_LOCK)
    image.with_suffix(".json").write_text(json.dumps(manifest, indent=2) + "\n")
    print(image)


if __name__ == "__main__":
    main()
