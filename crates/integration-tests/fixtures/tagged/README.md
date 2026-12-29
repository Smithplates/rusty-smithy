# Compare tagged string decoding (#34)

Run the Rust metadata cases from this directory:

```sh
cargo test --locked -p integration-tests --test integration nodes::
```

Assemble `values.smithy` with [Smithy Java `4a9450b`](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/TaggedStringLiteral.java).
Repeat with version `"2"` instead of `"2.1"`. Print each metadata value
with `Node.printJson`. Both versions should match these ordinary values:

```text
quoted=["^\\d+\\\"$","iVBORw0KGgo=","iVBORw0KGgo=",1704067200.123]
blocks=["^\\d+$","w6nwn5iACg==","gcH7",-0.001]
```

Rust checks both versions against those values. Under explicit `"2.0"`,
both loaders reject `#` at 2:12 in each `metadata x=#…` case in
[`tests/integration/nodes.rs`](../../tests/integration/nodes.rs).

## Separate tags from shape IDs and numbers

Under the [2.1 grammar](https://smithy.io/2.0/spec/idl.html#tagged-string-literals),
use `[demo #hex "61"]` for a separate tag and `[demo#hex, "hello"]` for
a separate string. Compare these ambiguous arrays:

- Both split `[true#re"x"]` and `[1e2#b"x"]` into two values. Rust also splits
  `[false#re "x"]` using the tag's optional `SP`; Java rejects it.
- Rust reads `[demo#hex "hello"]` as a qualified shape ID and a string.
  Java recognizes the tag across the space. Without spaces, `[demo#hex"61"]`
  uses the tag.
- A raw-only escape in `[String#re "\d"]` or `[String#b "\x00"]` makes Rust
  read `String` then a tag. Java rejects `String#`. The same disambiguation
  applies to escapes in hex comments and exponent-like namespaces.
- Rust reads `[1e2#hex "61"]` as `1`, `e2#hex`, `"61"`. Java reads `100.0`
  and `"YQ=="`, rejecting `"hello"` in place of `"61"`. Write `[1e2 #hex "61"]`
  to separate the number and tag.
- Rust reads `[1e#re"x"]` as `1`, the ID `e` and `"x"`. Java rejects `1e`
  as an invalid number. Both require digits after an exponent sign.

## Check block boundaries and error locations

Use LF for `\n` in these probes:

- Rust splits `[String#re """\nnext"]` into `String`, an empty tag and a
  quoted string. The same split works after `1e2`. Java scans a raw block
  to EOF and throws in both cases.
- In `[String#re """\nnext" """\nx: "y\n"""]`, Rust retries that split
  when the apparent closer opens the next block. A complete ordinary block
  takes precedence. Java throws on `String#` and flags `:` with `1e2`
  instead of `String`.

Both reject paired triple quotes without a newline, such as `[#re"""a"""]`.
Write `[#re"", "a", ""]` for three strings. Check the first error when
controls precede the version:

| Controls in file order | Java | Rust |
| --- | --- | --- |
| `$extra: #re"""abc"""` then `$version:"2.1"` | `#` at 1:9 | Opening quotes |
| `$x:[#re"""abc"""]` then `$version:"2"` | `#` at 1:5 | Opening quotes |
| `$operationOutputSuffix: 42` then invalid `$x:]`, with or without `$version:"2.1"` between them | `42` | `42` |

## Compare hex, binary and raw strings

| Input | Java | Rust |
| --- | --- | --- |
| `#hex "a b"` | `"qw=="` | Rejects split `HexPair` digits |
| `#hex "ff,00"` | Rejects | Accepts commas as `WS` between pairs |
| `#hex "f,f"` | Rejects | Rejects |
| `#b "\400"` or `#hex "abc"` | Throws | Parse error spans body and delimiters |
| Backslash then LF in `#b` | Removes both | `RawQuotedChar` excludes escaped newlines |
| Bare CR in `#re` | Strips CR | Rejects because `NL` requires LF |
| `#re """ \r\nfoo"""` | `Text block must start with a new line` | `RawTextBlock` allows optional `SP` before `NL` |

Between hex pairs, Rust accepts `//` and `///` as `WS` ending in LF or CRLF.
The first scalar after `//` must be tab, U+0020–U+002E or U+0030–U+10FFF.
Java rejects `/` in hex contents. Both allow `#` comments to the literal's end.

Put literal U+0001 between `a` and `b` in quoted and block `#re` metadata.
Java writes `"a\u0001b"` in JSON. Rust rejects both forms because
[`RawQuotedChar`](https://smithy.io/2.0/spec/idl.html#grammar-token-smithy-RawQuotedChar)
excludes U+0001. A closed block still hides any `$version` line inside it.

## Check timestamp conversion

Rust requires hours 00–23 and checks UTC leap seconds against the pinned
IERS Bulletin C 72 table per [RFC 3339 §5.7](https://www.rfc-editor.org/rfc/rfc3339#section-5.7).
Java accepts `2024-01-01T24:00:00Z` and `1970-06-30T23:59:60Z` but rejects:

- `2017-01-01T00:59:60.123456+01:00`: Rust returns `1483228799.123`,
  matching the equivalent UTC spelling.
- `2024-01-01T00:00:00.1234567891Z`: RFC 3339 allows unbounded fractional
  digits. Rust truncates to `1704067200.123`.
