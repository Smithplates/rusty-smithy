# Contributing to rusty-smithy

Read [AGENTS.md](AGENTS.md) for the contribution workflow and
[DESIGN.md](DESIGN.md) for crate responsibilities.
The [generation benchmarks](benchmark/README.md) compare OpenJDK, the GraalVM
JVM, GraalVM Native Image and Rust. They include Smithplates HTTP client
generation for Python, Rust and TypeScript. The Forgejo benchmark template
is inactive. See [Forgejo setup and results index](benchmark/OPERATIONS.md)
for rollout requirements and the status of #32.

## Checks

Use current stable Rust with rustfmt and Clippy, a C compiler, Git,
Python 3.11+ and a POSIX shell on Linux. The Unix
[executable provider tests](crates/integration-tests/tests/executable.rs)
require `/usr/bin/python3` for their [fixture](crates/integration-tests/fixtures/executable/example-tools.py).
From the workspace root:

```sh
cargo fmt --all
cargo fmt --all --check
cargo xtask code-search duplicates --base origin/main --threshold 1 --ignore-matches ignore-matches.txt --fail-on-match
cargo clippy --locked --workspace --all-features --all-targets -- -D warnings
cargo test --locked --workspace --all-features --all-targets
cargo test --locked --workspace --all-features --doc
python3 scripts/check-docs.py
```

The [documentation check](scripts/check-docs.py) builds the checkout's
CLI, runs the [first build](README.md#build-your-first-model) and
[subprocess and Rust plugin examples](docs/plugins.md), and runs the [model](docs/model.md)
and [embedded build](docs/embedded.md) tutorials in temporary projects.
It checks relative Markdown links, including reference definitions,
heading anchors and source line ranges, without contacting linked sites.
Use inline links or explicit `[text][label]` references and `#`-style
headings. Enclose destinations containing spaces or nested parentheses
in angle brackets. The checker handles one level of parentheses in bare
destinations.

Keep each walkthrough's fenced blocks in execution order. The runner
selects pages and requires the listed fence languages. For each Rust
tutorial it runs the setup commands, writes the `toml` and `rust` blocks
to `Cargo.toml` and `src/main.rs`, then runs the final commands.
Mark illustrative fragments with `,ignore`. Installation, release,
benchmark and optional provider instructions require separate environments
and run outside this check. Run examples only from a trusted checkout.

## Smithplates fixtures

Use a trusted Smithplates checkout at the revision pinned for both `smithplates`
and `smithplates-traits` in the [provider manifest](crates/rusty-smithy-smithplates/Cargo.toml).
Follow its [parity guide](https://github.com/Jacoby6000/Smithplates/blob/f72a554fa5ed57ab21ae1e649582dbcdb310b97a/docs/contributing/rust-parity.md)
to audit the Scala v0.12.1 references, assemble all 58 projections and
compare the CLI against 1,083 tracked files with the reviewed exceptions.
The 55 historical fixtures account for 1,050 files and one expected path
collision. Three new fixtures add 33 files: `java/sql-entities`,
`python/sql-migration-engine` and `python/sql-uuid`.

From this workspace, set `SP` to the absolute checkout path. These checks
execute generated Python clients. Use trusted templates and `uv`:

```sh
SP=/path/to/Smithplates
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
host=$(rustc -vV | awk '$1 == "host:" {print $2}')
cargo build --release --locked --target "$host" -p rusty-smithy-smithplates --example catalog
cargo build --release --locked --manifest-path "$SP/rust/Cargo.toml" \
  --target "$host" --target-dir "$SP/rust/target" --bin smithplates
uv sync --locked --project "$SP/language-test-harnesses/python"
check_fixtures() {
  "$SP/language-test-harnesses/python/.venv/bin/python" -B \
    benchmark/smithplates_fixtures.py --host "$CARGO_TARGET_DIR/$host/release/examples/catalog" \
    --smithplates "$SP/rust/target/$host/release/smithplates" --checkout "$SP" \
    --check-queries "$@"
}
check_fixtures
check_fixtures --template-sources "$SP/rust/generator/templates"
```

The [fixture checker](benchmark/smithplates_fixtures.py) verifies both
dependency pins and runs generators with an empty `PATH`. For both the
native provider and stdin, expect **32 matching outputs, 25 validation
failures without output and one path collision**. Successful generation,
including validated counterparts and probes, requires empty stdout and exactly
the expected warnings for each host. The checker verifies failure diagnostic
targets and counts, including the two [HTTP 302 operations](docs/semantics.md#http-response-codes).
Preassembled replay covers all 58 cases, including rejected IDLs.

Both hosts check Java JPA with bundled templates on each run. Java does
not accept `templateSourcesDirectory`. For Python, TypeScript and Rust,
the second run compares runtime output and diagnostics with the bundled
results. Each language must also render a disposable page edit for a
public client and reject it for an authenticated client without writing files.
`--check-queries` runs [timestamp tests](https://github.com/Jacoby6000/Smithplates/blob/f72a554fa5ed57ab21ae1e649582dbcdb310b97a/rust/generator/tests/query_timestamps.py)
for sync and async HTTPX and HTTPX2 clients from both hosts. Mock requests
check repeated timestamp order, member format precedence, target formats
and defaults. To skip the transport tests, omit `--check-queries` and use
Python 3.11+ in place of the virtual environment.

To compare the 25 validated counterparts separately, run
`scripts/rust-java/smoke.py --variants` in the trusted Smithplates checkout
with Smithy CLI 1.71.0 and `SMITHPLATES_BIN` set to the same executable.
Require a successful exit and `25 PASS` before using the printed report
directory. Failed API checks can leave generated files in the report.
Pass `--java-variants "$REPORT"` to `check_fixtures`. Each original
invalid model must still fail validation.

### Compare a registered generator

On Linux x86-64, prepare a [disposable catalog](crates/rusty-smithy-cli/examples/staged-release-fixture/README.md)
with `example/tools:v1.0.0`. Add `--registered "$CLI" "$CACHE"` to the
fixture checker. Use the extracted stock CLI, that catalog cache and
the staged executable from the same release for `--smithplates`.
A separate local build can have a different checksum.

The checker creates a fresh project lock with `fetch --offline`. It
compares the reviewed generator hash and model hashes with the supplied
executable and checkout. It then approves the `generated` alias for that
test project and runs `build --locked --offline`. Use only trusted test
inputs. It checks the registration notices before checking generator warnings.
This automatic approval is specific to the disposable catalog.

### HTTP request payloads

Run the [request](crates/integration-tests/tests/integration/http_method.rs)
and [response](crates/integration-tests/tests/integration/http_response.rs)
controls and the projection tests from the workspace root:

```sh
cargo test --locked -p integration-tests --test integration http_
cargo test --locked -p rusty-smithy-build http
```

For the [WebSocket comparison](crates/integration-tests/fixtures/http-method/README.md#smithplates-websockets),
use temporary copies of `smithy/smithy-files.smithy` from
`templates/python/tests/http-fastapi-websocket-api` and
`templates/typescript/tests/http-fetch-websocket-api` in `$SP`.
Validate each file separately with `$SP/rust/traits/models` as an import.
The original union targets trigger four errors per file before payload checks.

In each copy, replace `input: ClientMessage` with
`input := { @httpPayload message: ClientMessage }` and each
`output: ServerMessage` with `output := { @httpPayload message: ServerMessage }`.
Expect [payload diagnostics](docs/semantics.md#http-request-payloads) on
`ChatStream` and `SendRoomMessage`. Suppress the exact event on those two
operations and validate again. Both models should pass.

## Local code search

From the workspace root:

```sh
cargo xtask code-search find "validate a Smithy identifier" --exclude-tests
cargo xtask code-search semantic-similarity --symbol Extractor::record --module xtask::extract
cargo xtask code-search duplicates --delta origin/main..HEAD --format json
cargo xtask code-search semantic-similarity --delta HEAD~1..HEAD --threshold 0.75
```

`duplicates` compares Rust token structure without a model. It ignores
formatting and comments, numbers identifiers in first-use order, and preserves
keywords, delimiters, operators and literal spelling. A score of 1 means
identical normalized tokens. Near matches use the Dice similarity of token
triples. Renamed types and calls can look identical even when behavior differs.

`semantic-similarity` compares functions using code embeddings. `find` embeds
a description or snippet to search the working tree. The two embedding
commands require [uv](https://docs.astral.sh/uv/) for local CPU inference.

Both comparison modes scan all functions by default. Narrow the query sources:

- `--delta A..B` compares the two commits directly, without checking them out.
  Only functions added or changed in B are queries. Candidates include unchanged
  functions in B, so a new copy of an old helper is discoverable. Deleted
  functions, the working tree and the index are excluded.
- `--base REV` instead compares the working tree to the merge base of `HEAD`
  and `REV`. This includes staged, unstaged and nonignored untracked changes.
- `--symbol NAME` selects one function. Combine with either revision option
  to query it only if it changed. Use a unique bare name, `Type::method`,
  a qualified symbol or the printed `path:line:column`.

All three commands accept:

- `--module xtask::extract`: limit both sources and candidates to a module
  and its descendants. Names follow `crates/<package>/src`, conventional
  Rust file paths and inline modules. Package hyphens become underscores.
  These are search labels; custom `#[path]` mappings are not resolved.
- `--exclude-tests`: skip modules named `tests`, `crates/integration-tests`
  and functions under `#[test]` or simple `#[cfg(test)]` attributes in the
  same file (file, inline module, trait, impl or function). No compound `cfg`
  evaluation. `#[cfg(test)] mod support;` does not exclude `support.rs`.
- `--threshold`: inclusive minimum score. Structural scores range from 0 to 1
  (default cutoff 0.8). Cosine scores range from -1 to 1 (default no cutoff).
- `--limit`: neighbors per query before mirrored pairs are removed (default 5).
- `--format text|json`: JSON returns `candidate`, `score` and, for pairs,
  `source`. Locations include file, one-based start line and column including attributes, module
  and qualified symbol.

The scanner reads UTF-8 Rust
sources, including methods, nested functions and tests. It skips symlinks,
reports and skips non-UTF-8 paths, and does not expand macros.

For change detection, each function matches at most one identical function
at the same file path in the earlier snapshot. The comparison includes attributes,
comments and whitespace within the function span, inline module, simple
owner name and test scope. Reordering functions is unchanged; extra copies
count as changed. All functions in
new, renamed or untracked files count as changed, as do those whose previous
file was binary, non-UTF-8 or unparseable.

CI checks new and changed functions, including tests, against every function
in the tested revision. Existing pairs outside the diff do not block CI.
PRs compare the base branch tip to the tested merge result. Pushes to `main`
compare the previous tip to the new one. Tags check the tagged commit
against its first parent.
Near matches and embedding scores are advisory. Check contracts before reusing code.
`duplicates --fail-on-match` prints results and exits with status 3 if any
meet the selected threshold. Searches without this flag remain advisory.

For an intentional exception, copy one fully qualified symbol from the output
into [ignore-matches.txt](ignore-matches.txt), for example `xtask::extract::Extractor::record`.
Use one name per line. `--ignore-matches FILE` excludes a function with
that exact name from both sides before ranking. If a name matches multiple
functions, the command reports the ambiguous name and fails. Blank lines,
repeated names and stale entries have no effect. An unreadable file is an error.

The first embedding search downloads Python dependencies and about 164 MB of pinned,
checksum-verified [Jina model assets](https://huggingface.co/jinaai/jina-embeddings-v2-base-code/tree/516f4baf13dec4ddddda8631e019b5737c8bc250).
Source and queries stay local. Each input is capped at 32,768 characters
then 512 tokens. Model files and vectors are cached by revision and content
under `$XDG_CACHE_HOME/rusty-smithy` (default `~/.cache/rusty-smithy`).
Ordinary workspace tests require neither uv nor model downloads.
Run `cargo test -p xtask -- --ignored` for the real-model retrieval check.

## Linux CLI dry run

From the workspace root on x86-64 GNU/Linux, build and check the stock CLI:

```sh
bash scripts/package-linux-cli.sh
```

The builder needs the workspace Rust toolchain, Bash, Python 3.11+, GNU
coreutils and tar, gzip, binutils, `ldd` and `cmp`. Run in a disposable
container with `chroot` permission or as a regular user with `unshare`
and unprivileged user namespaces. The script builds with default features
and `--release --locked`. An optional tag argument must match
`scripts/release-tag.py`.

The script checks the native Rust host, verifies the archive checksum and
rejects a damaged copy. It installs the extracted CLI and a local `dd`
recorder under `/installed tools/` and `/plugin tools/` in a temporary
root with only runtime libraries and local fixtures. It checks `--version`,
validates an imported shape and checks the JSON sent to `run::record`.
No checkout, Rust tools or Java are needed there.

The packager checks execute permission, ELF class, machine and loader on
both binaries. It looks for `record-<target>` by exact name. It rejects a
missing GNU recorder when only the musl name exists, a renamed copy with
a substituted musl loader, an invalid machine and a missing execute bit.
Each error names the requested target and leaves no `build/` directory.
These checks cover local packaging; `run::` still executes the configured
command.

### Native CLI and recorder coverage

| Target | Dry-run evidence or reason deferred |
| --- | --- |
| `x86_64-unknown-linux-gnu` | Passed locally with Rust 1.100.1 and glibc 2.44 (`GLIBC_2.39` highest): checksum, isolated startup, all four rejections and generation through both paths with spaces. |
| `aarch64-unknown-linux-gnu` | Deferred: no verified arm64 Linux runner and recorder pair. |
| `aarch64-apple-darwin` | Deferred: no verified Apple silicon macOS runner and recorder pair. |
| `x86_64-apple-darwin` | Deferred: no verified Intel macOS runner and recorder pair. |
| `x86_64-pc-windows-msvc` | Deferred: no verified x64 Windows runner and MSVC fixture pair. |

On 2026-12-27 the repository's `actions/runners` query returned `[]`.
The [CI job](.forgejo/workflows/ci.yml) uses `docker` with `rust:1-bookworm`;
[the previous dry run](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/pulls/63)
verified Linux amd64. Require a native run with a matching executable
before adding a target. Cross-compilation alone cannot verify startup.

### Install the staged Linux CLI

The CI target is `x86_64-unknown-linux-gnu` on Debian 12 (glibc 2.36),
with `/lib64/ld-linux-x86-64.so.2`, `libc.so.6` and `libgcc_s.so.1`.
Use that builder for the supported baseline. Local builds can require a
newer glibc. The log shows the compiler, builder glibc, highest referenced
`GLIBC_*` symbol version and `ldd` output.

Copy the `.tar.gz` and `.tar.gz.sha256` from `target/dist/` to an empty
directory on the target. Use a trusted source for both files. The checksum
detects corruption; it cannot authenticate the publisher. For version
`0.1.0`, run there with a free install path:

```sh
set -eu
name=rusty-smithy-v0.1.0-x86_64-unknown-linux-gnu
sha256sum --check "$name.tar.gz.sha256"
tar -xzf "$name.tar.gz"
install -Dm755 "$name/rusty-smithy" "$HOME/.local/bin/rusty-smithy"
"$HOME/.local/bin/rusty-smithy" --version
```

Add `$HOME/.local/bin` to `PATH` to use `rusty-smithy` by name. Remove
the extracted directory and both archive files after installation.
Uninstall with `rm "$HOME/.local/bin/rusty-smithy"`.

### Check installed plugins

Use trusted local builds. The [installed CLI test](benchmark/installed_plugins.py)
executes the commands in the [consumer walkthrough](docs/github-plugins.md).
It supplies approvals only for its disposable project. The test creates a
new private cache; use a `TMPDIR` outside any Git checkout.
For separate timings of resolution, startup, planning and generation, see
[registered Smithplates measurements](benchmark/REGISTERED.md).

After the Linux CLI dry run, set `SP` to a trusted Smithplates checkout at
the [adapter revision](crates/rusty-smithy-smithplates/Cargo.toml). Follow
`docs/contributing/rust-distribution.md` in that checkout for the Java,
Rust and isolation requirements, then run
`uv run --no-project --with jsonschema==4.26.0 scripts/rust-dist/package.py --verify --manifest`.
From this workspace run:

```sh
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

The first run checks archive extraction, offline discovery, dependency
edits, concurrent project lock creation, validation, approval and replay.
A [fixture](crates/rusty-smithy-cli/examples/staged-release-fixture/README.md)
provides the release bytes and counts requests during setup. After the CLI
run, the fixture resolves both releases offline and checks for zero requests.
The installed CLI runs with an empty `PATH`. The second run also requires Bubblewrap,
user namespaces and procfs. It starts four fixture processes against one
empty cache. It then isolates the CLI from the network, mounts
the cache read-only and tests corruption and conflicts. It verifies typed
substitutions and invalid fields in Python, TypeScript and Rust templates,
then compares Petstore output with a separate stdin run.
Keep `target/installed-full.json` with the tested revisions. It records
binary hashes, installer and offline resolver counters, and output digests. Test
withdrawals separately with the [consumer tests](crates/rusty-smithy-cli/tests/github_consumer.rs).
No tags or releases are created.

## Forgejo releases

Update `workspace.package.version` in `Cargo.toml` and regenerate `Cargo.lock`
in a PR. From a clean checkout of the merged `main`, use Python 3.11+ to
derive and push the release tag:

```sh
tag=$(python3 scripts/release-tag.py) && git tag "$tag" && git push origin "refs/tags/$tag"
```

CI stages and tests the Linux archive on PRs, manual runs, `main` and tag
pushes. Only a push of `v<workspace.package.version>` can publish a Forgejo
release with commit notes after all checks pass. CI does not upload the
archive or checksum. Public distribution awaits the license and notice
review in [#62](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/62).
