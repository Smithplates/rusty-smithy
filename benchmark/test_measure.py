"""Run with systemd-run --user --quiet --wait --pipe --same-dir -p Delegate=memory
-p DelegateSubgroup=runner python3 -B benchmark/test_measure.py
"""

import subprocess
import sys
import unittest
from pathlib import Path
from tempfile import TemporaryFile
from textwrap import dedent

if __package__:
    from .measure import measure
else:
    from measure import measure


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


class DelegatedTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        path = Path("/proc/self/cgroup").read_text().strip().removeprefix("0::")
        runner = Path("/sys/fs/cgroup") / path.lstrip("/")
        if runner.name != "runner":
            raise unittest.SkipTest(__doc__)
        cls.parent = runner.parent
        (cls.parent / "cgroup.subtree_control").write_text("+memory")

    def tearDown(self):
        self.assertEqual(list(self.parent.glob("measure-*")), [])

    def test_overlapping_children_outlive_leader(self):
        command = python("""
            import os, time
            for _ in range(2):
                if not os.fork():
                    data = bytearray(32 << 20)
                    time.sleep(0.3)
                    os._exit(0)
            os._exit(0)
        """)
        wall, peak = measure(command, CWD, self.parent)
        self.assertGreaterEqual(wall, 300_000_000)
        self.assertGreaterEqual(peak, 64 << 20)

    def test_timeout_kills_detached_child(self):
        command = python("""
            import os, time
            if os.fork():
                os._exit(0)
            os.setsid()
            time.sleep(30)
        """)
        with self.assertRaises(subprocess.TimeoutExpired):
            measure(command, CWD, self.parent, timeout=0.3)

    def test_nonzero_kills_remaining_children(self):
        command = python("""
            import os, time
            if os.fork():
                os._exit(7)
            time.sleep(30)
        """)
        with self.assertRaises(subprocess.CalledProcessError) as error:
            measure(command, CWD, self.parent, timeout=2)
        self.assertEqual(error.exception.returncode, 7)

    def test_missing_program(self):
        with self.assertRaises(FileNotFoundError):
            measure(["./no-such-program"], CWD, self.parent)

    def test_missing_memory_controller(self):
        with self.assertRaises(OSError):
            measure(["true"], CWD, self.parent / "runner")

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
        with self.assertRaisesRegex(RuntimeError, "out of memory"):
            measure(command, CWD, self.parent, timeout=5)


if __name__ == "__main__":
    unittest.main()
