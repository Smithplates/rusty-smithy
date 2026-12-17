# Inline collections, Smithy 2.1

Run from this directory with JDK 25 and [Java `4a9450b`](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a)
compiled under `$root/classes`:

```sh
cp="$root/classes:$root/smithy-model/src/main/resources"
java -cp "$cp" Projection.java data.smithy other.smithy types.smithy
java -cp "$cp" Projection.java types.smithy other.smithy data.smithy
java -cp "$cp" Projection.java operation.smithy
java -cp "$cp" Projection.java mixins.smithy
java -cp "$cp" Projection.java service.smithy operation.smithy
java -cp "$cp" Projection.java depth.smithy
java -cp "$cp" Projection.java key.smithy
```

Both orders produce 13 shapes, five marked `smithy.api#synthetic`.
`matches_java_graph_in_both_orders` compares the projection by following
member edges instead of hard-coding generated suffixes:

- `Record.names`, `Choice.names`, `Rows.member`, `Table.value` and
  `Other.names` share a list of `example.types#Name`.
- `Other.groups` maps prelude strings to that list. `Record.groups` is a
  list of the same map.
- `Other.local` resolves to a list of `example.data#Name`. `Directory.entries`
  uses `example.types#Name` but generates its list in `example.types`.

`operation.smithy` adds a string enum key and inline I/O. Java accepts the
empty collection defaults and explicit enum default. `ReadInput.names` and
the value of `ReadOutput.groups` share one synthetic string list.

`mixins.smithy` exercises an inherited enum value and transitive collection
defaults. Java and `mixed_io_matches_java` agree on effective order and defaults:

- `FetchInput`: `names = []`, `key = "first"`, `groups = {}`, `limit = 5`.
- `FetchOutput`: `names = null`, `key = "first"`, `count = 0`.

The elided `$groups` retains its map default. `$names = null` keeps its
inherited slot and shares the list used by `groups`.

`service.smithy` reaches `example.io#Key` through `Store`, `Entry`, `Browse`,
its generated output and a synthetic map of lists. Java accepts the empty
map default and contextual rename. Removing the `rename` line produces
`Service` errors on both `Key` declarations. Rust reports one closure
collision naming both IDs.

Java reports `Model` at `depth.smithy:3:38` (fourth opener) and `Target`
at `key.smithy:3:27` (map opener). Rust's preview parser rejects the fourth
opener; assembly locates invalid keys at the key target itself.
Named and inline maps report only the resolution error for an operation
used as a key, following `5b79eca`. A bad key with a known collection or
non-string data type still gets a key diagnostic when a different target
fails to resolve.
In missing-operation selector recovery, a rejected inline leaf excludes
the containing member target from positive matches even if another leaf
is unresolved. A collection with only unresolved leaf failures remains
possible.
For `field: [Missing] = ["x"]`, both report only the unresolved leaf. With
`list L { member: Missing }` and `field: L = ["x"]`, Rust also checks the
default because `L` resolves. Java reports only the unresolved leaf.
Java's `SyntheticShapeValidator` warns on the reserved prefix. Rust documents
the recommendation and errors on actual collisions, with both source ranges.
Generated shapes and members are outside Rust's `apply` lookup, so attempts
fail with `UnknownApplyTarget`.

Public parsing still rejects explicit 2.1 and treats bare 2 as 2.0. Parser
unit tests use the private preview. Integration tests mask the 2.1 syntax
at equal byte length and supply the corresponding unresolved targets through
the public AST, as for member indexes.
