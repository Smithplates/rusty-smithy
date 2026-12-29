# Check Smithy 2.0 named aggregates

From this directory, compare both input orders with `expected/`. Use JDK 25
and set `root` to the compiled [Java pin](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a).

```sh
export SMITHY_JAVA_CP="$root/classes:$root/smithy-model/src/main/resources"
bash check.sh
cargo test --locked -p integration-tests --test aggregates
```

Only run `bash check.sh --regenerate` to replace `expected/` before comparison.
Review the diff.

`data.smithy` and `keys.smithy` test forward references, an imported string
key, recursive alternatives, `Unit` and metadata member IDs. Custom list/map
traits omit arguments on aggregates and members, including `apply`. Expect
identical compact JSON bytes and a successful reload of Java's 2.1 IDL.
The shared map puts `key` first to match Java. Both Rust writers also
preserve `value` first when declared that way.

## Check rejections

Assemble each remaining input alone. Compare severity, category, line and
count. Java marks the shape keyword for `Target`, `Union` and `ShapeRecursion`
and the member name for `UnitType`. Rust marks the target or shape name.

| Case | Expected diagnostics |
| --- | --- |
| `required.smithy` | Both structures in the required cycle, not the incoming `Prefix`. |
| `blocked.smithy` | Only the union lacks a finite alternative. The structure has no structure-only cycle. |
| Acyclic structure requiring an empty union | Both report only `Union`. If another union targets that structure, only Java adds `ShapeRecursion` for the dependent union. |
| `union Wrapper { only: Loop }` and `union Loop { next: Loop }` | Java reports both unions; Rust reports only `Loop`. |
| Self-recursive union with a forbidden `@input` alternative | Java also reports union recursion. Rust suppresses that error but still reports an independent required structure cycle. |
| Case-only root or member collision | Both reject it. Java marks both IDs; Rust marks the later one. |
| Unknown list or map fields | Java warns; Rust rejects them. |

Both reject forbidden `@default` targets. Within `smithy.api`, both accept
`Severity` as a map key and as a structure member default target.
