"""Build disposable publisher inputs for the registered provider example."""

import argparse
import hashlib
import json
from pathlib import Path
import shutil

TARGET = "x86_64-unknown-linux-gnu"
VERSION = "0.1.0"


def release(root, name, description, *, models=(), binary=None, requires=()):
    destination = root / "releases" / "Smithplates" / name
    destination.mkdir(parents=True)

    def upload(source, filename):
        payload = destination / filename
        shutil.copyfile(source, payload)
        with payload.open("rb") as stream:
            digest = hashlib.file_digest(stream, "sha256").hexdigest()
        return {"asset": filename, "sha256": digest}

    manifest = {
        "schemaVersion": 1,
        "name": name,
        "description": description,
        "version": VERSION,
        "authors": ["Fixture publisher"],
    }
    if models:
        manifest["models"] = [upload(model, model.name) for model in models]
    if binary:
        manifest["plugins"] = [{
            "name": binary.name,
            "protocol": "smithy-run-v1",
            "args": ["--settings", "{settings}", "--output", "{output}"],
            "targets": {TARGET: upload(binary, f"{binary.name}-{TARGET}")},
        }]
    if requires:
        manifest["dependencies"] = [
            {"repository": f"Smithplates/{repo}", "tag": f"v{VERSION}"}
            for repo in requires
        ]
    (destination / "rusty-smithy.json").write_text(
        json.dumps(manifest, indent=2, sort_keys=True) + "\n", encoding="utf-8"
    )


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="new directory for synthetic releases")
    parser.add_argument("--bin-dir", type=Path, required=True)
    parser.add_argument("--models", type=Path, required=True,
                        help="flat directory with the seven Smithy models")
    args = parser.parse_args()
    args.root.mkdir(mode=0o700)
    bundled = sorted(args.models.glob("smithplates.codegen.*.smithy"))
    if len(bundled) != 5:
        parser.error("expected the five bundled Smithplates trait models")
    release(args.root, "Smithplates", "Generate HTTP and SQL artifacts.",
            models=bundled, binary=args.bin_dir / "smithplates")
    release(args.root, "smithplates-cli", "Declare commands, arguments and flags.",
            models=[args.models / "smithplates.cli.smithy"])
    release(args.root, "smithplates-cli-rust", "Generate typed Rust commands.",
            binary=args.bin_dir / "smithplates-cli-rust",
            requires=["Smithplates", "smithplates-cli"])
    release(args.root, "smithplates-capn-proto-core", "Declare stable schema IDs and ordinals.",
            models=[args.models / "smithplates.capnp.smithy"])
    release(args.root, "smithplates-capn-proto-rust", "Generate Rust binary codecs.",
            binary=args.bin_dir / "smithplates-capn-proto-rust",
            requires=["smithplates-capn-proto-core"])
    release(args.root, "rusty-smithy", "Inventory the projected Smithy model.",
            binary=args.bin_dir / "rusty-smithy-report")


if __name__ == "__main__":
    main()
