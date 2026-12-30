# Stage and release the Linux CLI

Local checks don't publish anything or need a tag. **Never push a test
tag**: it triggers [release CI](../../.forgejo/workflows/ci.yml). Only
[publish a Forgejo release](#publish-a-forgejo-release) on explicit request.

## Linux CLI dry run

Start at the root of a clean, trusted checkout on native
`x86_64-unknown-linux-gnu`. In addition to the [workspace tools](../../CONTRIBUTING.md#set-up),
use Bash, GNU coreutils and tar, gzip, binutils, `ldd` and `cmp`. Use a
disposable container with `chroot` permission or a regular user with
`chroot`, `unshare` and unprivileged user namespaces.

```sh
bash scripts/package-linux-cli.sh
```

Expect `Verified version, validation and run::record in isolation.` and an
archive with its `.sha256` in `target/dist/`. The [packager](../../scripts/package-linux-cli.sh):

- Checks the host and optional tag, builds the stock CLI with `--release --locked`
  and rejects a damaged archive. CI separately requires `v-invalid` to fail.
- Runs the extracted CLI and a `dd` recorder from paths containing spaces
  without the checkout, Java or Rust. Checks `--version`, imported shapes,
  validation from a named pipe and JSON sent to `run::record`.
- Checks execute bits, ELF class, machine and loader. It rejects a musl-only
  filename, substituted musl loader, wrong machine or missing execute bit
  for `record-<target>`. Each error must name the target and leave no `build/`.
  These checks don't restrict arbitrary `run::` commands.

### Native CLI and recorder coverage

Use CI's `rust:1-bookworm` builder for the Debian 12 baseline (glibc 2.36,
`/lib64/ld-linux-x86-64.so.2`, `libc.so.6`, `libgcc_s.so.1`). Record the
compiler, glibc, highest `GLIBC_*` symbol and `ldd` results. A local build
with Rust 1.100.1 and glibc 2.44 passed on its host but required `GLIBC_2.39`.

[PR #63](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/pulls/63)
verified Linux amd64. The repository runner query returned `[]` on
2026-12-27. The unverified targets were `aarch64-unknown-linux-gnu`,
`aarch64-apple-darwin`, `x86_64-apple-darwin` and `x86_64-pc-windows-msvc`.
Require native startup and a matching recorder before claiming support.
A cross-build alone isn't evidence.

## Install the staged Linux CLI

Copy the trusted archive and `.sha256` to an empty directory. A checksum
detects damage, not publisher identity. Run there, replacing `v0.1.0` with
the staged version:

```sh
(
  set -eu
  name=rusty-smithy-v0.1.0-x86_64-unknown-linux-gnu
  cli="$HOME/.local/bin/rusty-smithy"
  sha256sum --strict --check "$name.tar.gz.sha256"
  tar -xzf "$name.tar.gz"
  test ! -e "$cli" && test ! -L "$cli" || { echo "Path in use: $cli" >&2; exit 1; }
  install -Dm755 "$name/rusty-smithy" "$cli"
  "$cli" --version
)
```

Expect `rusty-smithy 0.1.0` for this example. Add `$HOME/.local/bin` to
`PATH`. To uninstall this copy, remove `$HOME/.local/bin/rusty-smithy`.

## Check installed plugins

Return to the workspace root. The [CI smoke test](../../benchmark/smoke-smithplates-registered.sh)
uses the archive, not a CLI on `PATH`. It approves execution in a disposable
project. Use trusted builds, network access for preparation, writable
`/var/tmp` outside Git and Python 3.11+ with `venv`:

```sh
python3 -m venv target/registered-ci
target/registered-ci/bin/python -m pip install 'jsonschema==4.26.0'
PYTHON="$PWD/target/registered-ci/bin/python" bash benchmark/smoke-smithplates-registered.sh
```

Stop on error. The script compares the CLI with the release build and
[stages the pinned generator](../../benchmark/stage-smithplates.sh). Look
for `Smithplates/rust/target/dist` in the directory containing the two
reports printed by the script:

- `installed.json`: the [consumer walkthrough](../github-plugins.md),
  offline discovery, dependency edits, concurrent lock creation, validation,
  approval and replay with an empty CLI `PATH`. The [fixture](../../crates/rusty-smithy-cli/examples/staged-release-fixture/README.md)
  must resolve both synthetic releases offline with zero requests.
- `report.json`: [registered output parity](../../benchmark/REGISTERED.md)
  and cold, warm and offline resolution. No timing threshold applies.

Test withdrawals separately in the
[consumer suite](../../crates/rusty-smithy-cli/tests/github_consumer.rs).

### Run the full installed check

The [full check](../../benchmark/installed_plugins.py) requires Bubblewrap,
user namespaces, procfs and a Smithplates distribution **with source pages**.
The smoke test's staged assets alone aren't enough. In a trusted checkout
at the [provider pin](../../crates/rusty-smithy-smithplates/Cargo.toml),
follow the [distribution prerequisites](https://github.com/Smithplates/Smithplates/blob/f72a554fa5ed57ab21ae1e649582dbcdb310b97a/docs/contributing/rust-distribution.md)
for Java, Rust and isolation. Run there:

```sh
uv run --no-project --with jsonschema==4.26.0 scripts/rust-dist/package.py --verify --manifest
```

Back at this workspace root, set `SP` to that absolute checkout path and
`TMPDIR` outside every Git checkout. The first run checks the distribution
without isolation; the second adds the sandbox and template tests.

```sh
SP=/path/to/Smithplates
export TMPDIR=/var/tmp
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
host=x86_64-unknown-linux-gnu
helpers="$CARGO_TARGET_DIR/$host/debug"
package=rusty-smithy-$(python3 scripts/release-tag.py)-$host
cargo build --locked --target "$host" -p rusty-smithy-cli --example staged-release-fixture
cargo build --locked --target "$host" -p rusty-smithy-benchmark --bin smithy-benchmark-types
installed_plugins() {
  python3 -B benchmark/installed_plugins.py \
    --archive "target/dist/$package.tar.gz" \
    --fixture "$helpers/examples/staged-release-fixture" \
    --dist "$SP/rust/target/dist" --structs "$helpers/smithy-benchmark-types" "$@"
}
installed_plugins
installed_plugins --full "$SP" > target/installed-full.json
```

`--full` starts four installers on one empty cache, isolates the CLI from
the network and mounts the cache read-only. It tests corruption, conflicts,
typed substitutions and invalid fields for Python, TypeScript and Rust,
then compares Petstore output with stdin generation. Keep the JSON report
with the revisions, binary hashes, counters and output digests.

## Benchmarks

Use [paired runs](../../benchmark/README.md) with equivalent outputs for
performance claims, not smoke samples. [Benchmark publication](../../benchmark/OPERATIONS.md)
remains deferred under [#32](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/32).
Keep the [template](../../benchmark/benchmark.yml) outside `.forgejo/workflows`.

## Publish a Forgejo release

1. On an explicit release request, change `workspace.package.version` in
   [Cargo.toml](../../Cargo.toml) and refresh [Cargo.lock](../../Cargo.lock)
   in one reviewed PR. All packages inherit that version. The compiler
   version is independent.
2. From a clean checkout of merged `main`, confirm the commit and derive
   the tag with `python3 scripts/release-tag.py`. Check that the tag is
   unused locally and on Forgejo. **Never replace an existing tag.**
3. Only after those checks, create and push that tag to Forgejo:

   ```sh
   tag=$(python3 scripts/release-tag.py) && git tag "$tag" && git push origin "refs/tags/$tag"
   ```

[CI](../../.forgejo/workflows/ci.yml) stages and tests on PRs, manual runs,
`main` and tag pushes. Only a tag push matching the [manifest version](../../scripts/release-tag.py)
can publish after all checks pass. The [publisher](../../scripts/forgejo-release.py)
rechecks the remote tag against the tested commit and creates release notes
from the commit log. Confirm the release points to that commit.

CI uploads **neither archive nor checksum**. Public distribution awaits
[license and notice review #62](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/62).
