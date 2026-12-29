# Check Smithy IDL grammar coverage

1. Find the [IDL grammar](https://smithy.io/2.0/spec/idl.html#smithy-idl-abnf)
   production below. Rows marked **2.1** require version `2.1` or bare `2`,
   including the separate [hex tag grammar](https://smithy.io/2.0/spec/idl.html#hex-tag).
2. Open the linked source. Run `cargo test --locked --workspace FILTER`
   from the workspace root, replacing `FILTER` with the test name. Check
   both the accepted projection and the near miss. Confirm the filter ran
   the intended case.
3. Compare with Java using the [assembly runner](../assembly/check.sh)
   and [named-aggregate checks][java-aggregates]. Account for the
   [limits and differences](#limits-and-differences) before reporting a mismatch.

## File structure, comments and controls

| Productions | Positive example and projection | Near miss and diagnostic |
| --- | --- | --- |
| `idl`, `ControlSection`, `MetadataSection`, `ShapeSection` | [Ordered file-local controls][controls], [metadata before namespace and declarations][nodes] | [Late control, metadata after namespace][node-parser] |
| `WS`, `Comma`, `SP`, `NL`, `BR` | [Repeated commas, tabs and LF/CRLF with byte ranges][lexical] | [Comma at statement break, newline before `=` (spans and messages)][lexical] |
| `NotNL`, `Comment`, `DocumentationComment`, `LineComment` | [Raw `//` and `///` token ranges][lexer], [inline and indented documentation retention][lexical], [first scalar at U+10FFF][rust-comment-boundary] | [Comment replacing a required space or separating a target (spans and messages)][lexical]; [U+11000 accepted past the ABNF limit](#limits-and-differences) |
| `ControlStatement`, `version_string` | [Declared vs selected version and escaped value][parser], [decoded control key][controls] | [Malformed minor, unsupported version and unquoted value][parser] |

## Metadata and literals

| Productions | Positive example and projection | Near miss and diagnostic |
| --- | --- | --- |
| `MetadataStatement`, `NodeValue`, `NodeKeyword`, `NodeStringValue` | [Literal keys, unresolved IDs and lowercase keywords][nodes] | [Case-changed keywords remain shape IDs][nodes], [incomplete absolute and member IDs][node-parser] |
| `NodeArray`, `NodeObject`, `NodeObjectKvp`, `NodeObjectKey` | [Nested metadata entries and byte spans][nodes] | [Duplicate decoded key, missing delimiter or value][node-parser] |
| `Number`, `DecimalPoint`, `DigitOneToNine`, `E`, `Exp`, `Frac`, `Int`, `Minus`, `Plus`, `Zero` | [Numeric spelling and adjacent IDs][nodes], [signed exponents and `0`/`-0` token spans][lexer] | [Leading zero, incomplete exponent][node-parser], [trailing dot][lexical] |
| `QuotedText`, `QuotedChar`, `EscapedChar`, `UnicodeEscape`, `Hex`, `Escape` | [Quoted token ranges][lexer], [escapes and surrogate decoding][literal] | [Non-hex Unicode and invalid key escape spans and messages][lexical] |
| `TextBlock`, `TextBlockContent`, `ThreeDquotes` | [CRLF normalization, indentation and raw range][lexical] | [Parser spans and messages for missing opening newline, two closing quotes and invalid escape][rust-block-errors]; [pinned Java opener and closer diagnostics][java-block-errors] |
| **2.1:** `TaggedStringLiteral`, `RawQuotedText`, `RawQuotedChar`, `RawTextBlock`, `RawTextBlockContent` | [Tagged quoted strings and raw blocks vs ordinary values][tagged] | [Parser spans and messages for missing opening newline, two closing quotes, malformed raw quoted strings and invalid tag payloads][rust-raw-block-errors]; [pinned Java 2.1 opener and closer diagnostics][java-block-errors]; [2.0 rejection at `#`][nodes] |
| **2.1:** `HexContent`, `HexPair` | [Hex block resumes after a comment][hex-content] | [Space, comma or comment splitting a pair][hex-pair] |

## Declarations, members and relationships

| Productions | Positive example and projection | Near miss and diagnostic |
| --- | --- | --- |
| `NamespaceStatement`, `UseSection`, `UseStatement` | [Namespace and ordered import ranges][headers] | [Empty component, unqualified or member import][parser] |
| `ShapeStatements`, `ShapeOrApplyStatement`, `ShapeStatement`, `Shape` | [Declaration, singular apply and block apply order][traits] | [Annotated apply or late import][traits] |
| `SimpleShape`, `SimpleTypeName` | [Each keyword through JSON reload][shapes] | [Uppercase keyword spans and `expected supported shape type` in `parses_simple_shape_keywords`][shapes] |
| `Mixins` | [Parent spelling and effective diamond order][mixins] | [Empty list rejected at `]`][mixins], [wrong kind, missing marker or cycle][mixins] |
| `EnumShape`, `EnumTypeName`, `EnumShapeMembers`, `EnumShapeMember` | [String and integer value spelling and order][enums]; [empty local body with inherited members][mixins] | [Empty body without mixins rejected at `}`; invalid assignments][enums] |
| `ValueAssignment` | [Assignment vs omitted default][defaults] | [Missing value or invalid placement][defaults] |
| `AggregateShape`, `AggregateTypeName`, `ShapeMembers`, `ShapeMember`, `ExplicitShapeMember` | 2.0 `ShapeId` targets: [structure spans][shapes], [union reload][aggregates], [Rust-only value-first map order through IDL and JSON][aggregates] | [Malformed aggregate members][aggregates], [duplicate at end of wide structure][shapes] |
| `ForResource`, `ElidedShapeMember` | [Named and inline bindings with `$id` ranges][bindings] | [Detached `$`, member-qualified resource or redundant target][bindings] |
| **2.1:** `MemberIndex` | [Digits, traits and elision ranges][parser], [resolved indexes][indexes] | [Zero, exponent, missing space and misplaced trait][parser] |
| **2.1:** `MemberTarget`, `InlineListTarget`, `InlineMapTarget` | [Nested target spans][parser], [shared resolved edges][inline] | [Fourth level and invalid map syntax][parser] |
| `EntityShape`, `EntityTypeName` | [Resource key decoding, AST order and spans][entities]; [resolved service fields and model round trips][entities] | [Invalid entity properties and relationships][entities] |
| `OperationShape`, `OperationBody`, `OperationProperty`, `OperationInput`, `OperationOutput`, `OperationErrors`, `InlineAggregateShape` | [Named output, inline input and ordered error references][operations] | [Split `:=`, duplicate property and member-qualified error][operations] |
| `TraitStatements`, `Trait`, `TraitBody`, `TraitStructure`, `TraitNode` | [Documentation, omitted arguments, shorthand and full nodes][traits] | [Mixed arguments and missing close][traits] |
| `ApplyStatement`, `ApplyStatementSingular`, `ApplyStatementBlock` | [Ordered applications and argument spans][traits] | [Second singular trait or declaration inside block][traits] |

## Limits and differences

### Verify version selection and shape order

- Rust selects 2.0 without a header. A [later version][controls] applies to
  earlier controls. A [text block](../traits) can hide an apparent `$version`
  line. Rust rechecks the declaration after each retry. Strict replay must
  parse the declaration found during discovery. Each pass allows 64 retries
  per statement and 64 document retries.
- Compare [synthetic IDs](README.md) by resolved edges, not Java suffixes.
  The [shared map][java-aggregates] declares `key` first because Java always
  puts it first.
- Despite `1*` in `EnumShapeMembers`, Rust 2.0 accepts an empty local enum
  body when mixins supply members.

### Compare lexical boundaries

Use half-open UTF-8 byte ranges for [Rust locations](../assembly/README.md).
For `1.`, Java marks the number; Rust marks the dot. Rust accepts EOF after
the final statement or comment even where the grammar requires a newline.

`LineComment` caps the first scalar after `//` at U+10FFF; later scalars
follow `NotNL` through U+10FFFF. The [Rust lexer][rust-comment-boundary]
and [pinned Java fixture][java-comment-boundary] accept U+10FFF and U+11000
immediately after `//` in ordinary comments. In `#hex`, Rust enforces the
[first-scalar limit and complete byte pairs][hex-pair].

Compare ordinary 2.0 and tagged raw 2.1 blocks separately. The
[pinned Java probes][java-block-errors] wrap ordinary failures at the opener
(2:12) but throw runtime exceptions for raw blocks.

| Parser | Missing opening newline | Two closing quotes at EOF |
| --- | --- | --- |
| Java, both forms | `Text block must start with a new line` | `Expected: '"', but found '[EOF]'` at 4:3 |
| [Rust, ordinary][rust-block-errors] | `expected a line break` at the next quoted token | `expected node value` over the unterminated block |
| [Rust, tagged][rust-raw-block-errors] | `raw text block must start with a newline` at the opener | `expected string after tag` over the unterminated block |

### Check size limits, not timing

- [Nested nodes][node-parser] stop at 64 containers. [Truncation tests][lexer]
  check token progress and UTF-8 boundaries.
- [Wide structures][shapes] round-trip 4,096 members through JSON and IDL
  and reject a late duplicate.
- [Recursive graphs][aggregates] assemble a 4,097-shape cycle with a
  terminating union alternative.

[aggregates]: ../../tests/aggregates.rs
[bindings]: ../../tests/integration/bindings.rs
[controls]: ../../tests/integration/controls.rs
[defaults]: ../../tests/defaults.rs
[entities]: ../../tests/integration/entities.rs
[enums]: ../../tests/integration/enums.rs
[headers]: ../../tests/integration/headers.rs
[indexes]: ../../tests/integration/indexes.rs
[inline]: ../../tests/integration/inline.rs
[java-aggregates]: ../aggregates/README.md
[java-block-errors]: ../assembly/check.sh#L39-L51
[java-comment-boundary]: ../assembly/lexical.smithy#L4-L5
[lexer]: ../../../rusty-smithy-parser/src/lexer.rs
[lexical]: ../../tests/integration/lexical.rs
[literal]: ../../../rusty-smithy-parser/src/literal.rs
[mixins]: ../../tests/mixins.rs
[node-parser]: ../../../rusty-smithy-parser/src/parser/node.rs
[nodes]: ../../tests/integration/nodes.rs
[operations]: ../../tests/integration/operations.rs
[parser]: ../../../rusty-smithy-parser/src/parser.rs
[rust-block-errors]: ../../tests/integration/lexical.rs#L61-L63
[rust-comment-boundary]: ../../../rusty-smithy-parser/src/lexer.rs#L332-L337
[rust-raw-block-errors]: ../../../rusty-smithy-parser/src/parser/tagged.rs#L565-L604
[shapes]: ../../tests/integration/shapes.rs
[tagged]: ../../../rusty-smithy-parser/src/parser/tagged.rs
[hex-content]: ../../../rusty-smithy-parser/src/parser/tagged.rs#L535-L542
[hex-pair]: ../../../rusty-smithy-parser/src/parser/tagged.rs#L586-L593
[traits]: ../../tests/integration/traits.rs
