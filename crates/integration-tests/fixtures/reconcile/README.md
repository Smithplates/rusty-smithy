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
