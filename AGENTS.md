# Working on rusty-smithy

Implement Smithy IDL in idiomatic, safe Rust. Read [the design](DESIGN.md)
before changing crate boundaries. Use the [IDL specification](https://smithy.io/2.0/spec/idl.html)
as normative and the pinned Java implementation as a behavioral reference.
Record discrepancies and the version under test.

## Delivery

- Work in short iterations. Refine the Forgejo backlog into small, independently
  testable outcomes. Include evidence, dependencies and acceptance criteria.
  Pick one ready issue, demonstrate the behavior, then update the backlog.
- Delegate throughout. Use Terra for bounded checks, Sol for implementation
  and review, Astra for complex design and ambiguous semantics. Vet designs
  with independent agents before coding. Give parallel writers separate files.
- Create a branch and sibling Git worktree per feature from current `origin/main`.
  Push to Forgejo (`origin`), never the GitHub mirror. Link the issue in the PR.
  Merge through Forgejo only after green CI and the
  [review loop](.agents/skills/review-feature/SKILL.md) on the exact head.
- Capture recurring tasks as `.agents/skills/<name>/SKILL.md` with `name`
  and `description` front matter. Keep instructions short and executable.

## Rust

- Follow [the Rust skill](.agents/skills/rust-change/SKILL.md). Keep the virtual
  workspace at the root, crates under `crates/`, and inherit edition, version
  and lints in every package. Forbid unsafe code. Enable stable rustc warnings,
  deny warnings and Clippy all/pedantic. Audit opt-in lints on compiler updates.
- Use explicit verbs and domain names. Prefix pure boolean predicates with
  `is_`, `has_`, `should_`, `can_` or similar. Prefer small functions and
  concrete types. Add abstractions only for demonstrated needs.
- Use named `#[test_case(...; "label")]` cases for independent examples,
  not a loop inside one `#[test]`. Each case must be runnable by name.
  Put `#[cfg(test)] mod tests` last in the
  corresponding `.rs` file. Cross-crate tests go in `crates/integration-tests/tests/`.
  Use Testcontainers for any required Docker services.
- Run `cargo fmt --all` before committing. Run the
  [checks](CONTRIBUTING.md#checks) locally and in CI. Fix warnings at the source.
- CI rejects exact structural duplicates involving a new or changed function.
  Compare the diff against the entire target revision. Prefer reuse. For intentional
  exceptions add only the fully qualified symbol to `ignore-matches.txt`,
  one per line. Explain the reason in the PR and remove obsolete entries.

## Releases

All packages inherit `workspace.package.version`. Change it and refresh
`Cargo.lock` together in a reviewed PR. Derive the tag from the merged manifest
as described in [CONTRIBUTING.md](CONTRIBUTING.md#forgejo-releases). Only push a tag when a release is requested.
Tag CI must validate the exact version and pass the same checks before publishing
a Forgejo release. The compiler toolchain is independent of the package version.
