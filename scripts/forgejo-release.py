"""Publish the validated tag only if it still points to the tested commit."""

import json
import os
import subprocess
import sys
from urllib.request import Request, urlopen


def git(*args):
    return subprocess.check_output(["git", *args], text=True).strip()


def api(path, payload=None):
    base = f"{os.environ['FORGEJO_API_URL']}/repos/{os.environ['FORGEJO_REPOSITORY']}"
    headers = {"Authorization": f"token {os.environ['FORGEJO_TOKEN']}",
               "Content-Type": "application/json"}
    data = None if payload is None else json.dumps(payload).encode()
    with urlopen(Request(base + path, data=data, headers=headers), timeout=30) as response:
        return json.load(response)


tag = sys.argv[1]
sha = git("rev-parse", "HEAD")
previous = git("tag", "--merged", "HEAD", "--sort=-version:refname", "--list", "v*")
base = next((name for name in previous.splitlines() if name != tag), None)
notes = git("log", "--format=- %s (%h)", f"{base}..HEAD" if base else "HEAD")
if api(f"/tags/{tag}")["commit"]["sha"] != sha:
    sys.exit(f"Release tag {tag} no longer points to tested commit {sha}")
api("/releases", {"tag_name": tag, "target_commitish": sha, "name": tag, "body": notes})
