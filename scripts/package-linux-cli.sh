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

compiler=$(rustc -vV)
echo "$compiler"
host=$(awk '$1 == "host:" {print $2}' <<< "$compiler")
kernel=$(uname -sm)
if [[ "$host" != "$target" || "$kernel" != "Linux x86_64" ]]; then
    echo "Packaging $target requires a native runner (rustc host: $host, kernel: $kernel)" >&2
    exit 1
fi

check_executable() {
    local file=$1 elf
    if [[ ! -f "$file" ]]; then
        echo "$target: missing executable: $file" >&2
        return 1
    fi
    if [[ ! -x "$file" ]]; then
        echo "$target: not executable: $file" >&2
        return 1
    fi
    if ! elf=$(readelf -hW -lW "$file") ||
       ! grep -Eq '^ +Class: +ELF64$' <<< "$elf" ||
       ! grep -Eq '^ +Machine: +Advanced Micro Devices X86-64$' <<< "$elf"; then
        echo "$target: wrong architecture: $file" >&2
        return 1
    fi
    if ! grep -Fq '[Requesting program interpreter: /lib64/ld-linux-x86-64.so.2]' <<< "$elf"; then
        echo "$target: wrong ABI: expected /lib64/ld-linux-x86-64.so.2 in $file" >&2
        return 1
    fi
}

cargo build --release --locked -p rusty-smithy-cli --bin rusty-smithy \
    --target "$target" --target-dir target
mkdir -p "$dist"
stage=$(mktemp -d "$dist/.stage.XXXXXXXX")
trap 'rm -rf "$stage"' EXIT
install -Dm755 "target/$target/release/rusty-smithy" "$stage/$name/rusty-smithy"
cd "$stage"
tar --numeric-owner --owner=0 --group=0 --mtime=@0 --mode=755 -czf "$archive" "$name"
sha256sum "$archive" > "$archive.sha256"
sha256sum --strict --check "$archive.sha256"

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
check_executable "$binary"
cmp "$name/rusty-smithy" "$binary"
getconf GNU_LIBC_VERSION
printf 'Highest referenced glibc symbol version: '
readelf --version-info "$binary" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1
ldd "$binary"

# Only the extracted host, a stdin recorder and their runtime libraries.
root=$stage/root
cli="/installed tools/rusty-smithy"
recorder="/plugin tools/record-$target"
install -Dm755 "$binary" "$root$cli"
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

cat > "$root/smithy-build.json" <<JSON
{
  "version": "1.0",
  "sources": ["weather.smithy"],
  "imports": ["places.smithy"],
  "plugins": {"run::record": {"command": ["$recorder", "of=generated.json", "status=none"]}}
}
JSON
printf 'namespace places\nstring City\n' > "$root/places.smithy"
printf 'namespace weather\nuse places#City\nstructure Forecast { city: City }\n' > "$root/weather.smithy"
run validate
# Named streams must work without /proc. Bound both sides of the FIFO open.
mkfifo "$root/config.fifo"
timeout 10s tee "$root/config.fifo" < "$root/smithy-build.json" >/dev/null &
writer=$!
if ! timeout 10s env -i PATH=/bin HOME=/ "${runner[@]}" validate -c config.fifo; then
    kill "$writer" 2>/dev/null || true
    exit 1
fi
wait "$writer"
test ! -e "$root/build"

generate() {
    check_executable "$root$recorder" && run build --projection source --plugin record
}
expect_rejection() {
    if generate 2>error || [[ -e "$root/build" ]] || ! grep -Fq "$target: $1:" error; then
        cat error >&2
        echo "Expected $1 for $target before generation" >&2
        exit 1
    fi
    cat error
}

# A different target cannot satisfy the request, even if renamed to match.
other="$root/plugin tools/record-x86_64-unknown-linux-musl"
mkdir "$root/plugin tools"
printf '/lib/ld-musl-x86_64.so.1\0' > interpreter
objcopy --update-section .interp=interpreter /usr/bin/dd "$other"
expect_rejection "missing executable"
mv "$other" "$root$recorder"
expect_rejection "wrong ABI"
cp /usr/bin/dd "$root$recorder"
elfedit --output-mach none "$root$recorder"
expect_rejection "wrong architecture"
install -m644 /usr/bin/dd "$root$recorder"
expect_rejection "not executable"
chmod 755 "$root$recorder"
cmp /usr/bin/dd "$root$recorder"
generate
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
