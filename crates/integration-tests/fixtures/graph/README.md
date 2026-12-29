# Recursive service validation (Smithy 2.0)

Check the [valid service](#verify-the-service-and-round-trips) first. Then
[change one edge or trait](#compare-single-edits) and compare diagnostics.
If a broken operation changes a selector result, distinguish three checks:

- [Can assembly retry with a concrete operation?](#assembly-recovery-for-a-broken-service-operation)
- [What does an unresolved operation prove?](#check-the-declared-operation-role)
- [Which paths count?](#check-relationship-eligibility) Check
  [resource fields](#check-resource-bindings), [shared owners](#trace-shared-owners)
  and [reverse traversal](#follow-reverse-paths).

## Verify the service and round trips

From the workspace root, run the [Rust tests](../../tests/integration/graph.rs):

```sh
cargo test --locked -p integration-tests --test integration graph::
```

Compare **assembled models**, not serialized key order. Rust loads Java's
`model.json` and round-trips JSON and IDL. Java writes `range` keys
`min,max`; Rust writes `max,min`.

For the Java snapshot and event checks, use JDK 25 and the
[pinned classpath](../../../rusty-smithy-interpreter/prelude/README.md#verify-or-regenerate)
(`CLASSPATH` must include the compiled classes and model resources).
Run here:

```sh
work=$(mktemp -d)
java ../assembly/Interchange.java "$work/output" service.smithy
cmp "$work/output/model.json" model.json
touch "$work/empty.smithy"
sed 's/\[Read\]/[Missing]/' service.smithy > "$work/sole.smithy"
java ../protocol-index/Events.java "$work/empty.smithy" service.smithy "$work/sole.smithy"
```

Expect a silent `cmp`. The empty definitions file lets `Events.java`
assemble each input separately. Java `4a9450b5a32d46e16cec876c0c1c0ec0948d593a`
accepted `service.smithy` without events and rejected the
[sole missing operation](#assembly-recovery-for-a-broken-service-operation).

If the baseline fails, trace `Tree → Read → ReadInput → Node → Branch`
to `Branch$label`. Both cycles can terminate because `Node$next` and
`Branch$parent` are optional. The [selector](https://smithy.io/2.0/spec/selectors.html)
keeps the string-targeting member. Its `@rank(5)` equals the inclusive maximum.

## Compare single edits

Start each case from `service.smithy`. Make just the indicated edit in a
scratch copy and pass it in place of `"$work/sole.smithy"` to `Events.java`.
Java events are `ERROR` unless noted. IDs omit `example.graph#`.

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

Replace `[Read]` with **one** broken binding. Neither case should repeat
the former Rust error on `@rank(5)` when the service loses access to `Branch`.

| Replacement | Java | Rust |
| --- | --- | --- |
| `[Missing]` | Same events as `[Read, Missing]`, but `DANGER` at 10:18 | Only `UnknownTarget` |
| `[ReadOutput]` | `Target` on Tree 8:1 | Only `InvalidRelationship` |

[Java stops after correctness errors](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/ModelValidator.java#L294-L302).
Rust continues. Recovery can remove a secondary selector error, **never**
the relationship error. Assembly still withholds the model. Public
`validate_trait_selectors` always uses the original bindings.

### Decide whether a concrete retry is valid

1. Count non-selector `Error` and `Danger` findings, including deferred
   graph and metadata findings. The broken direct service operation must
   be the only one.
2. Count authored references across repeated service declarations. Require
   exactly one. The binding must be absent from inherited operation sets
   and mixin consumers. The service must have no other effective operation
   and exactly one operation must qualify as a replacement.
3. Replace the invalid edge in a copy. Check service, resource and operation
   relationships, service closures, protocol indexes, defaults and trait values.
4. Compare the same selector validation on both graphs with separate
   predicate and `:root` caches. If any previous match fails, keep **all**
   original selector errors. Otherwise drop only errors for new matches,
   preserving the order of the rest.

### Test the retry boundaries

- **Independent failure.** With `[Read, Missing]` and `label: Integer`,
  Java reports only relationship events. Rust also finds the selector
  error. Try `[Missing]` with `label: Integer`, `root: String` or an extra
  `operation Other {}`. Java again reports just relationship events.
  Rust keeps `InvalidTraitTarget`: the first two edits still fail after
  replacement; the third makes the choice ambiguous.
- **Malformed selector.** Append `@trait(selector: "service:test(") structure broken {}`
  to the `[Missing]` case. Java reports `DANGER SyntacticShapeIdTarget`
  at 10:18 and `Model` on `broken` at 46:18. Restore `[Read]` and only
  `Model` remains. Rust reports `UnknownTarget` and `InvalidTraitSelector`
  (offset 13). The unchanged syntax error allows recovery of `@rank(5)`.
- **Inherited binding.** Let `b#Api` inherit `a#Base.operations: [Hidden]`
  with private `a#Hidden`. For a selector requiring `Api` but excluding
  `Base`, Rust reports `PrivateTarget` and keeps `InvalidTraitTarget` on
  `b#Read`. Binding `Base` to `b#Read` binds both services. Java reports
  only `TraitTarget` on `b#Read` before and after the edit.
- **Lost match.** On `Read`, `operation:test(<-[operation]- service)`
  requires a service binding; `operation:not(<-[operation]- service)`
  forbids one. Java reports `TraitTarget` on the first with `operations: []`
  and the second with `[Read]`. With `[Missing]`, Java stops at relationship
  events. Rust keeps `InvalidTraitTarget` on the first application.
- **Indexes.** On an `@indexed` service with `Read.input: Request`, changing
  `[Missing]` to `[Read]` makes `Request` match `service ~> structure` but
  brings unindexed `value` into the closure. With `[Read]`, Rust reports
  `MissingIndex` there; Java with the [protocol validator](../protocol-index)
  reports `IndexedTrait`. With `[Missing]`, Rust keeps `InvalidTraitTarget`
  and `UnknownTarget`. Add `@idx(1)` to `value` and the replacement becomes
  valid, leaving only `UnknownTarget` on `Missing`.

**Duplicate binding control.** Use `operations: [Missing]`, `resources: [R]`
and `resource R { operations: [Read] }`. The selector
`service -[operation]-> operation ~> structure > member:test(> string)`
requires a direct service binding. Java reports `Target.UnresolvedShape`
and `DANGER SyntacticShapeIdTarget`. Rust reports `UnknownTarget` on `Missing`
and `InvalidTraitTarget` on `@rank(5)`. Substituting `Read` would bind it
twice (Java `SingleOperationBinding`), even for nested `R`. If only a
wrong-kind `operations: [R]` edge reaches `R`, replacing it creates no
duplicate. Java reports `Target`; Rust reports only `InvalidRelationship` on `R`.

## Check the declared operation role

Even when other errors prevent a concrete retry, an unresolved declared
operation satisfies `service:test(-[operation]-> operation)` and defeats
its negation. The placeholder proves the role, **not** an input or output.

- Try `Api.operations: [Missing]` with `Other` absent, referencing `Absent`
  or sharing `Missing`. Java reports only unresolved references and syntactic
  ID events. Java accepts the positive selector with a valid binding and
  reports `TraitTarget` with `operations: []`. Define both operations and
  Java reports `TraitTarget` on `Api` for the negated selector.
- Keep every owner of a shared missing ID. A resource operation also listed
  by a service cannot match `operation:not(<-[operation]- service)`.
- Preserve independent matches, even for another application of the same
  selector. With `@mark service Api { resources: [Text] }` and `string Text`,
  `service:test(-[resource]-> *)` matches independently of
  `Other.operations: [Absent]`. Adding `Other` adds only unresolved-reference
  events in Java and `UnknownTarget` in Rust. Both retain the resource error.

## Check relationship eligibility

For a match that needs the declared service operation, discard invalid
entity, operation and aggregate member relationships as positive evidence.
They can still defeat negation. Probing them under negation does not change
the possible values of an unresolved `@error`.

### Probe wrong-kind edges and negation

- With `Api.operations: [Missing]` and `Read.input: Text` targeting a string,
  `service -[operation]-> operation -[input]-> string` cannot justify `@mark`
  on `Text`. Substituting `Read` leaves an invalid input. A string in
  `Api.resources` likewise cannot justify `@mark` through
  `service:test(-[operation]-> operation) -[resource]-> string`. Java reports
  `Target` for the wrong-kind edge and unresolved-operation events in both
  cases. Rust adds `InvalidTraitTarget` on `@mark`.
- With `Api.operations: [Missing, Read]`, `Other.operations: [Absent]` and
  `Read.input: Text`, `service:test(-[operation]-> operation[id|name = Missing]) -[operation]-> operation -[input]-> string`
  needs both a placeholder and invalid input. Java reports relationship
  events; Rust also rejects `@mark` on `Text`. Define both missing operations
  and retarget the input to `structure Request {}`. Java reports `TraitTarget`
  on `Text`; Rust reports `InvalidTraitTarget`. Repeat for `output`.
- For `service:is(:test(-[operation]-> operation):test(-[resource]-> string), :not(-[operation]-> operation))`,
  an unresolved operation and a string in `resources` satisfy neither branch.
  Correct both relationships and Java reports `TraitTarget` on `@mark`.
  Rust reports `InvalidTraitTarget` before and after correction.

### Probe member targets

- An integer map key cannot support `map > member[id|member = key] > integer`.
  For a path from `Api` through `Read` to a marked integer key, Java reports
  `TraitTarget` after changing the key to `String` and defining the missing
  operation.
- A missing resolved edge on an invalid or unresolved member cannot by
  itself satisfy `structure:test(> member:not(> *))`. With the broken
  operation and either member error, Rust keeps `InvalidTraitTarget` and
  both underlying errors. Java reports only relationship events until the
  operation and member references are fixed, then `TraitTarget`.
- Reject typed placeholders for rejected targets, including a private user
  shape with `PrivateTarget`. Genuinely unresolved members retain possible
  target kinds. Illegal `Unit` targets on structure, list or map members and
  relationships on resource mixins do not count. A union may target `Unit`;
  enum members have no target edge.

## Check resource bindings

Identify invalid edges before grouping diagnostics. Check identifiers,
properties and lifecycle traits on operation bindings. Child resources
must retain parent identifiers. Rejected edges remain visible to negation.

### Elision and aliases

- Exclude invalid fields, rejected `for` targets and elisions without a
  supplier. A lone unresolved supplier keeps its identity and role even if
  the other field fails. An unresolved resource binding or eligible inherited
  target can still supply the field.
- Exclude the later case-conflicting member from positive paths, not
  eligible siblings reaching the same target. Java `4a9450b5` reports only
  relationship events while the operation is missing. Define it to see
  `ShapeIdConflict` for the collision and `TraitTarget` for a numeric
  selector on a repaired string elision.
- Duplicate or malformed explicit identifier aliases in input or output
  carriers exclude affected bindings. With `Missing` defined, Java reports
  `ResourceIdentifierBinding` for duplicates, `Model` for a numeric alias
  and `TraitValue` for an empty one.

### Properties and containment

| Case | Check during recovery | Java control |
| --- | --- | --- |
| `properties: { used: T, unused: T }`, only `used` bound | The valid field supports `-[property]-> string`. | Define `Missing`: unused field for direct and double-negated traversal; `TraitTarget` for single negation. |
| Both fields unused, `T` unresolved | The shared placeholder supports neither direct nor double-negated traversal but defeats single negation. Rust reports `InvalidTraitTarget` for all three. | Unresolved references without `TraitTarget`. |
| Rejected containment, including cycle-closing edges | Reject positive matches but retain edges under negation. Other children can still qualify. Rust adds `InvalidTraitTarget` for direct self-containment. | With `Missing` unresolved, cycle and unresolved operation for direct self-containment. |

## Trace shared owners

Check exclusions **per service closure**. For the following controls,
compare Rust recovery with `Missing` unresolved against Java after defining
the missing operations.

- **Service and nested resource bind the same operation.** Only the
  accepted owner supports a positive match. Rejected edges still defeat
  negation. A selector requiring both gives Rust `InvalidTraitTarget`;
  Java reports `SingleOperationBinding` without `TraitTarget`.
- **Shared resource.** Renaming the conflicting service leaves direct and
  double-negated matches from another service intact. Java reports
  `SingleOperationBinding` only in the conflicting closure for both names.
- **Several roots.** Direct and `:root` paths from several services can
  coexist even if a third rejects a shared resource's binding. Duplicate
  containment affects only the closure with both paths. Cycle back edges
  fail in every closure. Java reports `SingleOperationBinding` or
  `SingleResourceBinding` in the conflicting service without `TraitTarget`
  on the valid paths.
- **Detour through a shared operation.** Keep the current service's
  exclusions on return to the resource. Reverse edges can reach every
  declaring service; reaching another service changes the scope. Java
  reports the duplicate binding without `TraitTarget` for the detour and
  positive reverse traversal. Rust rejects the detour during recovery.

An owner reachable only through a wrong-kind relationship cannot claim
an operation for a selector. Renaming it leaves the eligible path intact.
The diagnostic closure still reports duplicate owners reached that way.

## Follow reverse paths

1. Check a reverse path against a service's exclusions when it reaches
   that service. An operation or child cannot support a service rejecting
   its binding. Another service may use the path; negation still sees the
   rejected binding. A predicate and its continuation may choose different
   services, each checking the same prefix.
2. At successive resource forks, check the same path. Another root can
   still reach a shared child. Each ancestor can replace the provisional
   resource scope until the next forward edge fixes it. Service scope
   survives detours until another service is reached.
3. For possible reverse paths, record exclusions without enforcing them.
   If nested negation resumes checked traversal, validate the prefix and
   new hops at the destination. Unrelated forks and services may still
   use the prefix.
4. If both values of an unresolved `@error` reach a common trait target,
   follow each branch in its own closure and compare final shape IDs.
   Java accepts the shared target for either concrete error value and
   reports the duplicate operation binding independently.

### Check traversal limits

Resource forks build rejected bindings on first forward use or on demand
for a checked reverse path. Even an operation-only selector starting at every
shape leaves unrelated forks unbuilt. Reverse-only roots still check earlier
hops against their own exclusions.

On malformed models, keep **up to four exact histories per traversal position**
for resource forks and independently for service exclusions. Each budget
includes the empty history and has one additional overflow state. Overflow
preserves forward traversal and unscoped reverse edges. It cannot prove
checked reverse entry for that scope kind or absence under negation. Many
competing paths can therefore hide a valid match. For the fork, Java reports
`ResourceCycle` once `Missing` is defined. During recovery Rust reports
`MultipleBindings` and rejects the dependent trait target.
