"""Exercise the two trusted jobs with synthetic guest data and local Git only."""

import io
import json
import subprocess
import tempfile
import unittest
from contextlib import redirect_stdout
from dataclasses import replace
from pathlib import Path
from textwrap import dedent
from unittest.mock import patch

import evidence
import report
import workflow
from dependencies import HERE
from test_report import environment, records
from workloads import CASES, SIZES


def frame(*parts):
    return (evidence.encode(list(map(len, parts))) + b"".join(parts)).ljust(
        evidence.DISK, b"\0"
    )


def calibration():
    pins = environment()
    pins.update(size="all", runner_class="kvm-1")
    for size, count in SIZES.items():
        pins["models"][size] = dict(
            pins["models"]["small"], operations=count, files=count
        )
    return pins


def smoke_data():
    env = environment()
    for key in (
        "schema",
        "run_id",
        "policy",
        "size",
        "seed",
        "target_sha",
        "suite_sha",
        "runner",
        "runner_class",
        "rust_cli_sha256",
    ):
        del env[key]
    outputs = json.loads((HERE / "outputs.json").read_text())["standard"]["small"]
    env.update(
        profile="smoke",
        rows=[
            {
                "size": "small",
                "case": case,
                "artifacts": 1,
                "output_sha256": outputs[case],
                "samples": {
                    host: {"wall_ns": 20, "peak_bytes": 10} for host in report.HOSTS
                },
            }
            for case in CASES
        ],
    )
    return env


class WorkflowTests(unittest.TestCase):
    def setUp(self):
        self.pins = calibration()
        self.run = workflow.Run(
            10, 1, "push", "2" * 40, "1" * 40, "refs/tags/v1", "full"
        )

    def full(self):
        rows = []
        for size in SIZES:
            *cases, finish = records(self.pins, size)
            rows.extend(cases)
        return rows + [finish]

    def test_full_tag_handoff_and_replay(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        root = Path(temp.name)
        repo = root / "source.git"
        subprocess.run(["git", "init", "-q", "--bare", "--template=", repo], check=True)
        (root / "environment.json").write_bytes(evidence.encode(self.pins))
        disk = frame(
            evidence.encode(self.pins), b"".join(map(evidence.encode, self.full()))
        )
        execute = subprocess.run

        def fake_vm(args, **kwargs):
            if args[0] != "/usr/bin/qemu-system-x86_64":
                return execute(args, **kwargs)
            self.assertEqual(kwargs["env"], {"PATH": "/usr/bin:/bin"})
            self.assertEqual(args[args.index("-nic") + 1], "none")
            self.assertIn("file=input,if=virtio,format=raw,readonly=on", args)
            self.assertEqual(kwargs["stdin"], subprocess.DEVNULL)
            directory = kwargs["cwd"]
            header, data = (directory / "input").read_bytes().split(b"\n", 1)
            self.assertEqual(json.loads(header)["target_sha"], self.run.target_sha)
            self.assertEqual(data.rstrip(b"\0"), b"source")
            (directory / "output").write_bytes(disk)
            return None

        def select(remote, directory, *inputs):
            (directory / "target.bundle").write_bytes(b"source")
            return self.run.target_sha, self.run.ref, "full"

        output = io.StringIO()
        with (
            patch.multiple(
                workflow, ROOT=root, SPOOL=root, REPO=str(repo.with_suffix(""))
            ),
            patch.object(workflow, "suite_sha", return_value=self.run.suite_sha),
            patch.object(workflow.selection, "select", select),
            patch.object(subprocess, "run", fake_vm),
            redirect_stdout(output),
        ):
            workflow.measure(10, 1, "push", self.run.ref, self.run.target_sha, "", "")
            outputs = dict(
                line.split("=", 1) for line in output.getvalue().splitlines()
            )
            template = (HERE / "benchmark.yml").read_text()
            measure, _, publish = template.partition("\n  publish:\n")
            for name in ("attempt", "digest"):
                self.assertIn(
                    f"{name}: ${{{{ steps.collect.outputs.{name} }}}}", measure
                )
            bindings, _, command = publish.partition("        run: |\n")
            self.assertIn("DIGEST: ${{ needs.measure.outputs.digest }}", bindings)
            self.assertIn(
                "MEASURE_ATTEMPT: ${{ needs.measure.outputs.attempt }}", bindings
            )
            # Expand the template's shell arguments without the installed suite.
            invocation = subprocess.check_output(
                [
                    "/bin/sh",
                    "-ec",
                    'cd() { :; }\nenv() { printf "%s\\n" "$@"; }\n' + dedent(command),
                ],
                env={
                    "FORGEJO_RUN_ID": "10",
                    "FORGEJO_RUN_ATTEMPT": "2",
                    "FORGEJO_RUN_NUMBER": "7",
                    "DIGEST": outputs["digest"],
                    "MEASURE_ATTEMPT": outputs["attempt"],
                },
                text=True,
            ).splitlines()
            run_id, attempt, number, digest = invocation[-4:]
            self.assertEqual(
                (run_id, attempt, number, digest), ("10", "1", "7", outputs["digest"])
            )
            with self.assertRaisesRegex(ValueError, "handoff"):
                workflow.publish_result(10, 1, "7", "wrong")
            (root / "10-2").hardlink_to(root / "10-1")
            with self.assertRaisesRegex(ValueError, "Wrong attempt"):
                workflow.publish_result(10, 2, "7", digest)
            workflow.publish_result(int(run_id), int(attempt), number, digest)

        def read(path):
            return subprocess.check_output(
                ["git", "show", f"benchmark-results:{path}"], cwd=repo
            )

        self.assertIn(b"Latest successful full tag run: [10-1]", read("README.md"))
        directory = f"runs/{self.run.target_sha}/10-1"
        self.assertIn(b"/actions/runs/7", read(f"{directory}/README.md"))
        for name in ("environment.json", "samples.jsonl"):
            (root / name).write_bytes(read(f"{directory}/{name}"))
        self.assertEqual(report.render(root), "complete")
        for name in ("summary.json", "time.svg", "memory.svg"):
            self.assertEqual((root / name).read_bytes(), read(f"{directory}/{name}"))

    def smoke(self, env):
        run = replace(self.run, profile="smoke", event="workflow_dispatch")
        return evidence.render(run, frame(evidence.encode(env)), self.pins)

    def test_smoke_has_no_comparisons(self):
        files = self.smoke(smoke_data())
        self.assertEqual(files.keys(), {"README.md", "smoke.json"})
        self.assertIn(b"no performance conclusions", files["README.md"])

    def test_missing_smoke_peak(self):
        env = smoke_data()
        env["rows"][0]["samples"]["rusty-smithy"]["peak_bytes"] = None
        with self.assertRaises(ValueError):
            self.smoke(env)

    def test_untrusted_identity_text(self):
        env = smoke_data()
        env["rust_cli"] += "\n::warning::data"
        with self.assertRaises(ValueError):
            self.smoke(env)

    def test_unrecognized_nested_field(self):
        env = smoke_data()
        env["native_image"]["logs"] = "private"
        with self.assertRaises(ValueError):
            self.smoke(env)

    def test_incomplete_frame(self):
        with self.assertRaises(ValueError):
            evidence.render(self.run, frame(b"{}"), self.pins)

    def test_oversized_header_claim(self):
        with self.assertRaises(ValueError):
            evidence.unpack(b"[80000,1]\n".ljust(evidence.DISK, b"\0"), "full")

    def test_duplicate_key(self):
        with self.assertRaises(ValueError):
            evidence.unpack(frame(b'{"a":1,"a":2}'), "smoke")

    def test_wrong_target(self):
        run = replace(self.run, target_sha="3" * 40)
        with self.assertRaises(ValueError):
            evidence.check_identity(run, self.pins, self.pins)

    def test_partial_schedule(self):
        with self.assertRaises(ValueError):
            list(evidence.samples(b"{}\n"))

    def test_failed_sample(self):
        rows = self.full()
        rows[1]["status"] = "timeout"
        with self.assertRaises(ValueError):
            list(evidence.samples(b"".join(map(evidence.encode, rows))))

    def test_unrecognized_sample_field(self):
        rows = self.full()
        rows[1]["logs"] = "should not appear"
        with self.assertRaises(ValueError):
            list(evidence.samples(b"".join(map(evidence.encode, rows))))
