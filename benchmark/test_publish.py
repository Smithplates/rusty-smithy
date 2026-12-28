import json
import subprocess
import unittest
from concurrent.futures import ThreadPoolExecutor
from dataclasses import asdict, replace
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Barrier, Lock
from unittest.mock import patch

import publish

TAG = publish.Run(9, 1, "push", "b" * 40, "a" * 40, "refs/tags/v1", "full")


def render(run):
    files = {
        "provenance.json": json.dumps(asdict(run)).encode(),
        "README.md": b"# Report\n",
    }
    if run.profile == "full":
        files.update(
            {
                "environment.json": b"{}\n",
                "samples.jsonl": b"{}\n",
                "summary.json": b"{}\n",
                "time.svg": b"<svg/>\n",
                "memory.svg": b"<svg/>\n",
            }
        )
    else:
        files["smoke.json"] = b"{}\n"
    return files


class PublishTest(unittest.TestCase):
    def setUp(self):
        temporary = TemporaryDirectory(prefix="test-benchmark-publish-")
        self.addCleanup(temporary.cleanup)
        self.remote = Path(temporary.name)
        self.git("init", "--bare", "--template=", "--object-format=sha1")

    def git(self, *args, data=None):
        return subprocess.run(
            [
                "git",
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
                "-c",
                "commit.gpgSign=false",
                *args,
            ],
            cwd=self.remote,
            input=data,
            capture_output=True,
            check=True,
        ).stdout

    def tip(self):
        return self.git("rev-parse", publish.BRANCH).strip()

    def read(self, path):
        return self.git("show", f"{publish.BRANCH}:{path}")

    def publish(self, run):
        publish.publish(str(self.remote), render(run))

    def assert_report(self, run):
        directory = f"runs/{run.target_sha}/{run.run_id}-{run.attempt}"
        for name, content in render(run).items():
            self.assertEqual(self.read(f"{directory}/{name}"), content, name)
        self.assertIn(f"]({directory}/README.md)".encode(), self.read("README.md"))

    def test_creates_only_results_branch_and_preserves_identical_retry(self):
        run = TAG
        self.publish(run)
        self.assertEqual(
            self.git("for-each-ref", "--format=%(refname)").decode().splitlines(),
            [publish.BRANCH],
        )
        tip = self.tip()
        self.assert_report(run)
        self.publish(run)
        self.assertEqual(self.tip(), tip)

    def test_rejects_content_and_cross_target_collisions(self):
        run = TAG
        self.publish(run)
        tip = self.tip()
        files = render(run)
        files["README.md"] += b"Changed\n"
        with self.assertRaisesRegex(publish.PublishError, "different content"):
            publish.publish(str(self.remote), files)
        with self.assertRaisesRegex(publish.PublishError, "different content"):
            self.publish(replace(run, target_sha="c" * 40))
        self.assertEqual(self.tip(), tip)
        self.assert_report(run)

    def test_latest_full_push_uses_numeric_run_and_attempt_order(self):
        latest = replace(TAG, run_id=10, attempt=10)
        for run in (
            TAG,
            latest,
            replace(latest, attempt=9),
            replace(TAG, run_id=11, profile="smoke", event="workflow_dispatch"),
            replace(TAG, run_id=12, event="workflow_dispatch"),
        ):
            self.publish(run)
            self.assert_report(run)
        pointer = self.read("README.md").splitlines()[2]
        self.assertEqual(
            pointer,
            f"Latest successful full tag run: [10-10](runs/{latest.target_sha}/10-10/README.md)".encode(),
        )

    def test_concurrent_initial_publications_retry_and_keep_both_reports(self):
        runs = TAG, replace(TAG, target_sha="c" * 40, run_id=10)
        barrier = Barrier(2, timeout=10)
        lock = Lock()
        attempts = []
        push = publish._Git.push

        def synchronized_push(git, commit):
            with lock:
                attempts.append(commit)
                first_push = len(attempts) <= 2
            if first_push:
                barrier.wait()
            return push(git, commit)

        with (
            patch.object(publish._Git, "push", synchronized_push),
            ThreadPoolExecutor(max_workers=2) as pool,
        ):
            list(pool.map(self.publish, runs))

        self.assertEqual(len(attempts), 3)
        self.assertEqual(self.git("rev-list", "--count", publish.BRANCH), b"2\n")
        for run in runs:
            self.assert_report(run)
        self.assertIn(b"Latest successful full tag run: [10-1]", self.read("README.md"))

    def test_rejects_unrelated_existing_branch(self):
        blob = self.git("hash-object", "-w", "--stdin", data=b"# Unrelated\n").strip()
        tree = (
            self.git("mktree", data=b"100644 blob " + blob + b"\tREADME.md\n")
            .decode()
            .strip()
        )
        commit = self.git("commit-tree", tree, "-m", "Unrelated").decode().strip()
        self.git("update-ref", publish.BRANCH, commit)
        tip = self.tip()
        with self.assertRaisesRegex(
            publish.PublishError, "Unrecognized benchmark-results"
        ):
            self.publish(TAG)
        self.assertEqual(self.tip(), tip)

    def test_rejected_push_leaves_existing_results_unchanged(self):
        run = TAG
        self.publish(run)
        tip = self.tip()
        (self.remote / "hooks").mkdir(exist_ok=True)
        hook = self.remote / "hooks/pre-receive"
        hook.write_text("#!/bin/sh\nexit 1\n")
        hook.chmod(0o755)
        with (
            patch.object(
                publish._Git, "push", autospec=True, side_effect=publish._Git.push
            ) as push,
            self.assertRaisesRegex(
                publish.PublishError, "without a fast-forward conflict"
            ),
        ):
            self.publish(replace(TAG, run_id=10))
        push.assert_called_once()
        self.assertEqual(self.tip(), tip)
        self.assert_report(run)

    def test_successful_push_requires_readback(self):
        with (
            patch.object(publish._Git, "fetch", return_value=None),
            self.assertRaisesRegex(publish.PublishError, "missing on read-back"),
        ):
            self.publish(TAG)
        self.assert_report(TAG)
