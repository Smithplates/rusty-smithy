#!/usr/bin/python3
import json
import os
from pathlib import Path
import sys


model = sys.stdin.read()
mode, *args = sys.argv[1:]
artifact = os.environ["SMITHY_ARTIFACT_NAME"]
stage = Path.cwd()

if mode in ("report", "mark"):
    order, *args = args
    with Path(order).open("a", encoding="utf-8") as log:
        log.write(artifact + "\n")
    if mode == "mark":
        sys.exit(0)
    output, literal, settings = args
    assert Path(settings).parent != stage
    assert Path(settings).stat().st_mode & 0o077 == 0
    report = {
        "model": model,
        "settings": Path(settings).read_text(encoding="utf-8"),
        "settingsPath": settings,
        "output": output,
        "cwd": str(stage),
        "literal": literal,
        "root": os.environ["SMITHY_ROOT_DIR"],
        "pluginDir": os.environ["SMITHY_PLUGIN_DIR"],
        "projection": os.environ["SMITHY_PROJECTION_NAME"],
        "artifact": artifact,
        "prelude": os.environ["SMITHY_INCLUDES_PRELUDE"],
        "inherited": sorted(
            os.environ.keys()
            & {"GH_TOKEN", "GITHUB_TOKEN", "SMITHY_EXECUTABLE_ALIAS_TEST_CHILD"}
        ),
    }
    nested = Path(output) / "nested"
    nested.mkdir()
    (nested / "report.json").write_text(json.dumps(report), encoding="utf-8")
    print("fixture warning", file=sys.stderr)
    sys.exit(0)

Path("a-valid.txt").write_text(model, encoding="utf-8")
if mode == "implicit":
    assert not args
    sys.exit(0)

if mode == "named":
    name, *args = args
    path = Path(name)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(model, encoding="utf-8")
    if not args:
        sys.exit(0)

trace, settings = args
if mode == "staged-file-link":
    Path("z-link").symlink_to("a-valid.txt")
elif mode == "staged-directory-link":
    Path("dir").mkdir()
    Path("z-link").symlink_to("dir", target_is_directory=True)
elif mode == "staged-hard-link":
    os.link("a-valid.txt", "z-hard-link")
elif mode == "backslash":
    Path(r"..\escape.txt").touch()
elif mode == "parent":
    Path("../escape.txt").touch()
elif mode == "fifo":
    os.mkfifo("z-pipe")
elif mode == "collision":
    Path("Z-case.txt").touch()
    Path("z-case.txt").touch()
elif mode == "destination-link":
    Path("z-linked").mkdir()
    Path("z-linked/untouched.txt").write_text("changed", encoding="utf-8")
else:
    assert mode in ("exit", "named")

Path(trace).write_text(json.dumps([str(stage), settings]), encoding="utf-8")
if mode == "exit":
    print("fixture failure", file=sys.stderr)
    sys.exit(17)
