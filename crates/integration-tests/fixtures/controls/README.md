# Compare file controls and operation suffixes

Run the Rust cases from this directory:

```sh
cargo test --locked -p integration-tests --test integration controls::
```

For Smithy Java [`4a9450b`](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/IdlModelLoader.java#L257-L320)
and explicit `"2.0"`, chain `Model.assembler().addUnparsedModel` calls for
`overrides.smithy` and `defaults.smithy` (filename and contents). Call
`assemble()` and list non-member shapes in `example.controls` by ID:

```text
structure example.controls#Message
  name: example.controls#Name
string example.controls#Name
```

Assemble `wrong-type.smithy` alone. Expect `Expected string, but found number.`
at 2:25 and the same value span in Rust. Try `$x: true` followed by
`$"\u0078": 1`. Both reject duplicate `x`; Java marks `1`, Rust the second key.

## Check generated names

Add `operation Read { input := {}, output := {} }` after each fixture's
headers and namespace in separate probes. The [operation fixtures](../operations)
check assembly. Rust uses Java's suffix text but retains shape ID nodes.

| Controls | Input | Output |
| --- | --- | --- |
| Overrides | `ReadRequest` | `ReadResponse` |
| Defaults | `ReadInput` | `ReadOutput` |
| Bare `String` and `Blob` | `ReadString` | `ReadBlob` |

## Probe version and validation differences

Rust applies the file version to all controls. Java reads them sequentially.
Rust parses unknown controls but ignores their contents during assembly
per the [control rule](https://smithy.io/2.0/spec/idl.html#control-section).

| Probe, in file order | Java | Rust |
| --- | --- | --- |
| `$operationInputSuffix: #re "Request"` then `$version: "2.1"` or `$version: "2"`, then `operation Read { input := {} }` | Rejects the early tag | Generates `ReadRequest` |
| `$y:01` | Reads `1`; warns on unknown control | Rejects leading zero |
| `$x:#re"ok"` then `$y:01` then `$version:"2.1"` | Rejects tag | Reports malformed number |
| `$unknown: [Missing]` | Warns on unknown control; `DANGER` for `Missing` | Ignores contents |
| `"2.0"` with `$operationInputSuffix: Missing` on line 2 | `DANGER SyntacticShapeIdTarget` at 2:24 | Assembles with literal suffix `Missing` |
| `"2.0"` with `-1. name`, `0. name` or `1.name` | Member-index version error | `expected member name` |

Rust reserves the version error for a valid
[`MemberIndex`](https://smithy.io/2.0/spec/idl.html#grammar-token-smithy-MemberIndex):
nonzero digit, optional further digits, dot, then space or tab. Both reject
`metadata a = #hex "01"` under `"2.0"` and produce `"AQ=="` under `"2"`
and `"2.1"`. Rust defaults to 2.0.
