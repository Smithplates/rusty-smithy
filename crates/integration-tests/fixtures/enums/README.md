# Enum values (Smithy 2.0)

`model.json` is the complete projection of `values.smithy` from Java
`4a9450b5a32d46e16cec876c0c1c0ec0948d593a`. With the
[assembly classpath](../assembly/README.md), run from this directory:

```sh
out=$(mktemp -d)
java -cp "$SMITHY_JAVA_CP" ../assembly/Interchange.java "$out" values.smithy
cmp model.json "$out/model.json"
```

The fixture uses a string enum as a map key and an integer enum as its value.
The offline test compares ordered JSON bytes, then round-trips the model
through Rust IDL. Java emits a 2.1 header; `to_idl` uses the Rust default of 2.0.

Additional probes with `$version: "2.0"` and `namespace example.weather`:

- Java and Rust reject a map whose `key` targets an `intEnum` (`Target`).
- Both reject `enum E { A a }` (`ShapeIdConflict`) and `@default("x")` on
  an enum member (`TraitTarget`).
- Java accepts `@enumValue("a") A = "b"` in an enum. Rust diagnoses a
  conflict because `=` is [the same trait](https://smithy.io/2.0/spec/idl.html#enum-shapes).
- Java accepts `A = 18446744073709551616` in an `intEnum` after narrowing
  to `long`. Rust checks the original lexeme against the signed 32-bit range.
- Java and Rust reject `-0` and `0` together as duplicates. Rust keeps
  the original number spelling. Rust omits Java's member naming style warnings.
