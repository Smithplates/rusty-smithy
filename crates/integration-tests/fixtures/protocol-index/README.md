# Verify protocol indexes (#37)

Load `indexed.smithy` as a separate document, not a prelude extension.
It is Smithy's unmodified [protocol trait model](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-protocol-traits/src/main/resources/META-INF/smithy/smithy.protocols.indexed.smithy)
(Copyright Amazon.com, Inc. or its affiliates, Apache-2.0).

Use JDK 25, Bash and curl. Set `root` to the
[pinned Java checkout](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a)
with `smithy-{model,utils,jmespath}` compiled into `classes` as in
`../assembly/check.sh`. Run from the workspace root:

```sh
mkdir -p target/tmp
export TMPDIR=$PWD/target/tmp
export SMITHY_JAVA_CP="$root/classes:$root/smithy-model/src/main/resources"
crates/integration-tests/fixtures/protocol-index/check.sh
```

The script fetches `smithy.protocols.indexed.smithy`, both trait providers
and `IndexedTraitValidator` at the pin. Expect no differences in these files.
Pass `--regenerate` only to replace all three, then review the diff:

- `events.txt`: acceptance and sorted events for each input assembled
  separately with the definitions (`severity ID shape line:column message`).
- `elided.json`: Java's native JSON AST for `elided.smithy` plus `indexed.smithy`.
- `../reconcile/bound.json`: the [repeated bound request](../reconcile#bound-member-targets)
  assembled in both file orders.

## Check continuity and recovery

Break duplicate index ties by member name. Locate gaps at the next index.
Java accepts explicit IDL `@idx(01)`. Rust follows the
[IDL number grammar](https://smithy.io/2.0/spec/idl.html#grammar-token-smithy-Number)
and rejects leading zeros in parsed and constructed indexes.

| Case | Java | Rust |
| --- | --- | --- |
| `conflict.smithy` | Only conflicting applications on `x` | Excludes `x` from continuity; reports out-of-range applications and independent sibling errors |
| `x` and `X` beside duplicate and missing sibling indexes | Only `ShapeIdConflict` | Excludes both spellings, defers gaps and checks unambiguous siblings |
| `recovery*.smithy` | Only the unresolved value or range failure on `x` | Also reports the duplicate on `b` and missing index on `y`; defers gaps a corrected index could fill |

In the last case, [uniqueness and coverage](https://smithy.io/2.0/spec/protocol-traits.html#idx-trait)
fail regardless of `x`.

## Compare conflicting traits

- Put `@indexed` and `@indexed(7)` on one service, or `@idx(1)` and
  `@idx("bad")` on a list member. Java reports only the conflict. Rust checks
  each value and each constructible application's selector without activating
  a disputed service policy.
- Pair `@indexed([Missing])` or `@idx([Missing])` with a valid application
  in either order. Java reports a `Model` conflict and a `SyntacticShapeIdTarget`
  danger. Rust also flags the wrong root type. An unresolved root reference
  alone supplies no type evidence.
- Dispute `@indexed` on a mixin member, `@idx` on a mixin root or
  `@eventHeader` on a member. Java reports only the conflict. Rust keeps
  declaration errors, excludes disputed values from inheritance and defers
  missing-index checks only for a possible disputed exemption.

## Check streaming exemptions

In `events.smithy`, expect no indexes on streaming blob and union references,
the event header or payload. The streaming union's variant remains indexed.

- Apply `@eventHeader` and `@eventPayload` to one member: Java reports
  `TraitConflict`. Two payload members or two members targeting streaming
  shapes fail `ExclusiveStructureMemberTrait`, even if one has an index.
  Repeat without `@indexed`: the same errors remain. Java's
  `IndexedTraitValidator` alone emits no events. Rust keeps the exemptions;
  general trait conflict and exclusivity checks fall outside #37.
- Numeric `eventHeader`, `eventPayload` and `streaming` annotations fail
  Java loading. Rust reports the missing index and, when collecting
  diagnostics, the malformed annotation.

## Trace inherited and elided indexes

- A missing inherited index names the consumer but points at the mixin
  declaration. An index on the mixin itself fails `TraitTarget`.
- In `elided.smithy`, check the resource identifier shared with a mixin
  and the resource property on inline I/O. Java writes the input index as
  an `apply` on the consumer; Rust parses shorthand directly. Compare
  expanded models against explicit targets and `@idx` applications.
- `elided-mixin.smithy` rejects an index on a mixin's own elided member.
  `elided-invalid.smithy` covers duplicate, missing and skipped indexes.
  Rust orders errors by shape ID, marks missing indexes at `$name` and
  omits Java's `MemberShouldReferenceResource` advisories.
- In `service.smithy`, follow the list to an unindexed union. Java calls
  it "Structure" in the diagnostic and ignores `Unreachable`.
- Neither implementation requires indexes on rejected service or resource
  targets. Rust also skips rejected member edges, including structure members
  targeting `Unit` or dedicated operation input/output. Java can report
  missing indexes alongside those member target errors.
