# Trait selectors (Smithy 2.0)

Compared with [Java 4a9450b](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model)
using its compiled classes and model resources on `CP`. From this directory:

```sh
java -cp "$CP" ../assembly/Interchange.java valid valid.smithy
cmp valid/model.json model.json
java -cp "$CP" ../assembly/Interchange.java bound bound.smithy restated.smithy
java -cp "$CP" ../assembly/Interchange.java reverse restated.smithy bound.smithy
cmp bound/model.json bound.json
cmp reverse/model.json bound.json
java -cp "$CP" ../assembly/Interchange.java invalid invalid.smithy
```

Java accepted `valid.smithy` and generated `model.json`. The final command
fails with one `TraitTarget` error at `invalid.smithy:12:18`
for `example.selectors#key` on `example.selectors#Reply$name`. Rust reports
the full `@key` span. Changing the operation edge from input to output
removes the member from the selector result.

Both orders of `bound.smithy` and `restated.smithy` produced `bound.json`.
The resource and mixin supply the same target for `$id`; the explicit
declaration contributes `@required`. Java serializes the merged applications
as an `apply` on `Request$id`. Rust compares the expanded models.

The [selector subset](https://smithy.io/2.0/spec/selectors.html) covers the
generated prelude constraints, shape categories, all selector functions,
forward and reverse neighbors, `~>`, and basic `id`, `service` and `trait`
paths including `(keys)`, `(values)`, `(first)` and `(length)`. Unknown functions
yield no shapes as specified. Unsupported attribute functions are errors.
Unknown relationship identifiers match no edges;
Java also logs a warning. Each consumer retains a direct `mixin` edge to
each declared parent. `>` selects direct parents, `<` selects direct
consumers, and `~>` reaches ancestors transitively.
For `structure:test(-[mixin]-> :not([trait|error]))`, pinned Java accepts
a plain structure mixin and reports `TraitTarget` on the consumer when
its parent has `@error("client")`. An unresolved parent guarantees `@mixin`,
not the absence of `@error`. The equivalent `:not(-[trait]-> [id=smithy.api#error])`
uses the same rule. Recovery considers other known trait definitions only
as possible destinations, not as actual edges or ordinary neighbors.

Java `4a9450b` accepts `enum:test(> member [trait|enumValue=A])` when
an inferred `A` follows an explicit `A = "Z"` from an earlier mixin.
Reversing the parents gives `TraitTarget`. Rust treats the inferred export
as settled even when the earlier parent is missing.

With `@required x: String` inherited by an input structure, Java accepts
negating `required` on the structure by name, key or either edge direction.
Negating it on the member gives `TraitTarget`. Missing parents give Java
model errors. Rust checks optional applications against selector kinds
and member containers, leaving attribute-dependent matches open.

Java `4a9450b` rejects a trait on an input structure for `string`, `string
:is(*)`, and `structure -[member]->`. Nested identity arms keep the same
restriction. `operation :is(*, -[input]-> structure)` and `operation
-[member, input]->` both accept the input through the `input` edge.

Java `4a9450b` rejects `:test(:is(*) string)` and `:not(:is(*) structure)`
on that structure. The identity arm preserves the predicate input.
`structure -[member, operation]->` and `structure -[member, unknown]->`
also reject it. Java warns about `unknown`; it adds no destinations.

For an input structure with a member, Java `4a9450b` accepts
`:test(-[member, operation]->)` but rejects `:in(-[member, operation]->)`.
Adding a `string` union arm cannot return the input; adding `*` can.
`structure <-[input, output]-` returns operations, so Java rejects that
selector on the input but accepts `:test(<-[input, output]-)`.

Java `4a9450b` rejects `:test(-[member]-> structure)`, `:test(-[unknown]->)`,
`:in(-[input]->)` and `string -[input]->` on the same input. It accepts
`:test(-[member]-> > string)` and `:in(-[member]-> <-[member]-)`.
Rust tracks possible kinds from each starting kind, including the member's
container. A root resets the kind only if the prefix can reach it.

Java `4a9450b` rejects `:not(:root(structure))` and
`:not(:in(:root(structure)))` on a structure. A structure member always
reaches its owner and can return to itself, so Java also rejects
`:not(<-[member]- structure)` and `:not(:in(<-[member]- -[member]->))`
on that member. An empty structure still matches `:not(-[member]->)`.
On a service operation, Java rejects `:topdown(string)` and
`:topdown(*, serviceType)` but accepts `service :topdown(service)` and
`service :topdown(operation, service)`. A child can qualify independently
of an excluded parent.

For `structure S { next: S }`, Java `4a9450b` rejects `:not(:root(string))`
and `:not(:in(:root(string) :root(structure)))`. The prelude supplies
strings, but `:not(:in(:root(string)))` still accepts `S`. Java rejects
`:in(~>)` and accepts `:in(:recursive(>))` on the cycle. It rejects
`:not(-[member]->)` and `:not(:in(-[member]-> <-[member]-))` on `S`
and accepts both on an empty structure.

Java `4a9450b` accepts a plain grandparent for both
`structure:not(-[mixin]-> [trait|documentation])` and its equivalent
`-[trait]-> [id=smithy.api#documentation]` check. It reports `TraitTarget`
when the grandparent supplies documentation. The same holds when an
operation follows its input and both mixin edges before testing the trait
edge. With the grandparent missing, Java reports model errors. Rust also
rejects the negation: the reached supplier may inherit documentation.
Local trait values and the supplier's own `@mixin` configuration remain known.

An ordinary input can inherit documentation but never the `@mixin` marker.
Java `4a9450b` accepts the negated documentation attribute and edge on an
input with a plain parent and rejects both with a documented parent.
For `Mid with [Earlier, Later]`, where documentation is `old` then `new`,
Java rejects `operation:not(-[input]-> -[mixin]-> [trait|documentation=new])`.
Reversing the parents or adding `@documentation("local")` to `Mid` passes.
With `Later` unresolved, Java reports model errors. Rust retains the known
key and edge, but treats its value as uncertain until a later known export
or a local application settles it.

Java `4a9450b` retains a document trait's key when a later parent sets
its value to `null`, but `[trait|example#data ?= true]` then fails. Reversing
the parents restores the non-null value. An ordinary input never projects
the `mixin` key, and `localTraits` removes the excluded documentation key.
On matching member slots, the later parent's documentation wins unless
the consumer supplies its own. Rust uses the same order during recovery,
including for existing members. Java reports a model error for a prelude
`String` parent; Rust reports `UnknownTarget` and treats it as ineligible.

Java `4a9450b` rejects a documented operation's negated path through
`-[trait]-> [id=smithy.api#documentation] <-[trait]- [id=example#Input]`
when the input inherits documentation. Plain and `localTraits`-excluded
parents pass. Rust probes possible applications in both directions when
the parent is missing. Named keys, key projections and edges all require
a trait definition: `smithy.api#String` cannot supply any of them.

Nesting is capped at 100 levels including the outer expression, matching
Java (99 nested `:test` calls pass; 100 fail). Traversal uses visited sets, not recursion
over the model. The prelude catalog excludes synthetic traits but retains
documentation. Pinned Java and Rust both match `[trait|documentation]`
on `smithy.api#required` and `smithy.api#http$method`.

Like Java `4a9450b`, the selector graph derives `smithy.synthetic#enum`
from effective string enum members and exposes `smithy.api#enum` as a lookup
alias. `@mark enum E { X }` matches `[trait|enum]` and `[trait|(length)=2]`.
The synthetic entry is absent from stored traits and interchange. Integer
enums do not receive it. For a map key `enum Key { X }`, Java accepts
`[trait|enum ?= true]`, `[trait|(keys)=smithy.synthetic#enum]` and
`[trait|(length) >= 1]`. A plain `string Key` fails all three. Rust
preserves these guarantees when probing a missing key as an enum, without
assuming a member name or wire value.
Scoped lookups through `enum`, `smithy.api#enum`, and `smithy.synthetic#enum`
share that single entry and its projection identity. An optional `@error`
adds its own key, value, and count only in the client and server cases.
When absent, no case variant of its reserved key can appear in a projection.
Nested local predicates and scoped right operands share the input's choice
within a capture-free group.
A traversal or `:root` starts a fresh choice inside the predicate; the
enclosing selector still uses its original input choice.
For `X` and `LONG = "wire"`, Java `4a9450b` accepts `?= true` on
`trait|enum|(values)` and its `name` and `value` fields. Both fields have
positive length, and the entry has at least two keys. Neither entry has
documentation. During recovery, documentation may be text, deprecation
may be `true`, and tags may be a nonempty array. Other fields are absent.
An entry contains exactly two to five fields. Its length has one digit.
The key projection allows only the optional fields and the required `name`
and `value` fields. Key lengths are 4, 5, 10, or 13; their digit counts are
1 or 2. These limits survive `(first)`. A scalar comparison matches if
required values on one side cover every possibility for a required value
on the other.
Java rejects an empty wire value with `EnumShape`, and matches both the
synthetic list and its entry objects against `''` in plain and scoped
comparisons. A projected name cannot be a subset of those empty texts.
The resolved map key also matches `[trait|enum|(values)|value != '']` and
`[trait|enum|(values)|name|x ?= false]`. Rust preserves both facts when
recovering a missing key; optional `documentation`, `deprecated` and `tags`
remain uncertain.
An enum wire value also matches the empty prefix, suffix and substring in
Java `4a9450b`. Rust preserves all three comparisons when the key is missing.

For `enum E with [Base] { Y }`, Java `4a9450b` accepts either enum alias
on a resolved `@mixin enum Base { X }`. Negating that parent match or
negating `[trait|enum|(length)>1]` on `E` gives `TraitTarget`. If `Base`
is missing, Java reports the missing mixin. Rust still knows that `Base`
has both the `@mixin` and synthetic enum keys. On `E`, Rust retains `Y`
and any settled wire value, but the parent may supply more members. A
complete enum has an exact array length. On legacy `@enum` strings the
aliases still look up the ordinary trait.
The missing mixin's enum containers still compare as empty text.
Its documentation has no child properties, but its tags may have values.

Java `4a9450b` follows the member edge of a resolved enum mixin in both
directions and rejects empty `enum` and `intEnum` shapes. Rust uses an
unnamed member on an unresolved enum mixin and on an incomplete enum with
no known members. An empty-enum selector cannot make another trait eligible.
A later resolved parent can replace an enum member's documentation and
tags in Java. Rust keeps those synthetic fields provisional until the
effective member traits settle; `@deprecated` and the `internal` tag
still project when their marker keys are known.

Java `4a9450b` exposes `enumValue` and its trait edge on resolved string
and integer enum members. Rust retains both for a missing mixin member;
it also retains them on known members whose wire value may come from
the missing parent. Java accepts `[trait|enumValue=wire]` on a resolved
member when the parent supplies that wire. Rust does not assume that
a missing parent supplies the inferred member name as the wire value.
Java rejects negating documentation
when the parent member supplies it. Rust also rejects that negation
when the parent is missing because its member could supply documentation
by name or through either direction of the trait edge. Negated name and
full-ID filters use the same possible member identity, with or without
an `enumValue` presence filter.
Java `4a9450b` cannot reach an enum member through contradictory full-ID
and member-name filters, in either direction of the `enumValue` edge.
Rust likewise checks consecutive ID filters against one candidate name
when an equality supplies it. An unnamed member's ID includes its known
owner, `$`, and a nonempty name. Rust uses that prefix and UTF-16 length
bound during recovery.
A case-insensitive equality can leave the member's spelling uncertain
without changing its length. Sensitive fragments can still rule out
incompatible letters or an incorrect spelling of the known owner.
Rust tracks a bounded set of case constraints for fragment placements
and counts excluded complete spellings without enumerating case variants.
For example, excluding both `X` and `x` rules out the folded name `X`.
Rust lowercases insensitive operands before validating possible IDs,
so `K` can match an ASCII `K` in either a member name or a full ID,
just as it does on a resolved member in Java.
The same rule applies to prefixes, suffixes, and substrings. A sensitive
`K` fragment cannot occur in an ASCII member name.

Java rejects empty lists, maps, and unions, and accepts empty structures.
Rust retains the named `member` slot on missing list mixins and `key`
and `value` slots on missing map mixins. The map key still targets the
string family. A missing union mixin guarantees an unnamed member.
Selectors requiring an empty list, map, or union cannot supply optional
traits; selectors requiring an empty structure still can.
Java rejects `member:test(> integer)` as a trait selector on a string map
key and accepts it on an integer map value. Rust preserves the distinction
when probing optional trait attributes and edges on missing map slots.
Java also rejects `member:not(> string)` on both string and enum map keys.
Rust treats a missing map key's target as necessarily string-family
while leaving its concrete subtype open.
In both implementations, `:in(> string <)` returns to the originating
key for either target kind. Rust uses that guarantee to exclude optional
traits whose selector negates the round trip. Preceding the target trip
with `<-[member]- -[member]->` still includes that same key.
Starting on the map, `-[member]-> > string < <-[member]-` likewise
returns to that map through its key.
Without the final owner edge, `-[member]-> > string <` still guarantees
an output: the key. It does not guarantee membership of the map itself.

Both implementations accept repeated `(length)`
on ID components and service versions. `[service|version|missing ?= false]`
matches a service: the scalar version has no `missing` property. ID
components and length results follow the same rule. An unknown property
directly on an ID or service remains invalid.
Rust rejects unknown attribute functions such as `(missing)`. Java
`4a9450b` accepts `[service|version|(missing) ?= false]` on a service.
The selector specification says
“characters” without specifying a unit. Like Java `4a9450b`, Rust counts
UTF-16 code units for selector strings. Five `😀` characters match
`[trait|documentation|(length)|(length)=2]` because `10` has two digits.

Pinned Java's deprecated `bound` label selects a resource's containing
service or resource in either direction. `instanceOperation` starts only
at resources and includes ordinary operations, put, read, update and delete.
For `resource R { read: Get }`, `resource -[instanceOperation]->` selects
`Get`, but `operation <-[instanceOperation]-` does not select `R`.
Neither synthetic label adds edges to unlabeled traversal.

String comparators render numeric nodes from their exact value. Rust
normalizes signed zero and redundant decimal zeros, and uses scientific
notation for nonzero decimals outside `0.001 <= abs(value) < 10000000`.
Java's rendering follows the backing number type and can retain scale or
spell the exponent differently. Numeric ordering is exact; interchange
retains the original number lexeme.

The [selector grammar](https://smithy.io/2.0/spec/selectors.html#grammar)
distinguishes quoted path values from function properties. Rust looks up
`'(length)'`, `'(keys)'`, and `'(values)'` as literal object keys. Pinned
Java dispatches them as functions even when quoted and rejects whitespace
inside attribute-function parentheses or after `:` before a selector-function
name. The grammar permits whitespace between those tokens.

For quoted selector literals, Rust follows Java `4a9450b` rather than the
grammar's nonempty character range. Both accept empty text, backslashes
and control characters. The IDL reader decodes escapes once. The selector
then compares the text up to the matching quote without decoding it again.

Declared edges participate in traversal before negation. Rust rejects
`member:not(>)` on a structure member and `resource:not(-[put]-> operation)`
on a resource declaring `put`, even if their targets are missing. Java
`4a9450b` reports only reference diagnostics until resolution, then
rejects both. A rejected member target still
has an edge but supplies no usable ID. An unavailable mixin does not
guarantee any inherited edge.

For `resource R {identifiers: {x: Missing}}`, Java `4a9450b` reports
unresolved targets for both the identifier and the member, whether written
`$x` or `x: Missing`. With `String`, both forms pass
`resource -[identifier]-> string < member` and fail `member:test(> integer)`.
Rust can already reject the integer selector while the identifier is missing.
An elision shares a unique missing provider ID, never a choice between IDs
or a private or otherwise ineligible resolved target.

Selector recovery shares compatible named
endpoints by shape ID, and adds anonymous edges after failed mixin expansion.
Inherited members retain the consumer's namespace and shape name and the
supplier's unresolved target ID. For both `$x` and `apply S$x`, Java
`4a9450b` reports the unresolved target on both the mixin and consumer.
Rust reports it once at the original reference. For an unresolved `put`,
the operation may have zero traits. Its count still satisfies `>= 0` and
`!= -1`. Java `4a9450b` accepts both checks on an `@idempotent` operation
and reports an unresolved reference when `Put` is missing. A recovery
match must survive a concrete data kind where the graph has unknown data
targets. Applications on unresolved members can also match through these
concrete kinds directly. Recovery tries one kind at a time across generic
data targets. Map keys and resource identifiers probe only strings and string
enums. Error targets require `@error`, but the relationship does not specify
`client` or `server`. Both values have length six, including through
`trait|(values)`. Java `4a9450b` confirms this for resolved errors; Rust
also uses that length for declared unresolved errors. Their trait count is
at least one, with no known upper bound. The count is still a scalar:
`[trait|(length)|missing ?= false]` matches an unresolved error in Rust
and both resolved values in Java `4a9450b`.
Rust rejects `-[error]-> :not([trait|error])` and
`-[error]-> :not([trait|(length) >= 1])` even
when the sole error is unresolved. Java `4a9450b` reports only the unresolved
reference until the target is defined.

For `[trait|(values)|(keys) ?= ...]`, Java `4a9450b` accepts `true, false`
and rejects `bogus, other` on a client error both with and without an
additional object trait. Only the object supplies a key, so `true, other`
and `bogus, false` distinguish the two models. Rust leaves those two
comparisons uncertain for a missing error. The required `@error` always
supplies a trait key and value, and its scalar has no `foo` field.

Inequality alternatives are disjunctive. `[trait|(length) != 1, 2]` holds
for every count, while `!= 1, 1` can fail for an error with only `@error`.
Java `4a9450b` agrees for resolved errors with one and two traits.

On an unresolved data target, an optional `@error` lookup can be absent
or have the value `client` or `server`. A comparison against an illegal
class always misses, so its negation matches. A legal class can make the
negation uncertain.
Scoped comparisons use the same class for both spellings of the trait key.
Java `4a9450b` agrees on resolved targets with absent, client, and server
traits.
With `d` capturing two data targets, Java accepts
`:not([var|d|trait|error=other])` and
`:not([var|d|trait|error|(length) != 6])` in all nine combinations.
Rust retains both legal values for additional unresolved targets.

`[trait|error != client, server]` likewise holds for any required error
value. Rust checks the entire comparison against both legal values.
An attribute can read the same unresolved error through multiple captures.
Those aliases share a value. Rust checks the first such endpoint as both
`client` and `server`, retaining only the guaranteed length for other
unresolved errors in the same attribute. This bounds evaluation to two
passes. The required trait guarantees a first key, but other traits can
sort before it and prevent a complete set comparison.
Java accepts `= client, server`, `= CLIENT, SERVER i` and projected
`[trait|(values)^=cl, se]` for both resolved errors. It rejects the
negation of `!= other` for both. With `i`, `client` and `CLIENT` count
as one alternative.

For a missing error, Rust checks local filters and their alternatives once
per legal value on that endpoint. `:is([trait|error=client], [trait|error=server])`
therefore covers both values. Neither scalar has a `foo` field, so
`[trait|error|foo ?= false]` also holds. Java `4a9450b` accepts both selectors
on resolved client and server errors. Other traits may contribute fields
to `(values)`. Recovery does not carry a value assumption across an edge.

For unresolved member targets, Rust also considers absence of `@error`.
Java `4a9450b` accepts `:not([trait|error=client][trait|error=server])`
and `:is([trait|error ?= false], [trait|error=client, server])` on a plain
structure and on client and server errors. Rust checks the whole local
sequence or union under each of those three choices before combining results.

Java `4a9450b` also accepts the error union with a third `>` arm on both
resolved values. Rust evaluates local prefixes with the same choice until
traversal. For example, `[trait|error=client] < operation` and
`[trait|error=server] < operation` together always reach the declaring
operation. Coverage is checked separately for each missing error.
Java `4a9450b` accepts `operation:test(:is(-[error]-> [trait|error=client],
-[error]-> [trait|error=server]))` and rejects its `:not` counterpart
for both resolved values. Rust also combines these traversals when they
reach the same unresolved error.
Java `4a9450b` rejects consecutive `:not` filters excluding client and
server on both resolved values, just like one exclusion of `client, server`.
Repeating the client exclusion accepts server. Negating the two opposite
exclusions accepts both. Java reports only `Target.UnresolvedShape` for a
missing error; Rust also rejects exclusions that leave no legal value on
the same endpoint.
An arm that tests for a client and then excludes that client has no
witness. Pairing it with the corresponding server arm cannot qualify the
operation. Java rejects either resolved value; Rust also rejects the
application when the shared error is missing.
The same contradiction survives wrapping in `:is` or continuing through a
shared `:root`. An exhaustive positive test still admits an ordinary uncertain
exclusion in Rust. Inserting an identity `:is(operation)` or reversing the
filters does not change that result. Java `4a9450b` accepts the resolved
server control and rejects the client control in each case.
An ordinary `:test` or `:in` of a rooted exclusion retains the endpoint
choice until the enclosing selector is checked. Opposite exclusions of the
same endpoint fail, including across roots. Exclusions on independent
endpoints can both hold. Repeating an exclusion after a union does not
change the union's positive guards. The resolved controls agree with
Java `4a9450b`.
An identity `:is(operation)` after a rooted exclusion preserves the same
evidence as the rooted exclusion alone. Recursive selectors can revisit
the same guarded roots; reapplying a condition does not add a new
requirement. A guarded root also shares its continuation when its exits
select different shapes.
For `operation:not(:not(-[error]-> [trait|error=client])
:test(-[error]-> [trait|error=client]))`, all four assignments of two resolved
errors match in Java `4a9450b`. Rust also matches when both errors are missing:
the prefix requires both errors to be server errors, so the client suffix
cannot match. Java rejects `operation:topdown(:not(-[error]-> [trait|error=client]),
-[error]-> [trait|error=server])` on a resolved client or server error.
Rust rejects it even for a missing error because neither value survives
both the inclusion and exclusion. Java reports only the unresolved
reference on that model.
The exclusion also rejects either value inherited through an operation
mixin. A separate server arm complements the top-down guard and admits
both values. Rust retains this match when the inherited error is missing.

With two operations sharing an error, complementary `:topdown` predicates
can select different operations and still reach the same shape through
`:root`. Java `4a9450b` selects the shared root for either error value.
Rust preserves this result when the error is missing. Without the shared
suffix, neither individual operation is selected for both values.
The same shared suffix works with `:test` and `:in`. A `:not` around the
converged traversal fails because the root is reached for either value.

For three errors, at least two must share the same value. The six
pair-and-value arms match all eight resolved assignments in Java `4a9450b`
and cover the missing errors in Rust. Dropping the arm for the second and
third errors both being servers leaves one assignment uncovered.
Adding narrower copies of those arms with a fourth error guard does not
change the match. Rust removes subsumed conjunctions before applying the
mixed-alternative limit.
Wrapping the client exclusion in `:test` or `:in`, even nested across an
`:is(operation, service)` filter, still rejects both values in Java `4a9450b`.
An alternative `operation` arm admits client; `service` does not. Traversing
to the error before the client exclusion admits client under `:test`, but
`:in` rejects both because the traversal does not return the operation.
Java rejects the complementary exclusions inside a pure `:is` arm too.
Before `$x(:not([var|x])) [var|x]`, a wrapped alternative, membership
test or filter closure emits the operation only once. Rust preserves that
boundary when later captures can observe duplicates. A write between
wrapped exclusions can still clear an existing binding on server only.
A new server-only name inside negation stays private for a missing error,
while Java rejects the absence check on a resolved server.

When both classes write the same capture in a failing arm, the next ordered
`:is` or `:test` arm can read it. A write reachable under only one class stays
guarded. Java `4a9450b` accepts both forms with either resolved class.
Across a store and replay, an optional error can be absent, client, or server,
but it cannot change classes. Java accepts the negated contradiction with a
plain structure and with either resolved error class.

A nested `:is` passes guarded introductions to the enclosing union.
The current arm still cannot see a new speculative name. Separate local
arms cover a captured optional error when they include absence and both
classes; omitting server leaves the selector unproven. Java `4a9450b`
agrees for the resolved controls.

A guarded overwrite on a missing data target can clear an established
capture on client or on absence, even without an unrelated missing error.
Java confirms the overwrite on each resolved alternative. On the recovery
path, a probe can read its own new name, but later negations in the same arm
cannot read that private name through either `${x}` or `[var|x]`. With a
resolved client error, Java sees the concrete write in both forms.

A later probe that rewrites the private name can read its new value. The
name is private again once that probe exits. Java rejects the second
negation on a resolved client when that negation reads its own write.
A positive overwrite exposes the new value under its guard and keeps
other private values hidden in the same arm. Java `4a9450b` sees each
concrete write on resolved targets.

Selecting `(first)` from captured trait maps still allows an optional
error guard to narrow a later overwrite. Plain and scoped comparisons,
including a scoped error alias on the right, agree with Java `4a9450b`
on resolved client, server, and absent errors.

Duplicate union emissions run downstream stores in order. A completed
continuation that never reached an outer receiver can reuse its store
effects for the same input and bindings.

For errors `A` and `B`, Java rejects all four client/server assignments
for `operation:test(operation :not(-[error]-> [trait|error=client]), service)
:not(-[error]-> [id|name=B][trait|error=server])`. The inner `operation`
filter does not change the exclusion on `B`. On a structure member target,
`:not([trait|error])` accepts a plain structure and rejects a client error.
Rust cannot prove this negation on an undeclared data target.
Java also rejects all four assignments when the client exclusion is
`:not(:not(:not(-[error]-> [trait|error=client])))` and the server
exclusion still targets `B`. Rust keeps both endpoint alternatives through
the inner double negation.

For both resolved values Java `4a9450b` also accepts the two traversals as
separate `:test` arguments or separate `:root` arms, and rejects the
negated variadic test. It accepts `operation:in(:is(:recursive(-[error]->
[trait|error=client]) < operation, -[error]-> [trait|error=server] < operation))`.
Rust retains conditional witnesses across recursive steps and cached roots.
Java `4a9450b` accepts either or both variadic arms wrapped in `:test` for
both resolved error values and rejects the negation with both arms wrapped.
It also accepts `operation:test(-[error]-> :is([trait|error=client]
:root(operation -[error]-> [trait|error=client]), [trait|error=server]))`.
Rust reuses the assumption when the root reaches the same unresolved error.
For both resolved values Java `4a9450b` accepts a client arm that negates
a server test after returning via `:root(operation -[error]-> ...)` or
`< operation -[error]-> ...`. It also accepts the client traversal wrapped
in `:not(:not(...))` or `:topdown(...)` alongside a server traversal, and
both alternatives wrapped in `:test(:root(...))`. Rust preserves the
endpoint condition through these predicates and shares root existence
results across inputs.
Java `4a9450b` accepts both resolved values when the client arm negates
`< operation :recursive(-[error]-> [trait|error=server]) structure`.
It also accepts both values with an `operation` filter before the first
projected root. For `:not(< operation :recursive(:test(-[error]->
[trait|documentation][trait|error=client])) operation)` on the error,
Java rejects a documented client but accepts an undocumented client and
both servers. Replacing `:test` with `:topdown` gives the same results.
Rust retains the documented-client possibility through recursion.
Moving the server test after `:recursive(-[error]-> structure)` still
accepts both values in Java `4a9450b`, as do an unfiltered edge and the
filters `[trait|error]`, `:test(structure)` and `:is(structure, blob)`.
Testing for client instead rejects the client. Both values also pass with
`:is(operation, service)` before the first projected root.
For `:is([trait|error=client], [trait|error=server] < operation)`, the
suffix `:is(< operation, operation)` reaches the operation for either value.
Java `4a9450b` accepts both resolved values with and without `:in`. Replacing
the suffix with `:is(structure, operation)` rejects the client in both forms.
The same holds when `:is(-[error]-> :is(...), blob)` encloses the choice
and the suffix follows the outer union. With `:root(operation -[error]-> :is(...))`
before that suffix, Java `4a9450b` accepts both values directly, inside
`:in`, and through two enclosing unions. A suffix of `operation` rejects
the client; `< operation` inside `:in` rejects the server. Rust keeps both
alternatives through the suffix when the error is unresolved.
Java `4a9450b` accepts both values when the root reaches the error via
`[id=smithy.api#error] <-[trait]-`. It also accepts a nested `:test` that
returns via `< operation -[error]->` before the choice, or evaluates the
root and converging suffix above. Requiring `operation` immediately after
the choice or root rejects the client in each case. Rust checks existence
per value, but requires the same endpoint for membership. An unknown
filter on a possible path cannot establish a definite miss for `:not`.
This includes nested predicates reached through a resolved operation.
Java `4a9450b` accepts both resolved values for `:test(:recursive(:is(
[trait|error=client], [trait|error=server] < operation)))` on an error:
the first step witnesses existence with the error or its operation.
Inside `operation:in`, following that recursion with `:is(< operation, operation)`
reaches the declaring operation for both values. Java `4a9450b` rejects both
values when a nested `:test` requires `:root(operation:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=server])) operation`.
Rust keeps the recursive outputs separate through the suffix and checks
the root's negations against possible matches.

Java `4a9450b` accepts `operation:test(:recursive(:is(-[error]->,
[trait|error=client] <, [trait|error=server] -[trait]->)) :not(structure))`
for either resolved error. The second iteration reaches the operation or
the error trait. With `:in` and suffix `:is(operation, <-[trait]- < operation)`,
both paths return to the operation. Rust also checks both continuations
when the error first appears inside the recursive frontier.

Java also accepts `member:in(> < *)`
on a string member and `operation -[error]-> :is(:root(operation), blob)`
on an operation with a resolved client error.
The required trait rules out counts `< 1`, `<= 0` and `= 0`
without fixing the count. Java accepts all three negations on errors with
one or two traits. `[trait|error|(length)|(length)=1]` matches both values:
the decimal text `6` has one digit. Java rejects `=6` at the second length.
Java `4a9450b` accepts `operation:test(-[error]-> [trait|(keys)|name|missing ?= false])`
for client and server errors with `@documentation`, also with `namespace`
instead of `name`. It rejects `?= true` for `name`. Additional trait keys
cannot supply fields on either scalar, even during Rust recovery.
Trait keys are root IDs. Java `4a9450b` accepts `[trait|(keys)|member ?= false]`
on both documented errors and rejects `?= true`. Rust also knows the member
is absent on unresolved inputs, even when the trait map may be empty.

Recovery does not search every model repair, infer missing attribute
values, or start selectors at placeholders. Pinned Java skips some independent
mismatches, such as a wrong member name on an unresolved member.

## Function property syntax

The [Smithy 2.0 grammar](https://smithy.io/2.0/spec/selectors.html#grammar)
allows whitespace between tokens. `SelectorFunctionProperty` has three
tokens: `(`, an identifier and `)`. Rust accepts `( first )` but rejects
`(fir st)`. Pinned Java rejects both and also rejects whitespace after
`:` before a selector-function name.

## Quoted property names

The [selector grammar](https://smithy.io/2.0/spec/selectors.html#grammar)
distinguishes `SelectorValue` from `SelectorFunctionProperty`. Rust looks up
`'(first)'`, `'(keys)'`, `'(values)'` and `'(length)'` as literal object keys.
For `x: [{"(first)":"z"}]`, `x|(values)|'(first)' = z` matches in Rust.
Pinned Java's [parser](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/selector/SelectorParser.java#L615-L633)
stores both forms as the same string, so Java selects the object instead.
Conversely, for `x: {"(first)":"z"}`, Java resolves `x|(first)` to the
literal field `z`. Rust returns absence because the object is not a projection.

## First projected value

[Smithy projections](https://smithy.io/2.0/spec/selectors.html#projection-attribute)
are unordered, even when derived from arrays. Use `(first)` only when the
projection is known to contain exactly one value.

The [trait attribute](https://smithy.io/2.0/spec/selectors.html#trait-attribute)
accepts `(keys)`, `(values)`, `(length)` or a trait ID. Rust and pinned Java
reject `[trait|(first)]`. Use `[trait|(keys)|(first)]` to select a projected ID.

For `@info(x: ["z","a"]) @mark string S`, pinned Java and Rust accept `@mark`
with selector `[trait|example#info|x|(values)|(first) = z]` and reject it
for `= a` (Java: `TraitTarget`). Both implementations flatten nested
projections before selecting. An empty projection or a leading null gives
an absent value. Applying `(first)` directly to an array also yields absence.
Named property lookups drop missing and null fields before `(first)`.
This preserves the guaranteed name from a synthetic enum entry even when
other trait values are unknown. A subsequent `(values)` can project nulls again.

Java `4a9450b` accepts `[trait|(values)|(length)|(first)]` and
`[trait|(values)|(first)|(first) ?= false]` on resolved client and server
errors. Rust preserves both facts during recovery: `@error` supplies a
length, but another length can come first. The first `(first)` consumes
the projection. On inputs with or without traits, both implementations
match `[trait|(keys)|name|missing ?= false]` with or without `(first)`
after `(keys)`: a key name cannot have fields.

Java `4a9450b` accepts `>= 0` and the negation of `< 0` on the first projected
length of resolved errors. Rust also knows the bound when the error is
unresolved, without assuming the length is six. A projected empty list
can yield zero; on a bare input the first projected length is absent.
Java accepts `>= '0.0'` as a numeric comparison but rejects `= '0.0'`
as a text comparison on a length. A second `(length)` before `(first)`
counts digits and raises the lower bound to one.
Java accepts `^= ''` on the first trait name's length and `*= ''` or
`$= 'x', '' i` on the first projected value length of a client error.
Even zero renders as nonempty text. An absent length matches none of these.

On a client error Java accepts the negation of `> ''`, `$= 'x'`,
`^= '01', '-1'` and `*= '1.0', '٣'` on the first projected value length.
It accepts `> 'x', '9e-1'` on the first key length. Rust ignores invalid
numeric alternatives and checks text against ASCII decimal digits. A positive
length can contain or end in `01`, but cannot start with `0`.

Java `4a9450b` accepts `!= ''` on `trait|(keys)|(first)`, its `name` and
its `namespace` on a client error. It also accepts `:not([trait|(keys)|(first)|name = ''])`.
Java accepts `>= 3` and `!= 2` on the first key length of a client error.
With `@B` as the only trait in namespace `a`, `a#B` has length three;
its namespace and name each have length one. Rust retains these lower bounds
for unresolved errors because `@error` guarantees a key. A length of two is
impossible, but `2` can start a longer length. An unresolved input may have no keys:
absence matches neither `= ''` nor `!= ''`.

Without `(first)`, Java `4a9450b` also accepts `:not([trait|(keys)|name = ''])`
and the corresponding namespace and full ID checks. Rust rules out empty
additional trait keys even when the required key misses. Object keys can
be empty: both implementations allow `''` in `trait|(values)|(keys)`.

Java `4a9450b` accepts `:not([trait|(keys) = 'ab'])` with or without `(first)`
on an error with `@k`. Trait keys are absolute root IDs, names are identifiers,
and namespace components are identifiers. Rust checks these rules after case
folding: like Java, `[trait|(keys)|name = 'K' i]` can match `k`.

Java `4a9450b` accepts the negations of `name ^= '1'` and `name *= '.'`
on the first trait key of an `@input` structure. Digits can end a name;
dots can separate namespace components. Every absolute key contains `#`,
but an input need not have a key. Java also matches `^= 'EXAMPLE#s$' i`
and `*= '#S$'` on `example#S$x` inherited from a mixin. Rust retains the
owner prefix when the member name is unknown.

Java `4a9450b` accepts `:not([trait|(keys)|(length) = 2])` on a client error.
On an unresolved error, neither the required key nor any additional key
can have length two. Java also counts an inherited `x` on `example#S` as
`example#S$x` (11 characters). With an unresolved mixin, Rust uses the
consumer ID plus `$` and one character as the minimum member ID length.

An [ID name](https://smithy.io/2.0/spec/selectors.html#id-attribute) or
[service version](https://smithy.io/2.0/spec/selectors.html#service-attribute)
is text, not a projection. Both implementations match `[id|name|(first) ?= false]`
and `[service|version|(first) ?= false]`. Further access on the
[empty value](https://smithy.io/2.0/spec/selectors.html#empty-attributes)
still yields absence. The `id` and `service` objects themselves do not list
`(first)` as a valid property.

Object order differs: for `{z: 0, a: 1}`, Java selects `z` from `(keys)`;
Rust selects `a` because resolved object keys are sorted.

## Scoped assertions

`[@: @{id} = example.weather#S]` binds the current shape. A path after
`@` binds its result instead. Each `@{...}` starts from that same value.
Commas separate alternatives; `i` applies only to its comparison.

Pinned Java accepted `@mark` on `S` in `example.weather` with:

```smithy
@trait(selector: "[@trait|example.weather#info|x|(values): @{a} = yes && @{b} = yes]")
structure mark {}
@trait structure info { x: Document }
@info(x: [{a:"yes",b:"yes"}]) @mark string S
```

Splitting the fields across `[{a:"yes"},{b:"yes"}]` produced `TraitTarget`
at `@mark`: one projected element must satisfy every assertion. A missing
scope also fails, even if the assertion tests absence with `?= false`.
Java rejected `@{}` and a dangling `&&` while creating the trait. Rust
reports `InvalidTraitSelector` once per malformed definition.

Java `4a9450b` accepts `[trait]` and `[@trait: x = x]` on inputs with or
without traits. It also accepts `[@: @{trait} = '']`. Rust keeps the trait
map present with empty text during recovery, even when its entries are unknown.
For errors, Java accepts the negations of scoped
`1 > @{trait|(length)}` and `0 = @{trait|(length)}`, and accepts
`@{trait|(keys)|name} != @{trait|(length)}`, with one or two traits.
Rust establishes the same results when the error is unresolved, even when
the impossible count equality has an absent operand as another alternative.
Java accepts a positive length for the first trait key's name and namespace
on resolved errors. Rust preserves that bound on unresolved errors, which
require at least one trait. An unresolved input may have no first trait key.
Java rejects `@{trait|extra} != @{id|member}` on resolved root errors and
accepts its negation even when the trait exists. Rust also treats the missing
member as a definite inequality miss during recovery. Java reports only
unresolved references when the targets are missing.

Scalar comparisons test any pair of projected values. Set operators compare
whole projections: `{<}` subset, `{<<}` proper subset, `{=}` equality,
`{!=}` negated equality. Java accepted `["x","x"]` as a proper subset of
`["x","y"]` and equal to `["X"]` with `i`. An empty projection is a subset;
a missing field is not. Scalars never satisfy set equality, so `a {!=} a`
matches in both implementations. Rust preserves this when the scalar text
or the other operand's projected values are unknown.

Java `4a9450b` finds `trait|example#extra|(keys)|member` equal to
`trait|(keys)|member` on a resolved error only when the empty structure
trait `example#extra` is applied. Both projections are then empty. Rust
keeps the first projection optional during recovery even though it can
never contain a member. The required `smithy.api#error` key also guarantees
that `trait|(keys)` differs from the empty `trait|(keys)|member` projection,
as on resolved errors in Java.

The required key also differs from every decimal text in
`trait|(values)|(length)`. Java `4a9450b` confirms `{!=}` and negated `{<}`
on resolved errors with or without extra traits. Rust preserves this when
the extra lengths are unknown; an optional length can still match a
compatible decimal text.

The reverse subset also fails: the required error value's length, `6`,
cannot match an absolute trait ID. Rust checks the ID grammar against
the comparison text after any case folding. Java `4a9450b` rejects the
reverse subset with and without `i`, and matches `example.weather#K`
against the key `example.weather#K` only with `i`.

Java `4a9450b` also confirms that an error's trait key cannot equal `6`
or take part in numeric ordering, and that its first key differs from
`6`. Rust keeps those results for unresolved errors. An optional key can
still match valid absolute ID text, including after case folding.

An inherited member's ID keeps its known owner and requires a member
name, so `id != ''` holds during mixin recovery. An unresolved error's
trait count cannot equal a trait ID, even when both values are unknown.
Trait key names and namespaces also retain their grammar through projection
and case folding. Unknown counts still render decimal text, so `^= ''`,
`$= ''`, and `*= ''` match when the count exists. Java `4a9450b` confirms
these comparisons on resolved inherited members and errors.

An inherited member ID also has the owner and `$` as a guaranteed prefix.
Its length is at least the owner's length plus two. A trait key name
cannot contain a dot or start with a digit; namespaces allow dots between
valid identifiers. Rust applies these bounds to unresolved selectors.

A graph predicate cannot prove negation from an inherited member's unknown
name, whether the comparison is plain or scoped. Capture replay can retain
that candidate for subsequent selectors. Java `4a9450b` agrees across those
forms for resolved mixins and reports only the missing mixin when it cannot
resolve one.

Identical scoped paths refer to the same value. A required count equals
itself even when unknown, and a present projection of trait IDs equals
itself as a set. Nulls can prevent equality, but a projection can never
be a proper subset of itself.
Relative trait keys and their `smithy.api#` spellings refer to the same
path, even if the trait is optional. Object field names stay literal.
Java `4a9450b` confirms these cases in resolved models.

The `(first)` element of a guaranteed nonempty, nonnullable projection
provides a reflexive comparison witness in either direction. This covers
`=`, prefix, suffix, and substring matching, plus `<=` and `>=` for
required numeric values. Identical property lookups preserve the witness
when the selected value remains present, as with an unresolved error key's
`name`. Functions after `(first)` and mismatched paths use ordinary
comparison.

An identical required numeric scalar matches `<=` and `>=` but cannot
match `<` or `>`. An identical projection also matches `<=` and `>=`
when it has a required numeric element. A required text element witnesses
prefix, suffix, and substring reflexivity. Distinct projected lengths
can still satisfy `<`.

An inherited member cannot match an incompatible owner prefix or an
invalid member name continuation. An absolute root ID needs at least
three characters; Java `4a9450b` confirms the bound on `a#b`.

An unknown right operand keeps its text constraints in prefix, suffix,
and substring comparisons. Empty text cannot match a nonempty fragment,
such as an enum wire value. Empty or alphabetic text cannot match a
rendered count; a digit run can match if it contains a decimal at or
above the lower bound. Trait IDs still require a namespace and name,
checked after case folding. Java `4a9450b` confirms these comparisons
on resolved errors.

A required enum field can render empty text. It still matches an empty
prefix, suffix, or substring. Any required field in a projection differs
from at least one of two required alternatives that remain distinct under
the comparison's case rules. The same holds when required alternatives
have incompatible text domains, such as an identifier and a decimal
length. An optional or possibly null field does not establish either match.

A fragment of an unknown root ID must fit the namespace, `#`, and name
grammar. For example, `example.` can start a key and `6#item` can end it,
but `6` cannot start it, `#` cannot end it, and `$` and `##` cannot occur.
Java `4a9450b` confirms the rejected fragments and accepts folded
prefixes of resolved keys.

An absolute trait key always contains `#`. An inherited member ID always
contains its owner followed by `$`, but cannot end in `$` or contain `##`.
Java `4a9450b` confirms the fragment comparisons on resolved errors
and inherited members.

Concrete projected comparisons fold each value once. Scalar equality and
inequality reuse the folded left text across right alternatives. Prefix and suffix
comparisons use ordered lookups. Substring comparisons build one
Aho-Corasick automaton for the right alternatives and search each
left value separately, including when the left side is a singleton.
Repeated right operand paths are removed before expansion, and equal
needles are coalesced after case folding. Empty needles still match
present text, including empty text. The matcher only checks existence,
so it uses leftmost matching to avoid copying suffix output lists into
terminal states.
Numeric ordering compares one left extreme against right values
using exact number ordering.

Initial projection indexing timings, including assembly, from an
unoptimized local build:

| Disjoint operands per side | Comparison | Before | After |
| --- | --- | ---: | ---: |
| 500 | Prefix | 0.06 s | 0.03 s |
| 1,000 | Prefix | 0.16 s | 0.02 s |
| 2,000 | Prefix | 0.58 s | 0.02 s |
| 2,000 | Suffix | 0.63 s | 0.03 s |
| 2,000 | Substring | 0.73 s | 0.02 s |
| 2,000 | Numeric ordering | 12.68 s | 0.03 s |

Substring scaling, including assembly, from the same unoptimized test
profile. Repeated-prefix cases compare two `a…` needles ending in
different letters against a haystack twice their shared prefix length.
Singleton cases grow both the haystack and the number of disjoint needles.

| Case | Before | After |
| --- | ---: | ---: |
| 32 KiB shared prefix | 0.15 s | 0.23 s |
| 64 KiB shared prefix | 0.39 s | 0.33 s |
| 128 KiB shared prefix | 2.41 s | 0.77 s |
| Singleton, 4,096 needles | 0.68 s | 0.08 s |
| Singleton, 8,192 needles | 4.43 s | 0.09 s |
| Singleton, 16,384 needles | 11.30 s | 0.18 s |

Duplicate-heavy substring timings from the same test profile:

| Case | Before | After |
| --- | ---: | ---: |
| 4,096 folded duplicates | 0.28 s | 0.02 s |
| 8,192 folded duplicates | 1.45 s | 0.02 s |
| 16,384 folded duplicates | 6.19 s | 0.03 s |
| 512-element projection repeated 32 times | 0.23 s | 0.03 s |
| 512-element projection repeated 64 times | 0.49 s | 0.03 s |
| 512-element projection repeated 128 times | 0.90 s | 0.02 s |
| 512-element projection repeated 512 times | Not rerun | 0.01 s |

Overlapping-suffix timings and peak RSS include assembly. Each case
uses 256 short `a…` needles plus one long needle.

| Long needle | Before | After | Peak RSS before → after |
| --- | ---: | ---: | ---: |
| 32 KiB of `b` | 0.053 s | 0.057 s | 16,316 → 16,268 KiB |
| 8 KiB of `a` | 0.183 s | 0.093 s | 31,204 → 15,232 KiB |
| 16 KiB of `a` | 0.301 s | 0.119 s | 47,736 → 15,116 KiB |
| 32 KiB of `a` | 0.536 s | 0.181 s | 81,180 → 15,884 KiB |
| `z` followed by 32 KiB of `a` | 9.759 s | 0.198 s | 81,656 → 15,756 KiB |

Projected nulls never match, even against another null. With `a:["x"]`
and `b:[null,"X"]`, both implementations accept `@{a|(values)} {<<}
@{b|(values)} i` and reject equality of `b` with itself.

For `@{a} ?= @{b|(values)}`, Rust checks each projected boolean against
the presence of `a`, following the [projection comparison rules](https://smithy.io/2.0/spec/selectors.html#projection-attribute).
Pinned Java compares the whole right operand's string representation
and ignores `i` for `?=`. Rust treats `?=` as a string comparator, so
`@{a} ?= TRUE i` matches a present field but `@{a} ?= TRUE` does not.
`@{id} ?= @{trait|(length)}` fails even when the count is unknown: its text
cannot be `true` or `false`. Java confirms the miss on resolved errors.

Rust consumes the projection even for `[]|(values)|(first)`, so the
absent result cannot equal an empty set under `{=}`. Pinned Java stops
at the empty projection and still compares it as a set.

### Numeric spelling

For `x: {a:[1e0],b:[1.0]}`, Rust and pinned Java render both nodes as
`1.0`. Both accept `[@trait|example.weather#info|x: @{a|(values)} {=} @{b|(values)}]`
and reject `@{a|(values)} = 1e0` because the literal operand keeps its
spelling. Rust preserves the original number lexemes during interchange.

## Variables

`$s(*)` captures the current shape without replacing it. `${s}` emits the
captured set. `[var|s|id|name=A]` tests the captured shapes' names. An
unset variable yields an empty projection. Bindings reset for each starting
shape. Nested predicates share writes, but `:root` evaluates in isolation.

For a missing error, Rust follows nested union arms through their shared
suffix to the next binding access. A capture there sees only common
outputs. Pinned Java `4a9450b` accepts the `streamed_error_effects` cases
for nested convergence, wildcard continuation and root/traversal agreement
with either a resolved client or server error.

After `operation $e(-[error]->)`, a missing error could be a client.
Rust therefore rejects both `:not(${e} [trait|error=client])` and
`:not([var|e|trait|error=client])`. Java `4a9450b` reports only the
unresolved reference for both.
Appending `$x(*)` or `${e}` inside the first negation, or wrapping its
argument in `:test`, still rejects the target in Rust. Speculative writes
are visible only within the probe. Java `4a9450b` reports only the
unresolved reference for the `$x(*)` case.

Java `4a9450b` also reports only `Target.UnresolvedShape` for these
selectors on `@mark operation S { errors: [Missing] }`. Rust additionally
reports `InvalidTraitTarget` because the negated path remains possible:

- `operation :not(:root(operation -[error]-> [trait|error=client]) $x(*))`
- `operation $e(-[error]->) :not(:not(${e} [trait|documentation=foo]) $x(*))`
- `operation $e(-[error]->) :not([@: S = @{var|e|trait|documentation}])`

With `errors: [A, B]`, Java reports two unresolved references for
`operation $a(-[error]-> [id|name=A]) $b(-[error]-> [id|name=B]) :not([var|a|trait|error=client] [var|b|trait|error=server] $x(*))`.
Rust also rejects the target: A and B can differ. Capturing A twice
instead rules out the mixed choice.

Java `4a9450b` reports only `Target.UnresolvedShape` for the following
cases. Rust agrees on the first two:

- `operation $s(*) :not(:not(${s}))` on `@mark operation S {}` with
  `operation Other { errors: [Missing] }`.
- `operation :not(:root(operation -[error]-> [trait|error=client]) $x(*) [trait|error=server])`
  on `@mark operation S { errors: [Missing] }`. The same endpoint cannot
  be both client and server.
- On that same operation, Rust also reports `InvalidTraitTarget` for
  `operation $e(-[error]-> [trait|error=client])` followed by `:not(${e})`
  or `[var|e ?= false]`, and for `operation :not($e(-[error]-> [trait|error=client]) ${e})`.
  Possible membership prevents proving absence. With `Missing` resolved,
  both implementations reject these selectors for client and accept for server.

Java `4a9450b` also reports only `Target.UnresolvedShape` for these two
selectors on the same operation:

- `operation :not(:root(operation $e(-[error]-> [trait|error=client]) ${e}) $x(*) [trait|error=server])`
  Rust agrees. The capture emits only clients. Both accept either resolution.
- `operation $e(-[error]-> [trait|error=client]) :topdown(*, ${e})`
  Rust also reports `InvalidTraitTarget` because a client could disqualify
  the operation. Both reject a resolved client and accept a resolved server.

For `@mark operation S { errors: [Missing] }`, pinned Java `4a9450b` and
Rust report only the unresolved reference for these selectors. Both accept
all three with `Missing` resolved as either client or server:

- `operation $e(-[error]-> [trait|error=client]) :topdown(*, [var|e] :not(${e}))`
- `operation $e(-[error]-> [trait|error=client]) :not([var|e] :not(${e}))`
- `operation $e(-[error]-> [trait|error=client] < operation) :not(${e} -[error]-> [trait|error=server])`

The projection and read agree on membership. Returning to the operation
preserves the choice for `Missing`; a different error could still be server.

Pinned Java accepts both resolutions of `Missing` for
`operation $e(-[error]-> [trait|error=client]) :not([var|e] :not(-[error]-> [trait|error=client]))`.
The inner traversal sees the same error, including inside `:root`; the
root cannot read the outer `e`. Complementary `:is` arms must reach the
same shape before the next binding access. `:test` only needs a witness
for each value.

For `errors: [A, B]`, Java accepts all four resolutions when a capture
of `S` requires A client or B server and a negation excludes A server
with B client. Rust keeps up to eight alternatives per captured shape
and eight pins per retained alternative. Overflow can establish a possible
match but cannot prove coverage. Both projected trait counts are positive:
`= 0` fails with the projection on either side.

For captures `a` and `b` of A and B, Java `4a9450b` accepts
`:test([var|a|trait|error=client], [var|b|trait|error=client], [var|b|trait|error=server])`
and the equivalent `:is` for all four resolutions. The two B arms cover
both values even after checking A. A later test arm cannot write a capture.

If `:recursive` reaches S through either client error, a read of S can
still find A server and B client. Java rejects the negated read only for
that resolution, in either arm order. Rust propagates new conditions to
descendants while ordinary traversal emits each vertex once.

Java `4a9450b` accepts both resolutions of `Missing` for these cases
after `operation $a(-[error]->)`:

- `:test(:is([var|a|trait|error=client], $x(*)), string) :not([var|x] [var|a|trait|error=client])`.
  Only server reaches the store, also when the union qualifies `:topdown`.
- `$x(*) :not([var|a|trait|error=client] $x(integer) integer) :not([var|x] [var|a|trait|error=client])`.
  The failed predicate clears `x` only for client.
- `$c(:recursive(:is(operation [var|a|trait|error=client], operation)) $x(:not([var|x]))) [var|x]`.
  The second discovery adds only server. Each resolution toggles `x` once.

With the same prefix, Java `4a9450b` rejects
`$x(*) :test(:not([var|a|trait|error=client] $x(integer) integer)) [var|x]`
only for client. The nested predicate clears `x` before failing.
Moving the first store inside the negation has the same outcome:
`:not($x(*) [var|a|trait|error=client] $x(integer) integer) [var|x]`.
The failed predicate creates `x` for both resolutions, then clears it
only for client.

Java `4a9450b` accepts
`:not($x(*) :is([var|a|trait|error=client] $x(integer) integer, [var|a|trait|error=server] $x(integer) integer, [var|x]))`
for both resolutions. Each failed arm clears `x` before the final read
in its own resolution. Removing either arm leaves a witness only for
the omitted resolution.

With `x` initially empty, capturing that same predicate body in `$y(...)`
instead of negating it leaves both `x` and `y` empty. Java `4a9450b`
rejects `[var|y]` for both client and server. Replacing the final
`[var|x]` with `operation` populates `y` but still leaves `x` empty.

Java `4a9450b` rejects the same body as a direct union or inside `:test`
for both resolutions. With only the client clear, `[var|x]` emits the
operation for server. A client arm emitting `${a}` can still converge
with that operation through `:is(< operation, operation)`.

Java `4a9450b` also rejects both resolutions when `:recursive` wraps
the union that clears `x`. A `:root` emitting the error for client and
the operation for server matches both after `:is(< operation, operation)`.
The root's captures stay private.

For `operation $e(-[error]-> [trait|error=client]) :not(${e} $x(*) integer) [var|x ?= false]`,
Java rejects a resolved client and accepts a resolved server. Rust accepts
the missing error: only a speculative read of `e` could introduce `x`.
Appending `:is(*, [var|unset])` or putting the negation inside that union
preserves this recovery rule. Conditional writes to existing names remain visible.

Java `4a9450b` accepts both resolutions when a variable-free `:root` emits
the client error or the server operation and `:is(< operation, operation)`
converges before `$x(*) [var|x]`. Replaying `${x}` gives the same result.

Complementary writes on the same input establish `x` even if both arms
fail after writing. Java rejects `[var|x ?= false]` for both resolutions
when each arm stores `*`. The same coverage can come from separate
recursive discoveries. An empty assignment counts as a write, not a member.
Repeating a client-only write or reaching it only on a client recursion
still leaves the name private for a missing error; Java rejects the
absence check on a resolved client and accepts it on a resolved server.

Different inputs can also establish `x` by capturing the same operation.
With `a` bound to the error, Java `4a9450b` accepts `[var|x]` and rejects
`[var|x ?= false]` after
`:not(:is(${a} [trait|error=client] $x(< operation), [var|a|trait|error=server] $x(*)) integer)`
for both resolutions. If the client arm captures the error instead, Java
still rejects absence. Rust keeps the speculative name private when neither
the input nor the captured shape is common to both paths.

After both arms capture the operation, a third arm
`${a} [trait|error=client] $x(*)` replaces it only for clients. Java
`4a9450b` rejects `[var|x ?= false]` for both resolutions. Rust retains the
established name even when the two resolutions no longer share a member.

Java rejects `operation :not(:root(operation $e(-[error]-> [trait|error=client]) ${e}) [trait|error=client])`
only for client. The root keeps `e` private, but the emitted error retains
its client condition even after traversing back through the operation.

`:in(:is([var|a|trait|error=client], $x(*)))` writes `x` only for
server. A different output vertex cannot stop the membership check.

For `errors: [A, B, C]`, Java accepts
`operation $all(-[error]->) $c(-[error]-> [trait|error=client]) [@: @{var|c|id} {<} @{var|all|id}]`
in all eight resolutions. Every possible client ID is in the known set.
The proper subset comparison fails when all three errors are clients.
Java also accepts `:not([var|c|id|namespace != example])` in all eight
resolutions. Membership is optional, but every namespace is `example`.

With `a` bound to the sole error, Java `4a9450b` accepts
`:test(${a} [trait|error=client], ${a} [trait|error=server])` for both
values. In `:test([var|a|trait|error=client], $x(*)) [var|x]`, only a
server reaches the store. Likewise, clearing `x` on a client path leaves
the previous value readable on a server path, in either union order.

Java `4a9450b` accepts
`:test(:not([var|a|trait|error=client] $x(*)) $x(*) integer, [var|x])`
for both resolutions. The negated arm writes `x` for client and its suffix
writes `x` for server. The sibling reads both writes. Without the suffix,
`:test(:not([var|a|trait|error=client] $x(*)), [var|x])` still succeeds.
Appending `[var|x ?= false]` then fails only for a resolved client. For a
missing error, Rust keeps that speculative-only name inside `:test`.

For a service and its operation sharing one error, Java accepts
`service $e(:topdown(:test(service -[error]-> [trait|error=client])) operation) :not(${e} -[error]-> [trait|error=server])`
for both values. The operation inherits the service's client condition.

The [named probes](../../tests/integration/selectors.rs) use this body
under `$version: "2.0"` and `namespace example`:

```smithy
@trait(selector: "structure $s(*) > member ${s}") structure mark {}
@mark structure A { a: String }
structure B { b: String }
```

Pinned Java and Rust accept the selector above. Filtering the member with
`[id|member=b]` rejects `@mark` (Java `TraitTarget` at 4:1). Both members
target `String`; a predicate there must still see the correct starting
shape. `structure :test(:is($s(*), $s(integer))) [var|s]` succeeds because
the first emission ends the test before the second branch can clear `s`.

Both accept `structure :not(:is($s(*), $s(integer)) :root([id=example#Missing])) [var|s]`.
The root needs only the first union emission, even when its result is empty.
Replacing the root with `integer` resumes the second arm and clears `s`.
Wrapping the union in `:recursive` still preserves the first write in
both implementations. The same rule stops `:topdown(*, $s(*) integer)`
at the service before an empty root, leaving `s` bound to the service.

Pinned Java also accepts `structure :test(:recursive(:is($s(*), $s(integer)))) [var|s]`.
Reversing the alternatives produces `TraitTarget` at 4:1. Each discovery
reaches the predicate immediately; recursive expansion follows FIFO order.
With `@mark service Api { operations: [Get] }` and `operation Get {}`,
`service :test(:topdown(*, $s(*) integer)) [var|s|id|name=Api]` succeeds.
Adding `operation` inside the test after `:topdown` makes it fail: the
child overwrites `s` only if the parent did not end the test.

With 48 members in `x`, repeating `${x} $s(*) $y(< structure > member :not(:in(${s})))`
twice or three times before `integer` inside `:not` leaves both captures
nonempty and `s` outside `y` in Java and Rust. Rust visits `m047` last;
Java rejected `[var|s|id|member=m047]` after two repetitions.
The three-repeat Rust debug test timed out at 8 s before excluding unread
overwrites from cache keys and took 107–182 ms afterward (three runs).

With `member` after each `${x}` or an unrelated operation referencing a
missing error, three repetitions again exceeded 8 s. After checking that
the first emission reaches the stores unconditionally, debug timings
over three runs were:

| 48 members | Two repetitions | Three repetitions |
| --- | ---: | ---: |
| Unrelated missing error | 417–477 ms | 726–1,408 ms |
| `member` filter | 102–169 ms | 110–215 ms |

With both changes, three repetitions took 1,241–1,917 ms. Pinned Java
with the unrelated error resolved also kept both captures nonempty and
`s` outside `y`.

With `[id|member!=m000]` after each read, the first member fails the
filter. Finding the first member that passes the entire independent prefix
reduced three repetitions from an 8 s timeout to 40–79 ms (three debug
runs). Excluding `m046` took 47–90 ms. Java also kept both captures
nonempty and `s` outside `y` when excluding `m000`.

For `service :topdown(resource) operation`, binding `Get` directly to
`Api` and through resource `R` leaves `Get` unqualified on its first visit.
Java reports `TraitTarget` and `SingleOperationBinding` on `@mark operation Get {}`.

With `@mark structure A { a: String, b: String }`, pinned Java accepts
`structure :test(~> :is([id|member=b], string) $s(*)) [var|s|id|member=b]`.
The [walker](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/neighbor/Walker.java#L158-L195)
visits both members before `String`. `:topdown` instead visits descendants
before siblings.

`structure $s(*) [var|s|id|(first)|name=A]` selects `A`. Replacing
`name=A` with `bogus ?= false` throws `SelectorException` in Java, as
does `[@var|s: @{id|bogus} ?= false]`. Rust reports `InvalidTraitSelector`
at definition time, even for an unset variable. Each scoped operand starts
on one element, so `[@var|s|id: @{(first)|name}=A]` is invalid too.

Rust rejects `[@: @{var|missing|(first)} {=} @{var|unset}]`: `(first)`
consumes even an empty projection, so the left operand is absent. Pinned
Java accepts it. Its [path lookup](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/selector/AttributeValue.java#L62-L75)
stops at the empty projection before applying `(first)`.

Adding `service Other { resources: [R] }` to the shared `Get` example
above removes `TraitTarget` in both implementations. The second service
reaches `Get` through `R` first. The duplicate binding error remains.
