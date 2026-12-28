"""Exercise the boundary between the local fixture and the installed CLI."""

import json
import unittest
from pathlib import Path
from subprocess import CompletedProcess
from tempfile import TemporaryDirectory
from unittest.mock import patch

from registered import COORDINATE, HOST, Registered


class RegisteredTests(unittest.TestCase):
    def setUp(self):
        self.cwd = Path(self.enterContext(TemporaryDirectory()))
        self.project = self.cwd / "project"
        self.project.mkdir()
        self.build = self.project / "smithy-build.json"
        self.fixture = Registered(
            Path("/stock"), Path("/cache"), "a" * 64, {"traits.smithy": "b" * 64}
        )
        self.source = {
            "id": "fixture",
            "repository": "example/catalog",
            "gitRef": "db",
            "commit": "c" * 40,
        }
        self.target = {"asset": "generator", "sha256": self.fixture.executable}
        self.model = {"asset": "traits.smithy", "sha256": "b" * 64}
        self.manifest = {
            "models": [self.model],
            "plugins": [
                {
                    "name": "smithplates",
                    "args": ["--settings", "{settings}", "--output", "{output}"],
                    "targets": {HOST: self.target},
                }
            ],
        }
        self.entry = {
            "review": {"source": self.source},
            "pin": {"manifest": self.manifest},
        }
        self.lock = {"packages": {COORDINATE: self.entry}}

    def test_plan_and_execution_select_same_projection_and_alias(self):
        notices = self.fixture.check_lock(self.lock)
        digest = "d" * 64
        (self.project / "rusty-smithy.lock").write_text(json.dumps(self.lock))
        with patch("registered.subprocess.run") as run:
            run.side_effect = [
                CompletedProcess([], 0, b"", b""),
                CompletedProcess([], 0, (digest + "\n").encode(), notices),
            ]
            command, expected = self.fixture.prepare(self.build, {}, "report", self.cwd)
        fetch, plan = run.call_args_list
        self.assertEqual(fetch.args[0][3], "fetch")
        self.assertIn("--offline", fetch.args[0])
        self.assertEqual(plan.kwargs["cwd"], self.cwd)
        self.assertEqual(plan.args[0][3], "plan")
        self.assertEqual(command[3], "build")
        self.assertEqual(command[4:-4], plan.args[0][4:])
        self.assertEqual(
            command[-8:],
            [
                "--projection",
                "public",
                "--plugin",
                "report",
                "--offline",
                "--locked",
                "--approve-plan",
                digest,
            ],
        )
        self.assertEqual(expected, notices)
        self.assertEqual(
            json.loads(self.build.read_text())["github"]["dependencies"], [COORDINATE]
        )

    def test_rejects_different_executable(self):
        self.target["sha256"] = "e" * 64
        with self.assertRaisesRegex(ValueError, "differ"):
            self.fixture.check_lock(self.lock)

    def test_rejects_different_model(self):
        self.model["asset"] = "other.smithy"
        with self.assertRaisesRegex(ValueError, "differ"):
            self.fixture.check_lock(self.lock)

    def test_rejects_unregistered_package(self):
        self.entry["review"] = None
        with self.assertRaisesRegex(ValueError, "review"):
            self.fixture.check_lock(self.lock)
