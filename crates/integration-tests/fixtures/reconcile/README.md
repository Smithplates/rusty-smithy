# Smithy 2.0 declaration reconciliation

Generated `model.json` with [Java `4a9450b`](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/LoaderShapeMap.java).
With the compiled pin and model resources on `CP`, run here:

```sh
java -cp "$CP" ../assembly/Interchange.java first imported.smithy qualified.smithy types.smithy
java -cp "$CP" ../assembly/Interchange.java second types.smithy qualified.smithy imported.smithy
cmp first/model.json second/model.json
cmp first/model.json model.json
```

Both orders produced one `example#Record`, target `types#Text` and all four
root and member traits. Rust compares the full compact JSON in both orders.
Java reports `Model.IgnoredDuplicateDefinition` notes; Rust merges silently.

Additional `Model.assembler()` probes used `$version: "2.0"` and `namespace a`
on separate lines unless noted. `/` separates files.

| Input | Java | Rust |
| --- | --- | --- |
| `structure S { x: T }` with `use b#T` / same with `use c#T`, both strings defined | `Model` error, members differ | `IncompatibleShape` with both names |
| `structure S { z: String a: Integer }` / reversed members | `Model` error | Merge, first order |
| `map S { value: Integer key: String }` / reversed members | Merge | Merge, first order |
| `@documentation("a") string S` / same with `"b"` | Conflicting trait | `TraitConflict` |
| `string Foo` / `string foo`, or `structure S { x: String X: String }` | `ShapeIdConflict` on each ID | One error linking both names |
| `string Foo` twice in one file | Note | `DuplicateShape` |
| `operation O { input := {} }` / `structure OInput {}` | Note | `DuplicateShape` |
| `string New` in `smithy.api` | Accepted | `ReservedNamespace` |
| `string String` in `smithy.protocols` | Accepted | Accepted |
| `enum E { X }` / `enum E { X = "y"` then newline and `}` | Conflicting definitions | Merge `enumValue` before inference, as with `@enumValue("y")` |

[Model merging](https://smithy.io/2.0/spec/model.html#merging-model-files)
compares the same members and targets, and treats traits as external applications.
Rust therefore ignores member order for comparison and treats enum assignments
as [trait applications](https://smithy.io/2.0/spec/idl.html#enum-shapes).
Same-file and generated-name uniqueness and reserving the exact prelude
namespace are local assembly policies. Public and private built-in IDs retain
their duplicate diagnostics; rejected definitions cannot extend prelude visibility.

## Effective definitions

The extended 2.0 fixture uses the [pinned protocol model](../protocol-index).
Run with the same classpath as above. Both comparisons also passed with the
protocol trait providers and `IndexedTraitValidator` from `../protocol-index/check.sh`.

```sh
java -cp "$CP" ../assembly/Interchange.java expanded bases.smithy inherited.smithy restated.smithy ../protocol-index/indexed.smithy
java -cp "$CP" ../assembly/Interchange.java reversed ../protocol-index/indexed.smithy restated.smithy inherited.smithy bases.smithy
cmp expanded/model.json extended.json
cmp reversed/model.json reversed.json
```

Java preserves the last service declaration's explicit `version` and
`operations` when present. The tests decode each Java JSON AST and compare
the complete expanded model. Both orders bind `Store` to `base#Read` and
`Item` with identifier `base#Key`. `Result$count` inherits its integer target
and has default and index `1`. Restating these properties is compatible.

Further probes on the same Java pin:

| Version | Repeated definitions | Java | Rust |
| --- | --- | --- | --- |
| 2.0 | Different resolved mixin IDs, same fields | Conflict | Conflict |
| 2.0 | `[M]` / `[M M]` | Merge | Merge |
| 2.0 | Reversed mixins | Merge for two empty parents, conflict for distinct inherited slots | Require the same first-use order because later parents override earlier ones |
| 2.0 | `S with [M] {}` / `S with [M] { X: String }` when `M` has `x: String` | `Model` conflict at the shape in either order, even without `@mixin` | `ShapeIdConflict` with both member spans for a valid mixin; `NotAMixin` without the marker. Both also report `IncompatibleShape`. |
| 2.0 | `x: Integer = 1` / `@default(1) x: Integer` | Merge | Merge |
| 2.0 | `x: Integer = 1` / `x: Integer` | Conflict; annotation instead of assignment merges | Merge both spellings as `default` applications |
| 2.0 | Reordered service operations / changed resource `read` to `list` | Merge / conflict | Same |
| 2.1 | `{String: [T]}` with `use b#T` / `{smithy.api#String: [b#T]}` | Shared synthetic map and list | Same graph |
| 2.1 | `[T]` with imports from different namespaces | Conflict | Conflict |
| 2.1 | `1. x: String` / `@smithy.protocols#idx(1) x: String` | Merge; `2` conflicts | Same |

The 2.1 cases reuse the [inline](../inline) and [index](../indexes) AST
fixtures behind the public version gate.

## Bound member targets

Run [the protocol check](../protocol-index/README.md) to regenerate and
compare `bound.json` using the same Java pin. `bindings.smithy` defines the
indexed service, resource and mixin. `elided.smithy` (2.1) and `explicit.smithy`
(2.0) repeat `example#Request`. Both orders yield identical JSON:
`Request$id` targets `example.bound#Key` with `required` and index `1`.
Rust restores the shorthand index in the AST and compares the expanded model.

Additional 2.0 probes used `structure S for R {$id}` with an identifier `id`:

- Explicit `id: String` and elision agree for `R.id: String`. Two resources
  with that target also agree. Importing different `R` definitions with
  `id: String` versus `id: Key` gives Java `Model` and Rust `IncompatibleShape`.
- `@required $id` and `@recommended id: String` produce Java `TraitConflict`
  and Rust `ConflictingTraits`, with both Rust application locations.
- Repeating `@trait structure note for R {@required $id}` as
  `structure note {id: String}` still requires `id`. Applying `@note` without
  that field gives Java `TraitValue` and Rust `InvalidTraitValue`.
