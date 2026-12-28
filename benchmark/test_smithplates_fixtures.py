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
    matching_outputs,
    use_sources,
)


class SuccessDiagnostics(unittest.TestCase):
    key = "rust/http-json-client-api"
    warning = (
        b"@httpProblem on error structure 'example#NotFound' in service 'example#Catalog'"
        b" uses type 'urn:problem:not-found'; prefer an HTTPS URL to human-readable"
        b" documentation (RFC 9457 recommends a URI reference identifying the problem type)\n"
    )
    notices = b"reviewed fixture and executable checksum\n"
    linked_prefix = b"projection public: plugin smithplates::generated: "
    stdin_prefix = b"smithplates: warning: "

    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory()))
        fixture = self.root / "rust/target/fixtures" / self.key
        fixture.mkdir(parents=True)
        (fixture / "settings.json").write_text('{"rust": {}}')
        (fixture / "model.json").write_text("{}")
        self.registered = Registered(Path("/cli"), Path("/cache"), "a" * 64, {})
        self.enterContext(
            patch.object(Registered, "prepare", return_value=(["/cli"], self.notices))
        )

    def run_fixture(self, *, perturb=None):
        def generate(command, cwd, work, model=None):
            if model is not None:
                mode = command[-1].name
                output = command[-1]
                prefix = self.stdin_prefix
            elif command[0] == "/cli":
                mode = "registered"
                output = work / mode / "public/generated"
                prefix = self.linked_prefix + self.stdin_prefix
            else:
                config = json.loads(command[1].read_bytes())
                build_output = Path(config["outputDirectory"])
                mode = build_output.name
                output = build_output / "public/generated"
                prefix = (
                    self.linked_prefix if mode == "smithplates" else self.stdin_prefix
                )
            output.mkdir(parents=True)
            (output / "client.rs").write_text("fn main() {}")
            stdout, stderr = b"", prefix + self.warning
            if perturb is not None and mode == perturb[0]:
                stdout, stderr = perturb[1], perturb[2](stderr)
            if mode == "registered":
                stderr = self.notices + stderr
            return CompletedProcess(command, 0, stdout, stderr)

        with patch("smithplates_fixtures.generate", generate):
            return check(
                "host",
                "generator",
                self.root,
                self.key,
                None,
                self.root,
                self.registered,
            )

    def test_accepts_expected_warning_in_each_wrapper(self):
        self.assertEqual(self.run_fixture(), "match")

    def test_rejects_noisy_success_with_matching_fixture_files(self):
        changes = {
            "stdout": (b"unexpected stdout\n", lambda stderr: stderr),
            "extra": (b"", lambda stderr: stderr + b"unexpected warning\n"),
            "duplicate": (b"", lambda stderr: stderr + stderr),
            "changed": (b"", lambda stderr: stderr.replace(b"HTTPS", b"HTTP")),
            "missing": (b"", lambda stderr: b""),
        }
        for mode in ("reference", "smithplates", "run", "registered"):
            for change, (stdout, stderr) in changes.items():
                with (
                    self.subTest(mode=mode, change=change),
                    self.assertRaisesRegex(ValueError, rf"{mode}.*diagnostics"),
                ):
                    self.run_fixture(perturb=(mode, stdout, stderr))

    def test_matching_outputs_requires_quiet_probe_generation(self):
        (self.root / "client.py").write_text("class Client: pass")
        quiet = CompletedProcess([], 0, b"", b"")
        modes = ("smithplates", "run", "registered")
        for mode in modes:
            for stdout, stderr in ((b"log\n", b""), (b"", b"warning\n")):
                noisy = CompletedProcess([], 0, stdout, stderr)
                runs = [
                    (name, noisy if name == mode else quiet, self.root)
                    for name in modes
                ]
                with (
                    self.subTest(mode=mode, stdout=stdout, stderr=stderr),
                    self.assertRaisesRegex(ValueError, rf"{mode}.*diagnostics"),
                ):
                    list(matching_outputs(runs))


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

    def write_matching_variant(self):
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
            runs.append((mode, CompletedProcess([], 0, b"", b""), output))
        return expected, runs

    def test_agreeing_hosts_must_match_the_java_tree(self):
        expected, runs = self.write_matching_variant()
        with patch("smithplates_fixtures.builds", return_value=runs):
            self.compare_variant()
            expected.write_bytes(b"changed")
            with self.assertRaisesRegex(ValueError, "public/generated/client/items.py"):
                self.compare_variant()

    def test_rejects_registered_variant_diagnostics_when_java_files_match(self):
        _, runs = self.write_matching_variant()
        _, registered, _ = runs[-1]
        registered.stderr = b"unexpected registered warning\n"
        with (
            patch("smithplates_fixtures.builds", return_value=runs),
            self.assertRaisesRegex(ValueError, "registered.*diagnostics"),
        ):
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
