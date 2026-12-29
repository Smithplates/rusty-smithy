# Check Smithy 2.0 operation inputs, outputs and errors

Reproduce `model.json` and `idl/` with [Java `4a9450b`](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/IdlModelLoader.java#L1213-L1310).
Set `CP` to the compiled classes and model resources. Run here with
unused output paths `first` and `second`:

```sh
java -cp "$CP" ../assembly/Interchange.java first api.smithy types.smithy
java -cp "$CP" ../assembly/Interchange.java second types.smithy api.smithy
cmp first/model.json second/model.json
cmp model.json first/model.json
diff -ru idl first/idl
```

Both orders produced identical JSON. Offline tests compare compact JSON
byte for byte, accounting for error order, and reload both writers' IDL
without changing headers. Java writes 2.1 and can inline default-named I/O.
Rust writes explicit named references.

- In `api.smithy`, check `Read`'s custom suffixes, imported enum-keyed map
  and list of unions. Named I/O gets no implicit traits. `Empty` has two `Unit` targets.
- In `types.smithy`, check `@required` on a generated member and default
  suffixes on `Write`.

## Check error order and mixin replay

Both deduplicate error IDs. Java sorts them on output. Rust emits local
errors, including explicit restatements. On reload, the first occurrence
wins across mixins in `with` order, then local errors.

Reverse compatible declarations with `errors: [A B]` and `errors: [B C A]`
over a mixin with `errors: [C]`. In Java the order changed whether the
serialized local list included `C`. Rust replays the last declaration's
explicit bindings and reorders local errors as needed to preserve the first
declaration's effective order.

Give a consumer of `@mixin operation Base { errors: [Old] }` named input and
output structures or explicit `Unit`. Java accepts both, retains the I/O
targets in JSON and writes only the consumer's declared errors. Rust preserves
edits to the resolved consumer's I/O through mixin replay and both writers.

## Probe invalid operations

Put `$version: "2.0"` and `namespace example.weather` on separate lines
before each body.

| Body | Java result | Rust |
| --- | --- | --- |
| `operation O { input: Unit input: Unit }` | Duplicate property at 3:27 | Second `input` |
| `operation O { input := String }` | Expected `{` at 3:24 | Same token |
| `operation O {input: String }` | `Target` error at operation | Invalid target at `String` |
| `operation O {errors: [E] }` then `structure E {}` | `Target` error: missing `@error` | Invalid target at `E` |
| Error target with `@error("oops")` | Error trait must be `client` or `server` | Invalid operation target at the reference |
| Named input with `@input("oops")` or named output with `@output("oops")` | Annotation must be an object | Invalid operation target at the reference |
| Input, output, or error targeting a structure marked `@private("bad")` | Annotation must be an object in IDL and JSON | Invalid operation target at the reference |
| `@trait operation O {}` or `apply O @trait` | `TraitTarget`; using `@O` also reports `TraitValue` | Invalid trait definition at `@trait`; `@O` reports that `O` is not a trait definition |
| `@mixin operation O { input := {} }` or named output with `apply O @mixin` | `Model` error at the operation in IDL and JSON | Invalid operation target at the I/O reference; omitted or explicit `smithy.api#Unit` and valid errors remain accepted |
| `@mixin("bad") operation O {}` or `apply O @mixin("bad")` | Expected object in IDL and JSON | Same rejection, at the explicit annotation in IDL |
| `operation O { output := {} }` then `string OOutput` | Conflicting definitions | Duplicate ID with both locations |
| `operation Read { input := {} }` and `structure READINPUT {}` in either order | `ShapeIdConflict` on both declarations | `ShapeCaseCollision` at the second declaration, related to the first |
| `operation O {input := {} }` then `structure OInput {}` | Equivalent duplicate accepted | `DuplicateShape`; only the same operation and role can repeat across files |
| `operation O {input: String}` | Expected whitespace before `}` | [OperationBody](https://smithy.io/2.0/spec/idl.html#grammar-token-smithy-OperationBody) permits optional whitespace; assembly rejects the scalar |
| `operation Read { input: smithy.api#TraitDiffRule }` | `PrivateAccess` outside `smithy.api`; valid in `smithy.api` | Unknown target outside `smithy.api`; valid in `smithy.api` |
| Input, output, or error targeting a user shape marked `@private` by annotation or `apply` | `PrivateAccess` across namespaces in IDL and JSON; valid within the namespace | Same visibility, reported as `PrivateTarget` |
| `operation Read { input := { bad: MissingMember } output: MissingOutput }` | Both targets unresolved | Both unresolved in source order; strict assembly returns `MissingMember` |
| `operation O { input := @Missing @input("bad") {} }` | Unresolved trait, invalid annotation value, and conflict at the synthetic marker's unknown location | Unresolved trait first; conflict at the explicit annotation, related to `input` |
| `operation O { input := {} }` and `apply OInput @input("bad")` in separate files | Conflict at the explicit `apply` annotation in both file orders | Same primary location, with the generated `input` keyword as the related span; likewise for `output` |
| `operation O { input := { @required back: A } }` then `structure A { @required field: OInput }` | `OperationInputOutputMisuse` and two `ShapeRecursion` errors | `InvalidMemberTarget` at `OInput`; rejected member edges do not contribute to recursion |
| `operation O { input := {} }` then `map M { key: OInput, value: String }` | `Target`: map key must target a string | `InvalidMemberTarget` at `OInput`; aggregate validation skips the rejected target |

Rust checks dedicated I/O reuse and direction, but does not emit Java's
advisory operation naming warnings.
