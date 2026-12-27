"""Check local Markdown links and run the native walkthroughs from their fences."""

import json
import os
import re
import shlex
import subprocess
import tempfile
from pathlib import Path
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parents[1]
FENCE = re.compile(r"^```([^\n]*)\n(.*?)^```[ \t]*$", re.MULTILINE | re.DOTALL)
LINK = re.compile(r"\]\(\s*<?([^\s)>]+)|^ {0,3}\[[^]]+\]:\s*<?([^\s>]+)")


def prose(path):
    # Preserve line numbers while excluding fenced examples.
    text = FENCE.sub(lambda m: "\n" * m[0].count("\n"), path.read_text())
    return text.splitlines()


def anchors(lines):
    names = set()
    for line in lines:
        if heading := re.match(r"^#{1,6}\s+(.+)", line):
            title = re.sub(r"\[([^]]+)\]\([^)]+\)", r"\1", heading[1])
            slug = re.sub(r"[^\w -]", "", title.strip().lower()).replace(" ", "-")
            name = slug
            index = 0
            while name in names:
                index += 1
                name = f"{slug}-{index}"
            names.add(name)
    return names


def check_links():
    files = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"]
    )
    paths = {Path(os.fsdecode(p)) for p in files.split(b"\0") if p}
    directories = {parent for path in paths for parent in path.parents}
    targets = paths | directories
    pages = {path: prose(path) for path in paths if path.suffix == ".md"}
    headings = {path: anchors(lines) for path, lines in pages.items()}

    def valid(page, url):
        link = urlsplit(url)
        if link.scheme or link.netloc:
            return True
        target = page.parent / unquote(link.path) if link.path else page
        target = Path(os.path.normpath(target))
        if target in directories and link.fragment:
            target /= "README.md"
        if target not in targets or not target.exists():
            return False
        fragment = unquote(link.fragment)
        if not fragment:
            return True
        if span := re.fullmatch(r"L(\d+)(?:-L(\d+))?", fragment):
            count = len(target.read_bytes().splitlines())
            return 1 <= int(span[1]) <= int(span[2] or span[1]) <= count
        return fragment in headings.get(target, set())

    for page, lines in pages.items():
        for number, line in enumerate(lines, 1):
            for match in LINK.finditer(re.sub(r"`[^`\n]*`", "", line)):
                url = match[1] or match[2]
                if not valid(page, url):
                    raise SystemExit(f"{page}:{number}: broken link: {url}")
    print(f"Checked links in {len(pages)} Markdown files", flush=True)


def blocks(page, *expected):
    matches = [
        m
        for m in FENCE.finditer(Path(page).read_text())
        if m[1] in {"sh", "rust", "toml"}
    ]
    if tuple(m[1] for m in matches) != expected or any(
        not m[2].strip() for m in matches
    ):
        raise SystemExit(f"{page}: expected nonempty example blocks: {expected}")
    return [m[2] for m in matches]


def run(page, commands, cwd):
    print(f"Running {page}", flush=True)
    result = subprocess.run(["sh", "-ec", commands], check=False, cwd=cwd)
    if result.returncode:
        raise SystemExit(f"{page}: example exited with status {result.returncode}")


def check_examples(tmp):
    target = Path(os.environ.get("CARGO_TARGET_DIR", "target")).resolve()
    os.environ["CARGO_TARGET_DIR"] = str(target)
    subprocess.run(["cargo", "build", "--locked", "-p", "rusty-smithy-cli"], check=True)
    os.environ["PATH"] = f"{target}/debug:{os.environ['PATH']}"
    os.environ["CARGO_NET_OFFLINE"] = "true"

    # Run only the project setup and build. Never switch away from the event SHA.
    _, quickstart = blocks("README.md", "sh", "sh")
    checkout = tmp / "checkout"
    checkout.mkdir()
    run("README.md", quickstart, checkout)
    project = tmp / "weather"
    output = project / "build/smithy/source"
    try:
        model = json.loads((output / "model/model.json").read_text())
        forecast = model["shapes"]["example.weather#Forecast"]
        if forecast["members"]["city"]["target"] != "smithy.api#String":
            raise ValueError("unexpected Forecast$city target")
        if not (output / "build-info/smithy-build-info.json").is_file():
            raise ValueError("missing build-info")
        if (output / "sources/weather.smithy").read_bytes() != (
            project / "model/weather.smithy"
        ).read_bytes():
            raise ValueError("unexpected copy of weather.smithy")
    except (OSError, KeyError, ValueError, TypeError) as error:
        raise SystemExit(f"README.md: unexpected build output: {error}") from error

    plugins = "docs/plugins.md"
    plugin, config, provider, verify = blocks(plugins, "sh", "sh", "rust", "sh")
    run(plugins, plugin, project)

    (tmp / "rusty-smithy").symlink_to(ROOT, target_is_directory=True)
    for page in ("docs/model.md", "docs/embedded.md"):
        setup, manifest, main, command = blocks(page, "sh", "toml", "rust", "sh")
        run(
            page,
            setup
            + f"printf %s {shlex.quote(manifest)} > Cargo.toml\n"
            + f"printf %s {shlex.quote(main)} > src/main.rs\n"
            + command,
            tmp,
        )
    run(
        plugins,
        config + f"printf %s {shlex.quote(provider)} > src/main.rs\n" + verify,
        tmp / "build-demo",
    )


if __name__ == "__main__":
    os.chdir(ROOT)
    check_links()
    with tempfile.TemporaryDirectory() as directory:
        check_examples(Path(directory))
