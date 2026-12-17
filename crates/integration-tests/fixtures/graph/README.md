# Recursive service validation (Smithy 2.0)

`Tree → Read → ReadInput → Node → Branch` reaches `Branch$label`.
`Node$next` and `Branch$parent` are optional, so both cycles can terminate.
The [selector](https://smithy.io/2.0/spec/selectors.html) keeps the member
whose target is a string. Its `@rank(5)` is at the inclusive upper bound.

Java `4a9450b5a32d46e16cec876c0c1c0ec0948d593a` accepted `service.smithy`
without events. [Rust tests](../../tests/integration/graph.rs) compare the
assembled model with Java's `model.json` and round-trip Rust JSON and IDL.
Java writes `range` keys `min,max`; Rust writes `max,min`.

From this directory with JDK 25 and the [pinned classpath](../../../rusty-smithy-interpreter/prelude/README.md#verify-or-regenerate):

```sh
work=$(mktemp -d)
java ../assembly/Interchange.java "$work/output" service.smithy
cmp "$work/output/model.json" model.json
touch "$work/empty.smithy"
sed 's/\[Read\]/[Missing]/' service.smithy > "$work/sole.smithy"
java ../protocol-index/Events.java "$work/empty.smithy" service.smithy "$work/sole.smithy"
```

The empty definitions file lets `Events.java` assemble each input independently.
Repeat with these single edits to `service.smithy`. Java events are `ERROR`
unless noted. Shape IDs omit `example.graph#`.

| Edit | Java event, shape and location | Rust |
| --- | --- | --- |
| `label: Integer` | `TraitTarget` Branch$label 42:5 | `InvalidTraitTarget` |
| `root: String` | `TraitTarget` Branch$label 42:5 | `InvalidTraitTarget` |
| `operations: []` | `TraitTarget` Branch$label 42:5 | `InvalidTraitTarget` |
| Delete `)` inside selector string | `Model` rank 4:18 | `InvalidTraitSelector` at decoded offset 43 |
| `@rank(6)` | `TraitValue.Target.InvalidRange` Branch$label 42:5 | `InvalidTraitValue` |
| Prefix `label` with `@recommended` | `TraitConflict` Branch$label 44:18 | `ConflictingTraits` on `@recommended` |
| Require `next` | `ShapeRecursion` Node 34:1 | `InvalidRecursion` on Node |
| Require `parent` | `ShapeRecursion` Node 34:1 and Branch 40:1 | `InvalidRecursion` on both names |
| `[Read, Node]` | `Target` Tree 8:1 | `InvalidRelationship` on Node |
| `[Read, Missing]` | `Target.UnresolvedShape` Tree 8:1; `DANGER SyntacticShapeIdTarget` 10:24 | `UnknownTarget` on Missing |

## Sole-path probe

Replacing `[Read]` with `[Missing]` produces the same Java relationship
events as `[Read, Missing]`, with the `DANGER` at 10:18. Rust reports
`UnknownTarget` **and** `InvalidTraitTarget` on `@rank(5)`: the unresolved
edge leaves no path to `Branch`. `[ReadOutput]` similarly produces Java
`Target` on Tree 8:1 and Rust `InvalidRelationship` plus `InvalidTraitTarget`.

[Java stops after correctness errors](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/ModelValidator.java#L294-L302).
Rust continues. With `[Read, Missing]` **and** `label: Integer`, Java reports
only the relationship events; Rust also catches the independent selector
error. Skipping all selector checks on a broken service would lose this
finding. The sole-path cascade remains unresolved.
