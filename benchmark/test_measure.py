"""Run with systemd-run --user --quiet --wait --pipe --same-dir -p 'Delegate=cpu memory'
-p DelegateSubgroup=runner python3 -B benchmark/test_measure.py
"""

import subprocess
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryFile
from textwrap import dedent
from unittest.mock import patch

if __package__:
    from .measure import OutOfMemory, measure
else:
    from measure import OutOfMemory, measure


CWD = Path(__file__).resolve().parent


def python(source):
    return [sys.executable, "-I", "-S", "-c", dedent(source)]


class TimingTests(unittest.TestCase):
    def test_timing_only(self):
        command = python("import os, sys; assert os.getcwd() == sys.argv[1]")
        wall, peak = measure([*command, str(CWD)], CWD, None)
        self.assertGreater(wall, 0)
        self.assertIsNone(peak)

    def test_redirects_large_streams_to_separate_files(self):
        command = python("""
            import sys
            sys.stdout.buffer.write(b'a' * (2 << 20))
            sys.stderr.buffer.write(b'b' * (2 << 20))
        """)
        with TemporaryFile() as stdout, TemporaryFile() as stderr:
            measure(command, CWD, None, timeout=5, stdout=stdout, stderr=stderr)
            for stream, byte in ((stdout, b"a"), (stderr, b"b")):
                stream.seek(0)
                self.assertEqual(stream.read(), byte * (2 << 20))

    def test_timeout(self):
        with self.assertRaises(subprocess.TimeoutExpired):
            measure(["sleep", "30"], CWD, None, timeout=0.1)

    def test_timing_only_rejects_leftover_children(self):
        command = python("""
            import os, time
            if os.fork():
                os._exit(0)
            time.sleep(10)
        """)
        with self.assertRaisesRegex(RuntimeError, "process group"):
            measure(command, CWD, None, timeout=2)

    def test_empty_command(self):
        with self.assertRaises(ValueError):
            measure([], CWD, None)

    def test_accounting_requires_delegation(self):
        with self.assertRaisesRegex(RuntimeError, "cpu and memory"):
            measure(["true"], CWD, None, accounting={})


class DelegatedTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        path = Path("/proc/self/cgroup").read_text().strip().removeprefix("0::")
        runner = Path("/sys/fs/cgroup") / path.lstrip("/")
        if runner.name != "runner":
            raise unittest.SkipTest(__doc__)
        cls.parent = runner.parent
        (cls.parent / "cgroup.subtree_control").write_text("+cpu +memory")

    def tearDown(self):
        self.assertEqual(list(self.parent.glob("measure-*")), [])

    def assert_accounting(self, accounting):
        self.assertGreater(accounting["wall_ns"], 0)
        self.assertGreater(accounting["peak_bytes"], 0)
        cpu = accounting["cpu_stat"]
        self.assertGreater(cpu["usage_usec"], 0)
        self.assertTrue({"user_usec", "system_usec"} <= cpu.keys())
        self.assertTrue({"nr_periods", "nr_throttled", "throttled_usec"} <= cpu.keys())
        events = accounting["memory_events"]
        self.assertTrue({"oom", "oom_kill"} <= events.keys())
        for counter in (*cpu.values(), *events.values()):
            self.assertIs(type(counter), int)
            self.assertGreaterEqual(counter, 0)

    def test_sleep_outlives_leader(self):
        accounting = {}
        wall, peak = measure(
            ["sh", "-c", "sleep 0.1 &"], CWD, self.parent, accounting=accounting
        )
        self.assertGreaterEqual(wall, 100_000_000)
        self.assert_accounting(accounting)
        self.assertEqual(wall, accounting["wall_ns"])
        self.assertEqual(peak, accounting["peak_bytes"])
        for name in ("cpu.stat", "memory.events"):
            lines = (self.parent / "runner" / name).read_text().splitlines()
            keys = {line.split()[0] for line in lines}
            self.assertEqual(keys, accounting[name.replace(".", "_")].keys())

    def test_concurrent_vs_sequential_children(self):
        command = python("""
            import os, sys
            ready, signal = os.pipe()
            wait, release = os.pipe()
            for _ in range(2):
                if not os.fork():
                    data = bytearray(32 << 20)
                    os.write(signal, b'x')
                    os.read(wait, 1)
                    os._exit(0)
                os.read(ready, 1)
                if sys.argv[1] == 'sequential':
                    os.write(release, b'x')
                    os.wait()
            if sys.argv[1] == 'overlap':
                os.write(release, b'xx')
                os.wait()
                os.wait()
        """)
        _, sequential = measure([*command, "sequential"], CWD, self.parent, timeout=5)
        _, overlap = measure([*command, "overlap"], CWD, self.parent, timeout=5)
        self.assertGreaterEqual(sequential, 32 << 20)
        self.assertGreaterEqual(overlap, 64 << 20)
        self.assertGreater(overlap - sequential, 24 << 20)

    def test_short_lived_children(self):
        command = python("""
            import os, time
            for _ in range(3):
                if not os.fork():
                    data = bytearray(16 << 20)
                    while time.process_time_ns() < 10_000_000:
                        pass
                    os._exit(0)
                assert os.wait()[1] == 0
        """)
        accounting = {}
        measure(command, CWD, self.parent, accounting=accounting)
        self.assert_accounting(accounting)
        self.assertGreaterEqual(accounting["peak_bytes"], 16 << 20)
        self.assertGreaterEqual(accounting["cpu_stat"]["usage_usec"], 30_000)

    def test_timeout_kills_detached_child(self):
        command = python("""
            import os, time
            if os.fork():
                os._exit(0)
            os.setsid()
            time.sleep(30)
        """)
        accounting = {}
        with self.assertRaises(subprocess.TimeoutExpired):
            measure(command, CWD, self.parent, timeout=0.3, accounting=accounting)
        self.assert_accounting(accounting)
        self.assertGreaterEqual(accounting["wall_ns"], 300_000_000)

    def test_nonzero_kills_remaining_children(self):
        command = python("""
            import os, time
            if os.fork():
                os._exit(7)
            time.sleep(30)
        """)
        accounting = {}
        with self.assertRaises(subprocess.CalledProcessError) as error:
            measure(command, CWD, self.parent, timeout=2, accounting=accounting)
        self.assertEqual(error.exception.returncode, 7)
        self.assert_accounting(accounting)

    def test_cleanup_failure_propagates(self):
        rmdir = Path.rmdir

        def fail(path):
            rmdir(path)
            raise OSError("cleanup failed")

        accounting = {}
        with (
            patch.object(Path, "rmdir", fail),
            self.assertRaisesRegex(OSError, "cleanup"),
        ):
            measure(["false"], CWD, self.parent, accounting=accounting)
        self.assert_accounting(accounting)

    def test_missing_program(self):
        with self.assertRaises(FileNotFoundError):
            measure(["./no-such-program"], CWD, self.parent)

    def test_missing_memory_controller(self):
        with self.assertRaises(OSError):
            measure(["true"], CWD, self.parent / "runner")

    def test_memory_only_delegation_allows_smoke_only(self):
        parent = self.parent / "memory-only"
        parent.mkdir()
        self.addCleanup(parent.rmdir)
        (parent / "cgroup.subtree_control").write_text("+memory")
        measure(["true"], CWD, parent)
        with self.assertRaisesRegex(RuntimeError, "cpu and memory"):
            measure(["./no-such-program"], CWD, parent, accounting={})

    def test_invalid_counters_rejected_before_exec(self):
        read = Path.read_text
        events = "oom 0\noom_kill 0\n"
        for name, invalid in (
            ("cpu.stat", "usage_usec 1\n"),
            ("memory.events", "oom 0\n"),
            ("memory.events", events + "oom 1\n"),
            ("memory.events", events + "extra 1 2\n"),
            ("memory.events", events + "extra -1\n"),
            ("memory.events", events + "extra 1_0\n"),
            ("memory.peak", "+1\n"),
        ):

            def corrupt(path, name=name, invalid=invalid):
                return invalid if path.name == name else read(path)

            with (
                self.subTest(name=name, invalid=invalid),
                patch.object(Path, "read_text", corrupt),
                self.assertRaisesRegex(ValueError, name),
            ):
                measure(["./no-such-program"], CWD, self.parent, accounting={})

    def test_invalid_final_usage_fails(self):
        read = Path.read_text
        readings = iter(["", "extra -1\n"])

        def corrupt(path):
            text = read(path)
            return text + next(readings) if path.name == "cpu.stat" else text

        with (
            patch.object(Path, "read_text", corrupt),
            self.assertRaisesRegex(ValueError, "cpu.stat"),
        ):
            measure(["true"], CWD, self.parent, accounting={})

    def test_oom_despite_successful_leader(self):
        command = python("""
            import os
            from pathlib import Path
            leaf = Path("/sys/fs/cgroup" + Path("/proc/self/cgroup").read_text().strip()[3:])
            assert leaf.name.startswith("measure-")
            (leaf / "memory.max").write_text(str(64 << 20))
            if (leaf / "memory.swap.max").exists():
                (leaf / "memory.swap.max").write_text("0")
            if not os.fork():
                bytearray(128 << 20)
                os._exit(0)
            os.wait()
        """)
        accounting = {}
        with self.assertRaises(OutOfMemory):
            measure(command, CWD, self.parent, timeout=5, accounting=accounting)
        self.assert_accounting(accounting)
        self.assertGreater(accounting["memory_events"]["oom_kill"], 0)


if __name__ == "__main__":
    unittest.main()
