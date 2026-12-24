"""Prepare the locked Java classpath separately from offline workloads."""

import argparse
from hashlib import sha256
from pathlib import Path
from urllib.request import urlopen

HERE = Path(__file__).resolve().parent
WORK = HERE.parent / "target" / "benchmark"
LOCK = HERE / "jars.sha256"
SMITHPLATES_LOCK = HERE / "smithplates.sha256"
CENTRAL = "https://repo.maven.apache.org/maven2/"


def locked_jars(lock, directory, prefix, download):
    result = {}
    for line in lock.read_text().splitlines():
        expected, relative = line.split()
        path = WORK / directory / relative
        if download and not path.exists():
            print(f"Fetching {relative}", flush=True)
            with urlopen(CENTRAL + prefix + relative, timeout=60) as response:
                data = response.read()
            if sha256(data).hexdigest() != expected:
                raise ValueError(f"Checksum mismatch downloading {relative}")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        if not path.exists() or sha256(path.read_bytes()).hexdigest() != expected:
            raise ValueError(
                f"Missing or corrupt {path}; check benchmark/dependencies.py"
            )
        artifact = path.parent.parent.name
        if artifact in result:
            raise ValueError(f"Duplicate locked artifact: {artifact}")
        result[artifact] = path
    return result


def jars(download=False):
    return locked_jars(LOCK, "jars", "software/amazon/smithy/", download)


def smithplates_jars(paths, download=False):
    # Keep Scala, Scalate and the Smithplates SPI providers out of other cases.
    common = (
        "smithy-cli",
        "smithy-syntax",
        "smithy-build",
        "smithy-model",
        "smithy-utils",
        "smithy-aws-traits",
        "smithy-diff",
        "smithy-protocol-traits",
    )
    return {key: paths[key] for key in common} | locked_jars(
        SMITHPLATES_LOCK, "smithplates-jars", "", download
    )


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--smithplates",
        action="store_true",
        help="Include the Smithplates provider and dependencies",
    )
    args = parser.parse_args()
    paths = jars(download=True)
    if args.smithplates:
        smithplates_jars(paths, download=True)
