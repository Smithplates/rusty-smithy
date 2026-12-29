# Trait syntax comparison

Start with the fixture for the stage that changed:

| Check | Inputs | Compare |
| --- | --- | --- |
| [Annotation syntax](#verify-annotations-and-comments) | `annotations.smithy`, `duplicate.smithy`, `dangling.smithy` | Trait nodes, duplicate keys and comment spans |
| [Trait values](#trait-values) | `schema.smithy`, `errors.smithy` | Merged lists, severity, node path and contributing application |
| [Declared conflicts](#declared-conflicts) | `conflicts.smithy` | Target IDs, directed pairs and application sites |

From the workspace root, run the [syntax and conflict tests](../../tests/integration/traits.rs)
and [schema tests](../../tests/schema.rs):

```sh
cargo test --locked -p integration-tests --test integration traits::
cargo test --locked -p integration-tests --test schema
```

For the original Smithy 2.0 comparisons, run Java from this directory
with JDK 25 and the [pinned Java classpath](../../../rusty-smithy-interpreter/prelude/README.md#verify-or-regenerate)
for [Java `4a9450b`](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/IdlTraitParser.java).
Assemble each file **separately**. The additional probes below record
differences from the pin, not a requirement to match every Java diagnostic.

## Verify annotations and comments

Use `Model.assembler().addUnparsedModel(name, contents).assemble()`.
Inspect `getValidationEvents()`. For `annotations.smithy`, project
`getAllTraits()` on `example.traits` shapes with `Node.printJson(t.toNode())`.
Expect no events and these values, omitting namespace prefixes:

```text
Record       documentation "Café\n\n  details"
Record       deprecated    {}
Record       tags          ["top"]
Record$name  documentation "Label"
Record$name  required      {}
Record$name  length        {"min":1,"max":20}
Record$name  deprecated    {}
```

Rust checks syntax **before** merging or inferring `{}`. Keep the same
header for the comment probes. Rust follows [immediate placement](https://smithy.io/2.0/spec/idl.html#documentation-comment).

| Input | Java | Rust |
| --- | --- | --- |
| `duplicate.smithy` | Duplicate `min` at 4:17 | Same quoted key |
| `dangling.smithy` | Two `Model.BadDocumentationComment` warnings, 5:5 and 8:1 | Groups at 5:5 and 7:1, not EOF |
| `/// first\n\n/// second\nstring A` | Joins as `"first\nsecond"` | Warns on `first`, attaches `second` |
| `string A /// inline\nstring B` | Warns | Keeps the raw inline token, not documentation |

### Check adjacent tokens

- **Key pairs.** Declare `@trait document t` and `string A`. Java rejects
  `@t(x:Ab:false) string S` at the second colon but accepts
  `@t(x:A b:false) string S`. The [TraitStructure ABNF](https://smithy.io/2.0/spec/idl.html#grammar-token-smithy-TraitStructure)
  permits adjacency. After keyword and exponent precedence, Rust splits
  only at a unique boundary in the final identifier. Separate `Abc:`
  explicitly: both `A bc:` and `Ab c:` work.
- **Trait IDs.** `TraitStatements = *(Trait [WS])` permits adjacent tokens,
  but both parsers consume the whole [trait ID](https://smithy.io/2.0/spec/model.html#shape-id-abnf).
  `@tstring S` fails at `S`; `structure S { @ta: String }` fails at `:`.
  Both accept spaced forms or delimiters: `@t()string S` and
  `structure S { @t()a: String }`.
- **Object keys.** [IDL object keys](https://smithy.io/2.0/spec/idl.html#node-values)
  must be unique. Java reports `Model` at the second key in shorthand
  and nested trait objects. Rust also rejects duplicates in constructed
  syntax trees and links the first key's span. Equal values in separate
  applications can still coalesce.

### Distinguish empty strings from text blocks

An empty string may touch a quoted key, including after a tag. Try this
case without a separator, then add a space after `#re""`:

```smithy
apply S @example#data(value:#re"""
next":"""
foo
""")
```

Java requires separation here. With the space, both read
`{"value":"","\nnext":"foo\n"}`. Rust prefers complete text blocks.
If the statement fails, Rust retries ambiguous delimiters as empty strings
with a shared limit of 64 retries per statement. Later syntax failures can
reopen up to 64 earlier choices because block contents can resemble statements.

`NodeArray` also allows adjacency. Use whitespace to disambiguate:

- `[#re"""next"]`: Rust reads `""` and `"next"`. Java reports an unterminated
  block unless separated.
- `[#re"""foo"""]`: both reject paired triple quotes without a newline
  after the opener.
- `[#re"""status="200" done"""]`: Rust rejects this rather than producing
  five values.

## Trait values

Run the schema probe here:

```sh
java Schema.java schema.smithy errors.smithy
```

Recorded output (Smithy 2.0, Java `4a9450b`, JDK 25):

```text
schema.smithy: ok
errors.smithy: broken
ERROR TraitValue example.schema#Empty
ERROR TraitValue example.schema#Missing
ERROR TraitValue.UnknownMember.example.schema#Choice.other example.schema#Unknown
WARNING TraitValue.UnknownMember.example.schema#note.extra example.schema#Warning
```

`schema.smithy` meets `@length(min: 2)` only after merging both lists.
In `errors.smithy`, check omitted `@externalDocumentation` (zero entries),
the missing required field and the unknown fields. The unknown union
member is an error; the extra structure field is a warning.

For Rust, check the application span and node path, including the contributing
`apply` for merged elements. `$.a.b` descends two fields; `$["a.b"]` names
one literal key. For a bound `id` with `@resourceIdentifier(42)`, assembly
checks schemas first and expects a string at the annotation. Interchange
checks bindings first: `from_json_ast`, `to_json_ast` and `to_idl` return
`invalid resource field id`. The [protocol index pass](../protocol-index)
owns `idx` type and range diagnostics.

For a mismatch, compare the [node mapping](#compare-node-values),
[patterns](#check-patterns), [references](#check-idref-selectors),
[timestamps](#check-timestamps), [numeric bounds](#check-numbers-and-bounds)
or [enum wires](#check-enum-membership). If an input is incomplete or
disputed, [isolate the independent checks](#isolate-independent-diagnostics).

### Compare node values

Use `$version: "2.0"` and `namespace example.weather` for these
[NodeValidationVisitor](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/validation/NodeValidationVisitor.java)
probes.

| Definition and application on `string S` | Java | Rust |
| --- | --- | --- |
| `@trait @sparse list t { member: String }` / `@t([null])` | Expected string | Accept sparse null |
| `@trait structure t { v: U }` with `union U { a: String }` / `@t(v: {})` | Accept | Require exactly one alternative |
| `@trait @length(max:1) string t` / `@t("🌷")` | Length 2 | Count one Unicode code point |
| `@trait long t` / `@t(9223372036854775808)` | Accept | Reject signed 64-bit overflow |
| `@range(min:1) integer N`, `@trait structure t { @range(min:0) v: N }` / `@t(v:0)` | Reject target range | Member range replaces target range |
| `@trait bigInteger i` / `@i("9223372036854775808")`; `@trait bigDecimal d` / `@d("1.234567890123456789")` | Reject strings | Accept and compare exact numbers |
| `@trait @length(max:1) blob t` / `@t("AA==")` | Length 4 | One decoded byte |
| `@trait blob t` / `@t("not base64!")` | Accept | Reject invalid encoding |
| `@trait @uniqueItems list t { member: Blob }` / `@t(["AA==", "AB"])` | Accept | Same decoded byte |
| `@trait @uniqueItems list t { member: Timestamp }` / `@t([-0.5, "1969-12-31T23:59:59.500Z"])` | Accept | Same instant |
| `@trait @uniqueItems list t { member: Timestamp }` / `@t(["2020-01-01T00:00:00.1234567891Z", "2020-01-01T00:00:00.1234567892Z"])` | Reject fractional precision | Accept distinct instants |
| `@trait @pattern("^.$") string t` / `@t("🌷")` | Match one code point | Flagless ECMAScript needs two UTF-16 code units |

Check Rust against the [aggregate rules](https://smithy.io/2.0/spec/aggregate-types.html),
[length units](https://smithy.io/2.0/spec/constraint-traits.html#length-trait),
[integer bounds](https://smithy.io/2.0/spec/simple-types.html#long),
[member precedence](https://smithy.io/2.0/spec/model.html#scope-of-member-traits),
[trait node mappings](https://smithy.io/2.0/spec/model.html#trait-node-values)
and [value equality](https://smithy.io/2.0/spec/constraint-traits.html#value-equality).
Blob defaults retain Java-compatible warnings.

- **Null:** both accept `@t(v:null)` for `@trait union t { v: Document }`
  because [Document](https://smithy.io/2.0/spec/simple-types.html#document)
  includes null. Both reject it when `v` targets `String` and reject null for a required
  structure member targeting `Document`. Only Java accepts an empty union object.
- **Discriminator:** both accept `@discriminated union U { a: V }` with
  `structure V {}` and infer `__type`. Java warns about the unstable trait.
- **Duplicates:** both reject identical repeated `@uniqueItems` or `@auth` entries.

### Check patterns

Both reject mismatches and accept `@pattern("^foo\\-bar$")` on `"foo-bar"`.
Java applies member and target patterns. Rust prefers the member pattern
and compiles each flagless ECMAScript pattern once per validation pass.

Use the [pinned tagged-literal fixture](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/test/resources/software/amazon/smithy/model/loader/valid/2.1/tagged-literals.smithy)
for `@pattern(#re "a\"b")`. Both models store the backslash and quote.
Java accepts it with a `PatternTrait` warning. Rust interprets the escaped
quote literally only during matching, without a portability warning.
The schema tests use the equivalent 2.0 quoted pattern to check validation
and interchange separately from tag decoding.

### Check idRef selectors

Both reject malformed absolute `idRef` values and missing shapes when
`failWhenMissing` is true. In Rust check member precedence, absolute root
and member IDs, existence and selector membership. Existing references
must match even if missing references are allowed.

- With `@trait @idRef(selector:"integer") string t`, Java reports `TraitValue`
  on `@t(String) string S` but accepts `@t("example.schema#Missing")`.
  `@idRef(selector:"integer") @default("smithy.api#String") string T` gives
  `DefaultTrait`. Rust uses one constraint check for both failures.
- `@idRef(selector:"???")`: Java reports `Model` at the selector string.
  Rust reports once at `@idRef`, not per application.
- Declare `@mixin structure Base {}` and `structure Root with [Base] {}`.
  Both accept `Root` under `@idRef(selector:"structure <-[mixin]- structure")`
  as a trait value and as an absolute ID in a string default. In both,
  `set` matches neither ordinary lists nor lists with `@uniqueItems`.

### Check timestamps

- **Range:** Java accepts `0000-01-01T00:00:00Z`,
  `9999-12-31T23:59:59.9991Z` and epoch `253402300800`. Rust enforces the
  inclusive [timestamp range](https://smithy.io/2.0/spec/simple-types.html#timestamp)
  `0001-01-01T00:00:00Z` through `9999-12-31T23:59:59.999Z` in either
  representation without rounding.
- **Zone:** Rust accepts lowercase `z` per [RFC 3339 §5.6](https://www.rfc-editor.org/rfc/rfc3339#section-5.6)
  and treats it as `Z` for equality. Java rejects it. Trait timestamps
  still reject numeric UTC offsets.
- **Leap seconds:** both distinguish `2016-12-31T23:59:60Z` from the next
  second in a list and reject leap seconds outside the final UTC minute
  in ordinary trait values. Java accepts `2020-01-01T23:59:60Z` in ordinary
  values and defaults. Rust checks recorded UTC insertions for ordinary
  traits and tagged literals per [RFC 3339 §5.7](https://www.rfc-editor.org/rfc/rfc3339#section-5.7).
  Rust defaults also reject unrecorded insertions and require uppercase
  `Z` and at most nine fractional digits.

### Check numbers and bounds

Check constructed nodes against the [IDL number grammar](https://smithy.io/2.0/spec/idl.html#grammar-token-smithy-Number).
Rust reports a conflict if invalid spelling would coalesce with a valid
application. Java rejects textual `1e` before merging but accepts `@t(01)`
for an integer trait. Rust rejects the leading zero. Both accept `-0`,
padded exponents such as `-1.25E+0002` and `"NaN"` as a double trait value.
Floating-point special values are string nodes.

- Both reject `length` or `range` without either bound, negative lengths,
  reversed bounds and fractional bounds on integer shapes. Both reject
  `"Infinity"` or `"NaN"` on a float trait with `@range(max:1)`.
- Check the [range trait](https://smithy.io/2.0/spec/constraint-traits.html#range-trait)
  against the numeric target, including resolved member targets. Java
  accepts `@range(max:256)` on `Byte` or a member targeting `Byte`, and
  bounds overflowing `float`, `double` or `intEnum`. Rust rejects them.
  Java rejects quoted arbitrary-precision bounds; Rust accepts them under
  the big-number node mapping.

### Check enum membership

- Both enforce `intEnum` range. Put `@range(min:1)` on a member targeting
  an `intEnum` with `@range(min:2)`. Rust accepts `1` if the enum declares
  it; Java rejects it.
- [String enums](https://smithy.io/2.0/spec/simple-types.html#enum-is-a-specialization-of-string)
  must satisfy wire membership and effective `length`, `pattern` and `idRef`.
  Java accepts declared wires that violate those constraints.
- For legacy [`@enum`](https://smithy.io/2.0/spec/constraint-traits.html#enum-trait),
  both check wire membership. In the merged list require unique wires and
  names, with all entries named or none. Rust points to the application
  contributing the duplicate or unnamed entry. Java reports `EnumTrait`
  on the shape. Lowercase ASCII and leading underscores are valid; Java
  warns on those names and all-unnamed lists. Rust rejects trailing newlines
  under the ASCII name grammar; Java accepts them with a warning.

For member `@enum`, Java reports `TraitTarget` and checks the target's
wires. Rust uses the effective member definition. Try `@enum([{value:"x"}])`
on `M$v` with `apply M$v @enum([{value:"y",documentation:Missing}])`.
Java adds `SyntacticShapeIdTarget`. Rust reports the unresolved ID and
defers membership through mixins. The winning incomplete annotation still
masks earlier parents and target fallback. A complete override restores validation.

## Isolate independent diagnostics

Separate checks that need a disputed value from those that can still
run. Compare [constraint definitions](#count-constraint-errors),
[merged elements](#locate-merged-list-errors), [conflicting applications](#reverse-the-application-order)
and [inherited values](#vary-the-mixin-order).

### Count constraint errors

Use two applications to distinguish definition errors from per-use errors
(#38). Rust reports an invalid definition once, checks node types
independently and applies valid bounds at every use.

| Probe | Java | Rust |
| --- | --- | --- |
| `@t("x")` on two shapes with `@trait @length(max:-1) string t` or reversed length bounds | `TraitValue` on both uses | One definition error |
| Two uses of `@t(1)` with `@range(min:2,max:1)` on `integer t` or `@range(min:128)` on `byte t` | `TraitValue.Target.InvalidRange` twice | One definition error |
| `@range(min:false,max:1)` and `@t("NaN")` on `double`, or `@length(min:false,max:1)` and `@t("wide")` on `string` | One model error on the definition | Invalid `$.min` at the annotation; skip dependent comparison |
| `@range(min:Missing,max:128)` on `byte` or `@length(min:Missing,max:-1)` on `string` | Unresolved ID; fails to construct trait from a string | Unresolved ID and invalid maximum at definition; defer comparisons at uses |
| Add `apply t @range(min:2)` to that partial byte range, either order | Unresolved ID, construction error and conflict | Unresolved ID, conflict and byte overflow; `@t(1)` adds no minimum error |
| `@range(min:2)` and `apply t @range(min:1)` on an integer trait, either order | Only the conflict | Also check independent payload types; defer disputed comparisons |

### Locate merged list errors

1. With `@length(max:1)` on a list trait, follow `@t(["x"]) string S`
   with `apply S @t(["y"])`. Java points to the first annotation. Rust
   points to the first excess item's application but orders findings by
   the first application.
2. Repeat with some or all applications unresolved. Both count `[Missing]`,
   `["a"]` and `["b"]` as three items. With `[Missing]` first, Rust points
   to `["a"]`. Rust skips unresolved elements but both check resolved siblings:
   `[Missing, 42]` fails the maximum and the string check at index 1,
   even in a nested structure.
3. Put `@length(max:Missing)` on a member. Both skip the target length
   check. Java also fails to construct the member constraint from a string.
   Rust reports the unresolved ID without treating it as a string.

### Reverse the application order

| Probe | Java | Rust |
| --- | --- | --- |
| `@documentation("ok") string S` and `apply S @documentation(false)` | One `Model` error either way | Also type error at `@documentation(false)`, even if excluded from the model |
| `@mixin structure M {}` and `apply M @mixin(localTraits:["smithy.api#documentation"])` | One `Model` conflict either way | Also reports `documentation` not applied directly to `M`, even with another unresolved `localTraits` entry |
| `@trait enum t { @enumValue("x") X }`, `apply t$X @enumValue("y")` and `@t("y") string S` | Only the conflict either way | Same; still rejects `@t(false)` |
| `@trait structure t { @required a: String }`, `apply t$a @required(false)` and `@t string S` | Only the conflict | Also diagnoses malformed marker either way. Neither reports a missing `a`. |
| `@trait structure t { a: String b: Integer }`, `@t(a:Missing,b:false)` and `apply S @t(a:"ok",b:1)` on `S` | Conflict | Also checks `b`'s type either way |
| `@trait` and `apply t @trait(false)` on `structure t {}`, or `@t("ok")` and `apply S @t(false)` for `@trait string t` | Conflict either way | Checks both conflicting values |
| `@trait @length(max:1) list t { member: String }`, `@t([Missing,42])` and `apply S @t(false)` | Conflict and unresolved ID either way | Checks both values, including list maximum and type at `$[1]` |

Check these partial values separately:

- Both report conflicting maxima for `@range(min:Missing,max:5)` and
  `@range(min:Missing,max:1)`. Java also tries to build a numeric minimum
  from a string. Both reject the number in `@trait(conflicts:[Missing,42])`
  alongside the unresolved ID. Rust checks known paths without activating
  the failed marker.
- For `@mixin(localTraits:[Missing])` on a structure member, Java reports
  `TraitTarget` and two findings for `Missing`. Rust reports placement and
  resolution once each. Add `"smithy.api#mixin"` to that list on a root
  structure: neither reports a missing marker.
- Both reject `[Missing]` as an enum or intEnum wire or a string default
  independently of the unresolved element. With a competing integer
  assignment Rust keeps a provable conflict; Java reports `EnumShape`
  and the unresolved element.

### Vary the mixin order

- **Unknown members:** `@trait union t with [Missing] { a: String }` and
  `@t(v:"y") string S` give only the missing mixin in both implementations.
  Repeat with a structure for the same result.
- **Range:** with `@mixin @range(min:1) integer M`,
  `@trait integer t with [M, Missing]` and `@t(-1) string S`, both report
  the missing mixin and skip range validation. Move `M` after `Missing`
  or give `t` its own range. Java still reports only the missing mixin;
  Rust checks the now-known constraint.
- **Local traits:** unresolved `@mixin(localTraits:[Missing])` on a second
  parent defers Rust range checks for roots and members. Java reports the
  unresolved ID and invalid `localTraits` entry. Exclude `range` instead
  and give the direct annotation an unresolved bound. Rust still excludes
  it and checks the earlier parent's range. Java reports the unresolved ID
  and fails to construct `@range`.
- **Sparsity:** apply `@trait list t with [Missing] { member: String }`
  as `@t([null,42])`. Java reports only the missing mixin. Rust defers the
  null error but reports the wrong type at index 1. For lists and maps with
  unresolved `@sparse(Missing)`, Rust does the same; Java reports the
  unresolved ID and fails to construct `@sparse` from a string.

### Trace inherited applications

Use the [same probe header](#compare-node-values). Declare
`@mixin structure Fields { @required label: String }` and
`@trait structure note with [Fields] {}`.

- `@note service Api { version: "1" }` lacks `label`, even after moving
  `@trait` to `Fields`. `@note(label: "hi")` passes.
- Put `@required $label` on `note`. Whether `label: String` comes from
  `Fields` or an identifier on `resource R` bound by `for R`, both report
  `TraitValue` on `Api` for the missing value.
- With `@trait string note`, `@note(1) @mixin service Base {}` and
  `service Api with [Base] { version: "1" }`, Java reports the same invalid
  value at the same position on both services. Rust reports it once on `Base`.

## Declared conflicts

Run the diagnostic probe here with the same Java pin:

```sh
java ../assembly/Diagnostics.java conflicts.smithy
```

Expect `ERROR TraitConflict` at 13:16, 16:23 and 19:28. Java anchors the
target. Rust emits one finding per target in absolute ID order, sorts
directed pairs and links the later application to the earlier one.
With `conflicts: [a, b]` on `a` and `@a @b` on a target, both keep the
self-pair and the distinct pair. Rust uses the first sorted pair with
distinct sites, falling back to the self-pair only when it stands alone.

### Determine whether enumValue can be inferred

Use `@trait(conflicts: [enumValue]) structure custom {}` and
`enum E { @custom A }`. Java reports `TraitConflict` at `A`. Rust links
`@custom` to `A`, using the original mixin member name for inherited
inference. An unresolved assignment or possible inherited override blocks
inference. Both let a later inferred value override an earlier explicit one.

| Change | Java `4a9450b5` | Rust |
| --- | --- | --- |
| Add incompatible `@mixin structure Bad {}` as a parent | Only `Model` | `MixinKind` and conflict for local `A` or `A` from a valid sibling |
| Reverse missing and valid enum parents | Model errors both ways | Keep conflict for `[Missing, Base]` because `Base` settles the value; suppress for `[Base, Missing]` |
| Later mixin lacks the member | Model errors for rejected-kind and unresolved-ancestor cases | Keep conflict for ancestor rejected by kind or privacy. An unresolved ancestor through eligible mixins can block inference. |
| Inaccessible ancestor with unresolved `@mixin(localTraits: ...)` | Keep conflict | Keep conflict |
| Mix in prelude `String` | Model errors | Invalid edge and conflict: a known prelude shape cannot supply an enum member. Unknown `smithy.api` IDs leave uncertainty; a local enum mixin called `String` wins. |

### Check surviving conflict sites

- **Partial list:** for `@custom @values(["valid"]) string S` and
  `apply S @values([Missing])`, Java reports the unresolved reference and
  `TraitConflict` at `S`. Rust links `@values(["valid"])` to `@custom`
  and checks the combined list evidence once.
- **Missing conflict ID:** both retain known conflicts and report a missing
  syntactic ID in `conflicts`. Rust omits pairs involving an application
  rejected because its trait definition is a mixin; Java also reports the conflict.
- **Disputed member:** use mixins `A { x: String }` and `B { x: Integer }`.
  Follow `structure Child with [A B] {}` with `apply Child$x { @required @recommended }`.
  Java reports only `Model`, Rust only `MixinConflict`. Change the child to
  `structure Child with [A] { x: Integer }`. Java still reports only `Model`;
  Rust also checks the applied traits on the retained `String` member.
  With `structure Child with [A] {}`, both report the trait conflict.
- **Inline I/O:** inherit the inline shape's own marker from a mixin.
  For a string marker Java reports only `Model`. Rust also reports an
  invalid operation target if the opposite marker is present and uses
  the inline role for a custom conflict with the synthesized marker.
  For an object marker with an unknown field, both warn on the mixin.
