"""Check local Markdown links and run the native walkthroughs from their fences."""

import doctest
import json
import os
import re
import shlex
import shutil
import subprocess
import tempfile
from pathlib import Path
from urllib.parse import unquote, urlsplit

ROOT = Path(__file__).resolve().parents[1]
INTERNAL = re.compile(
    r"(?<![\w.-])(?:AGENTS\.md\b|"
    r"\.(?:agents|cursor|opencode|ai-doc-reference)(?![\w-]|\.\w))",
    re.I,
)
FENCE = re.compile(r"^```([^\n]*)\n(.*?)^```[ \t]*$", re.MULTILINE | re.DOTALL)
INLINE_CODE = re.compile(r"(?<!`)(`+)(?!`).*?(?<!`)\1(?!`)", re.DOTALL)
DESTINATION = r"(?:<([^>\n]*)>|((?!<)(?:[^\s()]|\([^\s()]*\))+))"
LINK = re.compile(
    r"(?:\]\(|^ {0,3}\[([^\]\n]+)\]:)[ \t]*(?:\n[ \t]*)?" + DESTINATION,
    re.MULTILINE,
)
HEADING_LINK = re.compile(
    r"\[([^]]+)\]\([ \t]*"
    + DESTINATION
    + r"""(?:[ \t]+(?:"[^"]*"|'[^']*'|\([^()]*\)))?[ \t]*\)"""
)
REFERENCE = re.compile(r"\]\[([^\[\]\n]+)\]")


def blank_code(match):
    # Preserve line numbers across fenced examples and multiline code spans.
    return " " + "\n" * match[0].count("\n")


def label(text):
    return " ".join(text.casefold().split())


def anchors(lines):
    """Return unique anchors for ATX headings.

    >>> anchors(["  ## [Build Guide](guide(v2).md) ##"])
    {'build-guide'}
    >>> anchors(['## [Build Guide](<guide (v2).md> "Read (this) first")'])
    {'build-guide'}
    >>> anchors(["## [Build Guide][ref] and `[a](b)`"])
    {'build-guide-and-a-b'}
    >>> anchors(["### Smithy 2.1 syntax"])
    {'smithy-2-1-syntax'}
    >>> sorted(anchors(["## Build Guide", "## ...Build -- Guide!"]))
    ['build-guide', 'build-guide-1']
    >>> anchors(["## !!!"])
    {'heading'}
    """
    names = set()
    for line in lines:
        if heading := re.match(r"^ {0,3}#{1,6}[ \t]+(.+?)(?:[ \t]+#+[ \t]*)?$", line):
            # Treat link syntax inside code spans as visible text.
            title = INLINE_CODE.sub(lambda m: re.sub(r"[\[\]]", " ", m[0]), heading[1])
            title = HEADING_LINK.sub(r"\1", title)
            title = REFERENCE.sub("]", title)
            # Forgejo's CleanValue collapses runs of punctuation and whitespace.
            slug = "-".join(re.findall(r"\w+", title)).lower() or "heading"
            name = slug
            index = 0
            while name in names:
                index += 1
                name = f"{slug}-{index}"
            names.add(name)
    return names


def internal_reference(text):
    """Match internal paths at directory boundaries, including bare link targets.

    >>> internal_reference("[Instructions](.agents)")
    '.agents'
    >>> internal_reference("[Guide](../%2Eagents/skills)")
    '.agents'
    >>> internal_reference("[Guide](<../.cursor>)")
    '.cursor'
    >>> internal_reference("Follow the instructions in .agents.")
    '.agents'
    >>> internal_reference("See **.agents** for the procedure.")
    '.agents'
    >>> internal_reference("[File](.agents.md) [Site](app.agents/) [Guide](.agents-guide)")
    """
    if match := INTERNAL.search(unquote(text)):
        return match[0]


def check_links():
    files = subprocess.check_output(
        ["git", "ls-files", "-z", "--cached", "--others", "--exclude-standard"]
    )
    paths = {Path(os.fsdecode(p)) for p in files.split(b"\0") if p}
    directories = {parent for path in paths for parent in path.parents}
    targets = paths | directories
    pages = {}
    for path in paths:
        if path.suffix != ".md" or not path.is_file():
            continue
        text = path.read_text()
        if path.name != "AGENTS.md" and ".agents" not in path.parts:
            if reference := internal_reference(text):
                raise SystemExit(f"{path}: developer docs reference internal instructions: {reference}")
        pages[path] = FENCE.sub(blank_code, text)
    headings = {path: anchors(text.splitlines()) for path, text in pages.items()}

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

    for page, text in pages.items():
        definitions = set()
        text = INLINE_CODE.sub(blank_code, text)
        for match in LINK.finditer(text):
            name, bracketed, bare = match.groups()
            if name:
                definitions.add(label(name))
            url = bracketed if bracketed is not None else bare
            if not valid(page, url):
                number = text.count("\n", 0, match.start()) + 1
                raise SystemExit(f"{page}:{number}: broken link: {url}")
        for match in REFERENCE.finditer(text):
            ref = match[1]
            if label(ref) not in definitions:
                number = text.count("\n", 0, match.start()) + 1
                raise SystemExit(f"{page}:{number}: undefined reference: [{ref}]")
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


def build_cli():
    output = subprocess.check_output(
        [
            "cargo",
            "build",
            "--locked",
            "-p",
            "rusty-smithy-cli",
            "--message-format=json-render-diagnostics",
        ]
    )
    for line in output.splitlines():
        message = json.loads(line)
        if message["reason"] == "compiler-artifact" and message.get("executable"):
            executable = Path(message["executable"])
            if (
                executable.name == "rusty-smithy"
                and executable.is_file()
                and os.access(executable, os.X_OK)
            ):
                return executable
    raise SystemExit("cargo build did not produce a runnable rusty-smithy executable")


def check_examples(tmp):
    target = Path(os.environ.get("CARGO_TARGET_DIR", "target")).resolve()
    os.environ["CARGO_TARGET_DIR"] = str(target)
    cli = build_cli()
    os.environ["PATH"] = f"{cli.parent}:{os.environ['PATH']}"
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

    # Each continuation starts at the end of the README.
    strict = shutil.copytree(project, tmp / "strict-weather", ignore=shutil.ignore_patterns("build"))
    run("docs/build.md", blocks("docs/build.md", "sh")[0], strict)
    for projection, required in (("source", False), ("strict", True)):
        model = strict / "build/smithy" / projection / "model/model.json"
        city = json.loads(model.read_text())["shapes"]["example.weather#Forecast"]["members"]["city"]
        if ("smithy.api#required" in city.get("traits", {})) != required:
            raise SystemExit(f"docs/build.md: unexpected city traits in {projection}")

    run("docs/troubleshooting.md", "\n".join(blocks("docs/troubleshooting.md", "sh", "sh")), project)
    run("docs/plugins.md", blocks("docs/plugins.md", "sh")[0], project)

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
    providers = "docs/providers.md"
    config, provider, verify = blocks(providers, "sh", "rust", "sh")
    run(
        providers,
        config + f"printf %s {shlex.quote(provider)} > src/main.rs\n" + verify,
        tmp / "build-demo",
    )


if __name__ == "__main__":
    os.chdir(ROOT)
    if doctest.testmod().failed:
        raise SystemExit(1)
    check_links()
    with tempfile.TemporaryDirectory() as directory:
        check_examples(Path(directory))
