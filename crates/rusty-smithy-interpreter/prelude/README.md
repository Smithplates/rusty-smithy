# Smithy 2.0 prelude

The interpreter includes [catalog.in](catalog.in) at compile time. This
is why `value: String` can resolve to `smithy.api#String` without an import,
JDK or network connection. Protocol models are separate. Do not add the
prelude to your project's imports.

Use the [interpreter API](../src/prelude.rs) to inspect a definition.
`lookup` accepts a case-sensitive absolute root ID and **includes private
definitions**. Check visibility before treating a shape as a data target:

```rust
use rusty_smithy_interpreter::prelude;

assert_eq!(prelude::lookup("smithy.api#String").unwrap().kind, "string");
assert!(!prelude::is_member_target_from("smithy.api#TraitDiffRule", "example"));
```

[Catalog.java](Catalog.java) checks the SHA-256 of the
[upstream resource](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/resources/software/amazon/smithy/model/loader/prelude.smithy)
and reads the assembled Java model. The sorted projection contains 21 public
data shapes, 88 trait definitions, 36 private definitions and 144 members.
Trait JSON includes selectors, constraints, defaults and documentation,
but excludes synthetic traits.

Smithy, Copyright 2019 Amazon.com, Inc. or its affiliates. All Rights Reserved.
The generated projection is distributed under [Apache-2.0](LICENSE).

## Verify or regenerate

For the Rust checks alone, run `cargo test --locked -p integration-tests prelude::`
from the workspace root. To reproduce the catalog and the independent
[resolution fixture](../../integration-tests/fixtures/prelude/CheckPrelude.java),
also use Bash, Git, JDK 25 and a clean, trusted `smithy-lang/smithy` checkout.
Set `smithy` to its absolute path. The following compiles Java in a temporary
directory and compares both outputs without replacing tracked files:

```bash
(
  set -eo pipefail
  pin=4a9450b5a32d46e16cec876c0c1c0ec0948d593a
  test "$(git -C "$smithy" rev-parse HEAD)" = "$pin"
  test -z "$(git -C "$smithy" status --porcelain)"
  scratch=$(mktemp -d)
  trap 'rm -rf -- "$scratch"' EXIT
  work=$(cd "$scratch" >/dev/null && pwd -P)
  (
    cd "$smithy"
    find smithy-{model,utils,jmespath}/src/main/java -name '*.java' \
      ! -name module-info.java > "$work/sources.txt"
    javac -encoding UTF-8 -d "$work/classes" @"$work/sources.txt"
  )
  export CLASSPATH="$work/classes:$smithy/smithy-model/src/main/resources"
  catalog=crates/rusty-smithy-interpreter/prelude
  fixture=crates/integration-tests/fixtures/prelude
  java "$catalog/Catalog.java" > "$work/catalog.in"
  (cd "$fixture" && java CheckPrelude.java) > "$work/expected.txt"
  diff -u "$catalog/catalog.in" "$work/catalog.in"
  diff -u "$fixture/expected.txt" "$work/expected.txt"
  cargo test --locked -p integration-tests prelude::
)
```

Expect no diff and passing tests. For other Java fixture checks, run them
inside the subshell after `export CLASSPATH` and before cleanup.
To regenerate intentionally, replace the two `diff` lines with
`cp "$work/catalog.in" "$catalog/"` and `cp "$work/expected.txt" "$fixture/"`.
Review both changes. When changing the pin, independently verify the new
resource digest and update the digest and revision in `Catalog.java` and
the provenance here.

## Resolution differences

In the [fixture](../../integration-tests/fixtures/prelude/public.smithy),
metadata `required` means `smithy.api#required`, but `Record$value` targets
the local `example#required`. Compare the [expected IDs](../../integration-tests/fixtures/prelude/expected.txt)
and [Rust tests](../../integration-tests/tests/integration/prelude.rs).
The pinned Java implementation (1.75.1) differs in these cases:

- Outside `smithy.api`, Rust excludes private roots from implicit lookup.
  An unused `use smithy.api#TraitDiffRule` triggers `WARNING UnknownImport`:
  `assemble` stops, but `assemble_with_diagnostics` retains the model.
  Using it as a member target adds `UnknownTarget` and loses the model.
  Java accepts the unused import and reports `PrivateAccess` on use.
- Inside `smithy.api`, Rust resolves `TraitDiffRule` and its `$change` member
  but rejects `apply` with `ImmutablePrelude`. Java reports unknown targets.
  Java accepts `@TraitDiffRule` there; Rust reports `NotATrait`.
- Java accepts metadata references to `TraitDiffRule` and `http$missing`.
  Rust requires public roots and existing members. For `Missing`, both
  report `DANGER`: Rust returns `UnknownMetadataTarget` without a model;
  Java reports `SyntacticShapeIdTarget` with a broken, partial result.

Rust keeps primitive IDs. Structure members targeting primitives must repeat
the `false` or `0` default or specify `null`. Among supported aggregates,
only union members may target `smithy.api#Unit`.
