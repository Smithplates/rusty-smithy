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
paths including `(keys)`, `(values)` and `(length)`. Unknown functions
yield no shapes as specified. Variables, scoped assertions, other attribute
functions are errors. Unknown relationship identifiers match no edges;
Java also logs a warning. The resolved model expands mixins without
retaining mixin edges, so `>`, `<` and `~>` cannot traverse them.
Nesting is capped at 100 levels including the outer expression, matching
Java (99 nested `:test` calls pass; 100 fail). Traversal uses visited sets, not recursion
over the model. The prelude catalog excludes documentation and synthetic
traits, so they are unavailable on prelude shapes.

Like Java `4a9450b`, the selector graph derives `smithy.synthetic#enum`
from effective string enum members and exposes `smithy.api#enum` as a lookup
alias. `@mark enum E { X }` matches `[trait|enum]` and `[trait|(length)=2]`.
The synthetic entry is absent from stored traits and interchange. Integer
enums do not receive it. For a map key `enum Key { X }`, Java accepts
`[trait|enum ?= true]`, `[trait|(keys)=smithy.synthetic#enum]` and
`[trait|(length) >= 1]`. A plain `string Key` fails all three. Rust
preserves these guarantees when probing a missing key as an enum, without
assuming a member name or wire value.
For `X` and `LONG = "wire"`, Java `4a9450b` accepts `?= true` on
`trait|enum|(values)` and its `name` and `value` fields. Both fields have
positive length, and the entry has at least two keys. Neither entry has
documentation. Java rejects an empty wire value with `EnumShape`.
The resolved map key also matches `[trait|enum|(values)|value != '']` and
`[trait|enum|(values)|name|x ?= false]`. Rust preserves both facts when
recovering a missing key; optional `documentation`, `deprecated` and `tags`
remain uncertain.
The synthetic list and entry compare as empty text, like resolved arrays
and objects. Their `name` and `value` fields still compare as nonempty text.
An enum wire value also matches the empty prefix, suffix and substring in
Java `4a9450b`. Rust preserves all three comparisons when the key is missing.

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
`[trait|error != client, server]` likewise holds for any required error
value. Rust checks the entire comparison against both legal values.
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
