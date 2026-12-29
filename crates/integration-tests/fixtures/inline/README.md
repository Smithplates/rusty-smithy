# Compare Smithy 2.1 inline collection targets

Run each projection here with JDK 25 and [Java `4a9450b`](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a)
compiled under `$root/classes`. The last two Java inputs test rejection.

```sh
cp="$root/classes:$root/smithy-model/src/main/resources"
java -cp "$cp" Projection.java data.smithy other.smithy types.smithy
java -cp "$cp" Projection.java types.smithy other.smithy data.smithy
java -cp "$cp" Projection.java operation.smithy
java -cp "$cp" Projection.java mixins.smithy
java -cp "$cp" Projection.java service.smithy operation.smithy
java -cp "$cp" Projection.java depth.smithy
java -cp "$cp" Projection.java key.smithy
cargo test --locked -p integration-tests --test integration inline::
```

## Trace shared targets

Expect 13 shapes in either file order, five marked `smithy.api#synthetic`.
Follow member edges as in `matches_java_graph_in_both_orders`; generated
suffixes need not match.

- `Record.names`, `Choice.names`, `Rows.member`, `Table.value` and
  `Other.names` share a list of `example.types#Name`.
- `Other.groups` maps prelude strings to that list. `Record.groups` is a
  list of the same map.
- `Other.local` resolves to a list of `example.data#Name`. `Directory.entries`
  uses `example.types#Name` but generates its list in `example.types`.

## Verify defaults and service names

In `operation.smithy`, check the string enum key and inline I/O.
`ReadInput.names` and the value of `ReadOutput.groups` share one synthetic
string list. Java accepts empty collection defaults and the explicit enum default.

For the inherited enum value and transitive collection defaults in
`mixins.smithy`, compare Java with `mixed_io_matches_java` in this order:

- `FetchInput`: `names = []`, `key = "first"`, `groups = {}`, `limit = 5`.
- `FetchOutput`: `names = null`, `key = "first"`, `count = 0`.

The elided `$groups` retains its map default. `$names = null` keeps its
inherited slot and shares the list used by `groups`.

In `service.smithy`, trace `Store` → `Entry` → `Browse` → generated output
→ synthetic map of lists → `example.io#Key`. Java accepts the empty map
default and contextual rename. Remove `rename` in a copy: Java reports
`Service` on both `Key` declarations; Rust names both IDs in one closure collision.

## Check rejections and recovery

- **Depth and keys.** Java reports `Model` at `depth.smithy:3:38` (fourth
  opener) and `Target` at `key.smithy:3:27` (map opener). Rust rejects the
  fourth opener during parsing and marks the key target during assembly.
  Since `5b79eca`, an operation key gives only a resolution error in named
  and inline maps. A known collection or non-string data key still gets a
  key diagnostic if another target fails to resolve.
- **Missing-operation selectors.** A rejected inline leaf rules out a positive
  match on the containing member target even with another unresolved leaf.
  Unresolved leaves alone leave the collection a possible match.
- **Defaults.** For `field: [Missing] = ["x"]`, both report only the unresolved
  leaf. With `list L { member: Missing }` and `field: L = ["x"]`, Java still
  reports only the leaf; Rust checks the default too because `L` resolves.
- **Generated IDs.** Java's `SyntheticShapeValidator` warns on the reserved
  prefix. Rust documents the recommendation but reports only actual collisions,
  with both ranges. Rust excludes generated shapes and members from `apply`
  lookup (`UnknownApplyTarget`).
- **Syntax.** Tests accept explicit 2.1 and bare 2, not 2.0 or an omitted
  version. Edited ASTs test assembly errors for excessive depth, nested
  elision and member IDs.
