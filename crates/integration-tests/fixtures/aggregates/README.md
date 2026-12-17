# Named aggregates, Smithy 2.0

`data.smithy` and `keys.smithy` cover forward references, an imported
string key, recursive alternatives, `Unit`, metadata member IDs and omitted
custom list/map traits on aggregates and members, including `apply`.
`expected/` records the [Java pin](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a)
in both input orders. Each other input is an independent rejection.

```sh
# From this directory with JDK 25; root is the compiled pinned checkout.
export SMITHY_JAVA_CP="$root/classes:$root/smithy-model/src/main/resources"
bash check.sh               # compare live Java output
bash check.sh --regenerate  # update expected/ before comparing
cargo test --locked -p integration-tests --test aggregates
```

The tests compare compact JSON byte for byte. For the known 2.0 fixture
only, replace Java's emitted 2.1 IDL header with 2.0 before parsing.
Rust preserves a `value`-first map through both writers; Java's map model
orders `key` first. The shared fixture declares `key` first.

Compare error severity, category, line and count. Java points to the shape
keyword for `Target`, `Union` and `ShapeRecursion`, and to the member name
for `UnitType`. Rust marks the offending target or the shape name.

The same Java pin rejects required structure/union cycles, case-only root and
member collisions and forbidden `@default` targets. It accepts `Severity`
as a map key and structure member default target within `smithy.api`. It
reports only `Union` when an acyclic structure requires an empty union.
Rust reports each structure and union in a nonterminating cycle; Java reports
the union in a mixed cycle. Both omit a required structure wrapping a self-cycle.
For `union Wrapper { only: Loop }` and `union Loop { next: Loop }`, Java reports
both unions; Rust reports only `Loop`.
Java reports unknown list and map fields as warnings; Rust rejects them.
Rust marks the later case collision; Java reports both IDs.
