"""Exercise selection with disposable local Git repositories."""

import os
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from selection import select


class SelectionTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.remote = self.root / "remote"
        self.remote.mkdir()
        self.directory = self.root / "selection output"
        self.directory.mkdir()
        self.env = {
            key: value
            for key, value in os.environ.items()
            if not key.startswith("GIT_")
        }
        self.env.update(
            GIT_CONFIG_NOSYSTEM="1",
            GIT_CONFIG_GLOBAL=os.devnull,
            GIT_AUTHOR_NAME="Test",
            GIT_AUTHOR_EMAIL="test@example.invalid",
            GIT_AUTHOR_DATE="2026-01-01T00:00:00Z",
            GIT_COMMITTER_NAME="Test",
            GIT_COMMITTER_EMAIL="test@example.invalid",
            GIT_COMMITTER_DATE="2026-01-01T00:00:00Z",
        )
        self.git("init", "--template=", "--object-format=sha1", "-b", "main")
        self.git("commit", "--allow-empty", "-m", "Before the CLI")
        self.legacy = self.git("rev-parse", "HEAD")
        self.git("branch", "legacy")
        manifest = self.remote / "crates/rusty-smithy-cli/Cargo.toml"
        manifest.parent.mkdir(parents=True)
        manifest.write_text('[package]\nname = "rusty-smithy-cli"\nversion = "0.1.0"\n')
        self.git("add", ".")
        self.git("commit", "-m", "Add the CLI")
        self.first = self.git("rev-parse", "HEAD")
        self.git("branch", "candidate")
        self.git("tag", "-a", "release", "-m", "Synthetic release")
        self.tag_object = self.git("rev-parse", "refs/tags/release")
        self.git("commit", "--allow-empty", "-m", "Change after release")
        self.main = self.git("rev-parse", "HEAD")

    def git(self, *args, cwd=None):
        return subprocess.check_output(
            ["git", *args],
            cwd=cwd or self.remote,
            env=self.env,
            text=True,
            stderr=subprocess.PIPE,
        ).strip()

    def dispatch(self, target_ref="main", profile="smoke", ref="refs/heads/main"):
        return select(
            self.remote.as_uri(),
            self.directory,
            "workflow_dispatch",
            ref,
            "",
            target_ref,
            profile,
        )

    def push(self, ref, after):
        return select(
            self.remote.as_uri(), self.directory, "push", ref, after, "", "smoke"
        )

    def test_dispatch_branch_exports_offline_bundle_with_one_ref(self):
        self.assertEqual(self.dispatch(), (self.main, "refs/heads/main", "smoke"))
        bundle = self.directory / "target.bundle"
        self.assertEqual(list(self.directory.iterdir()), [bundle])
        self.assertEqual(
            self.git("bundle", "list-heads", bundle), f"{self.main} refs/heads/target"
        )
        self.remote.rename(self.root / "offline")
        clone = self.root / "guest"
        self.git("clone", "--branch", "target", bundle, clone, cwd=self.root)
        self.assertEqual(self.git("rev-parse", "HEAD", cwd=clone), self.main)

    def test_dispatch_annotated_tag(self):
        self.assertEqual(
            self.dispatch("release", "full"), (self.first, "refs/tags/release", "full")
        )

    def test_dispatch_full_commit_sha(self):
        self.git("commit", "--allow-empty", "-m", "New main tip")
        self.assertEqual(
            self.dispatch(self.main.upper()), (self.main, self.main, "smoke")
        )

    def test_dispatch_pins_branch_when_it_moves_after_listing(self):
        run = subprocess.run

        def move_after_listing(args, **kwargs):
            result = run(args, **kwargs)
            if args[1] == "ls-remote":
                self.git("branch", "-f", "candidate", self.main)
            return result

        with patch("selection.subprocess.run", side_effect=move_after_listing):
            self.assertEqual(
                self.dispatch("candidate"),
                (self.first, "refs/heads/candidate", "smoke"),
            )

    def test_dispatch_rejects_ambiguous_short_branch_and_tag(self):
        self.git("tag", "candidate", self.main)
        with self.assertRaisesRegex(ValueError, "Ambiguous"):
            self.dispatch("candidate")

    def test_dispatch_qualified_ref_disambiguates_branch_and_tag(self):
        self.git("tag", "candidate", self.main)
        self.assertEqual(
            self.dispatch("refs/tags/candidate"),
            (self.main, "refs/tags/candidate", "smoke"),
        )

    def test_dispatch_rejects_ambiguous_sha_named_ref(self):
        self.git("tag", self.first, self.main)
        with self.assertRaisesRegex(ValueError, "Ambiguous"):
            self.dispatch(self.first)

    def test_dispatch_rejects_unsupported_workflow_ref(self):
        with self.assertRaisesRegex(ValueError, "refs/heads/main"):
            self.dispatch(ref="refs/tags/release")

    def test_dispatch_rejects_invalid_profile(self):
        with self.assertRaisesRegex(ValueError, "profile"):
            self.dispatch(profile="quick")

    def test_dispatch_rejects_revision_expression(self):
        with self.assertRaisesRegex(ValueError, "Invalid target ref"):
            self.dispatch("main^")

    def test_dispatch_rejects_missing_ref(self):
        with self.assertRaisesRegex(ValueError, "does not exist"):
            self.dispatch("missing")

    def test_dispatch_rejects_missing_commit(self):
        with self.assertRaisesRegex(ValueError, "exact target object"):
            self.dispatch("f" * 40)

    def test_dispatch_rejects_tag_object_as_commit_sha(self):
        with self.assertRaisesRegex(ValueError, "must identify a commit directly"):
            self.dispatch(self.tag_object)

    def test_dispatch_rejects_ref_without_cli(self):
        with self.assertRaisesRegex(ValueError, "missing CLI manifest"):
            self.dispatch("legacy")
        self.assertEqual(list(self.directory.iterdir()), [])

    def test_push_peels_exact_annotated_tag_object_after_tag_moves(self):
        self.git("tag", "-fa", "release", "-m", "Moved release", self.main)
        self.assertEqual(
            self.push("refs/tags/release", self.tag_object),
            (self.first, "refs/tags/release", "full"),
        )

    def test_push_uses_exact_lightweight_tag_commit(self):
        self.git("tag", "lightweight", self.first)
        self.assertEqual(
            self.push("refs/tags/lightweight", self.first),
            (self.first, "refs/tags/lightweight", "full"),
        )

    def test_push_rejects_invalid_after(self):
        with self.assertRaisesRegex(ValueError, "full after SHA"):
            self.push("refs/tags/release", "refs/tags/release")

    def test_push_skips_tag_deletion(self):
        self.assertIsNone(self.push("refs/tags/release", "0" * 40))
        self.assertEqual(list(self.directory.iterdir()), [])

    def test_push_skips_results_branch(self):
        self.assertIsNone(self.push("refs/heads/benchmark-results", self.main))
        self.assertEqual(list(self.directory.iterdir()), [])
