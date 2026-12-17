# Smithy 2.0 declaration reconciliation

Generated `model.json` with [Java `4a9450b`](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/LoaderShapeMap.java).
With the compiled pin and model resources on `CP`, run here:

```sh
java -cp "$CP" ../assembly/Interchange.java first imported.smithy qualified.smithy types.smithy
java -cp "$CP" ../assembly/Interchange.java second types.smithy qualified.smithy imported.smithy
cmp first/model.json second/model.json
cmp first/model.json model.json
```

Both orders produced one `example#Record`, target `types#Text` and all four
root and member traits. Rust compares the full compact JSON in both orders.
Java reports `Model.IgnoredDuplicateDefinition` notes; Rust merges silently.

Additional `Model.assembler()` probes used `$version: "2.0"` and `namespace a`
on separate lines unless noted. `/` separates files.

| Input | Java | Rust |
| --- | --- | --- |
| `structure S { x: T }` with `use b#T` / same with `use c#T`, both strings defined | `Model` error, members differ | `IncompatibleShape` with both names |
| `structure S { x: X }` / `structure S { x: Y }`, both undefined | `Model` conflict | `IncompatibleShape` and both `UnknownTarget` errors |
| `operation O {}` / `operation O { errors: [Missing] }` | `Model` conflict | `IncompatibleShape` and `UnknownTarget` |
| Same unresolved member or error target spelled `X` / `a#X` | Equivalent duplicate note and `Target.UnresolvedShape` | `UnknownTarget` at each reference, no definition conflict |
| `structure S { z: String a: Integer }` / reversed members | `Model` error | Merge, first order |
| `map S { value: Integer key: String }` / reversed members | Merge | Merge, first order |
| `operation O { errors: [A B] }` / reversed errors | Merge, identical JSON in both orders | Merge, first error order |
| `@mixin operation M { errors: [A B] }` / reversed errors beside `operation O with [M] {}` | `M` and `O` followed the last declaration in `getErrorsSet()`; IDL and JSON wrote `[A B]` in both orders | Both follow the first declaration. As in Java, `O` introduces no errors. |
| Equivalent structure mixin `M` reverses its members beside a consumer | Structure `M` conflicts in both orders. | `M` and the consumer both keep the first effective order. |
| `operation S with [b#M] {}` / same with `errors: [b#E]`, where `M` supplies private `b#E` | Equivalent duplicate note and `PrivateAccess` in both orders | `PrivateInheritedOperationError` and `UnknownTarget`, no conflict in either order |
| Same pair with explicit private `b#Other` instead | `Model` conflict in both orders | Also `IncompatibleShape` in both orders |
| Private `b#E` inherited from `b#M` through `a#Bridge` into `b#S`, repeated with explicit `errors: [E]` | Equivalent duplicate note and `PrivateAccess` on `Bridge` only | `PrivateInheritedOperationError` on `Bridge` only; compare accepted and rejected IDs together without restoring rejected edges |
| `map M {key:String,value:String}` / same with `key:Integer` | Definition conflict | `InvalidMapKey` at `Integer` and `IncompatibleShape`, even past the graph budget |
| `map M {key:Key,value:String}` beside `string Key` in eight files / same map beside `integer Key` | `Key` conflict and equivalent `M` notes in both orders; integer-only control reports `Target` | `IncompatibleShape` on `Key`, and `InvalidMapKey` only in the integer-backed file, even past the graph budget |
| Smithy 2.1 `structure S {field: {Key: String}}` beside `string Key` / same beside `integer Key` | `Key` conflict and equivalent `S` note in both orders; integer-only control reports `Target` | Public AST assembly retains the reused map's key span and reports `InvalidMapKey` only in the integer-backed file, plus `IncompatibleShape` on `Key` |
| `structure S for R {$id}` in both files; only one `R` also defines property `id: Integer` beside identifier `id: String` | `R` conflict and equivalent `S` note in both orders; ambiguous-only control reports `ResourceIdentifier` and `ResourceOperationInputOutput` | `ConflictingElision` only at the ambiguous `$id`, and `IncompatibleShape` on `R` and `S` in both orders |
| Repeated `M` with key `Key` or `R` with identifier `Key`, beside `string Key` / `operation Key {}`; repeated `O` with input `Key`, beside `structure Key {}` / `string Key` | `Key` conflict and equivalent dependent shapes; invalid-only controls report `Target` | The invalid file alone gets `InvalidMemberTarget`, `InvalidRelationship`, or `InvalidOperationTarget`, respectively, in both orders |
| `A with [M] {$x}` beside `M.x: String` / `A with [M] {x: Integer}` beside `M.x: Integer` | `M` conflict in both orders; Java reports a member conflict and `A` conflict only with the string definition first. Both files are valid alone. | Both `M` and effective `A` conflict in both orders; neither file has an invalid override |
| Repeated `S` assigns `"x"` to `k: Key`, beside `string Key` / `structure Key {}` | `Key` conflict and equivalent `S` note in both orders; structure-only control reports `DefaultTrait` and `TraitTarget` | `InvalidDefaultTarget` on the structure-backed occurrence and `IncompatibleShape` on `Key` |
| Repeated member default `"x"` beside `string Key` / `integer Key`, or explicit `@default("x")` beside string / structure `Key` | `Key` conflict and equivalent `S` note in both orders; invalid-only controls report `DefaultTrait` and, for the structure, `TraitTarget` | `InvalidDefaultValue` at the integer-backed assignment, or `InvalidDefaultTarget` linked to the structure-backed annotation, in either order |
| Repeated `S$k` targets `Key`; only the `string Key` file applies `@default`, while the other file declares `integer Key` | `Key` conflict and equivalent `S` note in both orders; the string-only control accepts `"x"` and rejects `true` as `DefaultTrait` | Checks each application once against its own target kind in both orders |
| Only the `string Key` file applies `@default("x")` to repeated `S$k`; the other file declares `structure Key {}` or repeats `string Key` | The structure alternative yields only the `Key` conflict and an equivalent `S` note. The string alternative merges and retains the default. | Same in both orders: check a contested target kind only where the default is applied, and merge defaults across compatible definitions |
| Root `Key` or elided `S$k` applies `@default` in one file; `Key` differs in kind across files | Both orders report the `Key` conflict and, for elision, equivalent `M` and `S` notes. Annotated-only controls report `DefaultTrait` for invalid values and also `TraitTarget` for structure targets. | Checks the application against its own declaration or accepted elision target. Both orders retain the same default diagnostics as the annotated-only controls. |
| The string-backed occurrence of `S$k` applies `@default("x")` to `$k`; the structure-backed occurrence only inherits `k` | `Key` conflict and equivalent `M` and `S` notes in both orders | Only the `Key` conflict in both orders |
| Root `Key` or elided `S$k` applies `@default("B")` beside `enum Key { A }` or `A = "B"`; the other file declares `string Key` | The `Key` conflict stops merged default validation. The annotated-only control rejects `"B"` for inferred wire `"A"` and accepts explicit wire `"B"`. | Retains the annotated-only wire membership result in both orders, alongside the `Key` conflict |
| Repeated enum `Key` has members `A` or `A B`; one file defaults `Key` or `S$k` to `"B"` | Both orders conflict on `Key` and also on `S` for a member assignment. The annotated-only controls accept `"B"` only in the larger enum. | Both orders report the `Key` conflict and retain the annotated occurrence's default result |
| `enum Key with [Base] {}` inherits wire `"wire"` beside `string Key` | The repeats conflict in both orders. Annotated-only root and member controls accept `"wire"` and reject `"B"` as `DefaultTrait`. | Checks complete inherited wires and retains the annotated-only result in both orders |
| A compatible `Base` repeat supplies `A = "wire"` to a root or member default backed by contested `Key`, directly or through `Bridge` | The implicit and explicit `Base` definitions conflict on `smithy.synthetic#enum` in both orders, with or without `string Key`. With only the explicit `Base`, `"wire"` passes and `"A"` triggers `DefaultTrait`. | Inherits the merged wire in both orders: accepts `"wire"` and rejects `"A"` just as in the uncontested controls. Incompatible providers keep their own wires. |
| `intEnum Key` has a missing or duplicate wire, or `enum Key` has a duplicate wire, beside `string Key` | `Key` conflicts in both orders. Standalone malformed enums report `EnumShape`. | Retains `InvalidEnumValue` or `DuplicateEnumValue` and its earlier wire location in both orders. Checks merged wires as well. |
| `enum E { A B }` repeats as `enum E { A = "B" }`, or two repeats with `A B` assign `"wire"` to different members | Conflicting definitions in both orders; each file alone is valid | Incompatible member sets report only the definition conflict. Compatible repeats combine their wires and report the real duplicate with both assignment sites. |
| A unique enum uses the smaller of two incompatible `Base` declarations, directly or through `Bridge` | Both orders report only the `Base` conflict. The consumer with its own `Base` passes in isolation. | Same in both orders: validation uses the selected provider's effective wires |
| `E` inherits `"wire"` from `Base$A` and assigns it to `B`, beside a conflicting `E` | Both orders report the `E` conflict. The inherited duplicate is an `EnumShape` error without the competing declaration. | Retains the duplicate in both orders and links both wire assignments |
| Two `E { A B }` declarations assign `"wire"` to different members, beside incompatible `E { A }` | Java reports definition conflicts. A single declaration assigning both wires reports `EnumShape`. | Compatible repeats merge and report the duplicate even when the incompatible declaration comes first |
| `apply E$B @enumValue("A")` accompanies repeated `E { A }` / `E { A B }`, locally or in its own file | Both orders report the `E` conflict. The `A B` declaration and apply alone report `EnumShape` on `E$B`. | The apply resolves to the occurrence with `B` and preserves the duplicate alongside the definition conflict |
| A shared `apply E$A @enumValue("bar")` competes with a local `"foo"` wire in one enum repeat | Both orders report a wire trait conflict with the two application locations, and an `E` conflict | Shared applies merge into each group containing the member; both orders retain both wire application locations |
| `E` inherits inferred `A` through `Bridge` and assigns `"A"` to `B`, beside incompatible `E { A }` | Both orders report the definition conflict; the inherited duplicate is `EnumShape` without the competitor | Retains the duplicate and links to the original `Base$A` member name |
| `apply S$x @required` beside its direct or inherited `x`, with another `S` declaring only `y` | Both orders report only the `S` conflict, even if the apply moves beside `y`. The direct apply succeeds without the competitor. | Both orders resolve `x` in the co-located occurrence and report `UnknownApplyTarget` if only the other occurrence has `x` |
| `S$x` targets `String` in one file and `Integer` with a default `1` or `"wrong"` in another | Both orders report only the `S` conflict. Integer-only controls accept `1` and report `DefaultTrait` for `"wrong"`. | Both orders validate the default against `Integer` and retain the `S` conflict |
| `S$x` targets `E`; a separate file declares one occurrence of `E` and applies `@default("B")` to `S$x` | All six file orders report only the `E` conflict. Without the competing enum, `B` is accepted if present and otherwise triggers `DefaultTrait`. | All six orders use the application's enum wires and retain the `E` conflict |
| `S$x` targets `String` in one file and a unique `enum E { A }` with a default in another | Both orders report only the `S` conflict. The enum-backed control accepts `"A"` and reports `DefaultTrait` for `"bad"`. | Checks the unique enum's effective wires in both orders and retains the invalid default alongside the `S` conflict |
| External `apply S$x @default(...)` is co-located with integer, enum or structure `K`; `S$x` targets `K` and another file declares a different kind of `K` | All six file orders report only the `K` conflict for each input. Controls report `DefaultTrait` for invalid integer or enum values and `DefaultTrait` plus `TraitTarget` for structure `K`. | Selects the application's `K` before checking eligibility or value. Both kinds of failure retain the same locations as the controls. |
| A structure and a union named `S` both declare `x: String`; one applies `@default` to `S$x` | Both orders report only the `S` conflict. Controls report `DefaultTrait` for a boolean on the structure member and `TraitTarget` for the union member. | Checks the application on its own owner. An unannotated union does not produce a default error. |
| Separate `apply S$x @default(...)`; `S` is beside `integer K` or `enum K {A}`, with competing `string K` or `enum K {A B}` | All six orders report only the `K` conflict. Controls accept integer `1` and reject enum `"B"` as `DefaultTrait`. | Retains those control results in every order. |
| A competing string default on `K`, a missing member default against direct or inherited integer `K`, or an explicit `null` override | Definition conflicts stop merged default validation. Controls reject the missing member default and accept the matching integer and explicit `null`. | Uses the selected `K`'s root default; an unresolved inherited default does not create a member requirement. Java lowers unresolved syntactic IDs to strings after `SyntacticShapeIdTarget`, while Rust rejects the reference. |
| A structure with a nonempty inline list or map default competes with a structure targeting `String` | Only the structure conflict with both files; isolated inline controls report `DefaultTrait`. | Public AST assembly retains the invalid default's location alongside the conflict. |
| Two conflicting default applications on a union member beside a competing structure | Reports the trait and definition conflicts. | Also links both forbidden applications in source order. |
| `S$x` in one declaration and `S$y` in another, with an invalid default or a missing required default on `y` | Only the definition conflict; isolated `y` controls report `DefaultTrait`. | Checks `y` in either order and preserves its diagnostic locations. |
| A plain integer `K` beside `S$x` competes with an integer `K` that inherits a default; or two lists `K` with different member targets compete, one with `@default([])` | Reports `K` conflicts. Identical list targets share the default and the consumer then reports `DefaultTrait` if it omits its default. | Incompatible definitions keep their defaults separate; compatible definitions share them. |
| `S with [M]` repeats `M$x` with either a missing target or the correct target; one declaration assigns `"bad"` | Both orders report the override and definition conflicts. Only the accepted override with the bad default reports `DefaultTrait` in isolation. | Rejects the missing target and ignores its annotation. The accepted override retains its independent default check. |
| External `apply S$y @default(...)` when only one of two `S` declarations contains `y` | All six orders report only the definition conflict. In isolation, `1` passes and `true` reports `DefaultTrait`. | Finds the occurrence containing `y` and retains the control result in all six orders. |
| Compatible integer `K` and compatible `S` both repeat, only one `S$x` writes the required `1`, and a third file declares `string K` | The member assignment makes `S` conflict even without the competing string. | Shares the member default within the compatible integer group in all six orders. |
| External `apply S$x @default(1)` with `S$x: K` requiring `1` in one file and `S$x: String` in another | All six orders report the definition conflict. The integer control passes; the string control reports `DefaultTrait`. | Treats the application's owner as unresolved. Dependent value and missing-default errors are deferred, and competing applications still report `TraitConflict`. |
| `@mixin(localTraits: [default]) @default("bad") integer K` beside `string K` | Both orders report the definition conflict; the isolated mixin reports `DefaultTrait`. | Retains the isolated diagnostic and its application span in both orders, even when `@default` is collected during root preparation. |
| Co-located integer `K` requires a default for `S$x`; a second `S$x` uses string `K`; a third file declares string `K` and applies `"s"` | All six orders report `K` conflicts and equivalent `S` notes. The integer-only control reports `DefaultTrait`; the string control passes. | The application supplies only the string group. The integer member retains the missing-default diagnostic in every order. |
| An external root default on `K`, or a member default targeting `K` from a file without a `K` declaration, beside incompatible integer and string declarations | All six orders report only the `K` conflict. Isolated controls distinguish a missing required member default, an incompatible value, or a valid default. | Matches the conflict-only result when neither the application nor its owner anchors the target. |
| External `"s"` default matches the target of two incompatible string-backed `S$x` declarations but cannot apply to an integer-backed `S$x` that requires `1` | All 24 orders report the definition conflicts. The isolated integer member reports `DefaultTrait`; both string controls pass. | The application remains ambiguous between the string-backed owners only. Every order retains the integer member's missing-default diagnostic. |
| Integer `K` inherits `@default(1)` and competes with a string `K`; an external apply specifies `1`, `2`, or `null` | Reports the definition conflict in every order. Without the competitor or apply, `S$x` reports the inherited requirement. | Retains that requirement when the application repeats `1`; defers it when the application could change the inherited value. |
| A unique integer `K` inherits through the co-located occurrence of conflicting mixin `M` | Reports the `M` conflict in both orders and all six external-application orders. The isolated consumer reports the inherited requirement. | Retains the inherited requirement through `K` in either order, including when an ambiguous apply to `M` repeats `1`. Defers it for differing and `null` applications. |
| A consumer of repeated mixin `M` declares either integer or string `K`; only the integer-backed `M$x` supplies `1` | Compatible isolated controls pass. The mixed cases report `K` and `M` conflicts because Java includes the default assignment in the member definition. | Reports only the `K` conflict. The integer consumer inherits `1`, including through a string-backed intermediate mixin; the string consumer does not inherit it. |
| A member assignment or external apply on `M$x` supplies `1` without a local declaration of conflicting target `K` | The isolated integer models pass. All six assignment orders and 24 external-apply orders report only the `K` conflict. | Retains the default until the consumer selects the target group, including through an intermediate mixin. An unresolved value defers dependent validation; an apply anchored to the string group cannot satisfy the integer consumer. |
| Repeated `S with [M] {}` beside `M.x` / `M.X`; or same `M.x` in both files with a local `S.X` in one | Conflicting `M` and equivalent `S` note in the first pair; equivalent `M` and conflicting `S` in the second | Consumer `MemberCaseConflict` links the actual inherited member declarations, or the local `X` and its own inherited `x`, in both orders |
| Repeated `S with [M] {}` / `S with [M] {x: Integer, X: String}` where `M.x` targets `String` | Override conflict and conflicting `S` in both orders | The case conflict at `X` links to `M$x` in both orders because the `Integer` override was rejected |
| Repeated `Base.x: String`; `M with [Base]` restates `x: Missing` or `x: String` in one file, beside `S with [M] {X: String}` | The unresolved override conflicts with `Base$x` and splits `M`; the valid restatement merges `M`. Both orders report the `S` conflict. | The case conflict at `S$X` links to co-located `Base$x` after resolution rejects the override, or to `M$x` after the valid restatement |
| `S` elides the same private target through a resource and a mixin in one file and through just the mixin in another | Equivalent `S` note and one `PrivateAccess` | One `PrivateTarget` per `$x` in both orders |
| `@documentation("a") string S` / same with `"b"` | Conflicting trait | `TraitConflict` |
| `string Foo` / `string foo`, or `structure S { x: String X: String }` | `ShapeIdConflict` on each ID | One error linking both names |
| `string Foo` twice in one file | Note | `DuplicateShape` |
| `operation O { input := {} output := {} }` repeated | One operation and one marked structure per role | Same; compatible generated definitions merge traits |
| Repeated `O` with different targets for the same inline input member | `Model` conflict on `OInput` | `IncompatibleShape` on `OInput` |
| `operation O { input := {} }` / `structure OInput {}` | Note | `DuplicateShape` |
| Custom suffixes make the input and output of two declarations of `O` share a name | Merges the generated definitions; `Model` conflict on `O` | `DuplicateShape` on the generated ID |
| `string New` in `smithy.api` | Accepted | Accepted |
| `string String` in `smithy.protocols` | Accepted | Accepted |
| `enum E { X }` / `enum E { X = "y"` then newline and `}` | Conflicting definitions | Merge `enumValue` before inference, as with `@enumValue("y")` |

[Model merging](https://smithy.io/2.0/spec/model.html#merging-model-files)
compares the same members and targets, and treats traits as external applications.
Rust therefore ignores member order for comparison and treats enum assignments
as [trait applications](https://smithy.io/2.0/spec/idl.html#enum-shapes).
[Inline I/O](https://smithy.io/2.0/spec/idl.html#inline-input-output-shapes)
defines ordinary structures with generated names and role traits. Rust permits
cross-file repeats from the same operation and role. Same-file uniqueness,
other generated-name collisions and reserving built-in prelude names are
local assembly policies. Public and private built-in IDs retain their duplicate
diagnostics; rejected definitions cannot extend prelude visibility.

## Graph diagnostics

The Java pin can stop at a definition conflict. Rust checks every declaration's
local references and compatibility, even beyond the graph budget. A conflict
always rejects the model. Further graph errors are supplementary.

- A document claims every conflicting ID it declares, including first and
  identical declarations. An empty definition removes the previous edges.
  Select all claims of a document together or none of them.
- Retain stable context, such as a service above repeated operations, and
  merge traits across files. For each kind of a contested ID in a document,
  take all its declarations of that kind together. This prevents a unique
  resource or mixin from closing a cycle through an edge its file removed.
  If structure `A` mixes in `B` and another file declares union `A` alongside
  structure `B` mixing in `A`, both kinds are contested. Java reports cycles
  in both orders. Rust rejects the conflicting definitions without combining
  mutually exclusive edges.
  If a service reaches an omitted declaration, that pass cannot establish
  that a rename target is unreachable. For `S` renaming `O`'s input `Item`
  alongside an unrelated `P` / `P` with output `Item`, both orders report
  only the conflict on `P`, as does Java.
  A missing shape or list member also cannot prove a contextual name
  collision. With resource identifiers `b#Key` and `c#Key` both strings,
  `b#Key` declared alongside `string P` / `integer P`, Java and Rust report
  only the conflict on `b#P` in either order.
- When `@readonly operation O {input: I }` reads `R` with identifier `id`,
  `structure I with [M] {}` inherits `@required id: String` from `M`.
  Declaring `M` alongside `structure P {}` / `structure P {z: String}`
  produces only the `P` conflict in both orders on Java and Rust. A pass
  omitting `M` cannot prove a missing identifier or unused property.
  The pin also reports only `P` when the omitted declaration supplies a
  property target, a nested property structure or list element, an explicit
  identifier target, or `@readonly` through an operation mixin. Rust defers
  those binding checks until the required declarations are present.
  If the omitted declaration is an operation named `String`, a resource
  `read: String` must also defer unused-property checks rather than treat the
  binding as pointing to the prelude string. Java and Rust report only the
  conflict on `P` in both orders. This also holds for `string String` beside
  `string P` / `integer P` when parent and child resource identifiers use
  `String` and `example#String` in namespace `example`. Omitted local names
  still shadow the prelude throughout the reduced graph.
- With `@private @mixin structure Hide {}` beside one definition of `P`,
  `@input structure T with [Hide] {}` is private. Two cross-namespace inputs
  targeting `T` give Rust two `UnknownTarget` errors and the conflict on `P`.
  Java reports only the conflict. Neither order establishes reuse by omitting
  `Hide`.
  With `T {u: U}` and `U {x: String}` in an indexed service's input closure,
  Java reports only the `P` conflict in both orders. Without the conflict,
  Java follows the private input and adds `IndexedTrait` errors to `PrivateAccess`.
  Rust rejects that input edge. An independent output to `U` establishes
  `MissingIndex` on `U$x` in Rust even with the `P` conflict; Java's output-only
  control without the conflict also reports the missing index.
- In input order, pack documents with disjoint claims into one pass. Prefer
  uncovered documents next, then fill with compatible earlier files. Stop
  when all documents have participated or after eight passes. Disjoint
  changes share a pass instead of rescanning all services for each file.
- Use the ordinary assembly checks for mixin cycles, dedicated I/O, entity
  graphs, aggregate recursion and indexes on each selection. An `A`–`B` list
  cycle split across files that disagree on a third list `C` does not survive
  selection. Lists and maps share that layer, so a map value and a list member
  cannot close the cycle across excluded files. If a single alternative
  supplies both cycle edges, Rust reports recursion at `A` and `B`; the Java
  pin reports the definition conflicts in both cases and `ShapeRecursion`
  for the cyclic file alone.
  Structures and unions likewise share the required-member recursion layer.
  Java and Rust report only the `C` conflict if an `A`–`U` cycle is split
  across incompatible files. Both identify the non-terminating union when
  the cycle is assembled by itself.
  Resource-bound elisions use the selected resource for those graph checks.
  When only one alternative defines a read, the read does not borrow the
  other alternative's identifier type. Java and Rust report only the resource
  conflict in both orders. Indexed traversal stops at shapes
  whose omitted mixins leave relationship eligibility uncertain, and still
  checks shapes reached by independent eligible paths. A map key and its
  target declared in the same file are checked independently of selection.
  Other map-key checks that depend on a changing target kind use the
  selection containing the map occurrence. Never traverse a union of alternatives.
  Recursion also excludes edges whose visibility depends on an omitted
  mixin. Java reports only the unrelated definition conflict in this case;
  without the conflict, Java reports `PrivateAccess` and `ShapeRecursion`,
  while Rust reports the inaccessible reference.
  The budget and greedy ordering may omit downstream errors or change which
  source is reported. These passes do not try every combination.

## Effective definitions

The extended 2.0 fixture uses the [pinned protocol model](../protocol-index).
Run with the same classpath as above. Both comparisons also passed with the
protocol trait providers and `IndexedTraitValidator` from `../protocol-index/check.sh`.

```sh
java -cp "$CP" ../assembly/Interchange.java expanded bases.smithy inherited.smithy restated.smithy ../protocol-index/indexed.smithy
java -cp "$CP" ../assembly/Interchange.java reversed ../protocol-index/indexed.smithy restated.smithy inherited.smithy bases.smithy
cmp expanded/model.json extended.json
cmp reversed/model.json reversed.json
```

Java preserves the last service declaration's explicit `version` and
`operations` when present. The tests decode each Java JSON AST and compare
the complete expanded model. Both orders bind `Store` to `base#Read` and
`Item` with identifier `base#Key`. `Result$count` inherits its integer target
and has default and index `1`. Restating these properties is compatible.

Further probes on the same Java pin:

| Version | Repeated definitions | Java | Rust |
| --- | --- | --- | --- |
| 2.0 | Different resolved mixin IDs, same fields | Conflict | Conflict |
| 2.0 | `[M]` / `[M M]` | Merge | Merge |
| 2.0 | Reversed mixins | Merge for two empty parents, conflict for distinct inherited slots | Require the same first-use order because later parents override earlier ones |
| 2.0 | `S with [M] {}` / `S with [M] { X: String }` when `M` has `x: String` | `Model` conflict at the shape in either order, even without `@mixin` | `ShapeIdConflict` with both member spans for a valid mixin; `NotAMixin` without the marker. Both also report `IncompatibleShape`. |
| 2.0 | `structure S {}` / `structure S with [M] { $x }` with `@mixin structure M { x: String }` | `Model` conflict in both orders | `IncompatibleShape` in both orders; `$x` resolves using its own `with` clause |
| 2.0 | `structure S {}` / `structure S with [M] {}` with unmarked `structure M { x: String }` | `Model` conflict in both orders | `NotAMixin` at the `with` target and `IncompatibleShape` in both orders |
| 2.0 | Identical `structure S with [M] {}` with an unrelated mixin cycle | Cycle errors and an equivalent-duplicate note for `S` | `MixinCycle`; no `IncompatibleShape` for `S` |
| 2.0 | Repeat `@mixin structure A with [B] {}` while `@mixin structure B with [A] { x: String }` closes a cycle | Cycle errors at all three declarations | `MixinCycle` at the back edge; no `IncompatibleShape` in either order |
| 2.0 | Same cycle with `{$x}` in both declarations of `A` | Three cycle errors | `MixinCycle` and two `MissingElision` errors in either order |
| 2.0 | Repeat `S with [M N] {}` with `M.x: String` and `N.x: Integer`, or override `M.x` with `Integer` / `smithy.api#Integer` | Two member conflicts, no definition conflict | One `MixinConflict` in either order; changing one override to `Boolean` adds a second member conflict and a definition conflict on both implementations |
| 2.0 | `S with [M] { x: String }` / `S with [M] { x: Integer }`, with an unrelated mixin cycle | Cycle errors and a definition conflict for `S` | `MixinCycle` and `IncompatibleShape` in both orders |
| 2.0 | `S with [M] {}` / `S { X: String }` when `M` has `x: String` | `Model` conflict in both orders | `ShapeIdConflict` links the explicit and inherited names, plus `IncompatibleShape` |
| 2.0 | `S with [M] { x: Integer }` / `S with [N M] {}` where `M.x` is `String` and `N.x` is `Boolean` | Two member conflicts in both orders | Two `MixinConflict` diagnostics at the respective `with` targets, plus `IncompatibleShape` |
| 2.0 | `x: Integer = 1` / `@default(1) x: Integer` | Merge | Merge |
| 2.0 | `x: Integer = 1` / `x: Integer` | Conflict; annotation instead of assignment merges | Merge both spellings as `default` applications |
| 2.0 | Reordered service operations / changed resource `read` to `list` | Merge / conflict | Same |
| 2.0 | Empty service or resource / same shape with `operations: [Missing]` or `read: Missing` | `SyntacticShapeIdTarget` at `Missing` and a definition conflict in both orders | `UnknownTarget` at `Missing` and `IncompatibleShape` in both orders |
| 2.0 | Map with a `key`/`value` mixin and two local `key` members | Duplicate-member syntax error | Same for IDL; assembly also rejects the malformed public AST before mixin expansion can hide the duplicate |
| 2.0 | Empty service / service with `rename: {"a#Missing": "Alias"}` | Definition conflict in both orders | Also `InvalidRename` at the rename key |
| 2.0 | `resource R {}` / `resource R {resources: [C]}` with `C` containing `R` | Definition conflict in both orders | Also `ResourceCycle` at the containment reference |
| 2.0 | Empty operation / operation that targets another operation's dedicated `@input` | Definition conflict in both orders | Also `ReusedOperationIo` linking the two owners' references |
| 2.0 | Omitted / empty service `version`; distinct nonempty versions | Merge without a version; conflict | Conflict in both cases |
| 2.1 | `{String: [T]}` with `use b#T` / `{smithy.api#String: [b#T]}` | Shared synthetic map and list | Same graph |
| 2.1 | `[T]` with imports from different namespaces | Conflict | Conflict |
| 2.1 | `1. x: String` / `@smithy.protocols#idx(1) x: String` | Merge; `2` conflicts | Same |

The [inline](../inline) and [index](../indexes) cases parse the original
syntax. The nested collection case pairs explicit 2.1 with bare 2.

[Target elision](https://smithy.io/2.0/spec/idl.html#target-elision) uses the
declaring shape's resource and mixins before definitions are compared. The
[service specification](https://smithy.io/2.0/spec/service-types.html#service)
makes `version` optional and leaves its format open. Rust preserves explicit
empty versions in IDL and JSON AST. An empty version overrides an earlier
parent's version; omission leaves it intact. Repeated service mixins must
agree on this behavior. See the [entity probes](../entities/README.md).

## Bound member targets

Run [the protocol check](../protocol-index/README.md) to regenerate and
compare `bound.json` using the same Java pin. `bindings.smithy` defines the
indexed service, resource and mixin. `elided.smithy` (2.1) and `explicit.smithy`
(2.0) repeat `example#Request`. Both orders yield identical JSON:
`Request$id` targets `example.bound#Key` with `required` and index `1`.
Rust restores the shorthand index in the AST and compares the expanded model.

Additional 2.0 probes used `structure S for R {$id}` with an identifier `id`:

- Explicit `id: String` and elision agree for `R.id: String`. Two resources
  with that target also agree. Importing different `R` definitions with
  `id: String` versus `id: Key` gives Java `Model` and Rust `IncompatibleShape`.
- Explicit `id: Integer` and elision agree for `R.id: Integer` in both orders.
  Java reports `Target` and Rust reports `InvalidRelationship` at `R`'s
  identifier reference.
- With private `b#Key` and `c#Key`, eliding `id` from `b#R` versus `c#R`
  gives Java `Model` and Rust `IncompatibleShape` plus two `PrivateTarget`
  errors. Restating `b#Key` explicitly instead gives Java `PrivateAccess`
  and Rust `PrivateTarget` and `UnknownTarget` without a conflict. Both
  results hold in either order.
- With `b#M.id` targeting private `b#Key`, eliding and explicitly restating
  `id: b#Key` in two consumers with `[b#M]` agree in both orders. Java reports
  `PrivateAccess`; Rust reports the rejected target references.
- If `M.id` is `Integer` and the two bound resources supply `Key` and `String`,
  Java reports two member conflicts and a definition conflict. Rust reports
  two `ConflictingElision` errors and `IncompatibleShape` in both orders.
- `@required $id` and `@recommended id: String` produce Java `TraitConflict`
  and Rust `ConflictingTraits`, with both Rust application locations.
- Repeating `@trait structure note for R {@required $id}` as
  `structure note {id: String}` still requires `id`. Applying `@note` without
  that field gives Java `TraitValue` and Rust `InvalidTraitValue`.
