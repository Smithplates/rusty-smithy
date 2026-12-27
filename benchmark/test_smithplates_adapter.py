"""Check the paired Rust host workloads without launching binaries."""

import json
import unittest
from pathlib import Path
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
