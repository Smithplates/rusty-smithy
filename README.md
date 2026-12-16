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

## GitHub Releases

Update `workspace.package.version` in `Cargo.toml` and regenerate `Cargo.lock`
in a PR. From a clean checkout of the merged `main`, use Python 3.11+ to
derive and push the release tag:

```sh
tag=$(python3 scripts/release-tag.py) && git tag "$tag" && git push origin "refs/tags/$tag"
```

CI rejects tags other than `v<workspace.package.version>`. A matching tag
publishes a GitHub Release with generated notes after all checks pass.
