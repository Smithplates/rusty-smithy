# Contributing to rusty-smithy

Pick a [Forgejo issue](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues)
and find the smallest example that shows the problem. Regression tests and
corrections to the [guides](docs/README.md) are welcome too.

## Set up

On Linux, use Git, a POSIX shell, a C compiler and linker, Python 3.11+ and
[stable Rust with rustfmt and Clippy](rust-toolchain.toml). Cargo needs
network access for uncached dependencies, including [Smithplates](crates/rusty-smithy-smithplates/Cargo.toml).
The [Unix provider tests](crates/integration-tests/tests/executable.rs) use `/usr/bin/python3`.

Clone from [Forgejo](https://git.jacoby6000.com/JayKobe6k/rusty-smithy),
not the GitHub mirror. Branch from current `origin/main` and run commands
from the root of your trusted checkout.

## Start with a focused test

For example, where should the parser point when it sees `1.`?

```sh
cargo test --locked -p integration-tests --test integration lexical::incomplete_decimal_stops_at_the_dot
```

Expect [one passing test](crates/integration-tests/tests/integration/lexical.rs).
Rust points at the dot, while [Java points at the number](crates/integration-tests/fixtures/assembly/README.md#lexical-cases).
The [lexer](crates/rusty-smithy-parser/src/lexer.rs) keeps punctuation
separate for member indexes like `1. name: String`. If Cargo runs zero
tests, replace the name filter with `-- --list` to find the right case.

| Changing | Try first |
| --- | --- |
| [Grammar](crates/integration-tests/fixtures/compatibility/grammar.md) | `cargo test --locked -p rusty-smithy-parser` |
| [Name resolution](crates/integration-tests/tests/integration/resolution.rs) | `cargo test --locked -p integration-tests --test integration resolution::` |
| [Selectors](crates/integration-tests/fixtures/selectors/README.md) | `cargo test --locked -p integration-tests --test integration selectors::` |
| [JSON or IDL output](crates/integration-tests/fixtures/assembly/README.md) | `cargo test --locked -p integration-tests --test integration assembly::` |
| [Projections or plugins](docs/build.md) | `cargo test --locked -p rusty-smithy-build` |
| [GitHub release consumer](crates/rusty-smithy-cli/tests/github_consumer.rs) | `cargo test --locked -p rusty-smithy-cli --test github_consumer` |
| [Docs or examples](scripts/check-docs.py) | `python3 scripts/check-docs.py` |

Check the [crate boundaries](DESIGN.md) and [look for existing code](docs/maintainers/code-search.md).
Put unit tests last in their module and cross-crate tests in
[`integration-tests`](crates/integration-tests/tests/).
Name independent cases with `#[test_case(...; "label")]`.

For a Smithy rule, cite the [production](https://smithy.io/2.0/spec/idl.html)
and [version](docs/semantics.md#versions-and-controls). Pair a valid case
with a near miss. Assert the value or the diagnostic kind, severity and span.
Tests use checked-in Java results. See [fixture checks](docs/maintainers/fixtures.md)
for live Java comparisons, Smithplates and HTTP diagnostics.

## Checks

Fetch the latest `origin/main` and format Rust changes with `cargo fmt --all`.
Then run:

```sh
cargo fmt --all --check
cargo xtask code-search duplicates --base origin/main --threshold 1 --ignore-matches ignore-matches.txt --fail-on-match
cargo clippy --locked --workspace --all-features --all-targets -- -D warnings
cargo test --locked --workspace --all-features --all-targets
cargo test --locked --workspace --all-features --doc
python3 scripts/check-docs.py
```

Fix warnings at the source. The [docs runner](scripts/check-docs.py) checks
local links and runs selected walkthroughs. Keep `sh`, `toml` and `rust`
fences in execution order; use `,ignore` for illustrations.
[CI](.forgejo/workflows/ci.yml) also tests the
[Linux package and installed plugins](docs/maintainers/releases.md).

## Send your change

Open a pull request against `main` on Forgejo. Link the issue, show the
example and result, and list checks run or skipped. Explain any
[duplicate exceptions](docs/maintainers/code-search.md#resolve-a-duplicate).
After fixes, rerun the affected tests and request another review. Merge
through Forgejo only after CI passes and an independent reviewer has
checked the latest commit.

## Forgejo releases

Only tag on an explicit release request. Follow the
[release procedure](docs/maintainers/releases.md#publish-a-forgejo-release).
