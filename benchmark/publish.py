"""Publish trusted benchmark renders to the results branch."""

import json
import re
import subprocess
from dataclasses import dataclass
from tempfile import TemporaryDirectory

from selection import git_env
from workloads import unique_object

BRANCH = "refs/heads/benchmark-results"
MAX_PUSH_ATTEMPTS = 4
COMMON_FILES = {"README.md", "provenance.json"}
PROFILE_FILES = {
    "full": {
        "environment.json",
        "samples.jsonl",
        "time.svg",
        "memory.svg",
        "summary.json",
    },
    "smoke": {"smoke.json"},
}
SHA = re.compile(r"[0-9a-f]{40}")


class PublishError(RuntimeError):
    """Publication or its read-back verification failed."""


@dataclass(frozen=True)
class Run:
    run_id: int
    attempt: int
    event: str
    suite_sha: str
    target_sha: str
    ref: str
    profile: str

    def __post_init__(self):
        if (
            any(type(n) is not int or not 0 < n < 2**63 for n in self.identity)
            or not SHA.fullmatch(self.target_sha)
            or not SHA.fullmatch(self.suite_sha)
            or not isinstance(self.ref, str)
            or self.profile not in PROFILE_FILES
            or self.event not in ("push", "workflow_dispatch")
            or (
                self.event == "push"
                and (self.profile != "full" or not self.ref.startswith("refs/tags/"))
            )
        ):
            raise PublishError("Invalid benchmark provenance")

    @property
    def identity(self):
        return self.run_id, self.attempt

    @property
    def path(self):
        return f"runs/{self.target_sha}/{self.run_id}-{self.attempt}"

    @property
    def link(self):
        return f"[{self.run_id}-{self.attempt}]({self.path}/README.md)"

    @classmethod
    def parse(cls, data):
        try:
            return cls(**json.loads(data, object_pairs_hook=unique_object))
        except (TypeError, ValueError):
            raise PublishError("Invalid benchmark provenance") from None


class _Git:
    def __init__(self, directory, remote):
        self.directory = directory
        self.remote = remote

    def command(self, *args, data=None, codes=(0,)):
        result = subprocess.run(
            [
                "git",
                "--no-replace-objects",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "user.name=Benchmark Publisher",
                "-c",
                "user.email=benchmark-publisher@users.noreply.local",
                "-c",
                "commit.gpgSign=false",
                *args,
            ],
            cwd=self.directory,
            env=git_env(),
            input=data if data is not None else b"",
            capture_output=True,
            check=False,
        )
        if codes is not None and result.returncode not in codes:
            raise PublishError(f"Git {args[0]} failed during benchmark publication")
        return result

    def fetch(self):
        result = self.command(
            "ls-remote",
            "--exit-code",
            "--refs",
            "--",
            self.remote,
            BRANCH,
            codes=(0, 2),
        )
        if not any(
            line.endswith(b"\t" + BRANCH.encode())
            for line in result.stdout.splitlines()
        ):
            return None
        self.command(
            "fetch",
            "--no-tags",
            "--no-auto-maintenance",
            "--no-recurse-submodules",
            "--",
            self.remote,
            BRANCH,
        )
        return (
            self.command("rev-parse", "--verify", "FETCH_HEAD^{commit}")
            .stdout.decode()
            .strip()
        )

    def push(self, commit):
        result = self.command(
            "push",
            "--no-follow-tags",
            "--recurse-submodules=no",
            "--signed=false",
            "--",
            self.remote,
            f"{commit}:{BRANCH}",
            codes=None,
        )
        return result.returncode == 0

    def is_ancestor(self, older, newer):
        return (
            self.command(
                "merge-base", "--is-ancestor", older, newer, codes=(0, 1)
            ).returncode
            == 0
        )

    def blob(self, content):
        return (
            self.command("hash-object", "-w", "--stdin", data=content)
            .stdout.decode()
            .strip()
        )


def _index(runs):
    ordered = sorted(runs, key=lambda run: run.identity, reverse=True)
    pointer = next((run.link for run in ordered if run.event == "push"), "None")
    lines = [
        "# Benchmark results",
        "",
        f"Latest successful full tag run: {pointer}",
        "",
        "## Runs",
        "",
    ]
    for run in ordered:
        lines.append(f"- {run.link} — `{run.target_sha}`, {run.profile}, {run.event}")
    return ("\n".join(lines) + "\n").encode()


def _snapshot(git, tip):
    if tip is None:
        return {}

    listing = git.command("ls-tree", "-rtz", tip).stdout
    blobs = {}
    directories = set()
    for entry in listing.split(b"\0")[:-1]:
        metadata, path = entry.split(b"\t", 1)
        mode, kind, oid = metadata.split()
        try:
            path = path.decode("ascii")
        except UnicodeError:
            raise PublishError("Unrecognized benchmark-results tree") from None
        if (mode, kind) == (b"040000", b"tree"):
            directories.add(path)
        elif (mode, kind) == (b"100644", b"blob"):
            blobs[path] = oid.decode()
        else:
            raise PublishError("Unrecognized benchmark-results tree")

    reports = {}
    for path, oid in blobs.items():
        if path != "README.md":
            directory, _, name = path.rpartition("/")
            reports.setdefault(directory, {})[name] = oid

    runs = {}
    expected_dirs = {"runs"}
    for directory, files in reports.items():
        if "provenance.json" not in files:
            raise PublishError("Unrecognized benchmark-results tree")
        record = Run.parse(
            git.command("cat-file", "blob", files["provenance.json"]).stdout
        )
        if (
            directory != record.path
            or record.identity in runs
            or files.keys() != COMMON_FILES | PROFILE_FILES[record.profile]
        ):
            raise PublishError("Unrecognized benchmark-results history")
        expected_dirs.update((directory, directory.rsplit("/", 1)[0]))
        runs[record.identity] = (record, files)

    if not runs or directories != expected_dirs or "README.md" not in blobs:
        raise PublishError("Unrecognized benchmark-results tree")
    if git.command("cat-file", "blob", blobs["README.md"]).stdout != _index(
        record for record, _ in runs.values()
    ):
        raise PublishError("Unrecognized benchmark-results index")
    return runs


def _commit(git, tip, runs, record, files):
    if tip:
        git.command("read-tree", tip)
    else:
        git.command("read-tree", "--empty")
    entries = {f"{record.path}/{name}": oid for name, oid in files.items()}
    records = [prior for prior, _ in runs.values()]
    records.append(record)
    entries["README.md"] = git.blob(_index(records))
    git.command(
        "update-index",
        "--index-info",
        data="".join(
            f"100644 {oid}\t{path}\n" for path, oid in entries.items()
        ).encode(),
    )
    tree = git.command("write-tree").stdout.decode().strip()
    parent = ("-p", tip) if tip else ()
    return (
        git.command("commit-tree", tree, *parent, "-m", "Publish benchmark run")
        .stdout.decode()
        .strip()
    )


def publish(remote: str, files: dict[str, bytes]) -> None:
    """Publish a complete render; an identical run attempt is a no-op."""
    record = Run.parse(files.get("provenance.json", b""))
    if files.keys() != COMMON_FILES | PROFILE_FILES[record.profile]:
        raise PublishError("Render does not match its benchmark run")
    identity = record.identity

    with TemporaryDirectory(prefix="benchmark-publish-") as directory:
        git = _Git(directory, remote)
        git.command("init", "--bare", "--template=", "--object-format=sha1")
        rendered = {name: git.blob(content) for name, content in files.items()}
        tip = git.fetch()
        for attempt in range(MAX_PUSH_ATTEMPTS + 1):
            runs = _snapshot(git, tip)
            existing = runs.get(identity)
            if existing is not None:
                if existing != (record, rendered):
                    raise PublishError(
                        "Benchmark run attempt already has different content"
                    )
                return
            if attempt == MAX_PUSH_ATTEMPTS:
                raise PublishError(
                    "Benchmark publication conflicts exhausted push attempts"
                )

            commit = _commit(git, tip, runs, record, rendered)
            pushed = git.push(commit)
            observed = git.fetch()
            if observed and git.is_ancestor(commit, observed):
                published = _snapshot(git, observed)
                if published.get(identity) != (record, rendered):
                    raise PublishError("Benchmark report failed read-back verification")
                return
            if pushed:
                raise PublishError("Benchmark commit missing on read-back")
            if (
                observed == tip
                or observed is None
                or (tip and not git.is_ancestor(tip, observed))
            ):
                raise PublishError(
                    "Benchmark push failed without a fast-forward conflict"
                )
            tip = observed
