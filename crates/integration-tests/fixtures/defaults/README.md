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

Validation covers target types and root defaults. General constraint traits
and format overrides are outside this increment.
