"""Exercise the guest contract without opening VM devices."""

import io
import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import guest
import smoke


class GuestTests(unittest.TestCase):
    def setUp(self):
        tmp = self.enterContext(tempfile.TemporaryDirectory())
        self.work = Path(tmp).resolve()
        self.request = {
            "target_sha": "a" * 40,
            "suite_sha": "b" * 40,
            "profile": "full",
            "length": 3,
        }

    def read_request(self, body, header=None):
        line = json.dumps(self.request).encode("ascii") if header is None else header
        return guest.read_request(io.BytesIO(line + b"\n" + body), self.work / "bundle")

    def test_bundle_excludes_padding(self):
        self.assertEqual(self.read_request(b"abc\0\0"), self.request)
        self.assertEqual((self.work / "bundle").read_bytes(), b"abc")

    def test_rejects_short_bundle(self):
        with self.assertRaisesRegex(ValueError, "Truncated bundle"):
            self.read_request(b"ab")

    def test_rejects_nonzero_padding(self):
        with self.assertRaisesRegex(ValueError, "Nonzero input padding"):
            self.read_request(b"abc\0x")

    def test_rejects_invalid_headers(self):
        for field, value in (
            ("target_sha", "-c core.hooksPath=x"),
            ("suite_sha", "bad"),
            ("profile", ["full"]),
            ("length", True),
            ("length", 0),
            ("extra", 0),
        ):
            with self.subTest(field=field, value=value):
                header = json.dumps({**self.request, field: value}).encode("ascii")
                with self.assertRaises(ValueError):
                    self.read_request(b"abc", header)
        with self.assertRaisesRegex(ValueError, "Duplicate JSON key"):
            self.read_request(b"abc", b'{"profile":"full","profile":"smoke"}')
        with self.assertRaisesRegex(ValueError, "oversized"):
            self.read_request(b"abc", b" " * 1024)

    def test_clones_target_and_checks_head(self):
        repo = self.work / "repo"
        repo.mkdir()
        git = [
            "git",
            "-c",
            "user.name=Guest Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ]

        def run(*args):
            return subprocess.check_output([*git, *args], cwd=repo)

        run("init", "--template=", "-b", "target")
        run("commit", "--allow-empty", "-m", "Test target")
        sha = run("rev-parse", "HEAD").decode("ascii").strip()
        bundle = self.work / "target.bundle"
        run("bundle", "create", bundle, "target")
        guest.clone_target(bundle, self.work / "source", sha)
        with self.assertRaisesRegex(ValueError, "Unexpected HEAD"):
            guest.clone_target(bundle, self.work / "other", "0" * 40)

    def test_checks_binary_and_rejects_symlinks(self):
        release = self.work / "target/release"
        release.mkdir(parents=True)
        cli = release / "rusty-smithy"
        cli.write_bytes(b"placeholder")
        cli.chmod(0o700)
        self.assertEqual(guest.built_cli(self.work), cli)
        other = self.work / "other"
        cli.rename(other)
        cli.symlink_to(other)
        with self.assertRaisesRegex(ValueError, "regular executable"):
            guest.built_cli(self.work)
        cli.unlink()
        other.rename(cli)
        relocated = self.work / "relocated"
        release.rename(relocated)
        release.symlink_to(relocated, target_is_directory=True)
        with self.assertRaisesRegex(ValueError, "regular executable"):
            guest.built_cli(self.work)

    def test_frames_only_expected_files_in_order(self):
        (self.work / "samples.jsonl").write_bytes(b"one\ntwo\n")
        (self.work / "environment.json").write_bytes(b"env\n")
        (self.work / "smoke.json").write_bytes(b"smoke\n")
        self.assertEqual(
            guest.output_frame(self.work, "full"), b"[4, 8]\nenv\none\ntwo\n"
        )
        self.assertEqual(guest.output_frame(self.work, "smoke"), b"[6]\nsmoke\n")

    def test_frame_cap_counts_header(self):
        (self.work / "smoke.json").write_bytes(b"x" * guest.OUTPUT_SIZE)
        with self.assertRaisesRegex(ValueError, "exceeds disk size"):
            guest.output_frame(self.work, "smoke")

    def test_run_uses_only_new_report_directory(self):
        with patch("guest.WORK", self.work), patch("guest.subprocess.run") as run:
            (self.work / "full-stale").mkdir()
            directory = self.work / "full-new"
            run.side_effect = lambda *args, **kw: directory.mkdir()
            self.assertEqual(guest.run_suite("full", "/opt/cli", "a" * 40), directory)
        args = run.call_args.args[0]
        self.assertEqual(
            args[3:],
            [
                "--rust-cli",
                "/opt/cli",
                "--graal-home",
                guest.GRAAL_HOME,
                "--suite",
                "standard",
                "--isolate",
                "--exclusive",
                "--runner-class",
                "kvm-1",
                "--size",
                "all",
                "--seed",
                "31",
                "--target-sha",
                "a" * 40,
            ],
        )
        self.assertTrue(run.call_args.kwargs["check"])

    def test_isolated_verifier_sees_only_matching_bytes(self):
        source = b"verified types"

        def measure(command, cwd, parent, **kwargs):
            output = cwd / "out/source/types"
            output.mkdir(parents=True)
            (output / "types.rs").write_bytes(source)
            (cwd / "untrusted.rs").write_bytes(b"unexpected")
            return 1, 2

        def verify(case, files, directory, count):
            self.assertEqual(sorted(directory.parent.iterdir()), [directory])
            self.assertFalse((directory.parents[2] / "untrusted.rs").exists())
            self.assertEqual((directory / "types.rs").read_bytes(), source)

        with (
            patch("smoke.WORK", self.work),
            patch("smoke.measure", side_effect=measure),
            patch("smoke.verify", side_effect=verify) as compiler,
        ):
            command = [*smoke.ISOLATION, "--", "/opt/cli"]
            with self.assertRaisesRegex(ValueError, "Artifact mismatch"):
                smoke.invoke(
                    command,
                    {},
                    {},
                    "types",
                    None,
                    {"types.rs": b"different"},
                    verify_output=True,
                )
            compiler.assert_not_called()
            smoke.invoke(
                command, {}, {}, "types", None, {"types.rs": source}, verify_output=True
            )
            compiler.assert_called_once()

    def test_real_bwrap_canary(self):
        if not os.access(smoke.ISOLATION[0], os.X_OK):
            self.skipTest("bubblewrap is not installed")
        cwd = self.work / "cwd"
        cwd.mkdir()
        outside = self.work / "protected"
        outside.write_text("unchanged")
        probe = subprocess.run(
            [*smoke.ISOLATION, "--", "/usr/bin/true"],
            cwd=cwd,
            capture_output=True,
            text=True,
            timeout=10,
            check=False,
        )
        if probe.returncode and "Operation not permitted" in probe.stderr:
            self.skipTest(probe.stderr.strip())
        probe.check_returncode()
        canary = """
import errno
import os
from pathlib import Path
import sys

assert Path.cwd() == Path('/mnt')
assert not list(Path.cwd().iterdir())
assert not Path('/dev/vdb').exists()
assert not Path('/dev/vdc').exists()
assert not Path('/sys/fs/cgroup').exists()
assert os.statvfs('/usr').f_flag & os.ST_RDONLY
try:
    Path(sys.argv[1]).write_text('unexpected')
except OSError as error:
    assert error.errno in (errno.EROFS, errno.ENOENT), error
else:
    raise AssertionError('writable outside the sandbox cwd')
Path('canary').write_text('inside')
"""
        subprocess.run(
            [*smoke.ISOLATION, "--", sys.executable, "-I", "-B", "-c", canary, outside],
            cwd=cwd,
            check=True,
            timeout=10,
        )
        self.assertEqual(outside.read_text(), "unchanged")
        self.assertEqual((cwd / "canary").read_text(), "inside")


if __name__ == "__main__":
    unittest.main()
