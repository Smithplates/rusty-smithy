#!/usr/bin/env bash
# Stage the generator pinned by the linked Smithplates provider.
set -euo pipefail

if [[ $# != 1 ]]; then
    echo "Usage: bash benchmark/stage-smithplates.sh NEW_CHECKOUT_DIRECTORY" >&2
    exit 2
fi
root=$(cd "$(dirname "$0")/.." && pwd)
python=${PYTHON:-python3}
read -r upstream revision < <("$python" - "$root" <<'PY'
import pathlib
import sys
import tomllib

manifest = pathlib.Path(sys.argv[1]) / "crates/rusty-smithy-smithplates/Cargo.toml"
deps = tomllib.loads(manifest.read_text())["dependencies"]
generator, traits = (deps[name] for name in ("smithplates", "smithplates-traits"))
if (generator["git"], generator["rev"]) != (traits["git"], traits["rev"]):
    sys.exit("Smithplates generator and traits must use the same Git pin")
print(generator["git"], generator["rev"])
PY
)
mkdir -- "$1"
cd "$1"
git init --quiet
git fetch --no-tags --depth=1 "$upstream" "$revision"
git checkout --quiet --detach FETCH_HEAD
test "$(git rev-parse HEAD)" = "$revision"

target=x86_64-unknown-linux-gnu
export CARGO_TARGET_DIR="$PWD/rust/target"
(cd rust && cargo build --release --locked --target "$target" -p smithplates --bin smithplates)
# Use the upstream flat asset and manifest stagers with the just-built executable.
"$python" -B - "$target" <<'PY'
import pathlib
import runpy
import sys
import tomllib

sys.path.insert(0, str(pathlib.Path("scripts/rust-dist").resolve()))
import assets
import manifest

target = sys.argv[1]
target_dir = pathlib.Path("rust/target")
dist = target_dir / "dist"
dist.mkdir()
version = tomllib.loads(pathlib.Path("rust/generator/Cargo.toml").read_text())["package"]["version"]
traits = runpy.run_path("rust/traits/package.py")["assets"]()
distribution = traits | {"bin/smithplates": (target_dir / target / "release/smithplates").read_bytes()}
assets.stage(dist, version, target, distribution)
manifest.stage(dist, version, target)
PY
