# Mixed Smithy 2.0 and 2.1 service

See the [grammar coverage matrix](grammar.md) for positive examples,
near misses and limits.

Run `bash ../assembly/check.sh` here. [Pinned Java](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a)
assembles `api.smithy`, `types.smithy` and `../protocol-index/indexed.smithy`
in both orders. `model.json` is its unmodified JSON AST. The service uses
tagged metadata, nonascending member indexes and an inline list shared
between the request map and response. `searchFilters` precedes `query`
so sorting by either member name or index changes the expected order.
`1. $query` takes `Label` from the imported 2.0 resource `Query`; the
resolved JSON stores the explicit target and index.

Rust reads the JSON and emits JSON and explicit Smithy 2.0 declarations.
Java reloads both and writes identical JSON and 2.1 IDL, then reloads its
IDL. Compare resolved definitions and member order, not trait object key
order. The Rust parser still rejects 2.1; this test never rewrites headers.

JSON retains generated IDs. Compare independently assembled inline targets
by structure, not generated suffix. Java flattens dots to underscores in
namespace tokens and rejects collisions. Rust escapes dots and underscores
separately, so `a.b#Name` and `a_b#Name` remain distinct.

## File version selection

`../assembly/check.sh` also runs the twelve named
[version probes](../../tests/integration/versions.rs). Each uses CRLF after
a Unicode comment. For each feature, compare the Rust byte range with the
Java diagnostic location or check the Java JSON projection.

| Header | Pinned Java | Public Rust parser |
| --- | --- | --- |
| omitted | rejects each feature | selects 2.0; rejects each feature |
| `2.0` | rejects each feature | rejects each feature |
| `2.1` | accepts all three | rejects the version value |
| `2` | accepts all three | selects 2.0; rejects each feature |

The probes check tagged bytes (`61` → `YQ==`), the synthetic list's
resolved element target, and the effective `smithy.protocols#idx` value.
Only the index probe loads the external protocol definitions. The last
two rows track the outstanding [version gate](https://github.com/Jacoby6000/rusty-smithy/issues/39).
