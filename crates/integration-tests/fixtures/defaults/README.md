# Smithy 2.0 defaults

The [Java pin](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a)
produces the JSON and IDL in `expected/` and both diagnostic projections.
From this directory with JDK 25 and the compiled checkout at `$root`:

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

`Run` uses explicit enum values, a repeated root default and null overrides
on inline I/O. Java rejects the name `"QUICK"` in place of `"fast"` and a
decimal in place of an `intEnum` value (`DefaultTrait`).
Compare compact JSON exactly. Adapt Java's 2.1 header only for the emitted
IDL fixture. Rust emits explicit traits. Compare error severity and line;
Java locates a mismatch at the member name, Rust at the conflicting value
with the root application as a related location.

Differences observed with `$version: "2.0"`:

- Java accepts `@default(2) a: Integer = 1` on a structure member. Rust
  reports both applications as a conflict as required by #28.
- Java accepts `a: Long = 9223372036854775808`. Rust checks signed 64-bit bounds.
- Java rejects `list L { member: String = "x"` followed by a newline and `}`
  during trait validation. Rust rejects `=` outside structures during parsing.
- Both reject the misplaced leap second `"2000-01-01T12:15:60Z"` and
  accept `"2016-12-31T23:59:60Z"`. Java accepts `"2000-01-01T23:59:60Z"`
  even though no leap second occurred on that date.
- Both accept up to nine fractional digits in a plain timestamp string and
  reject ten, including trailing zeroes. Both require uppercase `Z` and accept
  lowercase `t`. Java also accepts an empty fraction and `24:00:00`;
  Rust requires RFC 3339 syntax.
- Java accepts year `0000` and epochs outside the [Timestamp range],
  including `253402300800`. Rust checks both spellings from
  `0001-01-01T00:00:00Z` through `9999-12-31T23:59:59.999Z`.
- Rust accepts `1e-999999999999999999999999999999999999999` as a numeric
  `Timestamp` default and preserves the literal through IDL and JSON round
  trips. Pinned Java rejects the original IDL and both Rust outputs during
  number parsing: the exponent exceeds Java's `BigDecimal` limits.
- Java accepts numeric `1e40` for `Float` and `1e400` for `Double`.
  Rust rejects numeric overflow and permits the explicit strings
  `"Infinity"`, `"-Infinity"`, and `"NaN"`.
- Java reads `01` as `1` in integer and `intEnum` defaults. Rust rejects
  leading zeroes per the IDL number grammar, including numbers supplied
  directly through the public AST in applications that would merge with `1`.
- Rust compares inherited numeric defaults by exact value within the same
  category: integer literals, or decimal literals (including exponent
  notation). For a `bigDecimal` target, both implementations reject a
  root default of `1` repeated as `1.0` on the member and accept `1.0`
  repeated as `1.00`.
- The pinned Java implementation retains scale when it parses a literal as
  `BigDecimal`. Rust accepts the root `1.0000000000000000001` and member
  `1.00000000000000000010` in `decimal-scale.smithy` as equal. Java reports
  `DefaultTrait` for that source and for Rust's emitted IDL and JSON.
  All three inputs pass Java validation when the member uses the root spelling.

Both report one target error for `field: Op = null` when `Op` is an
operation, and for `field: Count = false` when `Count` defines a trait.
Both also report one target error when the member targets an operation's
dedicated input marked by a later `apply Request @input`.
Rust highlights the target reference. Rust reports `UnknownTarget` for
cross-namespace references to private prelude shapes regardless of the
default. Java reports `DefaultTrait` for `"HEADER"` and `PrivateAccess` for
`"header"`, the wire value of `smithy.api#HttpApiKeyLocations$HEADER`.

An unresolved default expression reports a reference error without a missing
override error. Rust continues checking any resolved override; Java stops after
`SyntacticShapeIdTarget`. Both suppress a default membership error when a
compatible enum default could match a missing, unresolved, or invalid variant
value. Rust still reports an incompatible default type. A malformed Base64
override that differs from its target default produces both a warning and an
inheritance error.

`constraints.smithy` checks effective pattern, length and range constraints.
The Java pin warns for out-of-range numeric zero, including `-0.0`, and
rejects other range violations. Rust keeps the warning-only model in
`assemble_with_diagnostics` and permits interchange. Null overrides skip
value constraints.

For `@range(min: 2) @default(2) bigDecimal N`, Java reports both a range
violation and an inheritance mismatch for member defaults `1` and `-0.00`.
Rust reports only the range error for `1`. For `-0.00`, the inheritance
error takes precedence over the range warning.

Rust uses the [trait value rules](../traits/README.md) for defaults too:
member constraints replace the same trait on the target. Java checks both.
Rust measures decoded blob bytes and Unicode scalar values; Java measures
Base64 text and UTF-16 units. Rust checks pattern, length and `idRef` on
string enum defaults; the Java pin skips them, accepting declared enum wire
values that name missing shapes even with `failWhenMissing: true`.
Both check integer enum ranges.

With an unresolved member `@pattern` or `@idRef` argument, the Java pin
reports the unresolved ID and still checks the target's constraint. Rust
defers that constraint and still checks unrelated constraints such as `@length`.
For an integer default on a target with `[M, Missing]`, both defer the
inherited range. Rust still checks explicit local ranges; Java reports only
the missing mixin.
For a default inherited from `M`, Java reports only the missing mixin in
either order. Rust checks the default against an explicit root or member
range for `[Missing, M]` and requires consumers to repeat the root default.
For `[M, Missing]`, the missing mixin could override the default.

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
