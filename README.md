# rusty-smithy

A Rust implementation of [Smithy IDL](https://smithy.io/2.0/spec/idl.html)
in early development. The parser currently recognizes individual identifiers.
The AST and interpreter crates are scaffolds. See the [design](DESIGN.md)
and [implementation backlog](https://github.com/Jacoby6000/rusty-smithy/issues).

## Development

Use stable Rust with rustfmt and Clippy. From the workspace root:

```sh
cargo fmt --all
cargo fmt --all --check
cargo clippy --locked --workspace --all-features --all-targets -- -D warnings
cargo test --locked --workspace --all-features --all-targets
cargo test --locked --workspace --all-features --doc
```

See [AGENTS.md](AGENTS.md) for the contribution workflow.

## Local code similarity

Install [uv](https://docs.astral.sh/uv/) for local CPU inference. From the
workspace root:

```sh
cargo xtask semantic-search find "validate a Smithy identifier" --exclude-tests
cargo xtask semantic-search similar --symbol Extractor::record --module xtask::extract
cargo xtask semantic-search duplicate --base origin/main --threshold 0.75 --format json
```

`find` accepts a description or code snippet. `similar` looks up one function
or method. `duplicate` scans all functions by default; `--base` restricts
sources to changed functions and `--symbol` selects one source. Combine them
to check a symbol only if it changed. Use a unique bare name, `Type::method`,
or the qualified symbol printed in a result. If names collide, pass the
printed `path:line:column` to `--symbol` instead.

All three commands accept:

- `--module xtask::extract`: limit both sources and candidates to a module
  and its descendants. Names follow `crates/<package>/src`, conventional
  Rust file paths and inline modules. Package hyphens become underscores.
  These are search labels; custom `#[path]` mappings are not resolved.
- `--exclude-tests`: skip modules named `tests`, `crates/integration-tests`
  and functions under `#[test]` or simple `#[cfg(test)]` attributes in the
  same file (file, inline module, trait, impl or function). No compound `cfg`
  evaluation. `#[cfg(test)] mod support;` does not exclude `support.rs`.
- `--threshold`: inclusive minimum cosine score from -1 to 1. Default: no cutoff.
- `--limit`: neighbors per query before mirrored pairs are removed (default 5).
- `--format text|json`: JSON returns `candidate`, `score` and, for pairs,
  `source`. Locations include file, one-based start line and column including attributes, module
  and qualified symbol.

The base is the merge base of `HEAD` and the supplied revision. Scans include staged,
unstaged and nonignored untracked Rust files. The scanner reads UTF-8 Rust
sources, including methods, nested functions and tests. It skips symlinks,
reports and skips non-UTF-8 paths, and does not expand macros.

With `--base`, each current function matches at most one identical function
at the same file path in the merge base. The comparison includes attributes,
comments and whitespace within the function span. Moving identical source
within a file is unchanged; extra copies count as changed. All functions in
new, renamed or untracked files count as changed, as do those whose previous
file was binary, non-UTF-8 or unparseable.

A high score can also mean opposite behavior with
similar syntax. Check contracts before reusing code. Scores never fail CI.

The first search downloads Python dependencies and about 164 MB of pinned,
checksum-verified [Jina model assets](https://huggingface.co/jinaai/jina-embeddings-v2-base-code/tree/516f4baf13dec4ddddda8631e019b5737c8bc250).
Source and queries stay local. Each input is capped at 32,768 characters
then 512 tokens. Model files and vectors are cached by revision and content
under `$XDG_CACHE_HOME/rusty-smithy` (default `~/.cache/rusty-smithy`).
Ordinary workspace tests require neither uv nor model downloads.
Run `cargo test -p xtask -- --ignored` for the real-model retrieval check.

## GitHub Releases

Update `workspace.package.version` in `Cargo.toml` and regenerate `Cargo.lock`
in a PR. From a clean checkout of the merged `main`, use Python 3.11+ to
derive and push the release tag:

```sh
tag=$(python3 scripts/release-tag.py) && git tag "$tag" && git push origin "refs/tags/$tag"
```

CI rejects tags other than `v<workspace.package.version>`. A matching tag
publishes a GitHub Release with generated notes after all checks pass.
