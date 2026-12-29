# Check Smithy 2.0 mixin inheritance

Set `root` to the compiled [pinned Java checkout](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a).
Run here with JDK 25:

```sh
mkdir -p ../../../../target/tmp
scratch=$(mktemp -d "$PWD/../../../../target/tmp/mixins.XXXXXXXX")
java -Djava.io.tmpdir="$scratch" -cp "$root/classes:$root/smithy-model/src/main/resources" \
    ../assembly/Interchange.java "$scratch/output" base.smithy record.smithy
diff -r expected "$scratch/output"
```

Repeat with a fresh `scratch` and reverse the input files. Both orders
should match `expected/`. Run `bash ../assembly/check.sh` to compare ordered JSON
and effective models across four alternating Rust/Java hops per format.
Parse Java's 2.1 IDL unchanged.

Check that `Record` inherits `Base$id` through `Left` and `Right`, overrides
its documentation and applies `required` to inherited `left`. Both writers
keep direct mixins and emit both member changes as `apply` entries. `Base`
shares `tags` but keeps its shape documentation local.

## Replace a parent before and after reload

- **Enum value.** With a string enum mixin, Rust JSON omits inferred
  `enumValue` traits. A new parent after reload can replace `A` but not
  `A = "A"`. Java accepts the sparse JSON but writes `"A"` for both, losing
  the distinction without changing effective values. Without a string enum
  mixin, Rust also writes both values explicitly.
- **Repeated declaration.** If `Base` supplies `x: String`, Rust keeps a local
  `x: String` in `Child with [Base]` so replacing the parent can restore
  local order and targets. Rust writes `$x` overrides as member applications.
  Java accepts both forms but drops the repeated declaration from JSON and
  IDL. The effective model survives; the local declaration does not.
- **Resource binding.** If a resource and mixin both supply `$id`, Rust
  retains the resource target and local position in memory. Both Rust and
  Java omit inherited `$id` on output, keeping only local trait applications.
  Reload loses the resource binding. If the replacement parent lacks `id`,
  the member disappears or an orphaned application fails.

## Compare validation and trait merging

Both accept JSON list and map consumers with only inherited members.
Java `4a9450b` concatenates repeated array-valued `document` traits.
Rust follows the [trait conflict rule](https://smithy.io/2.0/spec/model.html#trait-conflict-resolution):
only list and set traits concatenate; equal document arrays coalesce.

- Both reject malformed `localTraits` arrays and trait IDs. Java accepts
  valid IDs absent from the mixin; Rust requires direct application per the
  [specification](https://smithy.io/2.0/spec/type-refinement-traits.html#mixin-trait).
- Both accept `@T` if `T` inherits `@trait`. For a mixed non-trait `T` in
  `@mixin(localTraits: [T]) @T`, Java reports the invalid application. Rust
  also rejects the marker because `@T` did not apply.
- For bare `Missing` in `localTraits`, Java reports `SyntacticShapeIdTarget`
  and `TraitValue`; Rust marks `Missing` with `UnknownTraitValueTarget`
  for both annotations and applies.
- Both report malformed markers and missing parents without extra recursion
  or default mismatches from incomplete inheritance. If a rejected override
  would form a required cycle, Java reports only the member target conflict.
- Both reject inherited operation errors private to another namespace. If
  neither mixin nor consumer has access, Java reports both. Rust reports the
  rejected reference once and still checks visibility for valid inherited errors.
