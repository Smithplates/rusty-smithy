"""Check the paired Rust host workloads without launching binaries."""

import json
import subprocess
import sys
import unittest
from itertools import pairwise
from pathlib import Path
from tempfile import TemporaryDirectory
from unittest.mock import patch

import smithplates_adapter as adapter


class AdapterTests(unittest.TestCase):
    def test_catalog_uses_example_verbatim(self):
        files = adapter.inputs_for("catalog")
        for name in ("model.smithy", "smithy-build.json"):
            self.assertEqual(files[name], (adapter.CATALOG / name).read_bytes())

    def test_combined_reuses_both_standalone_inputs(self):
        combined = adapter.inputs_for("combined")
        build = json.loads(combined["smithy-build.json"])
        public = build["projections"]["public"]
        self.assertEqual(public["transforms"][0]["name"], "excludeShapesByTag")
        for case, alias in (("http", "client"), ("sql", "storage")):
            files = adapter.inputs_for(case)
            self.assertEqual(files[f"{case}.smithy"], combined[f"{case}.smithy"])
            config = json.loads(files["smithy-build.json"])
            key = f"smithplates::{alias}"
            self.assertEqual(
                config["projections"]["public"]["plugins"],
                {key: public["plugins"][key]},
            )
        http = public["plugins"]["smithplates::client"]["python"]["http"]
        self.assertEqual(http["server"]["webFramework"], "fastapi")
        self.assertEqual(http["client"]["httpLibrary"], "httpx")
        self.assertEqual(combined["http.smithy"].count(b"@httpLabel"), 300)
        self.assertEqual(combined["sql.smithy"].count(b"@sqlDerive"), 384)

    def test_stdin_preserves_per_alias_settings(self):
        inputs = adapter.inputs_for("combined")
        config = json.loads(inputs["smithy-build.json"])
        expected = config["projections"]["public"]["plugins"]

        def measure(command, cwd, parent, *, env):
            build = json.loads(Path(command[1]).read_bytes())
            plugins = build["projections"]["public"]["plugins"]
            self.assertEqual(set(plugins), {"run::client", "run::storage"})
            for alias in ("client", "storage"):
                exe, flag, path = plugins[f"run::{alias}"]["command"]
                self.assertEqual((exe, flag), ("/smithplates", "--settings"))
                self.assertEqual(
                    json.loads(Path(path).read_bytes()),
                    expected[f"smithplates::{alias}"],
                )
            return 1, None

        with patch.object(adapter, "measure", measure):
            adapter.invoke("/host", "/smithplates", inputs, None)

    def test_scale_only_changes_http(self):
        small = adapter.inputs_for("combined", 2)
        self.assertEqual(small["http.smithy"].count(b"@httpLabel"), 2)
        self.assertIn(b"GetItem001", small["http.smithy"])
        self.assertEqual(small["sql.smithy"], adapter.inputs_for("sql")["sql.smithy"])

    def test_rejects_cross_alias_output(self):
        with self.assertRaisesRegex(ValueError, "Unexpected output"):
            adapter.verify("combined", {"public/client/db/v1_initial_schema.sql": b"x"})

    def test_client_alone_cannot_satisfy_server_coverage(self):
        with (
            patch.object(adapter, "verify_smithplates"),
            self.assertRaisesRegex(ValueError, "FastAPI routes"),
        ):
            adapter.verify_http({})

    def test_incomplete_sql_repository_is_rejected(self):
        files = {
            "db/v1_initial_schema.sql": b"".join(
                f"CREATE TABLE entity_{i} (id INTEGER PRIMARY KEY AUTOINCREMENT);\n".encode()
                for i in range(4)
            ),
            "src/example/sqlite/store0_aiosqlite.py": b"async def insert_entity0(): pass",
        }
        with (
            patch.object(adapter, "TABLES", 4),
            self.assertRaisesRegex(ValueError, "CRUD"),
        ):
            adapter.verify_sql(files)


class RuntimeSourceTests(unittest.TestCase):
    def setUp(self):
        self.root = Path(self.enterContext(TemporaryDirectory())).resolve()
        self.templates = {
            "py_models/structure.py": b"http",
            "py_bindings/operation_bindings.py": b"bindings",
            "httpx/client_registry.txt": b"registry",
            "sql_models/protocol.py.askama": b"sql",
            "sql_repo/method.py.askama": b"method",
        }
        for name, data in self.templates.items():
            path = self.root / name
            path.parent.mkdir()
            path.write_bytes(data)
        self.calls = []
        self.probes = []
        self.ignore = None
        self.parent = self.root / "memory"
        self.enterContext(
            patch.object(adapter, "memory_parent", return_value=self.parent)
        )
        self.enterContext(patch.object(adapter, "measure", self.measure))

    def settings(self, command):
        config = json.loads(Path(command[1]).read_bytes())
        plugins = config["projections"]["public"]["plugins"]
        stdin = "run::client" in plugins
        roots = set()
        for alias in ("client", "storage"):
            if stdin:
                path = plugins[f"run::{alias}"]["command"][2]
                settings = json.loads(Path(path).read_bytes())
            else:
                settings = plugins[f"smithplates::{alias}"]
            python = settings["python"]
            directory = python.get("templateSourcesDirectory")
            self.assertIs(
                python.get("enableExternalTemplates"), True if directory else None
            )
            roots.add(Path(directory) if directory else None)
        self.assertEqual(len(roots), 1)
        return "stdin" if stdin else "adapter", roots.pop()

    def probe(self, mode, root, cwd):
        self.assertTrue(root.is_absolute())
        self.probes.append((mode, root))
        for alias, names in adapter.PROBES.items():
            for name in names:
                if (mode, name) != self.ignore:
                    marker = (root / name).read_bytes().splitlines()[-1]
                    path = cwd / "out/public" / alias / "src" / name
                    path.parent.mkdir(parents=True, exist_ok=True)
                    path.write_bytes(marker)

    def measure(self, command, cwd, parent, *, env, **streams):
        mode, root = self.settings(command)
        if root is not None and root != self.root:
            self.assertIsNone(parent)
            self.assertEqual(set(streams), {"stdout", "stderr"})
            self.probe(mode, root, cwd)
            return 1000, None

        self.assertEqual(parent, self.parent)
        self.assertEqual(set(streams), {"stdout", "stderr"} if self.probes else set())
        if root is not None:
            mode += "_external"
        self.calls.append(mode)
        paths = {
            "client/src/example/catalog/client/items_client.py": b"async def read_item(",
            "storage/db/v1_initial_schema.sql": b"CREATE TABLE items",
        }
        for name, data in paths.items():
            path = cwd / "out/public" / name
            path.parent.mkdir(parents=True)
            path.write_bytes(data)
        return len(self.calls), None

    def benchmark(self, *extra):
        argv = ["benchmark", "--host", __file__, "--smithplates", __file__]
        argv.extend(["--samples", "4", *extra])
        with patch.object(sys, "argv", argv), patch("builtins.print") as output:
            adapter.main()
        return json.loads(output.call_args.args[0])

    def test_bundled_only_keeps_original_order_and_sample_count(self):
        report = self.benchmark()
        self.assertEqual(self.probes, [])
        self.assertEqual(self.calls, ["adapter", "stdin", "stdin", "adapter"] * 2)
        self.assertNotIn("template_sources_sha256", report)

    def test_runtime_checks_both_hosts_then_discards_two_warmups(self):
        (self.root / "unrelated.py").touch()
        report = self.benchmark("--template-sources", str(self.root))
        self.assertEqual([mode for mode, _ in self.probes], ["adapter", "stdin"])
        self.assertFalse(any(root.exists() for _, root in self.probes))
        self.assertEqual(adapter.template_files(self.root), self.templates)
        self.assertEqual(
            report["template_sources_sha256"], adapter.digest(self.templates)
        )
        self.assertEqual(report["warmup_rounds"], 2)
        self.assertEqual(len(self.calls), 24)
        orders = report["orders"]
        self.assertEqual(self.calls[8:], [mode for row in orders for mode in row])
        for slot in zip(*orders):
            self.assertEqual(set(slot), set(report["samples"]))
        self.assertEqual(len({pair for row in orders for pair in pairwise(row)}), 12)
        for mode, samples in report["samples"].items():
            expected = [i for i, name in enumerate(self.calls[8:], 9) if name == mode]
            self.assertEqual([s["wall_ns"] for s in samples], expected)
        ratios = report["median_ratios"]
        self.assertEqual(ratios["adapter/stdin"], {"wall_ns": (22 / 24 + 16 / 15) / 2})

    def test_missing_sql_marker_in_stdin_stops_before_sampling(self):
        self.ignore = ("stdin", "sql_models/protocol.py.askama")
        with self.assertRaisesRegex(ValueError, "stdin.*sql_models/protocol"):
            self.benchmark("--template-sources", str(self.root))
        self.assertEqual(self.calls, [])
        self.assertFalse(self.probes[-1][1].exists())

    def test_probe_rejects_stderr_before_sampling(self):
        def noisy_probe(command, cwd, parent, **kwargs):
            result = self.measure(command, cwd, parent, **kwargs)
            kwargs["stderr"].write(b"warning")
            return result

        with (
            patch.object(adapter, "measure", noisy_probe),
            self.assertRaisesRegex(ValueError, "adapter.*stderr.*warning"),
        ):
            self.benchmark("--template-sources", str(self.root))
        self.assertEqual(self.calls, [])

    def test_bundled_warmup_rejects_stdout(self):
        def noisy(*args, **kwargs):
            result = self.measure(*args, **kwargs)
            if self.calls and self.calls[-1] == "stdin":
                kwargs["stdout"].write(b"\n")
            return result

        with (
            patch.object(adapter, "measure", noisy),
            self.assertRaisesRegex(ValueError, "stdin.*stdout"),
        ):
            self.benchmark("--template-sources", str(self.root))
        self.assertLessEqual(len(self.calls), 4)

    def test_external_sample_rejects_binary_stderr(self):
        def noisy(*args, **kwargs):
            result = self.measure(*args, **kwargs)
            if len(self.calls) > 8 and self.calls[-1] == "adapter_external":
                kwargs["stderr"].write(b"\xff")
            return result

        with (
            patch.object(adapter, "measure", noisy),
            self.assertRaisesRegex(ValueError, "adapter_external.*stderr"),
        ):
            self.benchmark("--template-sources", str(self.root))

    def test_preserves_process_failure_and_diagnostics(self):
        def fail(command, cwd, parent, **kwargs):
            kwargs["stderr"].write(b"failed")
            raise subprocess.CalledProcessError(7, command)

        with (
            patch.object(adapter, "measure", fail),
            self.assertRaises(subprocess.CalledProcessError) as error,
        ):
            self.benchmark("--template-sources", str(self.root))
        self.assertEqual(error.exception.returncode, 7)
        self.assertIn("failed", error.exception.__notes__[0])

    def test_stdin_probe_timeout_stops_before_sampling(self):
        def time_out(command, cwd, parent, **kwargs):
            result = self.measure(command, cwd, parent, **kwargs)
            if self.probes[-1][0] == "stdin":
                kwargs["stderr"].write(b"generator stalled")
                raise subprocess.TimeoutExpired(command, 120)
            return result

        with (
            patch.object(adapter, "measure", time_out),
            self.assertRaises(subprocess.TimeoutExpired) as error,
        ):
            self.benchmark("--template-sources", str(self.root))
        self.assertEqual(self.calls, [])
        self.assertFalse(self.probes[-1][1].exists())
        self.assertIn(
            "stdin wrote to stderr: b'generator stalled'", error.exception.__notes__
        )

    def test_rejects_source_changes_during_sampling(self):
        def change(*args, **kwargs):
            if len(self.calls) == 9:
                (self.root / "sql_repo/method.py.askama").write_bytes(b"changed")
            return self.measure(*args, **kwargs)

        with (
            patch.object(adapter, "measure", change),
            self.assertRaisesRegex(ValueError, "sources changed"),
        ):
            self.benchmark("--template-sources", str(self.root))

    def test_compares_external_bytes_against_warmup(self):
        def change(command, cwd, parent, **kwargs):
            result = self.measure(command, cwd, parent, **kwargs)
            if self.calls.count("adapter_external") == 4:
                (cwd / "out/public/storage/db/v1_initial_schema.sql").write_bytes(b"x")
            return result

        with (
            patch.object(adapter, "measure", change),
            self.assertRaisesRegex(ValueError, "Artifact mismatch.*schema.sql"),
        ):
            self.benchmark("--template-sources", str(self.root))
