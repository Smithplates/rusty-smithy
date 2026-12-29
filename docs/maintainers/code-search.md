# Local code search

Run [xtask](../../crates/xtask/src/main.rs) from the workspace root. To
inspect a [duplicate check](../../CONTRIBUTING.md#checks) without failing
on a match, omit `--fail-on-match`:

```sh
cargo xtask code-search duplicates --base origin/main --threshold 1 --ignore-matches ignore-matches.txt
```

Expect `No candidates.` or scored pairs of locations. The [structural check](../../crates/xtask/src/structure.rs)
ignores comments and formatting, numbers identifiers by first use and keeps
keywords, delimiters, operators and literal spelling. A score of 1 means
identical normalized tokens, even if calls or types differ. Lower scores
use Dice similarity of token triples. No model download is needed.

## Resolve a duplicate

Compare callers, inputs, errors, spans and side effects before sharing code.
Only exact structural matches involving a change block CI. With
`--fail-on-match`, the command prints matches and exits 3 if any qualify.

If separate implementations are intentional, explain why in the PR. Add
only the fully qualified symbol, one per line, to [ignore-matches.txt](../../ignore-matches.txt).
`--ignore-matches FILE` excludes it from **both** sides before ranking.
Ambiguous names and unreadable files fail. Remove obsolete entries.

## Choose what to compare

`duplicates` and `semantic-similarity` compare all functions by default.
Revision filters select **queries**, not candidates. A new copy can match
an unchanged helper anywhere in the target snapshot.

- `--base REV` compares the merge base of `HEAD` and `REV` with the working
  tree, including staged, unstaged and nonignored untracked changes.
- `--delta A..B` compares those commits directly, ignoring local edits.
  [CI](../../.forgejo/workflows/ci.yml) uses the PR base or previous `main`
  tip through the tested commit, and `HEAD^..HEAD` for tags, manual runs
  and zero bases.
- `--symbol NAME` selects one bare or qualified name, `Type::method` or
  printed `path:line:column`. With a revision filter it must have changed.

The [scanner](../../crates/xtask/src/extract.rs) reads UTF-8 Rust functions,
methods and tests without expanding macros. It skips symlinks and reports
non-UTF-8 paths. [Change detection](../../crates/xtask/src/repository.rs)
matches each prior function at the same path once by source span, module,
owner and test scope. Reordering alone doesn't count. Copies, file renames,
edits inside a span (even whitespace) and unreadable prior syntax do.

## Search by meaning

`find` searches the working tree by description or snippet.
`semantic-similarity` compares functions. Both run [local CPU inference](../../crates/xtask/embed.py)
using [uv](https://docs.astral.sh/uv/). The first run downloads Python
dependencies and about 164 MB of checksum-verified Jina assets. Source and
queries stay local. Inputs stop at 32,768 characters, then 512 tokens.
Assets and vectors live in `$XDG_CACHE_HOME/rusty-smithy` (default
`~/.cache/rusty-smithy`).

```sh
cargo xtask code-search find "validate a Smithy identifier" --exclude-tests
cargo xtask code-search semantic-similarity --symbol Extractor::record --module xtask::extract
cargo xtask code-search semantic-similarity --delta HEAD~1..HEAD --threshold 0.75
```

Run `cargo test --locked -p xtask -- --ignored` for the real-model retrieval
check. Ordinary tests need neither the model nor `uv`.

## Shared options

| Option | Effect |
| --- | --- |
| `--module xtask::extract` | Restrict both sides to a module and its descendants. Package hyphens become underscores. No custom `#[path]` resolution. |
| `--exclude-tests` | Skip `tests` modules, `integration-tests` and same-file `#[test]` or simple `#[cfg(test)]` scopes. No compound conditions or propagation through `mod support;`. |
| `--threshold` | Inclusive minimum. Structural 0–1 (default 0.8); cosine −1–1 (default −1). |
| `--limit` | Neighbors per query before removing mirrored pairs (default 5). |
| `--format json` | Return `candidate`, `score` and, for pairs, `source`. Locations include file, one-based line and column, module and qualified symbol. Default: text. |
