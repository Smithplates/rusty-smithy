"""Exercise the correctness gates without downloading tools or launching a JVM."""

import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from smoke import compare, invoke, run_case
from workloads import CLIENT, artifacts, commands, digest, verify_document


class WorkloadTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.output = self.root / "out"
        self.model = self.output / "source/model/model.json"
        self.model.parent.mkdir(parents=True)

    def test_skipped_plugin_cannot_reuse_previous_build(self):
        self.model.write_text('{"smithy":"2.0","shapes":{}}')
        with (
            patch("smoke.WORK", self.root),
            self.assertRaisesRegex(ValueError, "No output"),
        ):
            invoke([sys.executable, "-c", "pass"], {}, {}, "model", None)

    def test_native_image_mismatch_stops_before_sampling(self):
        hosts = commands("model", {"smithy-aws-traits": "traits.jar"}, "rust", "native")
        with patch("smoke.invoke") as run:
            run.side_effect = [
                ({"model.json": b"one"}, {}),
                ({"model.json": b"two"}, {}),
            ]
            with self.assertRaisesRegex(ValueError, "Artifact mismatch"):
                run_case("model", {}, {"smithy-aws-traits": "traits.jar"}, hosts, None)
            self.assertEqual(run.call_count, 2)

    def test_linked_providers_run_without_java_classpath(self):
        hosts = commands(
            CLIENT, {"plugin": "provider.jar"}, "rust", "native", "classes"
        )
        native = hosts["smithy-graalvm-native"]
        self.assertEqual(native[0], "native")
        self.assertNotIn("provider.jar", native)
        self.assertIn("provider.jar", hosts["smithy-jvm"])
        self.assertIn("--bridge-classes", hosts["rusty-smithy"])
        self.assertNotIn("classes", native)

    def test_empty_artifact(self):
        self.model.touch()
        with self.assertRaisesRegex(ValueError, "empty artifact"):
            artifacts(self.output, "model")

    def test_unexpected_file(self):
        self.model.write_text("{}")
        self.model.with_suffix(".txt").write_text("extra")
        with self.assertRaisesRegex(ValueError, "Expected only"):
            artifacts(self.output, "model")

    def test_input_cannot_stand_in_for_output(self):
        self.model.symlink_to(__file__)
        with self.assertRaisesRegex(ValueError, "Symlink"):
            artifacts(self.output, "model")

    def test_ignore_json_layout_but_preserve_list_order(self):
        self.model.write_text('{"smithy":"2.0","metadata":{"items":[1,2]}}')
        expected = artifacts(self.output, "model")
        self.model.write_text('{"metadata": {"items": [1, 2]}, "smithy": "2.0"}')
        compare(expected, artifacts(self.output, "model"))
        self.model.write_text('{"metadata": {"items": [2, 1]}, "smithy": "2.0"}')
        with self.assertRaisesRegex(ValueError, "model.json"):
            compare(expected, artifacts(self.output, "model"))

    def test_equal_but_incomplete_models(self):
        service = {"operations": [], "traits": {"aws.protocols#restJson1": {}}}
        model = {"shapes": {"benchmark.example#Catalog": service}}
        with self.assertRaisesRegex(ValueError, "operation count"):
            verify_document("model", model, 1)

    def test_duplicate_keys_cannot_hide_conflicts(self):
        self.model.write_text('{"shapes":{"a#Shape":{},"a#Shape":{"type":"string"}}}')
        with self.assertRaisesRegex(ValueError, "Duplicate JSON key: a#Shape"):
            artifacts(self.output, "model")

    def test_generator_must_receive_the_verified_model(self):
        output = self.output / "source/types"
        output.mkdir()
        (output / "types.rs").write_text("pub struct Item;")
        (output / "stdin.json").write_text('{"shapes":{}}')
        expected = digest(
            {"model.json": b'{"shapes":{"example#Api":{"type":"service"}}}'}
        )
        with self.assertRaisesRegex(ValueError, "stdin differs"):
            artifacts(self.output, "types", expected)

    def test_measured_code_must_match_verified_code(self):
        code = (
            "from pathlib import Path; p = Path('out/source/types'); "
            "p.mkdir(parents=True); (p / 'types.rs').write_text('pub struct Wrong;')"
        )
        with (
            patch("smoke.WORK", self.root),
            self.assertRaisesRegex(ValueError, "types.rs"),
        ):
            invoke(
                [sys.executable, "-c", code],
                {},
                {},
                "types",
                None,
                {"types.rs": b"pub struct Expected;"},
            )


if __name__ == "__main__":
    unittest.main()
