"""Select an exact benchmark target and export it for an offline clone."""

import os
import re
import subprocess
import tempfile
from pathlib import Path

HEADS = "refs/heads/"
TAGS = "refs/tags/"
MAIN = HEADS + "main"
OID = re.compile(r"[0-9a-fA-F]{40}")
CLI_MANIFEST = "crates/rusty-smithy-cli/Cargo.toml"


def git_env():
    # Only the dedicated runner HOME provides Git credentials and configuration.
    return {
        "PATH": os.environ["PATH"],
        "HOME": os.environ["HOME"],
        "GIT_CONFIG_NOSYSTEM": "1",
        "GIT_TERMINAL_PROMPT": "0",
    }


def _resolve_dispatch(git, remote, target_ref):
    if not target_ref or target_ref.startswith("-"):
        raise ValueError("Invalid target ref")
    if target_ref.startswith("refs/"):
        if not target_ref.startswith((HEADS, TAGS)):
            raise ValueError("Target ref must be a branch, tag or full commit SHA")
        candidates = (target_ref,)
    else:
        candidates = (HEADS + target_ref, TAGS + target_ref)
    for candidate in candidates:
        if git("check-ref-format", candidate).returncode:
            raise ValueError("Invalid target ref")

    listed = git("ls-remote", "--refs", "--", remote, *candidates)
    if listed.returncode:
        raise ValueError("Could not list target refs")
    matches = {}
    for line in listed.stdout.split("\n"):
        oid, _, name = line.partition("\t")
        if name in candidates:
            matches[name] = oid

    is_sha = OID.fullmatch(target_ref) is not None
    if len(matches) > 1 or (is_sha and matches):
        raise ValueError("Ambiguous target ref")
    if is_sha:
        return target_ref.lower(), target_ref.lower()
    if not matches:
        raise ValueError("Target ref does not exist")
    requested_ref, oid = matches.popitem()
    return oid, requested_ref


def select(
    remote: str,
    directory: Path,
    event: str,
    ref: str,
    after: str,
    target_ref: str,
    profile: str,
) -> tuple[str, str, str] | None:
    """Return (commit SHA, requested ref, profile) and write target.bundle.

    The caller supplies workflow defaults, an empty directory and a trusted
    remote. Return None for non-tag pushes and tag deletions.
    """
    if event == "push":
        if not ref.startswith(TAGS) or after == "0" * 40:
            return None
        if not OID.fullmatch(after):
            raise ValueError("Tag push requires a full after SHA")
        profile = "full"
    elif event == "workflow_dispatch":
        if ref != MAIN:
            raise ValueError("Dispatch must use refs/heads/main")
        if profile not in ("smoke", "full"):
            raise ValueError("Invalid benchmark profile")
    else:
        raise ValueError("Unsupported benchmark event")

    directory = directory.resolve()
    with tempfile.TemporaryDirectory(dir=directory) as repo:

        def git(*args):
            return subprocess.run(
                ["git", *args],
                check=False,
                cwd=repo,
                env=git_env(),
                stdin=subprocess.DEVNULL,
                capture_output=True,
                text=True,
                encoding="utf-8",
                errors="surrogateescape",
            )

        if git("init", "--bare", "--template=", "--object-format=sha1", ".").returncode:
            raise RuntimeError("Could not initialize target repository")

        if event == "push":
            if git("check-ref-format", ref).returncode:
                raise ValueError("Invalid tag push ref")
            oid, requested_ref = after.lower(), ref
        else:
            oid, requested_ref = _resolve_dispatch(git, remote, target_ref)
        if not OID.fullmatch(oid):
            raise ValueError("Invalid target object SHA")
        if len(requested_ref.encode()) > 512:
            raise ValueError("Target ref too long")

        # Fetch the advertised or event object even if the ref moves.
        if git(
            "fetch", "--no-tags", "--no-write-fetch-head", "--", remote, oid
        ).returncode:
            raise ValueError("Could not fetch exact target object")
        peeled = git("rev-parse", "--verify", oid + "^{commit}")
        if peeled.returncode:
            raise ValueError("Target does not resolve to a commit")
        target_sha = peeled.stdout.strip()
        if not requested_ref.startswith(TAGS) and target_sha != oid:
            raise ValueError("Target SHA must identify a commit directly")

        manifest = git("ls-tree", target_sha, "--", CLI_MANIFEST)
        if manifest.returncode or not manifest.stdout.startswith(
            ("100644 blob ", "100755 blob ")
        ):
            raise ValueError("Target is unsupported: missing CLI manifest")

        bundle_ref = HEADS + "target"
        bundle = Path(repo) / "target.bundle"
        if git("update-ref", bundle_ref, target_sha).returncode:
            raise RuntimeError("Could not create target bundle ref")
        if git("bundle", "create", bundle, bundle_ref).returncode:
            raise RuntimeError("Could not create target bundle")
        bundle.rename(directory / bundle.name)
    return target_sha, requested_ref, profile
