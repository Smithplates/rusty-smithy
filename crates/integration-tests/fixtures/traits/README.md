# Trait syntax comparison

For `@documentation("ok") string S` and `apply S @documentation(false)`,
pinned Java reports one `Model` error in either order. Rust also reports
the type error at `@documentation(false)`, even when the conflict prevents
that value from entering the model.

For `@mixin structure M {}` and
`apply M @mixin(localTraits:["smithy.api#documentation"])`, the same Java
pin reports one `Model` conflict in either order. Rust also reports that
`documentation` was not applied directly to `M`, including when another
entry in `localTraits` is unresolved.

With `@mixin(localTraits:[Missing])` on a structure member, Java `4a9450b`
reports `TraitTarget` and two findings for `Missing`. Rust reports placement
and resolution once each. Adding `"smithy.api#mixin"` to that list on a
root structure produces no missing-marker error in either implementation.
Both reject `[Missing]` as an enum or intEnum wire and as a string default
independently of the unresolved element. Rust also keeps a provable conflict
with a competing integer assignment; Java reports `EnumShape` and the
unresolved element.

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

Rust assembly checks trait schemas before resource bindings. For a bound
`id` member with `@resourceIdentifier(42)`, it reports the expected string
at the annotation. Interchange checks bindings first: `from_json_ast`,
`to_json_ast` and `to_idl` return `invalid resource field id` for that member.

Additional probes against
[NodeValidationVisitor](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/validation/NodeValidationVisitor.java)
with `$version: "2.0"` and `namespace example.weather`:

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

Rust follows the [aggregate rules](https://smithy.io/2.0/spec/aggregate-types.html),
[length units](https://smithy.io/2.0/spec/constraint-traits.html#length-trait)
and [integer bounds](https://smithy.io/2.0/spec/simple-types.html#long), plus
[member precedence](https://smithy.io/2.0/spec/model.html#scope-of-member-traits),
[trait node mappings](https://smithy.io/2.0/spec/model.html#trait-node-values)
and [value equality](https://smithy.io/2.0/spec/constraint-traits.html#value-equality).
Blob defaults retain Java-compatible warning behavior.

Both accept `@t(v:null)` for `@trait union t { v: Document }` and reject it
when `v` targets `String`. [Document](https://smithy.io/2.0/spec/simple-types.html#document)
includes null. Rust requires exactly one union alternative; Java also accepts
an empty object. Both reject null for a required structure member targeting
`Document`.

Both accept `@discriminated union U { a: V }` with `structure V {}` and
resolve the omitted discriminator to `__type`; Java emits an unstable-trait
warning. Both reject `@range(max:1)` on a float trait applied with `"Infinity"`
or `"NaN"`, a pattern mismatch, and repeated identical `@uniqueItems` or `@auth`
entries. Both accept `@pattern("^foo\\-bar$")` on `"foo-bar"` and reject
`length` or `range` without either bound. Java applies both member and target
patterns; Rust uses the member pattern when supplied and compiles each flagless
ECMAScript pattern once per validation pass.

Both reject malformed absolute `idRef` values and missing shapes when
`failWhenMissing` is true. Rust checks effective member precedence, absolute
root and member IDs, existence and selector membership. Existing references
must match even when missing references are allowed.

With `@trait @idRef(selector:"integer") string t`, pinned Java reports
`TraitValue` on `@t(String) string S` but accepts `@t("example.schema#Missing")`.
`@idRef(selector:"integer") @default("smithy.api#String") string T` produces
`DefaultTrait`. Rust diagnoses both through the same constraint check.
`@idRef(selector:"???")` produces Java `Model` at the selector string;
Rust reports the invalid selector once at `@idRef`, not at each application.

For `@mixin structure Base {}` and `structure Root with [Base] {}`, both
implementations accept `Root` under `@idRef(selector:"structure <-[mixin]- structure")`
as a trait value and as an absolute ID in a string default.
Like Java, `set` matches neither lists nor lists with `@uniqueItems`.

Both accept `2016-12-31T23:59:60Z` and the following second as distinct list
items. Both reject a leap second outside the final UTC minute in ordinary trait
values. Java accepts `2020-01-01T23:59:60Z` in both ordinary trait values and
defaults. Rust checks recorded UTC insertions for ordinary traits and tagged
literals per [RFC 3339 §5.7](https://www.rfc-editor.org/rfc/rfc3339#section-5.7).
Rust also rejects unrecorded leap seconds in defaults. Defaults require
uppercase `Z` and at most nine fractional digits.

Both reject negative lengths, reversed bounds, and fractional bounds on
integer shapes. Rust also rejects bounds outside the numeric target's range,
including resolved member targets, as required by the [range trait](https://smithy.io/2.0/spec/constraint-traits.html#range-trait).
Java accepts `@range(max:256)` on `Byte`, including a member targeting `Byte`,
and bounds that overflow `float`, `double` or `intEnum`. Java rejects quoted
arbitrary-precision bounds; Rust accepts them under the big-number node mapping.
With `@range(min:false,max:1)` and `@t("NaN")` on a `double` trait, or
`@length(min:false,max:1)` and `@t("wide")` on a `string` trait, Java reports
one model error on the definition. Rust reports the invalid `$.min` at the
constraint annotation and skips the dependent comparison.
With `@range(min:Missing,max:128)` on `byte` or `@length(min:Missing,max:-1)`
on `string`, pinned Java reports the unresolved ID and fails to construct the
trait from a string. Rust reports the unresolved ID and invalid maximum at
the definition, deferring comparisons at applications.

With `@range(min:2)` and `apply t @range(min:1)` on an integer trait,
pinned Java reports only the conflict in either order. Rust also checks
independent payload types, deferring comparisons against the disputed range.
Adding `apply t @range(min:2)` to the partial byte range above gives Java's
unresolved ID, construction error and conflict in both orders. Rust reports
the unresolved ID, conflict and byte overflow; `@t(1)` adds no minimum error.

For `@trait enum t { @enumValue("x") X }`, `apply t$X @enumValue("y")`
and `@t("y") string S`, Java and Rust report only the conflict in either
order. Rust still rejects `@t(false)`. With `@trait structure t { @required a: String }`,
`apply t$a @required(false)` and `@t string S`, Java reports only the
conflict. Rust also diagnoses the malformed marker in either order. Neither
reports a missing `a`.

With `@t("x")` on two shapes and `@trait @length(max:-1) string t`, pinned
Java instead reports `TraitValue` on both applications. Reversed length
bounds behave likewise. With `@t(1)` and `@range(min:2,max:1)` on `integer t`
or `@range(min:128)` on `byte t`, Java reports `TraitValue.Target.InvalidRange`
twice. Rust reports the invalid definition once to avoid cascading errors
(#38). Valid bounds still apply to each use, and node types are checked independently.

Both enforce legacy [`@enum`](https://smithy.io/2.0/spec/constraint-traits.html#enum-trait)
membership by wire value. In the merged list, wires and names must be unique,
and either every entry has a name or none does. Rust points at the application
contributing the duplicate or unnamed entry; Java reports `EnumTrait` on the
shape. Lowercase ASCII and leading underscores are valid; Java warns about
these names and all-unnamed lists. Rust rejects trailing newlines per the
ASCII name grammar; Java accepts them with a warning.
Rust uses the effective member definition in the schema pass; Java rejects
a member annotation with `TraitTarget` and checks the target's wire values.
With `@enum([{value:"x"}])` on `M$v` and
`apply M$v @enum([{value:"y",documentation:Missing}])`, Java also reports
`SyntacticShapeIdTarget`. Rust reports the unresolved ID and defers membership
against the partial list through mixins. An unresolved winning annotation still
masks earlier parents and target fallback. A complete override restores the check.

For `@trait union t with [Missing] { a: String }` and `@t(v:"y") string S`,
both report only the missing mixin. The same holds for a structure.
For `@length(max:1)` on a list trait, `@t(["x"]) string S` followed by
`apply S @t(["y"])` exceeds the limit. Java points at the first annotation;
Rust points at the application contributing the first excess item.
The same applies when some or all list applications fail to resolve: both count
`[Missing]`, `["a"]`, and `["b"]` as three items. Rust points at the `["a"]`
application when `[Missing]` comes first.
Both still check resolved siblings: `[Missing, 42]` fails both the maximum
and the string type check at index 1, including when the list is nested in
a structure. Rust leaves unresolved elements unvalidated and uses the first
application to order findings, even when the first excess is in a later apply.
Both skip the target's length check when a member has `@length(max:Missing)`.
Java also reports an error constructing the member constraint from a string;
Rust reports the unresolved ID without treating it as a string.

With `@trait structure t { a: String b: Integer }`, both report a conflict
between `@t(a:Missing,b:false)` and `apply S @t(a:"ok",b:1)` on `S`.
Rust also checks the type of `b` in either order. Both report conflicting
maxima for `@range(min:Missing,max:5)` and `@range(min:Missing,max:1)`;
Java also tries to construct a numeric minimum from a string. Both reject
the number in `@trait(conflicts:[Missing,42])` alongside the unresolved ID.
Rust checks settled paths without making the failed marker effective.

In either order, pinned Java reports a conflict for `@trait` and
`apply t @trait(false)` on `structure t {}`, or `@t("ok")` and
`apply S @t(false)` for `@trait string t`. For `@trait @length(max:1)
list t { member: String }` with `@t([Missing,42])` and `apply S @t(false)`,
Java also reports the unresolved ID. Rust checks both conflicting values
in all three cases, including the list maximum and the type at `$[1]`.

With `@mixin @range(min:1) integer M`, `@trait integer t with [M, Missing]`,
and `@t(-1) string S`, both report the missing mixin and skip the range
check. Java still reports only the missing mixin if `M` follows `Missing`
or `t` declares its own range. Rust checks the settled constraint in those cases.
An unresolved `@mixin(localTraits:[Missing])` on a second parent also defers
the range check in Rust, for roots and members. Pinned Java reports the
unresolved ID and an invalid `localTraits` entry.
If the marker instead excludes `range` and that direct annotation has an
unresolved bound, Rust still excludes it and enforces the earlier parent's
range. Java reports the unresolved ID and fails to construct `@range`.

For `@trait list t with [Missing] { member: String }` applied as `@t([null,42])`,
pinned Java reports only the missing mixin. Rust defers the null error and
reports the wrong type at index 1. Rust does the same for lists and maps with
unresolved `@sparse(Missing)`; Java reports the unresolved ID and fails to
construct `@sparse` from a string.

Both enforce range on `intEnum` trait nodes. For
`@range(min:1)` on a member targeting an `intEnum` with `@range(min:2)`,
Rust accepts the member value `1` when declared by the enum; Java rejects it.

[String enums](https://smithy.io/2.0/spec/simple-types.html#enum-is-a-specialization-of-string)
must satisfy wire membership and effective `length`, `pattern`, and `idRef`
value checks. Java accepts declared enum wire values that violate those checks.

Java accepts `0000-01-01T00:00:00Z`, `9999-12-31T23:59:59.9991Z`, and epoch
`253402300800` as trait timestamps. Rust enforces the inclusive
[timestamp range](https://smithy.io/2.0/spec/simple-types.html#timestamp)
from `0001-01-01T00:00:00Z` through `9999-12-31T23:59:59.999Z` in both
representations, without rounding. Rust accepts lowercase `z`
per [RFC 3339 §5.6](https://www.rfc-editor.org/rfc/rfc3339#section-5.6) and
treats it as `Z` for equality. Java rejects it. Trait timestamps still reject
numeric UTC offsets.

Constructed numeric trait nodes must follow the [IDL number grammar](https://smithy.io/2.0/spec/idl.html#grammar-token-smithy-Number).
Rust reports a conflict if an invalid spelling would otherwise coalesce with
a valid application. Java rejects textual `1e` before merging.
Java accepts `@t(01)` for an integer trait; Rust rejects the leading zero.
Both accept `-0`, padded exponents such as `-1.25E+0002`, and `"NaN"` as a
double trait value. A floating-point special value is a string node.
Rust renders literal diagnostic keys with bracket quoting: `$.a.b` descends
through two fields; `$["a.b"]` names one field.

[IDL object keys](https://smithy.io/2.0/spec/idl.html#node-values) must be
unique. Pinned Java rejects duplicate keys in textual shorthand and nested
trait objects with `Model` at the second key. Rust also rejects duplicates
when assembling a constructed syntax tree and relates the first key's span.
Equal values in separate applications can still coalesce.

The [pinned tagged-literal fixture](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/test/resources/software/amazon/smithy/model/loader/valid/2.1/tagged-literals.smithy)
uses `@pattern(#re "a\"b")`. Java accepts it with a `PatternTrait` warning.
Both models store the backslash and quote. Rust treats the escaped quote as
a literal quote only during matching, without a portability warning.
The [schema tests](../../tests/schema.rs) use the equivalent 2.0 quoted
pattern to exercise validation and interchange separately from tag decoding.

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
directed pairs and the later application linked to the earlier one. For
`conflicts: [a, b]` on `a` and `@a @b` on a target, both retain the self-pair
and the distinct pair. Java anchors the target; Rust uses the first sorted
pair with distinct sites and falls back to the self-pair when it stands alone.

For `@trait(conflicts: [enumValue]) structure custom {}` and
`enum E { @custom A }`, pinned Java reports `TraitConflict` at `A`.
Rust links `@custom` to `A`, including the original mixin member name
when the value is inferred on an inherited member.
With an incompatible `@mixin structure Bad {}` in the parent list, Java
(`4a9450b5`) reports only `Model`. Rust reports `MixinKind` and retains
the conflict for a local `A` or one supplied by a valid sibling mixin.
An unresolved assignment or possible inherited override blocks inference.
Java reports model errors for either ordering of a missing mixin and a valid
enum mixin. Rust retains the inferred conflict for `[Missing, Base]`, where
`Base` settles the value, and suppresses it for `[Base, Missing]`. Both let
a later mixin's inferred value override an earlier explicit value.
If a later mixin lacks the member, Rust keeps the conflict when its ancestor
was rejected for kind or privacy. An unresolved ancestor reached through
eligible mixins can still block inference. Java reports model errors for
the rejected-kind and unresolved-ancestor examples. Both retain the conflict
when the inaccessible ancestor has an unresolved `@mixin(localTraits: ...)`.
Java also reports model errors when an enum mixes in prelude `String`. Rust
keeps the invalid edge diagnostic and the settled conflict: a known prelude
shape cannot supply an enum member. An unknown `smithy.api` ID still leaves
the member uncertain, and a local enum mixin named `String` takes precedence.

With `@custom @values(["valid"]) string S` and `apply S @values([Missing])`,
Java reports the unresolved reference and a `TraitConflict` at `S`. Rust
reports the conflict at `@values(["valid"])`, linked to `@custom`, and checks
the combined list evidence once.

Both retain known conflicts when a syntactic ID in `conflicts` is missing
and report the missing reference. Rust omits pairs involving an application
rejected because the trait definition is a mixin; Java also reports the conflict.

With mixins `A { x: String }` and `B { x: Integer }`, `structure Child with
[A B] {}` followed by `apply Child$x { @required @recommended }` produces
only `Model` in pinned Java and only `MixinConflict` in Rust. With
`structure Child with [A] { x: Integer }`, Java still reports only `Model`;
Rust also checks the applied traits on the retained `String` member. Both
report the trait conflict with `structure Child with [A] {}`.

For an inline operation shape that inherits its own IO marker from a mixin,
Java reports only `Model` if the inherited marker is a string. Rust also
reports an invalid operation target if the opposite marker is present.
It retains the inline role as the site for a custom conflict with the
synthesized marker. Both report an unknown-member warning on the mixin
if the inherited marker is an object with an unknown field.
