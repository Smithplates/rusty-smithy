# Tagged strings (#34)

Assemble `values.smithy` with [Smithy Java `4a9450b`](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/TaggedStringLiteral.java).
Print each metadata value with `Node.printJson`. Both `"2.1"` and `"2"` give:

```text
quoted=["^\\d+\\\"$","iVBORw0KGgo=","iVBORw0KGgo=",1704067200.123]
blocks=["^\\d+$","w6nwn5iACg==","gcH7",-0.001]
```

Rust compares both versions with the ordinary metadata values above.
For each `metadata x=#…` case in `tests/integration/nodes.rs`
under explicit `"2.0"`, both loaders reject `#` at 2:12.

Differences under the [2.1 grammar](https://smithy.io/2.0/spec/idl.html#tagged-string-literals):

- Both split `[true#re"x"]` and `[1e2#b"x"]` into two values. Rust also splits
  `[false#re "x"]` using the tag's optional `SP`; Java rejects it.
- In arrays, Rust treats `[demo#hex "hello"]` as a qualified shape ID
  followed by a string. Java recognizes the tag even across the space.
  Write `[demo #hex "61"]` for a separate tag or `[demo#hex, "hello"]`
  for a separate string. Without either space, `[demo#hex"61"]` uses the tag.
  A raw-only escape disambiguates `[String#re "\d"]` and `[String#b "\x00"]`:
  Rust reads `String` followed by a tag. Pinned Java rejects `String#`.
  The same rule applies to escapes in hex comments and to exponent-like
  namespaces: `[1e2#hex "61"]` contains `1`, `e2#hex`, and `"61"`.
  Java reads `100.0` and `"YQ=="`, and rejects `"hello"` in place of `"61"`.
  Write `[1e2 #hex "61"]` to unambiguously separate the number and tag.
  Without exponent digits, Rust reads `[1e#re"x"]` as three adjacent
  values: `1`, the ID `e`, and `"x"`. Java rejects `1e` as an invalid number.
  Both require digits after an exponent sign.
- In `[String#re """\nnext"]` (`\n` denotes LF), Rust reads `String`, an
  empty tag and a quoted string. The same split works after `1e2`. Java
  scans a raw block to EOF and throws in both cases.
  For `[String#re """\nnext" """\nx: "y\n"""]`, Rust retries the same
  split when the apparent closer opens the next block. Java throws on
  `String#` and reports an error at `:` with `1e2` instead of `String`.
  A complete ordinary block still takes precedence in Rust.
- Both reject paired triple quotes without a newline, such as `[#re"""a"""]`.
  For `$extra: #re"""abc"""` before `$version:"2.1"`, Rust points to the
  opening quotes; Java reports the `#` at 1:9.
  For `$x:[#re"""abc"""]` before `$version:"2"`, Rust likewise reports
  the opening quotes; Java reports `#` at 1:5. Both report `42` for
  `$operationOutputSuffix: 42` before an invalid `$x:]`, even when
  `$version:"2.1"` comes between the controls.
  Write `[#re"", "a", ""]` for three strings instead.
- Java combines `#hex "a b"` into `"qw=="` and rejects `#hex "ff,00"`.
  Rust requires adjacent `HexPair` digits and accepts commas as `WS` between pairs.
  Both reject `#hex "f,f"`.
- Rust accepts `//` and `///` as `WS` between hex pairs when terminated by LF
  or CRLF. `//` limits its first scalar to tab, U+0020–U+002E, or
  U+0030–U+10FFF. Java rejects `/` in hex contents. Both accept `#` comments
  through the end of the literal.
- Java removes a backslash followed by LF in `#b` and strips bare CR in `#re`.
  Rust rejects both: `RawQuotedChar` excludes escaped newlines and `NL` requires LF.
- Java preserves a literal U+0001 between `a` and `b` in both quoted and
  block `#re` metadata, emitting `"a\u0001b"` in JSON. Rust rejects both
  because [`RawQuotedChar`](https://smithy.io/2.0/spec/idl.html#grammar-token-smithy-RawQuotedChar)
  excludes U+0001. A closed block containing it still hides any `$version`
  line inside the block.
- Java rejects `#re """ \r\nfoo"""` with `Text block must start with a new line`.
  Rust accepts it because `RawTextBlock` allows optional `SP` before `NL`.
- Java accepts `2024-01-01T24:00:00Z` and `1970-06-30T23:59:60Z`.
  Rust requires hours 00–23 and checks UTC leap seconds against the pinned
  IERS Bulletin C 72 table, per [RFC 3339 §5.7](https://www.rfc-editor.org/rfc/rfc3339#section-5.7).
  Rust projects `2017-01-01T00:59:60.123456+01:00` to `1483228799.123`,
  matching the equivalent UTC spelling. Java rejects the offset spelling.
- Java rejects `2024-01-01T00:00:00.1234567891Z`. RFC 3339 allows unbounded
  fractional digits; Rust truncates to `1704067200.123`.
- Java throws for invalid contents such as `#b "\400"` or `#hex "abc"`.
  Rust returns a parse error spanning the literal body and delimiters.
