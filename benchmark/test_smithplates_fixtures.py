"""Check fixture template selection and catalog host diagnostics."""

import json
import unittest
from collections import Counter
from pathlib import Path
from subprocess import CompletedProcess
from tempfile import TemporaryDirectory
from unittest.mock import patch

from registered import Registered
from smithplates_fixtures import (
    builds,
    check,
    check_variants,
    matches_failures,
    use_sources,
)


class RegisteredFixtures(unittest.TestCase):
    def test_unexpected_fetch_diagnostics_stop_before_plan(self):
        fixture = Registered(Path("/cli"), Path("/cache"), "a" * 64, {})
        quiet = CompletedProcess([], 0, b"", b"")
        noisy = CompletedProcess([], 0, b"", b"unexpected warning")
        runs = builds("host", "generator", Path.cwd(), Path("model"), {}, fixture)
        with (
            patch("smithplates_fixtures.generate", side_effect=[quiet, quiet, noisy]),
            self.assertRaisesRegex(ValueError, "fetch.*unexpected warning"),
        ):
            list(runs)


class ValidatedFixtures(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))
        self.case = self.root / "python/items"

    def compare_variant(self):
        check_variants(
            self.root, {"python/items": "Target"}, None, None, self.root, None, None
        )

    def write_case(self):
        self.case.mkdir(parents=True)
        (self.case / "settings.json").write_text("{}")
        (self.case / "variant.smithy").touch()

    def test_requires_all_rejected_models_to_have_counterparts(self):
        with self.assertRaisesRegex(ValueError, "python/items"):
            self.compare_variant()

    def test_rejects_missing_java_output_before_generation(self):
        self.write_case()
        with self.assertRaisesRegex(ValueError, "Missing Java output for python/items"):
            self.compare_variant()

    def test_agreeing_hosts_must_match_the_java_tree(self):
        self.write_case()
        expected = self.case / "build/source/generated/client/items.py"
        expected.parent.mkdir(parents=True)
        expected.write_bytes(b"original")
        runs = []
        for mode in ("smithplates", "run", "registered"):
            output = self.root / mode
            actual = output / "public/generated/client/items.py"
            actual.parent.mkdir(parents=True)
            actual.write_bytes(expected.read_bytes())
            runs.append((mode, CompletedProcess([], 0), output))
        with patch("smithplates_fixtures.builds", return_value=runs):
            self.compare_variant()
            expected.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "public/generated/client/items.py"):
                self.compare_variant()


class TemplateSources(unittest.TestCase):
    def test_java_stays_bundled_in_both_hosts_with_sources(self):
        root = Path(self.enterContext(TemporaryDirectory()))
        key = "java/sql-entities"
        fixture = root / "rust/target/fixtures" / key
        fixture.mkdir(parents=True)
        options = {"java": {"sql": {}}}
        (fixture / "settings.json").write_text(json.dumps(options))
        (fixture / "model.json").write_text("{}")
        calls = []

        def generate(command, cwd, work, model=None):
            if model is not None:
                output = command[-1]
                calls.append("reference")
                self.assertEqual(command[2], fixture / "settings.json")
            else:
                build = json.loads(command[1].read_bytes())
                output = Path(build["outputDirectory"]) / "public/generated"
                plugins = build["projections"]["public"]["plugins"]
                ((plugin, settings),) = plugins.items()
                calls.append(plugin)
                if plugin == "run::generated":
                    settings = json.loads(Path(settings["command"][-1]).read_bytes())
                self.assertEqual(settings, options)
            output.mkdir(parents=True)
            (output / "Account.java").write_text("class Account {}")
            return CompletedProcess(command, 0, b"", b"")

        with patch("smithplates_fixtures.generate", generate):
            self.assertEqual(check("host", "cli", root, key, None, root), "match")
        self.assertEqual(
            calls, ["reference", "smithplates::generated", "run::generated"]
        )

    def test_runtime_languages_enable_supplied_sources(self):
        for language in ("python", "typescript", "rust"):
            with self.subTest(language=language):
                options = {language: {}}
                self.assertTrue(use_sources(options, language, Path("pages")))
                self.assertIs(options[language]["enableExternalTemplates"], True)
                self.assertEqual(options[language]["templateSourcesDirectory"], "pages")


class TargetDiagnostics(unittest.TestCase):
    message = "ERROR: invalid operation input target example#ClientMessage"
    source = "model.smithy at bytes 1..7"

    def test_rejects_longer_target_id(self):
        stderr = f'Error: "{self.source}: {self.message}V2"'
        self.assertFalse(matches_failures(stderr, "Target", Counter([self.message])))

    def test_counts_repeated_targets_with_optional_related_locations(self):
        line = f"{self.source}: {self.message}"
        stderr = f'Error: "{line} (related: {self.source})\\n{line}\\n{line}"'
        self.assertTrue(matches_failures(stderr, "Target", Counter({self.message: 3})))
        self.assertFalse(matches_failures(stderr, "Target", Counter({self.message: 2})))
