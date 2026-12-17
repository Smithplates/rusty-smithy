# Trait syntax comparison

Original Smithy 2.0 examples checked against
[Java `4a9450b`](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/IdlTraitParser.java).
Assemble each file separately with `Model.assembler().addUnparsedModel(name,
contents).assemble()`. Inspect `getValidationEvents()` and, for `annotations.smithy`,
project `getAllTraits()` on `example.traits` shapes with `Node.printJson(t.toNode())`.
No events; omitting namespace prefixes:

```text
Record       documentation "Café\n\n  details"
Record       deprecated    {}
Record       tags          ["top"]
Record$name  documentation "Label"
Record$name  required      {}
Record$name  length        {"min":1,"max":20}
Record$name  deprecated    {}
```

Rust tests the corresponding syntax before merging or inferring `{}`.
Java reports duplicate `min` at 4:17 in `duplicate.smithy`; Rust highlights
the same quoted key. `dangling.smithy` produces two Java
`Model.BadDocumentationComment` warnings at 5:5 and 8:1. Rust highlights
the groups at 5:5 and 7:1 rather than EOF.

With the same header, Java joins `/// first\n\n/// second\nstring A`
as `"first\nsecond"`. Rust follows [immediate placement](https://smithy.io/2.0/spec/idl.html#documentation-comment):
warn on `first`, attach `second`. For `string A /// inline\nstring B`,
Java warns; Rust preserves the raw inline token without treating it as documentation.

With `@trait document t` and `string A` declared, Java rejects
`@t(x:Ab:false) string S` at the second colon and accepts `@t(x:A b:false) string S`.
Rust follows the [TraitStructure ABNF](https://smithy.io/2.0/spec/idl.html#grammar-token-smithy-TraitStructure),
which permits adjacent pairs. After keyword and exponent precedence, Rust splits
an ID before an adjacent key only at a unique boundary in the final identifier.
`Abc:` needs an explicit separator because both `A bc:` and `Ab c:` are valid.

An empty string can also touch a quoted key. Rust prefers complete text
blocks. If the enclosing statement fails, Rust retries ambiguous delimiters
as empty strings, with a shared limit of 64 retries per statement. If
later syntax fails, Rust can revisit up to 64 earlier choices because
block contents may resemble complete statements.
This also applies to tagged strings. Java requires separation in this example:

```smithy
apply S @example#data(value:#re"""
next":"""
foo
""")
```

With a space after `#re""`, both read `{"value":"","\nnext":"foo\n"}`.

`NodeArray` allows adjacent values. Rust reads `[#re"""next"]` as two
strings, `""` and `"next"`. Pinned Java reports an unterminated block
unless the strings are separated. Both reject `[#re"""foo"""]` because
paired triple quotes require a newline after the opener. Rust also rejects
`[#re"""status="200" done"""]` rather than silently producing five values.
Separate adjacent values with whitespace to avoid delimiter ambiguity.

`TraitStatements = *(Trait [WS])` permits adjacency at a token boundary.
Rust and pinned Java consume the whole [trait ID](https://smithy.io/2.0/spec/model.html#shape-id-abnf):
`@tstring S` and `structure S { @ta: String }` fail at `S` and `:`.
Both accept the spaced forms and the delimited forms `@t()string S` and
`structure S { @t()a: String }`.
