# Smithy IDL grammar coverage

This indexes the [IDL grammar](https://smithy.io/2.0/spec/idl.html#smithy-idl-abnf)
by production. Each row groups related rules and cites the checks they share.
Links point to test sources. Run `cargo test --locked --workspace FILTER`
with a test name from the source. For Java comparisons, use the
[assembly runner](../assembly/check.sh) for assembly, lexical, trait and
mixed-version fixtures, and the [named-aggregate runner][java-aggregates]
for named aggregates. The three **preview** rows do not establish public
Rust 2.1 acceptance.

| Productions | Positive example and projection | Near miss and diagnostic |
| --- | --- | --- |
| `idl`, `ControlSection`, `MetadataSection`, `ShapeSection` | [Ordered file-local controls][controls], [metadata before namespace and declarations][nodes] | [Late control, metadata after namespace][node-parser] |
| `WS`, `Comma`, `SP`, `NL`, `BR` | [Repeated commas, tabs and LF/CRLF with byte ranges][lexical] | [Comma at statement break, newline before `=` (spans and messages)][lexical] |
| `NotNL`, `Comment`, `DocumentationComment`, `LineComment` | [Raw `//` and `///` token ranges][lexer], [inline and indented documentation retention][lexical] | [Comment replacing a required space or separating a target (spans and messages)][lexical] |
| `ControlStatement`, `version_string` | [Declared vs selected version and escaped value][parser], [decoded control key][controls] | [Malformed minor, unsupported version and unquoted value][parser] |
| `MetadataStatement`, `NodeValue`, `NodeKeyword`, `NodeStringValue` | [Literal keys, unresolved IDs and lowercase keywords][nodes] | [Case-changed keywords remain shape IDs][nodes], [incomplete absolute and member IDs][node-parser] |
| `NodeArray`, `NodeObject`, `NodeObjectKvp`, `NodeObjectKey` | [Nested metadata entries and byte spans][nodes] | [Duplicate decoded key, missing delimiter or value][node-parser] |
| `Number`, `DecimalPoint`, `DigitOneToNine`, `E`, `Exp`, `Frac`, `Int`, `Minus`, `Plus`, `Zero` | [Numeric spelling and adjacent IDs][nodes], [signed exponents and `0`/`-0` token spans][lexer] | [Leading zero, incomplete exponent][node-parser], [trailing dot][lexical] |
| `QuotedText`, `QuotedChar`, `EscapedChar`, `UnicodeEscape`, `Hex`, `Escape` | [Quoted token ranges][lexer], [escapes and surrogate decoding][literal] | [Non-hex Unicode and invalid key escape spans and messages][lexical] |
| `TextBlock`, `TextBlockContent`, `ThreeDquotes` | [CRLF normalization, indentation and raw range][lexical] | [Parser spans and messages for `text block missing opening newline`, `text block with two quote closer` and `invalid text block escape`][lexical] |
| **Preview:** `TaggedStringLiteral`, `RawQuotedText`, `RawQuotedChar`, `RawTextBlock`, `RawTextBlockContent` | [Tagged quoted strings and raw blocks vs ordinary values][tagged] | [Parser spans and messages for `raw text block missing opening newline`, `raw text block with two quote closer`, malformed raw quoted strings and invalid tag payloads][tagged]; [2.0 rejection at `#`][nodes] |
| `NamespaceStatement`, `UseSection`, `UseStatement` | [Namespace and ordered import ranges][headers] | [Empty component, unqualified or member import][parser] |
| `ShapeStatements`, `ShapeOrApplyStatement`, `ShapeStatement`, `Shape` | [Declaration, singular apply and block apply order][traits] | [Annotated apply or late import][traits] |
| `SimpleShape`, `SimpleTypeName` | [Each keyword through JSON reload][shapes] | [Uppercase keyword spans and `expected supported shape type` in `parses_simple_shape_keywords`][shapes] |
| `Mixins` | [Parent spelling and effective diamond order][mixins] | [Empty list rejected at `]`][parser], [wrong kind, missing marker or cycle][mixins] |
| `EnumShape`, `EnumTypeName`, `EnumShapeMembers`, `EnumShapeMember` | [String and integer value spelling and order][enums]; [empty local body with inherited members][mixins] | [Empty body without mixins rejected at `}`; invalid assignments][enums] |
| `ValueAssignment` | [Assignment vs omitted default][defaults] | [Missing value or invalid placement][defaults] |
| `AggregateShape`, `AggregateTypeName`, `ShapeMembers`, `ShapeMember`, `ExplicitShapeMember` | 2.0 `ShapeId` targets: [structure spans][shapes], [union reload][aggregates], [Rust-only value-first map order through IDL and JSON][aggregates] | [Malformed aggregate members][aggregates], [duplicate at end of wide structure][shapes] |
| `ForResource`, `ElidedShapeMember` | [Named and inline bindings with `$id` ranges][bindings] | [Detached `$`, member-qualified resource or redundant target][bindings] |
| **Preview:** `MemberIndex` | [Digits, traits and elision ranges][parser] | [Zero, exponent, missing space and misplaced trait][parser], [public version gate][indexes] |
| **Preview:** `MemberTarget`, `InlineListTarget`, `InlineMapTarget` | [Nested target spans][parser], [shared resolved edges from fixture ASTs][inline] | [Fourth level and invalid map syntax][parser], [public list and map gates][inline] |
| `EntityShape`, `EntityTypeName` | [Resource key decoding, AST order and spans][entities]; [resolved service fields and model round trips][entities] | [Invalid entity properties and relationships][entities] |
| `OperationShape`, `OperationBody`, `OperationProperty`, `OperationInput`, `OperationOutput`, `OperationErrors`, `InlineAggregateShape` | [Named output, inline input and ordered error references][operations] | [Split `:=`, duplicate property and member-qualified error][operations] |
| `TraitStatements`, `Trait`, `TraitBody`, `TraitStructure`, `TraitNode` | [Documentation, omitted arguments, shorthand and full nodes][traits] | [Mixed arguments and missing close][traits] |
| `ApplyStatement`, `ApplyStatementSingular`, `ApplyStatementBlock` | [Ordered applications and argument spans][traits] | [Second singular trait or declaration inside block][traits] |

## Limits and differences

- [File versions and synthetic IDs](README.md): compare generated targets
  by resolved edges, not Java suffixes. Public Rust still rejects `2.1`.
- [Named-aggregate parity][java-aggregates]: Java normalizes maps to `key`
  first, so the shared fixture declares `key` first.
- `EnumShapeMembers` uses `1*` in the ABNF. Rust 2.0 accepts empty local enum
  bodies when mixins supply members.
- [Lexical provenance and locations](../assembly/README.md): Java reports
  `1.` at the number; Rust reports the dot. Rust spans are half-open UTF-8
  byte ranges. The parser accepts EOF after the last statement or comment
  even where the grammar spells a final newline.
- The [pinned Java loader](../assembly/README.md) reports a missing block
  newline and a missing third closing quote explicitly. Rust reports
  `expected a line break` at the next quoted token for the ordinary opener
  and `raw text block must start with a newline` at the raw opener. For a
  two-quote closer, Rust spans the unterminated block in both cases.
- [Nested nodes][node-parser] stop at 64 containers. [Truncation tests][lexer]
  check token progress and UTF-8 boundaries. [Wide structures][shapes]
  check 4,096 members through JSON and IDL and reject a late duplicate.
  [Recursive graphs][aggregates] check assembly of a 4,097-shape cycle
  with a terminating union alternative.
  These are size and correctness checks, not timing guarantees.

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
[lexer]: ../../../rusty-smithy-parser/src/lexer.rs
[lexical]: ../../tests/integration/lexical.rs
[literal]: ../../../rusty-smithy-parser/src/literal.rs
[mixins]: ../../tests/mixins.rs
[node-parser]: ../../../rusty-smithy-parser/src/parser/node.rs
[nodes]: ../../tests/integration/nodes.rs
[operations]: ../../tests/integration/operations.rs
[parser]: ../../../rusty-smithy-parser/src/parser.rs
[shapes]: ../../tests/integration/shapes.rs
[tagged]: ../../../rusty-smithy-parser/src/parser/tagged.rs
[traits]: ../../tests/integration/traits.rs
