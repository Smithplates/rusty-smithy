---
name: rust-change
description: Implement or change a Smithy rule in the Rust workspace with focused conformance tests.
---

1. Identify the grammar production or semantic rule, supported version and Java
   behavior. Write a minimal passing example and a near miss with a specific
   expected error or span.
2. Search for reusable behavior with `cargo xtask code-search find "description" --exclude-tests`
   and targeted repository searches. Check contracts before reusing a match.
   Select the owner: source data in `rusty-smithy-ast`, syntax in
   `rusty-smithy-parser`, resolution and validation in `rusty-smithy-interpreter`.
   Exercise public boundaries from `crates/integration-tests/tests/`.
3. Parameterize related examples with named `#[test_case]` attributes.
   Verify separate entries with `cargo test -- --list`. Use loops for generated
   checks within a case, not for a table of independent examples.
   Put unit tests in a final `#[cfg(test)] mod tests`. Avoid snapshots of
   unrelated fields and helpers that duplicate the production logic.
4. Use slices for temporary reads, owned values for persisted syntax and enums
   for alternatives. Keep visibility narrow. Document public contracts and
   errors. Return diagnostics for malformed input; avoid unchecked slicing,
   panics, unbounded recursion, unsafe code and speculative dependencies.
5. Run the affected package tests, `cargo fmt --all`, then the checks in `CONTRIBUTING.md`.
   Inspect the diff for unnecessary clones, dependencies and wrapper types.
