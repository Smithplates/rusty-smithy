# Tagged strings (#34)

Assemble `values.smithy` with [Smithy Java `4a9450b`](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/TaggedStringLiteral.java).
Print each metadata value with `Node.printJson`. Both `"2.1"` and `"2"` give:

```text
quoted=["^\\d+\\\"$","iVBORw0KGgo=","iVBORw0KGgo=",1704067200.123]
blocks=["^\\d+$","w6nwn5iACg==","gcH7",-0.001]
```

The private parser tests compare each tag with an ordinary node. Public Rust
rejects `"2.1"` at the header pending the compatibility gate. Bare `"2"` still
selects 2.0. For each `metadata x=#…` case in `tests/integration/nodes.rs`
under explicit `"2.0"`, both loaders reject `#` at 2:12.

Differences under the [2.1 grammar](https://smithy.io/2.0/spec/idl.html#tagged-string-literals):

- Java combines `#hex "a b"` into `"qw=="`. Rust requires adjacent `HexPair` digits.
- Java removes a backslash followed by LF in `#b` and strips bare CR in `#re`.
  Rust rejects both: `RawQuotedChar` excludes escaped newlines and `NL` requires LF.
- Java accepts `2024-01-01T24:00:00Z` and `2024-01-01T23:59:60Z`.
  Rust requires hours 00–23 and checks leap-second placement at the end of
  June or December UTC, without consulting a historical leap-second table.
- Java rejects `2024-01-01T00:00:00.1234567891Z`. RFC 3339 allows unbounded
  fractional digits; Rust truncates to `1704067200.123`.
- Java throws for invalid contents such as `#b "\400"` or `#hex "abc"`.
  Rust returns a parse error spanning the literal body and delimiters.
