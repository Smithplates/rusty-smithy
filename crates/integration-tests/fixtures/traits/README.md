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

## Trait values

Run `java Schema.java schema.smithy errors.smithy` here with the
[pinned Java classpath](../../../rusty-smithy-interpreter/prelude/README.md#verify-or-regenerate).
Smithy 2.0, Java `4a9450b`, JDK 25:

```text
schema.smithy: ok
errors.smithy: broken
ERROR TraitValue example.schema#Empty
ERROR TraitValue example.schema#Missing
ERROR TraitValue.UnknownMember.example.schema#Choice.other example.schema#Unknown
WARNING TraitValue.UnknownMember.example.schema#note.extra example.schema#Warning
```

`schema.smithy` satisfies `@length(min: 2)` only after merging both lists.
`errors.smithy` checks omitted `@externalDocumentation` (zero entries),
a missing required field and unknown fields. Rust reports the application
span and a node path, including the contributing `apply` for merged elements.

Additional probes against
[NodeValidationVisitor](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/validation/NodeValidationVisitor.java)
with `$version: "2.0"` and `namespace example.weather`:

| Definition and application on `string S` | Java | Rust |
| --- | --- | --- |
| `@trait @sparse list t { member: String }` / `@t([null])` | Expected string | Accept sparse null |
| `@trait structure t { v: U }` with `union U { a: String }` / `@t(v: {})` | Accept | Require exactly one alternative |
| `@trait @length(max:1) string t` / `@t("🌷")` | Length 2 | Count one Unicode code point |
| `@trait long t` / `@t(9223372036854775808)` | Accept | Reject signed 64-bit overflow |

Rust follows the [aggregate rules](https://smithy.io/2.0/spec/aggregate-types.html),
[length units](https://smithy.io/2.0/spec/constraint-traits.html#length-trait)
and [integer bounds](https://smithy.io/2.0/spec/simple-types.html#long).

With the same probe header, `@mixin structure Fields { @required label: String }`,
`@trait structure note with [Fields] {}` and `@note service Api { version: "1" }`
produce a missing `label` error. Moving `@trait` to `Fields` gives the same
result. `@note(label: "hi")` passes.

With `@required $label` on `note`, Java also rejects the missing value
when `label: String` comes from a `Fields` mixin or an identifier on
`resource R` bound by `for R`. Both report `TraitValue` on `Api`.

For `@trait string note`, `@note(1) @mixin service Base {}` and
`service Api with [Base] { version: "1" }`, Java reports the same invalid
value at the same position on both services. Rust reports the application
once on `Base`. The [protocol index pass](../protocol-index) owns `idx`
type and range diagnostics.

## Declared conflicts

`../assembly/Diagnostics.java conflicts.smithy` against the same pin reports
`ERROR TraitConflict` at 13:16, 16:23 and 19:28. Java anchors the target.
Rust reports one finding per target in absolute ID order, with sorted
directed pairs and the later application linked to the earlier one.
