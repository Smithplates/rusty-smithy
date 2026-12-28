"""Offline replay must only replace generated output."""

import json
import tempfile
import unittest
from pathlib import Path

import report
from test_report import environment, records


class ReplayTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name)
        self.env = self.directory / "environment.json"
        self.samples = self.directory / "samples.jsonl"

    def test_missing_input_withdraws_previous_comparison(self):
        env = environment()
        self.env.write_text(json.dumps(env))
        self.samples.write_text("".join(json.dumps(row) + "\n" for row in records(env)))
        self.assertEqual(report.render(self.directory), "complete")
        self.samples.unlink()
        with self.assertRaisesRegex(ValueError, "samples.jsonl"):
            report.render(self.directory)
        self.assertEqual(list(self.directory.iterdir()), [self.env])

    def test_unrelated_files_survive_invalid_input(self):
        self.env.write_text("{}")
        self.samples.touch()
        readme = self.directory / "README.md"
        readme.write_text("local notes")
        chart = self.directory / "time.svg"
        chart.symlink_to(readme)
        with self.assertRaisesRegex(ValueError, "unrelated"):
            report.render(self.directory)
        self.assertEqual(readme.read_text(), "local notes")
        self.assertTrue(chart.is_symlink())
