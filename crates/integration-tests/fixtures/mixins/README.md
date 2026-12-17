# Smithy 2.0 mixins

`Record` inherits `Base$id` through `Left` and `Right`, overrides its
documentation and applies `required` to the inherited `left` member.
`Base` shares `tags` but keeps its shape documentation local.

[Pinned Java](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a)
produces identical `expected/` files in either input order. It emits both
member changes as `apply` entries. For these 2.0 inputs, change only the
generated IDL version header from 2.1 to 2.0 before parsing. Both writers
preserve direct mixins and emit overrides as member `apply` entries.
`../assembly/check.sh` checks the ordered JSON and effective models through
four alternating Rust/Java hops for each format.

With a string enum mixin in the model, Rust JSON omits inferred `enumValue`
traits so adding a parent after reload can replace `A` but not `A = "A"`.
Pinned Java accepts this sparse JSON and writes `"A"` for both cases.
The effective values agree, but a Java round trip loses the distinction.
Without a string enum mixin, Rust JSON also writes both values explicitly.

Rust retains local declarations that overlap inherited members so replacing
a parent can restore their original order and targets. For example, if
`Base` supplies `x: String`, Rust keeps `x: String` in `Child with [Base]`
but writes `$x` overrides as member applications. Pinned Java accepts both
forms and omits the repeated declaration in JSON and IDL. This preserves
the effective model but loses the declaration for later parent replacement.

When a resource and a mixin both supply `$id`, Rust keeps the resource
target and local position for in-memory parent replacement. Like pinned
Java, both writers omit the inherited `$id` declaration and emit only its
local trait applications. Reloading this sparse output loses the resource
binding. Replacing the parent after reload drops `id` or rejects an
orphaned application if no new parent supplies it.

Both implementations accept JSON list and map consumers with inherited members
only and reject inherited operation errors that are private to another namespace.
Pinned Java `4a9450b` concatenates repeated array-valued `document` traits.
Rust follows the [trait conflict rule](https://smithy.io/2.0/spec/model.html#trait-conflict-resolution):
only list and set traits concatenate; equal document arrays coalesce.

Both implementations reject malformed `localTraits` arrays and trait IDs.
Rust also requires listed traits to be applied directly to the mixin, as
required by the [specification](https://smithy.io/2.0/spec/type-refinement-traits.html#mixin-trait).
Pinned Java accepts valid trait IDs that are absent from the mixin.
Both accept `@T` when `T` inherits `@trait`. For a mixed non-trait `T`
used as `@mixin(localTraits: [T]) @T`, Java reports the invalid application.
Rust also rejects the marker because `@T` did not apply.
Both report malformed markers and missing parents without a secondary
recursion or default mismatch from incomplete inheritance. Java reports
a private operation error on both the declaring mixin and its consumer
when neither can access it. Rust reports the rejected reference once and
still checks visibility for valid inherited errors.

Pinned Java `4a9450b` reports only the conflicting member target when the
rejected override would form a required cycle. For bare `Missing` in
`localTraits`, Java reports `SyntacticShapeIdTarget` and `TraitValue`; Rust
reports `UnknownTraitValueTarget` at `Missing` for both annotations and applies.

From this directory with JDK 25 and `root` set to the compiled Java checkout:

```sh
mkdir -p ../../../../target/tmp
scratch=$(mktemp -d "$PWD/../../../../target/tmp/mixins.XXXXXXXX")
java -Djava.io.tmpdir="$scratch" -cp "$root/classes:$root/smithy-model/src/main/resources" \
    ../assembly/Interchange.java "$scratch/output" base.smithy record.smithy
diff -r expected "$scratch/output"
```
