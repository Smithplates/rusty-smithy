"""Run the installed CLI against the disposable Smithplates catalog."""

import json
import re
from dataclasses import dataclass
from pathlib import Path

from native_image import checksum

HOST = "x86_64-unknown-linux-gnu"
REGISTRY = {"id": "fixture", "repository": "example/catalog", "ref": "main"}
COORDINATE = "example/tools:v1.0.0"


@dataclass(frozen=True)
class Registered:
    cli: Path
    cache: Path
    executable: str
    models: dict[str, str]

    @classmethod
    def from_checkout(cls, cli, cache, binary, root):
        traits = root / "rust/traits/models"
        models = {path.name: checksum(path) for path in traits.glob("*.smithy")}
        if not models:
            raise ValueError(f"No Smithplates models under {traits}")
        return cls(
            cli.resolve(strict=True),
            cache.resolve(strict=True),
            checksum(binary),
            models,
        )

    def check_lock(self, lock):
        packages = lock["packages"]
        if set(packages) != {COORDINATE}:
            raise ValueError("Expected the fixture generator alone")
        entry = packages[COORDINATE]
        if not entry["review"]:
            raise ValueError("Missing fixture review")
        source = entry["review"]["source"]
        manifest = entry["pin"]["manifest"]
        (plugin,) = manifest["plugins"]
        target = plugin["targets"][HOST]
        if (
            source["id"] != REGISTRY["id"]
            or source["repository"] != REGISTRY["repository"]
            or source["gitRef"] != REGISTRY["ref"]
            or plugin["name"] != "smithplates"
            or plugin["args"] != ["--settings", "{settings}", "--output", "{output}"]
            or target["sha256"] != self.executable
            or len(manifest["models"]) != len(self.models)
            or {m["asset"]: m["sha256"] for m in manifest["models"]} != self.models
        ):
            raise ValueError(
                "Registered generator or models differ from fixture inputs"
            )
        return (
            f"{COORDINATE}: reviewed by {source['repository']}@{source['gitRef']} ({source['commit']})\n"
            f"  smithplates ({HOST}): {target['asset']} sha256 {self.executable}\n"
        ).encode()

    def prepare(self, build, config, alias, *, runner):
        """Return approved build argv and expected notices for the fixture.

        Call runner(action, argv) for fetch and plan. It raises on command
        failure and returns a result with byte-valued stdout and stderr.
        """
        github = {"dependencies": [COORDINATE], "repositories": [REGISTRY]}
        build.write_text(json.dumps(dict(config, github=github)))
        cli = [str(self.cli), "--cache-dir", str(self.cache)]
        trust = f"{REGISTRY['id']}={REGISTRY['repository']}@{REGISTRY['ref']}"
        policy = ["-c", str(build), "--trust-registry", trust]
        select = ["--projection", "public", "--plugin", alias]

        def run(action, *flags):
            return runner(action, [*cli, action, *policy, *flags])

        run("fetch", "--offline")
        notices = self.check_lock(
            json.loads(build.with_name("rusty-smithy.lock").read_bytes())
        )
        plan = run("plan", *select)
        if plan.stderr != notices or not re.fullmatch(rb"[0-9a-f]{64}\n", plan.stdout):
            raise ValueError(
                f"Unexpected fixture plan: {plan.stderr!r} {plan.stdout!r}"
            )
        return [
            *cli,
            "build",
            *policy,
            *select,
            "--offline",
            "--locked",
            "--approve-plan",
            plan.stdout.decode().strip(),
        ], notices
