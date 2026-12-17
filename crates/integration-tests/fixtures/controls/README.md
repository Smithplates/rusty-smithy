# Control comparison

Checked with Smithy Java [`4a9450b`](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/IdlModelLoader.java#L257-L320)
and explicit `"2.0"`. To reproduce, pass `overrides.smithy` and `defaults.smithy`
to `Model.assembler().addUnparsedModel` by filename and contents, then call
`assemble()`. Project non-member shapes in `example.controls` by ID:

```text
structure example.controls#Message
  name: example.controls#Name
string example.controls#Name
```

Assembling `wrong-type.smithy` alone reports `Expected string, but found number.`
at 2:25. Rust reports the same value span. With `$x: true` followed by
`$"\u0078": 1`, both reject duplicate `x`; Java points at `1`, Rust at the
second key.

In separate Java probes, `operation Read { input := {}, output := {} }`
after the fixture headers and namespace generated `ReadRequest` and
`ReadResponse` with overrides, `ReadInput` and `ReadOutput` without.
Bare suffixes `String` and `Blob` generated `ReadString` and `ReadBlob`.
Rust uses the same suffix text while retaining the shape ID nodes.
The [operation fixtures](../operations) exercise both forms through assembly.

Deliberate differences:

- Rust applies the file's version to the entire control section. For
  `$operationInputSuffix: #re "Request"` followed by `$version: "2.1"` or
  `$version: "2"`, `operation Read { input := {} }` generates `ReadRequest`.
  Java reads controls sequentially and rejects the tag before the version.
- Java reads `$y:01` as `1` and warns about the unknown control. Rust rejects
  the leading zero. In `$x:#re"ok"` followed by `$y:01` and `$version:"2.1"`,
  Rust reports the malformed number; Java rejects the earlier tag.
- Java warns on unknown controls and reports `DANGER` for `Missing` in
  `$unknown: [Missing]`. Rust follows the [control rule](https://smithy.io/2.0/spec/idl.html#control-section):
  parse the node but ignore its contents during assembly.
- With `"2.0"` and `$operationInputSuffix: Missing` on line 2, Java reports
  `DANGER SyntacticShapeIdTarget` at 2:24. Rust uses the source spelling
  `Missing` as the suffix and assembles successfully.
- Java rejects `metadata a = #hex "01"` under `"2.0"` but produces `"AQ=="`
  under `"2"` and `"2.1"`. Rust agrees and selects 2.0 for omitted versions.
- Under `"2.0"`, Java reports the member-index version gate for malformed
  prefixes such as `-1. name`, `0. name` and `1.name`. Rust reports
  `expected member name` and reserves the gate for the IDL
  [`MemberIndex`](https://smithy.io/2.0/spec/idl.html#grammar-token-smithy-MemberIndex)
  prefix: a nonzero digit, optional further digits, a dot, then space or tab.
