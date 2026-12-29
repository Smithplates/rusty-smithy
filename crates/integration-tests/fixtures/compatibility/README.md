# Round-trip a mixed Smithy 2.0 and 2.1 service

Run the [assembly checks](../assembly/README.md) from this directory with
JDK 25, Bash, curl and Cargo on Linux:

```sh
bash ../assembly/check.sh
```

Rust and [pinned Java](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a)
read `api.smithy`, `types.smithy` and `../protocol-index/indexed.smithy`
in both orders. Use the [grammar coverage matrix](grammar.md) to isolate
a production, near miss or limit.

## Verify the service and writer output

1. When Java starts the exchange, compare its first JSON AST with the
   unmodified `model.json`. Check tagged metadata and nonascending indexes.
   `searchFilters` precedes `query`; sorting by name or index changes that
   order. `1. $query` takes `Label` from the imported 2.0 resource `Query`.
   Resolved JSON records both target and index explicitly.
2. Match the generated map and list by incoming edges before comparing full
   models. The request map and response share one inline list. `Catalog`
   inherits its version from the imported 2.0 service mixin `Base`. Both
   writers must keep the mixin reference and write the version only on `Base`.
3. Reload each output without changing headers over four alternating hops
   per format (JSON and IDL).
   Rust defaults to explicit 2.0 declarations. Java and `to_idl_with_version`
   with `Version::V2_1` write inline 2.1 syntax. Require byte-identical
   repeated output **per writer**: Java retains trait object key order
   (`min`, `max`); Rust sorts it (`max`, `min`).

## Collection names and validation

JSON retains generated IDs. For independently assembled inline targets,
compare structure, not suffixes. Java replaces namespace dots with underscores
and rejects collisions. Rust escapes dots and underscores separately, keeping
`a.b#Name` distinct from `a_b#Name`.

If the 2.1 writer leaves a declaration explicit, check these conditions:

- **Name and stability.** The writer checks [Java's naming rules](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/LoaderUtils.java#L182-L241)
  and Rust's. Unknown names stay explicit. For each loader that would change
  IDs, the predicted model must validate and a second write must inline the
  same collections. A collision, failed validation or unstable rewrite keeps
  all collections explicit, including nested and shared targets.
- **References.** `renameShapes` rewrites matching shape and member IDs in
  JSON keys and string values. Check metadata (including top-level keys),
  trait applications and service versions for both loaders' spellings.
  `preserves_metadata_lookup_by_collection_id` uses the Java fixture's
  reloaded list or map target to look up metadata.
- **Service names.** Without services, compare full shape IDs. With a service,
  check each new Rust or Java name against declarations, service aliases and
  other generated names across namespaces, ignoring case. Even unrelated
  collections may stay explicit.

In `live_service_list_names`, Java `4a9450b` follows mixin edges in service
closures and names both lists of `Label` `_SyntheticListOf_Label`. Renaming
`b#Label` disambiguates only the elements. Rust considers the lists compatible
because their `@range` minima `0.0` and `-0.0` compare equal. Java reports
two `Service` errors for inline lists but accepts explicit declarations.

### Check when validation prevents inlining

Java `4a9450b` can detect name changes during validation. To preserve IDs
without running Java or external validators, the 2.1 writer keeps **all**
collections explicit for:

- Nonempty `shapeClosures`, `validators` or `severityOverrides` arrays.
  A new name can change closure membership, collide with a rename, match
  a validator or trigger `OperationNameAmbiguity` promoted to `DANGER`.
- `@metadata`, `@idRef` or `@traitValidators` anywhere. Java can reach a
  list through members of a referenced structure. Rust checks ordinary
  trait values and defaults, not typed metadata, operation examples or
  custom trait validators.
- Custom `@trait` selectors using variables, scoped assertions or attributes
  beyond trait presence and service version. Even `[id]` and `[id|name]`
  block inlining when Rust accepts both spellings. Loaders can disagree on
  synthetic traits, [empty projections](../selectors#variables) and numeric
  trait text.

Compare two examples from `live_validation_list_names`:

1. Java renames the list of `Label` to `_SyntheticListOf_Label`. Losing
   `internal` empties both captures. Java stops before `(first)` and reports
   `TraitTarget` on `S$x`; Rust consumes the empty projection and accepts
   the application.
2. Try `member:not(> list [id|name *= 'ListOf'] > member > [trait|box])`.
   Both loaders accept the explicit Rust list. After inlining, Java generates
   `_SyntheticListOf__Integer` and rejects `ns#S$items` with `TraitTarget`,
   even with the qualified trait ID. [Java's prelude](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/Prelude.java#L80-L86)
   adds `@box` to `Integer`; Rust's selector graph omits it.

Plain metadata and the protocol index selectors still allow inlining:
`:is(structure, union) :not([trait|mixin]) > member` depends on shape kinds,
trait presence and relationships, all unchanged by a collection rename.

Check sharing at scale with `many_mixed_version_consumers_share_nested_collections`.
It adds 1,024 bare-`2` structures in descending order. Both input orders must
reuse the request map and nested list. Rust reloads both formats and checks
declaration order in emitted IDL.

## File version selection

The runner includes twelve named [version probes](../../tests/integration/versions.rs)
with CRLF after a Unicode comment. On rejection, compare Rust's byte range
with Java's diagnostic location. On success, compare the same projection
in both models.

| Header | Pinned Java | Public Rust parser |
| --- | --- | --- |
| omitted | rejects each feature | selects 2.0; rejects each feature |
| `2.0` | rejects each feature | rejects each feature |
| `2.1` | accepts all three | accepts all three |
| `2` | accepts all three | selects 2.1; accepts all three |

Check tagged bytes (`61` → `YQ==`), the synthetic list's resolved element
target and the effective `smithy.protocols#idx` value. Only the index probe
loads external protocol definitions.

For both 2.1 spellings, six more probes check the generated Rust input shape
or metadata array. Java rejects the control at 1:24 with a [late version](../controls).
For [qualified IDs that look like tags](../tagged), Java treats `hello` as
invalid hex or throws on incomplete `demo#`.

## Pinned Java loader fixtures

The runner checks loader fixtures when it downloads Java. To run them
separately, set `SMITHY_JAVA_ROOT` to the pinned checkout and point
`SMITHY_LOADER` at its
[loader resources](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/test/resources/software/amazon/smithy/model/loader)
before running the ignored tests:

```sh
export SMITHY_LOADER="$SMITHY_JAVA_ROOT/smithy-model/src/test/resources/software/amazon/smithy/model/loader"
cargo test --locked -p integration-tests --test integration assembly::upstream_ -- --ignored
```

Treat these as loader comparisons, not a 2.1 conformance suite:

- Fifteen cases compare assembled IDL with adjacent Java JSON and reload
  both Rust formats. The `-use` fixture omits `foo.example#Widget`; the test
  supplies the same string definition to both inputs.
- Three negative cases check the unresolved target and its exact span.
- Java defaults to 1.0, rejecting unversioned inline input, `@mixin` and
  resource properties. Three Rust tests compare each original with explicit
  2.0 and reload both formats. Rust excludes explicit 1.0 and legacy `set`.
- Two protocol cases, `valid/2/member-indexes.smithy` and
  `valid/2.1/member-indexes.smithy`, declare a minimal `idx` trait. Rust
  enforces continuity and range, rejecting the gap and oversized index respectively.
