"""Exercise the boundary between the local fixture and the installed CLI."""

import json
import unittest
from pathlib import Path
from subprocess import CompletedProcess
from tempfile import TemporaryDirectory
from unittest.mock import Mock

from registered import COORDINATE, HOST, Registered


class RegisteredTests(unittest.TestCase):
    def setUp(self):
        self.project = Path(self.enterContext(TemporaryDirectory())) / "project"
        self.project.mkdir()
        self.build = self.project / "smithy-build.json"
        self.fixture = Registered(
            Path("/stock"), Path("/cache"), "a" * 64, {"traits.smithy": "b" * 64}
        )
        self.source = {
            "id": "fixture",
            "repository": "example/catalog",
            "gitRef": "main",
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
        run = Mock(
            side_effect=[
                CompletedProcess([], 0, b"", b""),
                CompletedProcess([], 0, (digest + "\n").encode(), notices),
            ]
        )
        command, expected = self.fixture.prepare(self.build, {}, "report", runner=run)
        fetch, plan = run.call_args_list
        fetch_action, fetch_command = fetch.args
        plan_action, plan_command = plan.args
        self.assertEqual((fetch_action, fetch_command[3]), ("fetch", "fetch"))
        self.assertIn("--offline", fetch_command)
        self.assertEqual((plan_action, plan_command[3]), ("plan", "plan"))
        self.assertEqual(command[3], "build")
        self.assertEqual(command[4:-4], plan_command[4:])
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
