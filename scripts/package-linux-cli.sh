#!/usr/bin/env bash
# Build, verify and stage a local candidate. Never publish from this script.
set -euo pipefail
export LC_ALL=C
cd "$(dirname "$0")/.."

tag=$(python3 scripts/release-tag.py "$@")
target=x86_64-unknown-linux-gnu
name=rusty-smithy-$tag-$target
archive=$name.tar.gz
dist=$PWD/target/dist

rustc -vV
cargo build --release --locked -p rusty-smithy-cli --bin rusty-smithy \
    --target "$target" --target-dir target
mkdir -p "$dist"
stage=$(mktemp -d "$dist/.stage.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
install -Dm755 "target/$target/release/rusty-smithy" "$stage/$name/rusty-smithy"
cd "$stage"
tar --numeric-owner --owner=0 --group=0 --mtime=@0 --mode=755 -czf "$archive" "$name"
sha256sum "$archive" > "$archive.sha256"
sha256sum --check "$archive.sha256"

mkdir damaged
cp "$archive" damaged/
printf 'corrupt' >> "damaged/$archive"
if (cd damaged && sha256sum --check "../$archive.sha256" >/dev/null 2>&1); then
    echo "Accepted a damaged archive" >&2
    exit 1
fi

mkdir extracted
tar -xzf "$archive" -C extracted
binary=extracted/$name/rusty-smithy
test -x "$binary"
cmp "$name/rusty-smithy" "$binary"
getconf GNU_LIBC_VERSION
printf 'Highest referenced glibc symbol version: '
readelf --version-info "$binary" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1
ldd "$binary"

# Only the extracted host, a stdin recorder and their runtime libraries.
root=$stage/root
cli="/installed tools/rusty-smithy"
install -Dm755 "$binary" "$root$cli"
install -Dm755 /usr/bin/dd "$root/bin/dd"
ldd "$binary" /usr/bin/dd | awk '
    $1 ~ /^\// && NF > 1 {print $1; next}
    $2 == "=>" && $3 ~ /^\// {print $3}
' |
    sort -u | while read -r lib; do
        install -D "$lib" "$root$lib"
    done

if ! chroot=$(PATH="$PATH:/usr/sbin:/sbin" command -v chroot); then
    echo "Cannot find chroot in PATH, /usr/sbin or /sbin" >&2
    exit 1
fi
runner=("$chroot" "$root" "$cli")
if (( EUID != 0 )); then
    runner=("$(command -v unshare)" --map-root-user "${runner[@]}")
fi
run() {
    env -i PATH=/bin HOME=/ "${runner[@]}" "$@"
}

version=$(run --version)
echo "$version"
if [[ "$version" != "rusty-smithy ${tag#v}" ]]; then
    echo "Expected CLI version ${tag#v}" >&2
    exit 1
fi

cat > "$root/smithy-build.json" <<'JSON'
{
  "version": "1.0",
  "sources": ["weather.smithy"],
  "imports": ["places.smithy"],
  "plugins": {"run::record": {"command": ["/bin/dd", "of=generated.json", "status=none"]}}
}
JSON
printf 'namespace places\nstring City\n' > "$root/places.smithy"
printf 'namespace weather\nuse places#City\nstructure Forecast { city: City }\n' > "$root/weather.smithy"
run validate
test ! -e "$root/build"
run build --projection source --plugin record
python3 - "$root/build/smithy/source/record/generated.json" <<'PY'
import json
import sys

with open(sys.argv[1]) as generated:
    shapes = json.load(generated)["shapes"]
if (shapes["places#City"]["type"] != "string" or
        shapes["weather#Forecast"]["members"]["city"]["target"] != "places#City"):
    sys.exit("Generated model did not resolve the local import")
PY

mv "$archive" "$archive.sha256" "$dist/"
echo "Verified version, validation and run::record in isolation. Staged in $dist:"
cat "$dist/$archive.sha256"
