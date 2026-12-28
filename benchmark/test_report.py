"""Synthetic observations only. No generator binaries or network access."""

import json
import subprocess
import tempfile
import unittest
from itertools import permutations
from pathlib import Path
from unittest.mock import patch
from xml.etree import ElementTree

import full
import report
import smoke
from dependencies import HERE
from measure import CPU_FIELDS, OutOfMemory
from native_image import checksum


def environment():
    sha = "a" * 64
    return {
        "schema": 1,
        "run_id": "c" * 32,
        "profile": "full",
        "suite": "standard",
        "size": "small",
        "seed": 31,
        "target_sha": "1" * 40,
        "suite_sha": "2" * 40,
        "policy": report.POLICY,
        "runner_class": "synthetic",
        "runner": {
            "kernel": "6.12.0-test",
            "machine": "x86_64",
            "python": "3.11.0",
            "affinity": [0, 2],
            "limits": [
                {
                    "cpu.max": "200000 100000",
                    "memory.max": "4194304",
                    "memory.swap.max": "0",
                },
                {
                    "cpu.max": "max 100000",
                    "memory.max": "max",
                    "memory.swap.max": "max",
                },
            ],
        },
        "bridge": {"mode": "source"},
        "models": {"small": {"operations": 1, "files": 1, "bytes": 900, "sha256": sha}},
        "java_logging": "SEVERE",
        "smithy": "smithy-cli-1.71.0.jar",
        "rust_cli": "rusty-smithy 0.1.0",
        "rust_cli_sha256": sha,
        "jvms": {
            host: {
                "vendor": "Oracle Corporation",
                "version": "GraalVM 25" if graal else "OpenJDK 25",
                "flags": {
                    "UseCompiler": "true",
                    "UseJVMCICompiler": "true" if graal else "false",
                    "TieredStopAtLevel": "4",
                },
                "launcher_sha256": sha,
            }
            for host, graal in (("smithy-jvm", False), ("smithy-graalvm-jvm", True))
        },
        "native_image": {
            "compiler": "native-image 25\nOracle GraalVM 25",
            "flags": ["--no-fallback", "-march=compatibility", "-O2"],
            "jars_sha256": sha,
            "image_sha256": sha,
        },
        "digests": {
            "rusty-smithy": sha,
            "smithy-benchmark-types": sha,
            "jars.sha256": sha,
            "outputs.json": checksum(HERE / "outputs.json"),
            "package-lock.json": sha,
        },
    }


def records(env, size="small"):
    common = {
        "schema": 1,
        "environment_sha256": report.fingerprint(env),
        "status": "ok",
    }
    outputs = json.loads((HERE / "outputs.json").read_text())["standard"][size]
    for case in report.SUITES["standard"]:
        group = dict(
            **common,
            size=size,
            case=case,
            artifacts=1,
            output_bytes=9,
            output_sha256=outputs[case],
        )
        yield dict(**group, phase="preflight")
        for slot in report.schedule(31, size, case):
            n = slot["pair"] if slot["phase"] == "sample" else 1000
            millis = {
                "smithy-jvm": 1,
                "smithy-graalvm-jvm": n,
                "smithy-graalvm-native": 10 if n <= 12 else 1,
                "rusty-smithy": n,
            }
            yield dict(
                **group,
                **slot,
                wall_ns=millis[slot["host"]] * 1_000_000,
                peak_bytes=n << 20,
                cpu_stat=dict.fromkeys(CPU_FIELDS, 1),
                memory_events={"oom": 0, "oom_kill": 0},
            )
    yield dict(**common, phase="finish")


class ReportTests(unittest.TestCase):
    def setUp(self):
        self.env = environment()
        self.rows = list(records(self.env))

    def test_schedule_covers_every_order_once(self):
        def orders(seed):
            return [
                s["host"]
                for s in report.schedule(seed, "small", "model")
                if s["phase"] == "sample"
            ]

        hosts = orders(31)
        self.assertNotEqual(hosts, orders(32))
        self.assertEqual(hosts, orders(31))
        self.assertCountEqual(zip(*[iter(hosts)] * 4), permutations(report.HOSTS))

    def test_fixed_samples_replay_and_diagnostic_replacement(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            (directory / "environment.json").write_text(json.dumps(self.env))
            samples = directory / "samples.jsonl"
            samples.write_text("".join(json.dumps(r) + "\n" for r in self.rows))
            self.assertEqual(report.render(directory), "complete")
            files = {p: p.read_bytes() for p in directory.iterdir()}
            self.assertEqual(report.render(directory), "complete")
            self.assertEqual(files, {p: p.read_bytes() for p in directory.iterdir()})
            case = json.loads((directory / "summary.json").read_text())["cases"][0]
            rust = case["hosts"]["rusty-smithy"]
            self.assertEqual(rust["count"], 24)
            self.assertEqual(rust["throttled"], 24)
            self.assertEqual(
                rust["wall_ms"],
                {"median": 12.5, "q1": 6.75, "q3": 18.25, "iqr": 11.5, "p95": 22.85},
            )
            self.assertEqual(rust["peak_mib"], {"median": 12.5, "max": 24})
            ratios = case["ratios"]
            self.assertEqual(
                ratios["smithy-jvm"]["wall"], {"median": 12.5, "ci95": [8, 17.5]}
            )
            self.assertEqual(ratios["smithy-graalvm-jvm"]["peak"]["ci95"], [1, 1])
            # Within-round median (1.2 + 13) / 2 differs from 12.5 / 5.5.
            self.assertEqual(ratios["smithy-graalvm-native"]["wall"]["median"], 7.1)
            for path in ("time.svg", "memory.svg"):
                svg = ElementTree.parse(directory / path)
                self.assertEqual(svg.getroot().get("role"), "img")
                self.assertIsNotNone(svg.find("{*}desc"))
                self.assertIsNotNone(svg.find("{*}title"))
                self.assertEqual(len(svg.findall("{*}rect")), 20)
            self.assertIn("12.5", (directory / "README.md").read_text())
            with samples.open("a") as stream:
                print(json.dumps(self.rows[0]), file=stream)
            self.assertEqual(report.render(directory), "incompatible")
            self.assertNotIn("Paired ratios", (directory / "README.md").read_text())
            self.assertNotIn("<rect", (directory / "time.svg").read_text())

    def test_wrong_host_or_unverified_success_is_rejected(self):
        for key, value in (
            ("host", "other"),
            ("environment_sha256", "b" * 64),
            ("schema", 2),
            ("position", True),
            ("wall_ns", 0),
            ("wall_ns", float("nan")),
            ("peak_bytes", None),
            ("cpu_stat", {}),
            ("exit_code", 7),
            ("memory_events", {"oom": 1, "oom_kill": 0}),
            ("output_sha256", "b" * 64),
        ):
            with self.subTest(key=key, value=value), self.assertRaises(ValueError):
                rows = self.rows.copy()
                rows[9] = {**rows[9], key: value}
                report.summary(self.env, rows)

    def test_smoke_is_ineligible(self):
        with self.assertRaises(ValueError):
            report.summary({**self.env, "profile": "smoke"}, self.rows)

    def test_successful_preflight_cannot_contain_failure_evidence(self):
        self.rows[0]["exit_code"] = 7
        with self.assertRaisesRegex(ValueError, "Contradictory"):
            report.summary(self.env, self.rows)

    def test_replay_rejects_ineligible_jvms_even_with_matching_records(self):
        for host, key, value in (
            ("smithy-jvm", "vendor", " "),
            ("smithy-jvm", "vendor", "GraalVM Community"),
            ("smithy-graalvm-jvm", "vendor", 1),
            ("smithy-jvm", "version", "GraalVM 25"),
            ("smithy-jvm", "version", " "),
            ("smithy-graalvm-jvm", "version", "OpenJDK 25"),
            ("smithy-jvm", "UseCompiler", "false"),
            ("smithy-jvm", "UseJVMCICompiler", "true"),
            ("smithy-graalvm-jvm", "UseJVMCICompiler", "false"),
            ("smithy-graalvm-jvm", "TieredStopAtLevel", "1"),
        ):
            with self.subTest(host=host, key=key, value=value):
                env = environment()
                jvm = env["jvms"][host]
                target = jvm if key in jvm else jvm["flags"]
                target[key] = value
                with self.assertRaises(ValueError):
                    report.summary(env, records(env))

    def test_replay_rejects_identical_jvm_identities(self):
        jvms = self.env["jvms"]
        jvms["smithy-graalvm-jvm"] = jvms["smithy-jvm"]
        with self.assertRaises(ValueError):
            report.summary(self.env, records(self.env))

    def test_replay_rejects_malformed_identities_even_with_matching_records(self):
        env = self.env
        runner = env["runner"]
        limit = runner["limits"][-1]
        native = env["native_image"]
        model = env["models"]["small"]
        for target, key, value in (
            (env, "runner_class", True),
            (runner, "kernel", " "),
            (runner, "machine", 42),
            (runner, "python", []),
            (runner, "affinity", "0,1"),
            (runner, "affinity", [True]),
            (runner, "affinity", [-1]),
            (runner, "affinity", [1, 1]),
            (runner, "affinity", [1, 0]),
            (runner, "limits", [{}]),
            (limit, "cpu.max", -1),
            (limit, "cpu.max", "max"),
            (limit, "cpu.max", "0 100000"),
            (limit, "cpu.max", "100000 0"),
            (limit, "memory.max", "-1"),
            (limit, "memory.swap.max", True),
            (limit, "memory.swap.max", "1.5"),
            (native, "compiler", 42),
            (native, "compiler", "\n "),
            (native, "flags", True),
            (native, "flags", "-O2"),
            (native, "flags", ["-O2", 42]),
            (native, "flags", [" "]),
            (native, "flags", ["-O2 --no-fallback"]),
            (env, "rust_cli", False),
            (env, "smithy", " "),
            (env, "java_logging", "INFO"),
            (env["digests"], "rusty-smithy", 42),
            (env, "models", ["small"]),
            (model, "operations", True),
            (model, "operations", 8),
            (model, "files", 1.0),
            (model, "bytes", 0),
            (model, "sha256", 42),
        ):
            with (
                self.subTest(key=key, value=value),
                patch.dict(target, {key: value}),
                self.assertRaises(ValueError),
            ):
                report.summary(env, records(env))

    def test_smithplates_requires_plugin_identity(self):
        env = self.env
        env["suite"] = "smithplates"
        sha = "a" * 64
        del env["digests"]["smithy-benchmark-types"]
        env["digests"].update({"smithplates.sha256": sha, "Cargo.lock": sha})
        env["native_image"]["smithplates_sha256"] = sha
        with self.assertRaises(ValueError):
            report.validate_environment(env)
        env["smithplates"] = "smithplates-plugin-0.12.0.jar"
        self.assertEqual(report.validate_environment(env), ["small"])

    def test_replay_rejects_different_output_lock(self):
        self.env["digests"]["outputs.json"] = "b" * 64
        with self.assertRaises(ValueError):
            report.summary(self.env, records(self.env))

    def test_truncated_or_failed_run_suppresses_every_ratio(self):
        for cut in (1, 105, len(self.rows) - 1):
            result = report.summary(self.env, self.rows[:cut])
            self.assertEqual(result["status"], "incomplete")
            self.assertFalse(any(case["ratios"] for case in result["cases"]))
        for i in (1, 9):
            rows = self.rows.copy()
            rows[i] = {**rows[i], "status": "timeout"}
            result = report.summary(self.env, rows)
            self.assertEqual(result["status"], "failed")
            stats = result["cases"][0]["hosts"][rows[i]["host"]]
            self.assertEqual(stats["count"], 24 if i == 1 else 23)
            self.assertEqual(stats["warmup_failed" if i == 1 else "failed"], 1)
            self.assertFalse(any(case["ratios"] for case in result["cases"]))


class CollectionTests(unittest.TestCase):
    def test_checker_exit_and_timeout_are_separate_from_cli_failures(self):
        builds = [("small", "model", {}, {"smithy-jvm": ["cli"]}, "pin")]
        for error, status in (
            (subprocess.CalledProcessError(2, "tsc"), "verification_exit"),
            (subprocess.TimeoutExpired("tsc", 120), "verification_timeout"),
        ):
            rows = []
            with (
                self.subTest(status=status),
                tempfile.TemporaryDirectory() as tmp,
                patch("smoke.WORK", Path(tmp)),
                patch("smoke.measure", return_value=(1, 2)),
                patch("smoke.artifacts", return_value={"model.json": b"{}"}),
                patch("smoke.verify", side_effect=error),
                self.assertRaises(type(error)),
            ):
                full.collect(
                    environment(),
                    {"smithy-aws-traits": "jar"},
                    builds,
                    None,
                    rows.append,
                )
            self.assertEqual(rows[0]["status"], status)
            self.assertNotIn("exit_code", rows[0])
            self.assertEqual(
                rows[0].get("verifier_exit_code"), getattr(error, "returncode", None)
            )

    def test_preflight_retains_only_the_failing_hosts_evidence(self):
        hosts = {"smithy-jvm": ["first"], "rusty-smithy": ["private"]}
        builds = [("small", "model", {}, hosts, "pin")]

        def collect_failure(code, oom):
            rows = []

            def invoke(command, *args, accounting, **kwargs):
                if command == ["first"]:
                    accounting.update(wall_ns=100, peak_bytes=99)
                    return {"model.json": b"{}"}, {}
                accounting.update(wall_ns=88, memory_events={"oom_kill": oom})
                raise subprocess.CalledProcessError(code, command, stderr="private")

            with (
                patch("smoke.invoke", side_effect=invoke),
                self.assertRaises(subprocess.CalledProcessError),
            ):
                full.collect(
                    environment(),
                    {"smithy-aws-traits": "jar"},
                    builds,
                    None,
                    rows.append,
                )
            self.assertEqual(len(rows), 1)
            return rows[0]

        for code, oom in ((7, 0), (-15, 0), (-9, 1)):
            with self.subTest(code=code):
                self.assertEqual(
                    collect_failure(code, oom),
                    {
                        "size": "small",
                        "case": "model",
                        "phase": "preflight",
                        "host": "rusty-smithy",
                        "status": "oom" if oom else "exit",
                        "exit_code": code,
                        "wall_ns": 88,
                        "memory_events": {"oom_kill": oom},
                    },
                )

    def test_failures_retain_evidence_and_do_not_replace_samples(self):
        rows = []
        errors = iter(
            [
                OutOfMemory(),
                subprocess.CalledProcessError(7, "cli"),
                subprocess.TimeoutExpired("cli", 120),
            ]
        )

        def measure(command, cwd, parent, *, env, accounting):
            accounting.update(wall_ns=88, peak_bytes=99, cpu_stat={})
            if error := next(errors, None):
                raise error
            output = cwd / "out/source/model"
            output.mkdir(parents=True)
            (output / "model.json").write_bytes(
                b"{}" if len(rows) == 4 else b'{"ok":1}'
            )
            return 88, 99

        builds = [("small", "model", {}, {key: ["cli"] for key in report.HOSTS}, "pin")]
        with (
            tempfile.TemporaryDirectory() as tmp,
            patch("smoke.WORK", Path(tmp)),
            patch("smoke.preflight", return_value={"model.json": b'{"ok":1}'}),
            patch("smoke.measure", side_effect=measure),
        ):
            full.collect(
                environment(),
                {"smithy-aws-traits": "jar"},
                builds,
                Path(tmp),
                rows.append,
            )
        self.assertEqual(len(rows), 105)
        self.assertEqual(
            [r["status"] for r in rows[1:6]],
            ["oom", "exit", "timeout", "invalid", "ok"],
        )
        self.assertEqual(rows[2]["exit_code"], 7)
        self.assertEqual(rows[4]["wall_ns"], 88)
        self.assertEqual(rows[4]["output_bytes"], 2)
        self.assertEqual(
            rows[-1]["output_sha256"], smoke.digest({"model.json": b'{"ok":1}'})
        )

    def test_preflight_failure_stops_before_warmups(self):
        rows = []
        hosts = {key: ["cli"] for key in report.HOSTS}
        files = {"model.json": b"{}"}
        builds = [("small", "model", {}, hosts, "pin")]
        with (
            patch("smoke.invoke", return_value=(files, {})),
            self.assertRaisesRegex(ValueError, "differs from outputs.json"),
        ):
            full.collect(
                environment(), {"smithy-aws-traits": "jar"}, builds, None, rows.append
            )
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0]["phase"], "preflight")
        self.assertNotEqual(rows[0]["status"], "ok")
        self.assertEqual(rows[0]["output_sha256"], smoke.digest(files))
        self.assertNotIn("host", rows[0])
