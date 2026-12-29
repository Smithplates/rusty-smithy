# Compare Smithy 2.0 defaults and diagnostics

Run here with JDK 25 and the compiled [Java pin](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a)
at `$root`. Expect silent diffs and one `DefaultTrait` error from the
decimal-scale probe.

```sh
export CLASSPATH="$root/classes:$root/smithy-model/src/main/resources"
work=$(mktemp -d)
java ../assembly/Interchange.java "$work/expected" data.smithy
diff -ru expected "$work/expected"
java ../assembly/Diagnostics.java invalid.smithy | diff -u invalid.txt -
java ../assembly/Diagnostics.java blob.smithy | diff -u blob.txt -
java ../assembly/Diagnostics.java constraints.smithy | diff -u constraints.txt -
java ../assembly/Diagnostics.java decimal-scale.smithy # ERROR DefaultTrait 8:5
cargo test --locked -p integration-tests --test defaults
```

Compare compact JSON exactly and reload Java's 2.1 IDL from `expected/`.
Rust writes explicit traits. In `Run`, check explicit enum values, a repeated
root default and null overrides on inline I/O. Java rejects `"QUICK"` in
place of `"fast"` and a decimal in place of an `intEnum` value (`DefaultTrait`).

Compare severity and line. Java marks a mismatch at the member name; Rust
marks the conflicting value and links the root application. Use
`$version: "2.0"` for the following probes.

## Check assignments and numeric values

| Probe | Java | Rust |
| --- | --- | --- |
| `@default(2) a: Integer = 1` on a structure | Accepts | Reports both applications as a conflict (#28) |
| `list L { member: String = "x"` then newline and `}` | Rejects during trait validation | Rejects `=` outside structures during parsing |
| `a: Long = 9223372036854775808` | Accepts | Rejects signed 64-bit overflow |
| `1e40` for `Float`, `1e400` for `Double` | Accepts | Rejects numeric overflow; permits `"Infinity"`, `"-Infinity"` and `"NaN"` |
| `01` for integer or `intEnum` | Reads `1` | Rejects leading zeroes per IDL grammar, even through the public AST in applications that would merge with `1` |

Rust compares inherited numbers exactly within two categories: integers and
decimals (including exponents). For `bigDecimal`, both reject a root `1`
repeated as `1.0` but accept `1.0` repeated as `1.00`.

In `decimal-scale.smithy`, Rust equates root `1.0000000000000000001` and
member `1.00000000000000000010`. Java retains `BigDecimal` scale and reports
`DefaultTrait` for the source and both Rust outputs (IDL and JSON). Use the
root spelling on the member and all three pass Java validation.

## Check timestamps

- Both reject `"2000-01-01T12:15:60Z"` and accept `"2016-12-31T23:59:60Z"`.
  Java accepts `"2000-01-01T23:59:60Z"` despite no leap second that day.
- Plain strings allow up to nine fractional digits, not ten even with
  trailing zeroes. Both require uppercase `Z` and allow lowercase `t`.
  Java accepts an empty fraction and `24:00:00`; Rust requires RFC 3339 syntax.
- Java accepts year `0000` and epochs outside the [Timestamp range], including
  `253402300800`. Rust checks both forms against `0001-01-01T00:00:00Z`
  through `9999-12-31T23:59:59.999Z`.
- Rust preserves numeric `Timestamp` default
  `1e-999999999999999999999999999999999999999` through IDL and JSON reloads.
  Java rejects the source and both outputs during number parsing: the exponent
  exceeds `BigDecimal` limits.

## Isolate target and override errors

Expect one target error each for `field: Op = null` (`Op` is an operation),
`field: Count = false` (`Count` defines a trait) and a dedicated operation
input marked by a later `apply Request @input`. Rust marks the reference.

Across namespaces, Rust reports `UnknownTarget` for private prelude shapes
regardless of the default. For `smithy.api#HttpApiKeyLocations$HEADER`,
Java reports `DefaultTrait` for `"HEADER"` and `PrivateAccess` for the
wire value `"header"`.

- An unresolved default gives a reference error, not a missing override.
  Java stops at `SyntacticShapeIdTarget`; Rust checks resolved overrides.
- If a compatible enum default could match a missing, unresolved or invalid
  variant value, both skip membership errors. Rust still flags incompatible types.
- A malformed Base64 override differing from its target default gives both
  a warning and an inheritance error.

## Compare effective constraints

Use `constraints.smithy` for pattern, length and range. Java warns for
out-of-range zero, including `-0.0`, and rejects other range violations.
Rust's `assemble_with_diagnostics` retains warning-only models for interchange.
Null overrides skip value constraints.

For `@range(min: 2) @default(2) bigDecimal N`, Java reports both a range
violation and an inheritance mismatch for member defaults `1` and `-0.00`.
Rust reports only the range error for `1`. For `-0.00`, the inheritance
error takes precedence over the range warning.

Apply the [trait value rules](../traits/README.md) when comparing defaults:

- In Rust, member constraints replace the same target trait. Java checks both.
- Rust counts decoded blob bytes and Unicode scalars; Java counts Base64
  text and UTF-16 units.
- Both check integer enum ranges. Only Rust checks pattern, length and
  `idRef` on string enum defaults. Java accepts declared wire values naming
  missing shapes even with `failWhenMissing: true`.

## Vary missing mixins and conflicting applications

With an unresolved member `@pattern` or `@idRef` argument, Java reports
the ID and checks the target constraint. Rust defers that constraint but
checks unrelated ones such as `@length`.

For an integer default on `[M, Missing]`, both defer the inherited range.
Rust checks explicit local ranges; Java reports only the missing mixin.
If `M` supplies the default, Java reports only the missing mixin in either
order. With `[Missing, M]`, Rust checks explicit root or member ranges and
requires consumers to repeat the root default. With `[M, Missing]`, the
missing mixin could override it.

For conflicting `@range(min: 2)` and `@range(min: 1)` applications, both
report only the conflict in either order for a default of `1`. A member
conflict masks the target range. For conflicting member lengths, Rust still
checks the target pattern; Java reports only the conflict.

With `@range(min: 2)` and conflicting root defaults `1` and `2` (or `0`
and `2`), both report only the conflict in either order. For a member
assignment followed by `apply`, Java checks the applied value instead:
`1` fails, `0` warns and `2` passes. Rust reports the conflict per #28.
It skips checks that need the disputed value, including inherited default
comparisons, but still checks a settled member value against the target range.

[Timestamp range]: https://smithy.io/2.0/spec/simple-types.html#timestamp
