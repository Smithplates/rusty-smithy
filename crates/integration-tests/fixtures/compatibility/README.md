# Mixed Smithy 2.0 and 2.1 service

See the [grammar coverage matrix](grammar.md) for positive examples,
near misses and limits.

Run `bash ../assembly/check.sh` here. [Pinned Java](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a)
assembles `api.smithy`, `types.smithy` and `../protocol-index/indexed.smithy`
in both orders. `model.json` is its unmodified JSON AST. The service uses
tagged metadata, nonascending member indexes and an inline list shared
between the request map and response. `searchFilters` precedes `query`
so sorting by either member name or index changes the expected order.
`1. $query` takes `Label` from
the imported 2.0 resource `Query`; the resolved JSON stores the explicit
target and index. `Catalog` inherits its version from the imported 2.0
service mixin `Base`. Both writers must retain the mixin reference and
write the version only on `Base`.

Both implementations read the original inputs in both orders. Rust emits
explicit Smithy 2.0 declarations by default. `to_idl_with_version` with
`Version::V2_1` and Java both write 2.1 inline syntax. Each hop
reloads both formats without rewriting headers and compares the full model
after matching the generated map and list by their incoming edges.

Java preserves authored trait object key order (`min`, `max`), whereas
Rust sorts those keys (`max`, `min`). When Java starts, first compare its
output with `model.json`. Then require byte-identical repeated output from
each writer over four alternating hops, separately for JSON and IDL.

## Collection names and validation

JSON retains generated IDs. Compare independently assembled inline targets
by structure, not generated suffix. Java flattens dots to underscores in
namespace tokens and rejects collisions. Rust escapes dots and underscores
separately, so `a.b#Name` and `a_b#Name` remain distinct. The 2.1 writer
checks both [Java's naming rules](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/LoaderUtils.java#L182-L241)
and Rust's before removing a declaration. Unknown names stay explicit.
For each loader that would change IDs, the writer validates the predicted
model and checks that a second write would inline the same collections.
A collision, failed validation or unstable rewrite keeps all collections
explicit so nested and shared targets stay together.

`renameShapes` rewrites matching shape and member IDs in JSON keys and
string values. The writer checks metadata (including top-level keys),
trait applications and service versions for both loaders' spellings.
`preserves_metadata_lookup_by_collection_id` looks up metadata using the
reloaded list or map target from the Java fixture.

When the model contains a service, the writer checks each new Rust or Java
name against all declarations, service aliases and other generated names
across namespaces, ignoring case. This can keep unrelated collections
explicit. Without services, the check uses full shape IDs.

Java service closures follow mixin edges and can reject lists Rust considers
compatible. In `live_service_list_names`, Java `4a9450b` gives both lists
of `Label` the name `_SyntheticListOf_Label`. Renaming `b#Label` disambiguates
the elements only. Rust compares their `@range` minima `0.0` and `-0.0` as
equal. Java reports two `Service` errors for the inline lists and accepts
the explicit declarations.

Java `4a9450b` runs additional checks that can observe a new name. The 2.1
writer keeps **all** collections explicit when the model contains:

- Nonempty `shapeClosures`, `validators` or `severityOverrides` arrays.
  A generated name can change closure membership, collide with a rename,
  match a validator or trigger an `OperationNameAmbiguity` warning promoted
  to `DANGER`.
- Any application of `@metadata`, `@idRef` or `@traitValidators`, even on
  unrelated shapes. Java can follow a reference to a structure and select
  a list through its members. Rust checks ordinary trait values and defaults
  but skips typed metadata, operation examples and custom trait validators.
- Custom `@trait` selectors with variables, scoped assertions or attribute
  reads other than trait presence and service version. This includes direct
  `[id]` and `[id|name]` filters, even when Rust accepts both spellings.
  The loaders can disagree on synthetic traits,
  [empty projections](../selectors#variables) and numeric trait text.
  In `live_validation_list_names`, Java renames the list of `Label` to
  `_SyntheticListOf_Label`. Its name loses `internal`, leaving both captures
  empty. Java stops before `(first)` and reports `TraitTarget` on `S$x`;
  Rust consumes the empty projection and accepts the application.

For example, [Java's prelude](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/Prelude.java#L80-L86)
adds `@box` to `Integer`. Rust's selector graph omits it. In
`live_validation_list_names`, `member:not(> list [id|name *= 'ListOf'] >
member > [trait|box])` accepts the explicit Rust list in both loaders.
Inlining generates `_SyntheticListOf__Integer` in Java, which then rejects
`ns#S$items` with `TraitTarget`. The qualified trait ID has the same effect.

This fallback preserves IDs without running Java or external validators.
Plain metadata and the protocol index selectors still allow inlining:
`:is(structure, union) :not([trait|mixin]) > member` depends on shape kinds,
trait presence and relationships, all unchanged by a collection rename.

`many_mixed_version_consumers_share_nested_collections` extends the pinned
service with 1,024 bare-`2` structures in descending order. Both file orders
must reuse the request map and its nested list. Rust reloads both formats
and checks declaration order in the emitted IDL.

## File version selection

`../assembly/check.sh` also runs the twelve named
[version probes](../../tests/integration/versions.rs). Each uses CRLF after
a Unicode comment. For each feature, compare the Rust byte range with the
Java diagnostic location or check both assembled models against the same projection.

| Header | Pinned Java | Public Rust parser |
| --- | --- | --- |
| omitted | rejects each feature | selects 2.0; rejects each feature |
| `2.0` | rejects each feature | rejects each feature |
| `2.1` | accepts all three | accepts all three |
| `2` | accepts all three | selects 2.1; accepts all three |

The probes check tagged bytes (`61` → `YQ==`), the synthetic list's
resolved element target, and the effective `smithy.protocols#idx` value.
Only the index probe loads the external protocol definitions.

Six further probes cover both 2.1 spellings with a [late version](../controls)
and [qualified IDs that look like tags](../tagged). Rust checks the generated
input shape or the metadata array. Java rejects the control at 1:24, treats
`hello` as invalid hex, or throws on the incomplete shape ID `demo#`.

## Pinned Java loader fixtures

The assembly runner checks the loader fixtures when it downloads Java.
With precompiled classes, point `SMITHY_LOADER` at the
[loader resources](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/test/resources/software/amazon/smithy/model/loader)
in the pinned Java checkout:

```sh
export SMITHY_LOADER="$SMITHY_JAVA_ROOT/smithy-model/src/test/resources/software/amazon/smithy/model/loader"
cargo test --locked -p integration-tests --test integration assembly::upstream_ -- --ignored
```

Fifteen cases compare the assembled IDL with adjacent Java JSON and reload
both Rust formats. The `-use` fixture omits `foo.example#Widget`; the test
supplies the same string definition to both inputs. Three negative cases
check the unresolved target and its exact span. Two cases check the protocol
differences below.

The broader loader corpus is not a 2.1 conformance suite. In particular:

- Java defaults to 1.0 and rejects the unversioned inline input, `@mixin`
  declaration and resource properties fixtures. Three tests compare each
  original file with explicit 2.0 in Rust and reload both output formats.
  Explicit 1.0 and legacy `set` declarations are outside the supported IDL versions.
- `valid/2/member-indexes.smithy` and `valid/2.1/member-indexes.smithy`
  declare a minimal `idx` trait. Rust also enforces protocol continuity
  and range, rejecting the gap and oversized index respectively.
