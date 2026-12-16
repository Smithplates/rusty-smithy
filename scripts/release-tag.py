"""Print the workspace release tag, optionally checking a supplied tag."""

import sys
import tomllib
from pathlib import Path

if len(sys.argv) > 2:
    sys.exit("Usage: python3 scripts/release-tag.py [tag]")

manifest = Path(__file__).resolve().parents[1] / "Cargo.toml"
with manifest.open("rb") as file:
    version = tomllib.load(file)["workspace"]["package"]["version"]

expected_tag = f"v{version}"
if len(sys.argv) == 2 and sys.argv[1] != expected_tag:
    sys.exit(f"Expected tag {expected_tag!r}, got {sys.argv[1]!r}")

print(expected_tag)
