# Protocol indexes (#37)

`indexed.smithy` is the unmodified [protocol trait model](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-protocol-traits/src/main/resources/META-INF/smithy/smithy.protocols.indexed.smithy)
from Smithy (Copyright Amazon.com, Inc. or its affiliates, Apache-2.0).
Load it as a separate document, never as a prelude extension.

From the workspace root with JDK 25, Bash and curl, set `root` to the
[pinned Java checkout](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a)
with `smithy-{model,utils,jmespath}` compiled into `classes` as in
`../assembly/check.sh`.

```sh
mkdir -p target/tmp
export TMPDIR=$PWD/target/tmp
export SMITHY_JAVA_CP="$root/classes:$root/smithy-model/src/main/resources"
crates/integration-tests/fixtures/protocol-index/check.sh
```

The script fetches the pinned `smithy.protocols.indexed.smithy`, both trait
providers and `IndexedTraitValidator`. It assembles each input separately
with those definitions. `events.txt` records acceptance and all sorted
events as `severity ID shape line:column message`. `elided.json` is Java's
native JSON AST for `elided.smithy` plus `indexed.smithy`. The check also
assembles the [repeated bound request](../reconcile#bound-member-targets) in
both file orders and compares `../reconcile/bound.json`. Pass `--regenerate`
to refresh all three outputs.

- Duplicate indexes break ties by member name. Gaps point at the next index.
- In `conflict.smithy` Java reports only the conflicting applications on `x`.
  Rust likewise excludes `x` from continuity checks, while still reporting
  out-of-range applications and independent sibling errors.
- With `@indexed` and `@indexed(7)` on one service, or `@idx(1)` and
  `@idx("bad")` on a list member, the Java pin reports only the trait
  conflict. Rust checks each value and each constructible application's
  selector, but does not activate a conflicting service policy.
- In either order, `@indexed([Missing])` and `@idx([Missing])` competing
  with valid applications produce a `Model` conflict and a
  `SyntacticShapeIdTarget` danger in Java. Rust also diagnoses the wrong
  root type. An unresolved root reference alone supplies no type evidence.
- The pin likewise reports only the conflict for a disputed mixin member
  `@indexed`, mixin root `@idx`, or member `@eventHeader`. Rust keeps
  declaration errors, omits disputed values from inheritance and defers
  missing-index checks only where a disputed exemption could apply.
- For `x` and `X` alongside duplicate and missing sibling indexes, Java
  reports only `ShapeIdConflict`. Rust excludes both spellings from index
  comparisons and defers gaps while checking unambiguous siblings.
- In `recovery*.smithy` the pinned Java assembler reports only the unresolved
  value or range failure on `x`. Rust also reports the duplicate on `b` and
  missing index on `y`: [uniqueness and coverage](https://smithy.io/2.0/spec/protocol-traits.html#idx-trait)
  fail regardless of `x`. Rust defers gaps that a corrected index could fill.
- The Java pin accepts explicit IDL `@idx(01)`. Rust follows the
  [IDL number grammar](https://smithy.io/2.0/spec/idl.html#grammar-token-smithy-Number)
  and rejects leading zeros in parsed and constructed index numbers.
- An inherited missing index names the consumer but points at the mixin
  declaration. An index on the mixin itself fails `TraitTarget`.
- `events.smithy` omits indexes on streaming blob and union references,
  an event header and an event payload. The streaming union's variant
  still has an index.
- Java rejects `@eventHeader` and `@eventPayload` on the same member with
  `TraitConflict`. Two payload members or two members targeting streaming
  shapes fail `ExclusiveStructureMemberTrait`, even if one member has an
  index. These errors also occur without `@indexed`. Running the pinned
  `IndexedTraitValidator` alone on these models emits no events. The Rust
  index pass preserves the exemptions; general trait conflict and
  exclusivity validation is outside #37.
- `service.smithy` reaches an unindexed union through a list. Java calls
  it "Structure" in the diagnostic and ignores `Unreachable`.
- `elided.smithy` indexes a resource identifier shared with a mixin and
  a resource property on inline I/O. Java writes the input index as an
  `apply` on the consumer. Compare expanded models against explicit targets
  and `@idx` applications. Until the 2.1 gate opens, Rust supplies shorthand
  digits through the public AST and checks the syntax in parser preview tests.
- `elided-mixin.smithy` rejects an index on a mixin's own elided member.
  `elided-invalid.smithy` covers duplicate, missing and skipped indexes.
  Rust orders errors by shape ID, highlights missing indexes at `$name`
  and omits Java's `MemberShouldReferenceResource` advisories.
- Java rejects numeric `eventHeader`, `eventPayload`, and `streaming`
  annotations during loading. Rust reports the missing index and, in
  diagnostic collection, the malformed annotation.
- Both reject invalid service and resource edges without requiring indexes
  on the rejected targets.
- Rust skips missing-index checks on rejected member edges, including
  structure members targeting `Unit` or dedicated operation input/output.
  Java reports those target errors separately and can also report missing indexes.
