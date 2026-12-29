# Contributing to rusty-smithy

Pick one [Forgejo issue](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues)
and identify the smallest example that shows what should change. Follow
[AGENTS.md](AGENTS.md): start a branch in a sibling worktree from current
`origin/main`. Use Forgejo (`origin`), not the GitHub mirror.

Run commands from the root of a trusted checkout. On Linux, use Git, a
POSIX shell, a C compiler and linker, Python 3.11+ and [stable Rust with
rustfmt and Clippy](rust-toolchain.toml). Cargo needs access to uncached
dependencies, including the Smithplates Git pin. The [Unix provider tests](crates/integration-tests/tests/executable.rs)
run a [fixture](crates/integration-tests/fixtures/executable/example-tools.py)
with `/usr/bin/python3`.

## Start with a focused test

For example, if `1.` produces the wrong error location, start with the
[lexer](crates/rusty-smithy-parser/src/lexer.rs) and run:

```sh
cargo test --locked -p integration-tests --test integration lexical::incomplete_decimal_stops_at_the_dot
```

Expect one passing [case](crates/integration-tests/tests/integration/lexical.rs).
Rust points at the dot; [Java points at the number](crates/integration-tests/fixtures/assembly/README.md#lexical-cases).
The lexer keeps the dot separate for member indexes such as `1. name: String`.

| Change | Start here | Check first |
| --- | --- | --- |
| IDL token or grammar rule | [Grammar matrix](crates/integration-tests/fixtures/compatibility/grammar.md) | `cargo test --locked -p rusty-smithy-parser` |
| Lookup across files | [Resolution tests](crates/integration-tests/tests/integration/resolution.rs) | `cargo test --locked -p integration-tests --test integration resolution::` |
| Selector or recovery rule | [Java observations](crates/integration-tests/fixtures/selectors/README.md) | `cargo test --locked -p integration-tests --test integration selectors::` |
| JSON or IDL output | [Exchange fixtures](crates/integration-tests/fixtures/assembly/README.md) | `cargo test --locked -p integration-tests --test integration assembly::` |
| Projection or plugin | [Build engine](crates/rusty-smithy-build/src/lib.rs) | `cargo test --locked -p rusty-smithy-build` |
| GitHub release consumer | [CLI tests](crates/rusty-smithy-cli/tests/github_consumer.rs) | `cargo test --locked -p rusty-smithy-cli --test github_consumer` |
| Walkthrough or Markdown link | [Documentation runner](scripts/check-docs.py) | `python3 scripts/check-docs.py` |

Check that Cargo ran the intended cases, not zero tests. Use `-- --list`
to see their names. Before adding code, [search for existing behavior](#local-code-search)
and check the [crate boundaries](DESIGN.md).

For a Smithy rule, cite the production, version and [known differences](docs/semantics.md).
Pair a passing case with a near miss. Assert the resolved value or the
diagnostic kind, severity and span. Use named `#[test_case(...; "label")]`
examples, unit tests at the end of their module and [public API tests](crates/integration-tests/tests/)
for cross-crate behavior. Follow the [Rust conventions](.agents/skills/rust-change/SKILL.md).

Ordinary tests use checked-in Java results. For a live comparison use
Linux, Bash, curl and JDK 25. The [runner](crates/integration-tests/fixtures/assembly/check.sh)
downloads and compiles the [IDL reference revision](PLAN.md#historical-baseline),
compares fixtures and runs the ignored version and interchange tests:

```sh
bash crates/integration-tests/fixtures/assembly/check.sh
```

Use `--regenerate` only to update fixtures. Inspect the diff.
Record the pin, input order, Java result and reason for any Rust
difference. For a precompiled reference, see [classpath setup](crates/integration-tests/fixtures/assembly/README.md)
and [loader resources](crates/integration-tests/fixtures/compatibility/README.md).

## Checks

Fetch the target branch so `origin/main` is current. Format Rust changes
with `cargo fmt --all`, then run:

```sh
cargo fmt --all --check
cargo xtask code-search duplicates --base origin/main --threshold 1 --ignore-matches ignore-matches.txt --fail-on-match
cargo clippy --locked --workspace --all-features --all-targets -- -D warnings
cargo test --locked --workspace --all-features --all-targets
cargo test --locked --workspace --all-features --doc
python3 scripts/check-docs.py
```

Fix warnings at their source. [CI](.forgejo/workflows/ci.yml) also rejects
a mismatched release tag, [tests the Linux package](#linux-cli-dry-run)
and [checks registered Smithplates generation](#check-installed-plugins).
These steps need a native builder and additional tools.

Link the issue in the Forgejo PR. Include the example, observed result,
checks run and any checks skipped. Explain intentional duplicate exceptions.
Merge through Forgejo only after green CI and an [independent review](.agents/skills/review-feature/SKILL.md)
on the exact head. Repeat review after fixes.

### Documentation checks

The [runner](scripts/check-docs.py) checks relative links, reference definitions,
heading anchors and line ranges without visiting external sites. Use `#`-style
headings and inline or explicit reference links. Enclose destinations with
spaces or nested parentheses in angle brackets.

It builds this checkout's CLI and runs the [first build](README.md#build-your-first-model),
[plugin examples](docs/plugins.md), [model tutorial](docs/model.md) and
[embedded build](docs/embedded.md) in temporary directories. Keep the
expected `sh`, `toml` and `rust` fences in execution order. For Rust
tutorials it writes the manifest and `src/main.rs` between setup and run
commands. Use `,ignore` for illustrations. Installation, packaging, optional
providers and benchmarks need separate checks.

## Local code search

Use [xtask](crates/xtask/src/main.rs) to find reusable code, then compare
callers, inputs, errors, spans and side effects. Similarity alone does not
establish the same contract.

```sh
cargo xtask code-search find "validate a Smithy identifier" --exclude-tests
cargo xtask code-search semantic-similarity --symbol Extractor::record --module xtask::extract
cargo xtask code-search duplicates --delta origin/main..HEAD --format json
cargo xtask code-search semantic-similarity --delta HEAD~1..HEAD --threshold 0.75
```

`duplicates` normalizes tokens without a model. It ignores formatting and
comments, numbers identifiers by first use and keeps keywords, delimiters,
operators and literal spelling. Score 1 means identical normalized tokens,
even if types or calls differ. Near matches use Dice similarity of token
triples. `--fail-on-match` prints matches and exits 3 if any qualify.

`find` searches the working tree by description or snippet.
`semantic-similarity` compares functions. Both use [uv](https://docs.astral.sh/uv/)
for local CPU inference. The first run downloads Python dependencies and
about 164 MB of [checksum-verified Jina assets](https://huggingface.co/jinaai/jina-embeddings-v2-base-code/tree/516f4baf13dec4ddddda8631e019b5737c8bc250).
Queries and source stay local. Inputs stop at 32,768 characters, then 512
tokens. Assets and vectors use `$XDG_CACHE_HOME/rusty-smithy` (default
`~/.cache/rusty-smithy`). Run `cargo test -p xtask -- --ignored` for the
real-model retrieval check. Ordinary tests need neither the model nor `uv`.

### Choose what to compare

Both comparisons default to all functions. Revision filters restrict the
queries, **not** the candidates: a new copy can match an unchanged helper.

- `--base REV`: merge base of `HEAD` and `REV` to working tree, including
  staged, unstaged and nonignored untracked changes.
- `--delta A..B`: compare those commits directly, excluding index and
  working tree. CI uses PR base to tested merge, previous to new `main`
  tip, or first parent to `HEAD` for tags, manual runs and zero bases.
- `--symbol NAME`: select one bare or qualified name, `Type::method` or
  printed `path:line:column`. With a revision filter it must have changed.

The scanner reads UTF-8 Rust functions, methods, nested functions and
tests. It skips symlinks and reports skipped non-UTF-8 paths. It does not
expand macros. A prior function at the same path can match only once.
Reordering alone is unchanged; copies, renamed files and unreadable prior
Rust syntax count as changes. Matching includes attributes, comments and
whitespace within the span, inline module, simple owner and test scope.

All searches accept:

| Option | Effect |
| --- | --- |
| `--module xtask::extract` | Both sides, including descendants. Conventional source paths and inline modules; package hyphens become underscores. No custom `#[path]` resolution. |
| `--exclude-tests` | Skip `tests` modules, `integration-tests` and same-file `#[test]` or simple `#[cfg(test)]` scopes. No compound conditions or propagation through `mod support;`. |
| `--threshold` | Inclusive. Structural 0–1 (default 0.8); cosine −1–1 (default −1). |
| `--limit` | Neighbors per query before removing mirrored pairs (default 5). |
| `--format json` | `candidate`, `score` and, for pairs, `source`. Locations include file, one-based line and column from attributes, module and qualified symbol. Default: text. |

Only exact structural matches involving a change block CI. For a justified
exception, copy the fully qualified symbol, one per line, to
[ignore-matches.txt](ignore-matches.txt). `--ignore-matches FILE` removes
it from both sides before ranking. Ambiguous names and unreadable files
fail. Blank lines, repeats and stale names have no effect. Remove stale entries.

## Smithplates fixtures

Use trusted templates and a checkout at the shared `smithplates` and
`smithplates-traits` [pin](crates/rusty-smithy-smithplates/Cargo.toml).
Follow the [upstream parity guide](https://github.com/Jacoby6000/Smithplates/blob/f72a554fa5ed57ab21ae1e649582dbcdb310b97a/docs/contributing/rust-parity.md)
to assemble all 58 projections in `rust/target/fixtures` and compare
1,083 tracked files against Scala v0.12.1 with the reviewed exceptions.
The 55 historical fixtures cover 1,050 files and a path collision.
`java/sql-entities`, `python/sql-migration-engine` and `python/sql-uuid`
add 33 files.

Set `SP` to the absolute checkout path. These checks run generated Python
clients in a `uv` environment:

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

The [checker](benchmark/smithplates_fixtures.py) verifies the pins and runs
generators with an empty `PATH`. For linked and stdin hosts expect **32
matches, 25 validation failures without output and one path collision**.
Preassembled replay covers all 58 projections, even models rejected as
IDL. Check diagnostic targets and counts, including [302 responses](docs/semantics.md#http-response-codes)
on `GetAssetContent` and `GetProjectAssetContent`.
Success requires empty stdout and exactly the expected warnings.

- Both runs use bundled Java JPA templates. Java rejects `templateSourcesDirectory`.
  For Python, TypeScript and Rust the second run compares runtime files and
  diagnostics, renders a temporary page edit for a public client and rejects
  it without output for an authenticated client.
- `--check-queries` runs [timestamp probes](https://github.com/Jacoby6000/Smithplates/blob/f72a554fa5ed57ab21ae1e649582dbcdb310b97a/rust/generator/tests/query_timestamps.py)
  on sync and async HTTPX and HTTPX2 clients. Mock requests check ordering,
  member overrides, target formats and defaults. To skip them, drop the flag
  and use Python 3.11+ instead of the virtual environment.
- For validated counterparts, run `scripts/rust-java/smoke.py --variants`
  in Smithplates with Smithy CLI 1.71.0 and `SMITHPLATES_BIN` pointing to
  the same executable. Require exit 0 and `25 PASS`: failed API checks can
  leave files behind. Set `REPORT` to the printed directory and run
  `check_fixtures --java-variants "$REPORT"`. The originals must still fail.

### Compare a registered generator

On Linux x86-64, prepare a [disposable catalog](crates/rusty-smithy-cli/examples/staged-release-fixture/README.md)
for `example/tools:v1.0.0`. Use its cache as `CACHE`, the extracted stock
CLI as `CLI` and the **same staged executable** for `--smithplates` in
the function above. A separate build can have a different hash. Run
`check_fixtures --registered "$CLI" "$CACHE"`.

The [registered check](benchmark/registered.py) creates a project lock
with `fetch --offline`, compares executable and model hashes, checks `plan`
for the `generated` alias and passes its digest to `build --locked --offline`.
It verifies registration notices before generator warnings. Use automatic
approval only for this trusted disposable fixture.

### HTTP request payloads

Check [requests](crates/integration-tests/tests/integration/http_method.rs),
[responses](crates/integration-tests/tests/integration/http_response.rs)
and transformed models:

```sh
cargo test --locked -p integration-tests --test integration http_
cargo test --locked -p rusty-smithy-build http
```

For the [historical WebSocket comparison](crates/integration-tests/fixtures/http-method/README.md#smithplates-websockets),
use Smithplates `b57f0857`, not the current provider pin.
Copy `smithy/smithy-files.smithy` from each of
`templates/python/tests/http-fastapi-websocket-api` and
`templates/typescript/tests/http-fetch-websocket-api` in Smithplates.
Validate separately with `rust/traits/models` from that checkout as an import.

1. Expect four invalid operation targets per file, before payload checks.
2. In the copies only, replace `input: ClientMessage` with
   `input := { @httpPayload message: ClientMessage }` and each
   `output: ServerMessage` with `output := { @httpPayload message: ServerMessage }`.
   Expect [payload events](docs/semantics.md#http-request-payloads) on
   `ChatStream` and `SendRoomMessage`.
3. Suppress that exact event on those two operations. Both models should pass.

## Linux CLI dry run

Use native `x86_64-unknown-linux-gnu`, Bash, GNU coreutils and tar, gzip,
binutils, `ldd` and `cmp` in addition to the [workspace tools](#contributing-to-rusty-smithy).
Use a disposable container with `chroot` permission or a regular user with
`unshare` and unprivileged user namespaces.

```sh
bash scripts/package-linux-cli.sh
```

The [packager](scripts/package-linux-cli.sh) checks the host and optional
tag, builds the default CLI with `--release --locked`, verifies the checksum
and rejects a damaged copy. It tests the extracted CLI and a `dd` recorder
under `/installed tools/` and `/plugin tools/` in a temporary root without
the checkout, Java or Rust. Expect `--version`, imported-shape validation
and the JSON sent to `run::record` to pass before staging in `target/dist/`.

The script checks execute bits, ELF class, machine and loader. For
`record-<target>` it rejects a musl-only filename, substituted musl loader,
wrong machine and missing execute bit. Each failure names the requested
target and leaves no `build/`. These are packaging checks, not restrictions
on arbitrary `run::` commands.

### Native CLI and recorder coverage

Use CI's `rust:1-bookworm` builder for the Debian 12 baseline (glibc 2.36,
`/lib64/ld-linux-x86-64.so.2`, `libc.so.6`, `libgcc_s.so.1`). Check the
logged compiler, glibc, highest `GLIBC_*` symbol and `ldd` results. A local
pass with Rust 1.100.1 and glibc 2.44 required `GLIBC_2.39`; that archive
does not establish Debian 12 compatibility.

[PR #63](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/pulls/63)
verified Linux amd64. The repository runner query returned `[]` on
2026-12-27. `aarch64-unknown-linux-gnu`, `aarch64-apple-darwin`,
`x86_64-apple-darwin` and `x86_64-pc-windows-msvc` remain unverified.
Require native startup and a matching recorder, not just a cross-build.

### Install the staged Linux CLI

Copy the archive and `.sha256` from `target/dist/` to an empty directory.
Trust both sources: a checksum detects damage, not publisher identity.
For version `0.1.0`, use a free install path:

```sh
set -eu
name=rusty-smithy-v0.1.0-x86_64-unknown-linux-gnu
sha256sum --check "$name.tar.gz.sha256"
tar -xzf "$name.tar.gz"
install -Dm755 "$name/rusty-smithy" "$HOME/.local/bin/rusty-smithy"
"$HOME/.local/bin/rusty-smithy" --version
```

Add `$HOME/.local/bin` to `PATH`. Remove the extracted directory, archive
and checksum after checking the version. Uninstall this copy with
`rm "$HOME/.local/bin/rusty-smithy"`.

### Check installed plugins

After packaging, reproduce the [registered smoke test](benchmark/REGISTERED.md)
with network access for preparation, writable `/var/tmp` outside Git and
Python 3.11+ with `jsonschema==4.26.0` available to `python3`:

```sh
bash benchmark/smoke-smithplates-registered.sh
```

It fetches and stages the pinned generator, compares the packaged CLI with
the build, runs the [consumer walkthrough](docs/github-plugins.md) and checks
output parity and cold, warm and offline resolution. Inspect `installed.json`
and `report.json` at the printed paths. There is no timing threshold.

For a separate [installed CLI check](benchmark/installed_plugins.py), set
`TMPDIR` outside every Git checkout. Use trusted builds: the test approves
execution in a disposable project. In the [pinned Smithplates checkout](crates/rusty-smithy-smithplates/Cargo.toml),
follow `docs/contributing/rust-distribution.md` for Java, Rust and isolation
requirements. Run `uv run --no-project --with jsonschema==4.26.0 scripts/rust-dist/package.py --verify --manifest`
there. Back at this workspace root with `SP` set to that absolute path:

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

The [fixture](crates/rusty-smithy-cli/examples/staged-release-fixture/README.md)
supplies release bytes. Expect extraction, offline discovery, dependency
edits, concurrent lock creation, validation, approval and replay with an
empty CLI `PATH`. The fixture must resolve both releases offline with zero
requests. Test withdrawals separately in the [consumer suite](crates/rusty-smithy-cli/tests/github_consumer.rs).

`--full` also needs Bubblewrap, user namespaces and procfs. It starts four
fixture processes on one empty cache, isolates the CLI from the network,
mounts the cache read-only and tests corruption and conflicts. It checks
typed substitutions and invalid fields for Python, TypeScript and Rust,
then compares Petstore output with stdin generation. Keep the JSON report
with the revisions, binary hashes, counters and output digests.

## Benchmarks

For comparable work, follow the [generation benchmark guide](benchmark/README.md)
for OpenJDK, GraalVM JVM, Native Image and Rust, including Smithplates
clients. Compare equivalent outputs within a workload. Use paired runs,
not a single smoke sample, for performance claims. [Registered measurements](benchmark/REGISTERED.md)
separate resolution, startup, planning and generation.

**[#32](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/32) remains deferred.**
The CI smoke check does not publish benchmarks.
Keep the [template](benchmark/benchmark.yml) outside `.forgejo/workflows`.
See [rollout blockers and results index](benchmark/OPERATIONS.md). Do not
push a test tag: it also triggers release CI.

## Forgejo releases

Only tag on an explicit release request. Change `workspace.package.version`
in [Cargo.toml](Cargo.toml) and refresh [Cargo.lock](Cargo.lock) in one
reviewed PR. The compiler version is independent. From a clean checkout of
merged `main`, confirm the commit and that the derived tag is unused. Never
replace an existing tag.

```sh
tag=$(python3 scripts/release-tag.py) && git tag "$tag" && git push origin "refs/tags/$tag"
```

[CI](.forgejo/workflows/ci.yml) stages and tests on PRs, manual runs,
`main` and tag pushes. Only a tag push matching the [manifest version](scripts/release-tag.py)
can [publish a Forgejo release](scripts/forgejo-release.py) with commit
notes after all checks pass. The publisher rechecks that the remote tag
still points to the tested commit. CI uploads neither archive nor checksum.
Public distribution awaits [license and notice review #62](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/62).
