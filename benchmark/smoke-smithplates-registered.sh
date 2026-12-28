#!/usr/bin/env bash
# Run the parity and cache behavior gate with the stock CLI from the local package.
set -euo pipefail
cd "$(dirname "$0")/.."

mkdir -p target
work=$(mktemp -d "$PWD/target/smithplates-registered.XXXXXXXX")
scratch=$(mktemp -d /var/tmp/smithplates-registered.XXXXXXXX)
trap 'rm -rf -- "$scratch"' EXIT
export CARGO_BUILD_JOBS=2 CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
export TMPDIR="$work"

target=x86_64-unknown-linux-gnu
bash benchmark/stage-smithplates.sh "$work/Smithplates"
cargo build --locked --target "$target" -p rusty-smithy-smithplates --example catalog
cargo build --locked --target "$target" -p rusty-smithy-cli --example staged-release-fixture
cargo build --locked --target "$target" -p rusty-smithy-benchmark --bin smithy-benchmark-types

build="$CARGO_TARGET_DIR/$target/debug"
package=rusty-smithy-$(python3 scripts/release-tag.py)-$target
tar -xzf "target/dist/$package.tar.gz" -C "$work"
revision=$(git rev-parse HEAD)
python3 -B benchmark/smithplates_registered.py --smoke --scratch "$scratch" \
    --linked "$build/examples/catalog" --linked-revision "$revision" \
    --fixture "$build/examples/staged-release-fixture" --fixture-revision "$revision" \
    --cli "$work/$package/rusty-smithy" --cli-revision "$revision" \
    --structs "$build/smithy-benchmark-types" --structs-revision "$revision" \
    --checkout "$work/Smithplates" --dist "$work/Smithplates/rust/target/dist" \
    --smithplates-revision "$(git -C "$work/Smithplates" rev-parse HEAD)" \
    > "$work/report.json"
printf 'Registered Smithplates smoke report: %s/report.json\n' "$work"
