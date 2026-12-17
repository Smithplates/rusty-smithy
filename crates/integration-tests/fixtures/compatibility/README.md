# Mixed Smithy 2.0 and 2.1 service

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
