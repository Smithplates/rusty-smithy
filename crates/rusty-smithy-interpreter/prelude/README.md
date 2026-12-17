# Smithy 2.0 prelude

`catalog.in` projects the [pinned prelude](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/resources/software/amazon/smithy/model/loader/prelude.smithy)
into a sorted Rust slice: 21 public data shapes, 88 trait definitions,
36 private definitions and 144 members. Trait JSON retains selectors,
defaults and constraints but omits documentation and synthetic traits.
Protocol models are separate. Assembly needs neither Java nor network access.

Smithy, Copyright 2019 Amazon.com, Inc. or its affiliates. All Rights Reserved.
The generated projection is distributed under [Apache-2.0](LICENSE).

## Verify or regenerate

From the workspace root with Bash, JDK 25 and `smithy` set to the absolute
path of a checkout of `smithy-lang/smithy` at
`4a9450b5a32d46e16cec876c0c1c0ec0948d593a`:

```bash
(
  set -eo pipefail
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
  (cd "./$fixture" && java CheckPrelude.java) > "$work/expected.txt"
  diff -u "$catalog/catalog.in" "$work/catalog.in"
  diff -u "$fixture/expected.txt" "$work/expected.txt"
  cargo test --locked -p integration-tests prelude::
)
```

To regenerate, replace the two `diff` commands with `cp "$work/catalog.in" "$catalog/"`
and `cp "$work/expected.txt" "$fixture/"`. Review the diff. For a pin change,
update the resource SHA-256 and provenance in `Catalog.java` and this file.

## Resolution differences

`CheckPrelude.java` projects metadata IDs and the shadowed member target.
It checks same-namespace private targets and Java's `PrivateAccess` and
`Target` errors. Rust excludes private shapes from implicit prelude lookup
outside `smithy.api`; Java resolves them before checking access.

For an unused `use smithy.api#TraitDiffRule` outside `smithy.api`,
pinned Java 1.75.1 accepts the model without events. Rust emits
`WARNING UnknownImport`: `assemble` stops, while `assemble_with_diagnostics`
retains the model. If a member uses the import, Rust also emits `UnknownTarget`
and drops the model; Java emits `PrivateAccess`.

Within `smithy.api`, Rust resolves `TraitDiffRule` and its `$change` member but
rejects `apply` with `ImmutablePrelude`. Pinned Java 1.75.1 reports both
targets as unknown. Java accepts `@TraitDiffRule` on a shape in that namespace;
Rust reports `NotATrait` because the prelude shape lacks `@trait`.

Java accepts `metadata ref = TraitDiffRule` and `metadata ref = http$missing`;
Rust requires public prelude roots and checks that referenced members exist.
For `metadata ref = Missing`, both report `DANGER`: Rust emits
`UnknownMetadataTarget` and returns `report.model = None` from
`assemble_with_diagnostics`. Pinned Java emits `SyntacticShapeIdTarget` and
marks the result broken, but `getResult()` still contains a partial model.

Rust preserves primitive IDs. Structure members targeting primitives
must repeat their `false` or `0` default or use `null`.
Only union members may target `smithy.api#Unit`
among supported aggregates.
