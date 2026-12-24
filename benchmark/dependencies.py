"""Prepare the locked Java classpath separately from offline workloads."""

from hashlib import sha256
from pathlib import Path
from urllib.request import urlopen

HERE = Path(__file__).resolve().parent
WORK = HERE.parent / "target" / "benchmark"
LOCK = HERE / "jars.sha256"
CENTRAL = "https://repo.maven.apache.org/maven2/software/amazon/smithy/"


def jars(download=False):
    result = {}
    for line in LOCK.read_text().splitlines():
        expected, relative = line.split()
        path = WORK / "jars" / relative
        if download and not path.exists():
            print(f"Fetching {relative}", flush=True)
            with urlopen(CENTRAL + relative, timeout=60) as response:
                data = response.read()
            if sha256(data).hexdigest() != expected:
                raise ValueError(f"Checksum mismatch downloading {relative}")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(data)
        if not path.exists() or sha256(path.read_bytes()).hexdigest() != expected:
            raise ValueError(
                f"Missing or corrupt {path}; check benchmark/dependencies.py"
            )
        result[path.parent.parent.name] = path
    return result


if __name__ == "__main__":
    jars(download=True)
