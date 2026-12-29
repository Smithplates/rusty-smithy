# Check Smithy 2.0 enum wire values

Compare `values.smithy` with the full `model.json` from Java
`4a9450b5a32d46e16cec876c0c1c0ec0948d593a`. Set the
[assembly classpath](../assembly/README.md) and run here:

```sh
out=$(mktemp -d)
java -cp "$SMITHY_JAVA_CP" ../assembly/Interchange.java "$out" values.smithy
cmp model.json "$out/model.json"
cargo test --locked -p integration-tests --test integration enums::
```

Expect a silent `cmp`. The map uses a string enum key and an integer enum
value. The offline test checks ordered JSON bytes and reloads Rust IDL.
Java writes a 2.1 header; Rust's `to_idl` defaults to 2.0.

## Probe invalid values

Start each case with `$version: "2.0"` and `namespace example.weather`.

Both reject an `intEnum` map `key` (`Target`), `enum E { A a }`
(`ShapeIdConflict`) and `@default("x")` on a member (`TraitTarget`).
Both reject `-0` and `0` together as duplicates. Rust preserves number
spelling and omits Java's member naming style warnings.

Check two Java acceptances that Rust rejects:

- `@enumValue("a") A = "b"` conflicts because `=` sets
  [the same trait](https://smithy.io/2.0/spec/idl.html#enum-shapes).
- For `A = 18446744073709551616` in an `intEnum`, Java narrows to `long`;
  Rust checks the original lexeme against the signed 32-bit range.
