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
set -eo pipefail
work=$(mktemp -d)
find "$smithy"/smithy-{model,utils,jmespath}/src/main/java -name '*.java' \
  ! -name module-info.java > "$work/sources.txt"
javac -encoding UTF-8 -d "$work/classes" @"$work/sources.txt"
export CLASSPATH="$work/classes:$smithy/smithy-model/src/main/resources"
catalog=crates/rusty-smithy-interpreter/prelude
fixture=crates/integration-tests/fixtures/prelude
java "$catalog/Catalog.java" > "$work/catalog.in"
(cd "$fixture" && java CheckPrelude.java) > "$work/expected.txt"
diff -u "$catalog/catalog.in" "$work/catalog.in"
diff -u "$fixture/expected.txt" "$work/expected.txt"
cargo test --locked -p integration-tests prelude::
```

To regenerate, replace the two `diff` commands with `cp "$work/catalog.in" "$catalog/"`
and `cp "$work/expected.txt" "$fixture/"`. Review the diff. For a pin change,
update the resource SHA-256 and provenance in `Catalog.java` and this file.

## Resolution differences

`CheckPrelude.java` projects metadata IDs and the shadowed member target.
It also checks Java's `PrivateAccess` and `Target` errors. Rust excludes
private shapes during lookup rather than resolving them then validating.
Java accepts `metadata ref = TraitDiffRule` and `metadata ref = http$missing`;
Rust requires public roots and existing members. Unknown metadata IDs are
errors rather than Java's `DANGER`.

Rust preserves primitive IDs. Structure members targeting primitives
must repeat their `false` or `0` default or use `null`.
Only union members may target `smithy.api#Unit`
among supported aggregates.
