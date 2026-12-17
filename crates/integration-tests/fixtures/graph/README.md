# Recursive service validation (Smithy 2.0)

`Tree → Read → ReadInput → Node → Branch` reaches `Branch$label`.
`Node$next` and `Branch$parent` are optional, so both cycles can terminate.
The [selector](https://smithy.io/2.0/spec/selectors.html) keeps the member
whose target is a string. Its `@rank(5)` is at the inclusive upper bound.

Java `4a9450b5a32d46e16cec876c0c1c0ec0948d593a` accepted `service.smithy`
without events. [Rust tests](../../tests/integration/graph.rs) compare the
assembled model with Java's `model.json` and round-trip Rust JSON and IDL.
Java writes `range` keys `min,max`; Rust writes `max,min`.

From this directory with JDK 25 and the [pinned classpath](../../../rusty-smithy-interpreter/prelude/README.md#verify-or-regenerate):

```sh
work=$(mktemp -d)
java ../assembly/Interchange.java "$work/output" service.smithy
cmp "$work/output/model.json" model.json
touch "$work/empty.smithy"
sed 's/\[Read\]/[Missing]/' service.smithy > "$work/sole.smithy"
java ../protocol-index/Events.java "$work/empty.smithy" service.smithy "$work/sole.smithy"
```

The empty definitions file lets `Events.java` assemble each input independently.
Repeat with these single edits to `service.smithy`. Java events are `ERROR`
unless noted. Shape IDs omit `example.graph#`.

| Edit | Java event, shape and location | Rust |
| --- | --- | --- |
| `label: Integer` | `TraitTarget` Branch$label 42:5 | `InvalidTraitTarget` |
| `root: String` | `TraitTarget` Branch$label 42:5 | `InvalidTraitTarget` |
| `operations: []` | `TraitTarget` Branch$label 42:5 | `InvalidTraitTarget` |
| Delete `)` inside selector string | `Model` rank 4:18 | `InvalidTraitSelector` at decoded offset 43 |
| `@rank(6)` | `TraitValue.Target.InvalidRange` Branch$label 42:5 | `InvalidTraitValue` |
| Prefix `label` with `@recommended` | `TraitConflict` Branch$label 44:18 | `ConflictingTraits` on `@recommended` |
| Require `next` | `ShapeRecursion` Node 34:1 | `InvalidRecursion` on Node |
| Require `parent` | `ShapeRecursion` Node 34:1 and Branch 40:1 | `InvalidRecursion` on both names |
| `[Read, Node]` | `Target` Tree 8:1 | `InvalidRelationship` on Node |
| `[Read, Missing]` | `Target.UnresolvedShape` Tree 8:1; `DANGER SyntacticShapeIdTarget` 10:24 | `UnknownTarget` on Missing |

## Assembly recovery for a broken service operation

Replacing `[Read]` with `[Missing]` produces the same Java relationship
events as `[Read, Missing]`, with the `DANGER` at 10:18. Rust reports only
`UnknownTarget`. `[ReadOutput]` produces Java `Target` on Tree 8:1 and Rust
`InvalidRelationship`. Both edits previously caused a second Rust error on
`@rank(5)` because the service could no longer reach `Branch`.

A declared unresolved operation satisfies
`service:test(-[operation]-> operation)` and defeats its negation even
when other errors block concrete repair. The placeholder cannot supply
an operation's input or output. A target that needs the declared service
operation must still match without invalid entity, operation, or aggregate member
relationships. For a selector from `Api` through `Read` to a marked integer
map key, pinned Java reports `TraitTarget` after the map key is changed to
`String` and the missing operation is defined.
Illegal `Unit` targets on structure, list, or map members and relationships
declared on a resource mixin also cannot supply this evidence. A union's
`Unit` target remains valid, and enum members have no target edge.
Targets that match without declared service operations keep their original
result, even for another application of the same selector.
Probing excluded edges under negation does not change the choices for an
unresolved error's `@error` value.
Excluded edges can still defeat negation during evidence checks. For
`service:is(:test(-[operation]-> operation):test(-[resource]-> string), :not(-[operation]-> operation))`,
an unresolved operation and a string in `resources` cannot make either
alternative valid. After both relationships are corrected, pinned Java
reports `TraitTarget` on `@mark`; Rust reports `InvalidTraitTarget` before
and after correction.
Pinned Java reports only the unresolved references and syntactic ID
events with `Api.operations: [Missing]`, whether `Other` is absent,
references `Absent`, or shares `Missing`. Java accepts the positive
selector with a valid binding and reports `TraitTarget` with `operations: []`.
After both operations are defined, Java reports `TraitTarget` on `Api`
for the negated selector.
When multiple operation references share a missing ID, their placeholder
retains every owner. A resource operation also listed by a service cannot
match `operation:not(<-[operation]- service)` during recovery.

Assembly retries selectors against a concrete operation only when the broken direct service
operation is the sole non-selector `Error` or `Danger`, including deferred
graph and metadata findings.
The binding must have exactly one authored reference, including across
repeated service declarations, and be absent from inherited operation sets
and mixin consumers. The service must have no other
effective operation, and exactly one operation
must be an eligible target. Assembly copies the model, replaces the invalid
edge and checks the corrected model's service, resource and operation
relationships, protocol indexes, defaults and trait values, including service closure checks.
The same selector validation runs on both graphs with separate predicate and
`:root` caches. If any previously matching application fails on the corrected
graph, assembly keeps all original selector errors. Otherwise it drops errors
only for applications that now match and reports the remaining errors in their
original order. The relationship error still prevents publication. Public
`validate_trait_selectors` uses the original bindings.

Append `@trait(selector: "service:test(") structure broken {}` to the
`[Missing]` case. Pinned Java reports `DANGER SyntacticShapeIdTarget` at
10:18 and `Model` on `broken` at 46:18. With `[Read]` only `Model` remains.
Rust reports `UnknownTarget` and `InvalidTraitSelector` (offset 13).
The unchanged syntax error does not invalidate the repair of `@rank(5)`.

When `b#Api` inherits `a#Base.operations: [Hidden]` and `a#Hidden` is private,
Rust reports `PrivateTarget` and retains `InvalidTraitTarget` on `b#Read`
for a selector requiring `Api` but excluding `Base`. Editing `Base` to bind
`b#Read` binds both services. Pinned Java reports only `TraitTarget` on
`b#Read` before and after that edit.

[Java stops after correctness errors](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/ModelValidator.java#L294-L302).
Rust continues. With `[Read, Missing]` **and** `label: Integer`, Java reports
only the relationship events; Rust also catches the independent selector
error. With `[Missing]` and any one of `label: Integer`, `root: String` or
an additional `operation Other {}`, Java still reports only the relationship
events. Rust retains `InvalidTraitTarget`: the first two edits still fail
after replacement and the third makes the replacement ambiguous.

With `Api.operations: [Missing]` and `Read.input: Text`, where `Text` is a
string, `service -[operation]-> operation -[input]-> string` cannot justify
`@mark` on `Text`: replacing `Missing` with `Read` would still leave an invalid
input. Likewise, a string in `Api.resources` cannot justify `@mark` through
`service:test(-[operation]-> operation) -[resource]-> string`. Pinned Java
reports `Target` for the wrong-kind edge along with the unresolved-operation
events in both cases. Rust also reports `InvalidTraitTarget` on `@mark`.

With `@mark service Api { resources: [Text] }` and `string Text`,
`service:test(-[resource]-> *)` matches independently of `Other.operations:
[Absent]`. Adding `Other` adds only unresolved-reference events in Java
and `UnknownTarget` in Rust. Both retain the resource error.

With `Api.operations: [Missing, Read]`, `Other.operations: [Absent]` and
`Read.input: Text`, the selector `service:test(-[operation]-> operation[id|name = Missing])
-[operation]-> operation -[input]-> string` relies on both a placeholder
and invalid input. Java reports the relationship events; Rust also rejects
`@mark` on `Text`. Define both missing operations and retarget the input to
`structure Request {}`: Java reports `TraitTarget` on `Text` and Rust reports
`InvalidTraitTarget`. The same holds for `output`.

An integer map key cannot justify a match through `map > member[id|member = key]
> integer`. An invalid or unresolved member target also cannot justify a match
through `structure:test(> member:not(> *))` merely because the member has no
resolved edge. With the broken operation binding and either member error, Rust
keeps `InvalidTraitTarget` alongside both underlying errors. Pinned Java
reports only relationship events for those broken models and reports
`TraitTarget` once the operation and member references are fixed.

A rejected member target cannot supply a typed placeholder to a
service-operation-dependent match, including an inaccessible private target
reported as `UnknownTarget`. A genuinely unresolved member retains its
possible target kinds. Resource operation bindings must satisfy their
identifier, property, and lifecycle trait requirements. A child resource
must retain its parent's identifiers. Binding checks identify invalid edges
before diagnostics are grouped, and excluded edges remain visible under
negation.

An invalid resource field cannot supply an elided member endpoint during
recovery. A lone unresolved supplier retains its identity and role even
when the other field is rejected. A rejected `for` target or an elision
with no supplier cannot support a match. An unresolved resource binding
or an eligible inherited target can still supply the field. A later
case-conflicting member cannot support a positive path; eligible siblings
still support paths to the same target. Pinned Java `4a9450b5` reports
only relationship events while an operation is missing.
With that operation defined, it reports `ShapeIdConflict` for the member
collision and `TraitTarget` for a numeric selector on a repaired string elision.

Duplicate or malformed explicit identifier aliases in an input or output
carrier exclude affected operation bindings during recovery. With `Missing`
defined, pinned Java reports `ResourceIdentifierBinding` for duplicate aliases,
`Model` for a numeric alias, and `TraitValue` for an empty alias.

For `properties: { used: T, unused: T }` with only `used` bound, the valid
field still supports `-[property]-> string`. With `Missing` defined, pinned
Java reports the unused field for direct and double-negated traversal, and
reports `TraitTarget` for single negation.

If both fields are unused and `T` is unresolved, the shared placeholder
cannot support direct or double-negated traversal but still defeats single
negation. Rust reports `InvalidTraitTarget` for all three selectors during
recovery. Pinned Java reports unresolved references without `TraitTarget`.

Resource edges rejected by containment validation, including edges that
close a cycle, cannot support a positive match during recovery. They
remain visible under negation. Other child edges can still supply evidence.
For a direct selector through self-containment with `Missing` unresolved,
pinned Java reports the cycle and unresolved operation. Rust also reports
`InvalidTraitTarget`.

When a service and a nested resource both bind an operation, the rejected
owner's operation edges cannot support recovery. They still defeat negation,
and the accepted owner can support a selector on its own. With `Missing`
defined, pinned Java reports `SingleOperationBinding` without `TraitTarget`
for a selector that requires both owners. Rust reports `InvalidTraitTarget`
for that selector during recovery with `Missing` unresolved.

A rejected operation binding in one service closure does not remove valid
evidence through a resource shared with another closure. Renaming the
conflicting service does not change either direct or double-negated matches
from the other service. With `Missing` defined, pinned Java reports
`SingleOperationBinding` only in the conflicting closure for both names.

Direct and root-based witnesses from several services can coexist even when
a third service rejects a binding on a shared resource. Duplicate containment
likewise affects only the closure with both paths; cycles still invalidate
their back edges in every closure. Pinned Java reports `SingleOperationBinding`
or `SingleResourceBinding` in the conflicting service after the unresolved
operations are defined, without a `TraitTarget` on the valid witnesses.

Traversal through a shared operation keeps the current service's exclusions,
including on a return to the resource. Reverse resource edges can still
reach every service that declares them. Reaching another service changes the
scope for subsequent traversal. With `Missing` defined, pinned Java reports
the duplicate binding without `TraitTarget` for the detour and for positive
reverse traversal; Rust rejects the detour during recovery.

An operation or child reached in reverse cannot supply evidence for a service
that rejects that binding. Another service can still use the same path, and
negation still sees the rejected binding. When both values of an unresolved
`@error` lead to the same trait target, recovery compares the final shape IDs
after following each branch in its own closure. Pinned Java accepts the
shared target for either concrete error value, reporting the duplicate
operation binding independently.

A reverse walk checks service scopes only when it reaches a service. A
predicate and its continuation can choose different services from the same
prefix; each service checks that prefix against its own exclusions.
Successive resource forks also check the same path, while another root
can still reach a shared child. A reverse walk can replace a provisional
resource scope at each ancestor. The next forward edge pins that scope, and
a service's scope survives detours until another service is reached.

Resource forks build their rejected bindings on first forward use or when a
checked reverse path needs them. An operation-only selector leaves unrelated
forks unbuilt, even when it starts at every shape in the model. Reverse-only
roots still check the earlier hops against their own exclusions.

Possible reverse traversal records exclusions without enforcing them. If
nested negation switches back to checked traversal, the destination must
validate the prefix as well as the new hops. An unrelated fork or service
can still use the same prefix.

Malformed-model recovery keeps up to four exact histories per traversal
position for resource forks and, independently, for service exclusions.
Each budget includes the empty history and has one overflow state.
Overflow preserves forward traversal and unscoped reverse edges.
It cannot prove a checked reverse entry for its scope kind
or establish absence under negation. This limit can discard a valid
witness in malformed models with many competing paths.
Pinned Java reports `ResourceCycle` for the fork once `Missing` is defined;
Rust reports `MultipleBindings` and rejects the dependent trait target
during recovery.

An owner reached only through a wrong-kind relationship cannot claim an
operation for selector evidence. Changing the name of that owner does not
change the eligible path. The diagnostic closure still reports duplicate
owners reached through the rejected relationship.

With `operations: [Missing]`, `resources: [R]`, and
`resource R { operations: [Read] }`, the selector
`service -[operation]-> operation ~> structure > member:test(> string)`
requires a direct service binding. Pinned Java reports `Target.UnresolvedShape`
and `DANGER SyntacticShapeIdTarget`. Rust reports `UnknownTarget` on `Missing`
and `InvalidTraitTarget` on `@rank(5)`: replacing `Missing` with `Read` would
bind `Read` twice (Java reports `SingleOperationBinding` for that replacement).
The same applies when `R` is nested. If `R` is reachable only through the
wrong-kind `operations: [R]` edge, replacing that edge introduces no duplicate.
Java reports `Target`; Rust reports only `InvalidRelationship` on `R`.

On `Read`, `operation:test(<-[operation]- service)` requires a service
binding and `operation:not(<-[operation]- service)` forbids one. Pinned Java
reports `TraitTarget` on the first application with `operations: []` and on
the second with `[Read]`. With `[Missing]`, Java stops after the relationship
events; Rust also retains `InvalidTraitTarget` on the first application.

For an `@indexed` service and `Read.input: Request`, replacing `[Missing]`
with `[Read]` makes `Request` match `service ~> structure` but brings its
unindexed `value` member into the service closure. Rust reports `MissingIndex`
on that member with `[Read]`; pinned Java with the
[protocol validator](../protocol-index) reports `IndexedTrait`. With
`[Missing]`, Rust keeps `InvalidTraitTarget` alongside `UnknownTarget`.
Adding `@idx(1)` to `value` makes the replacement valid and leaves only
`UnknownTarget` on `Missing`.
