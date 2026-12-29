# Reproduce HTTP request payload diagnostics

Run the [regression cases](../../tests/integration/http_method.rs) and
projection checks from the workspace root:

```sh
cargo test --locked -p integration-tests --test integration http_
cargo test --locked -p rusty-smithy-build http
```

Compare `rusty-smithy validate` with [Smithy Java 1.75.1, `4a9450b`](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/validation/validators/HttpMethodSemanticsValidator.java).
Print `Model.assembler()` events and exit 1 for `isBroken()`, 0 otherwise.
Rust previously accepted structurally valid requests even when Java reported
`DANGER`. Both now report `HttpMethodSemantics.UnexpectedPayload` at the
operation's `@http`. Expect one event naming the explicit payload member or
listing document members in sorted order.

| `example#Read` input | Java and native payload event | Both exits |
| --- | --- | --- |
| GET, `gEt`, HEAD, TRACE, DELETE with a document | `DANGER` | 1 |
| GET with `@httpPayload` | `DANGER` | 1 |
| GET with empty input, label, query, query map, header or prefix headers only | None | 0 |
| POST, PUT, PATCH, OPTIONS or CUSTOM with a document | None | 0 |
| GET document with exact or parent suppression | Java `SUPPRESSED`, native omitted | 0 |
| GET document with a partial ID, trailing dot, sibling or child ID | `DANGER` | 1 |
| GET document with a `WARNING` severity override | `DANGER` | 1 |

## Check suppression and effective bindings

Try both `@suppress` and namespace metadata with the exact ID or its parent
`HttpMethodSemantics`. Suppressing a shared input or a neighboring operation
leaves `Read` visible. Remove `@suppress` or `@httpQuery` in a projection:
native and JVM-backed builds blocked generation (exit 1). Each `build-info`
report retained one payload `DANGER` and one independent
`HttpResponseCodeSemantics` warning for a 204 response with a document.

With `@httpQuery(example#Missing)`, expect an unresolved reference and exit 1
in both implementations. The query member stays out of the document even
through `apply` or mixins. `@httpLabel(Missing)` and `@httpQueryParams(Missing)`
require objects. Their trait errors block both HTTP checks, even on another operation.

## Distinguish historical binding errors

At both `ecf09438` and `2f9073cb`, Rust accepted these
[invalid payload bindings](https://smithy.io/2.0/spec/http-bindings.html#http-payload-binding)
on GET with `@suppress(["HttpMethodSemantics.UnexpectedPayload"])`.
Java still reported `ERROR` on `example#ReadInput`:

- `z: String, @httpPayload message: Blob` leaves `z` unbound (`HttpPayload`).
- Two `@httpPayload` members violate `ExclusiveStructureMemberTrait`.

## Smithplates WebSockets

Use [Smithplates `b57f0857`](https://github.com/Jacoby6000/Smithplates/tree/b57f08574181b5063244de5bc3b02d215492b0d9/templates)
with its `rust/traits/models` imports. Validate each model separately in
namespace `example`. Follow the [temporary-copy procedure](../../../../docs/maintainers/fixtures.md#http-request-payloads)
to keep historical inputs unchanged.

1. Validate `http-fastapi-websocket-api` and `http-fetch-websocket-api`
   unchanged. Both validators exit 1. Expect four errors per file (`Target`
   in Java, invalid operation target in Rust): `ChatStream` input and output,
   `SendRoomMessage` output and `WatchChannel` (Python) or `WatchRoom`
   (TypeScript) output.
2. In copies, wrap each `ClientMessage` input and `ServerMessage` output
   union in an inline structure with `@httpPayload message`. Both exit 1.
   Expect payload `DANGER` on `ChatStream` (explicit) and `SendRoomMessage`
   (document), none on label-only `WatchChannel` or `WatchRoom`.
3. Suppress the exact event on the affected WebSocket operations. Both exit 0.
4. Validate `http-fastapi-websocket-path-params-api` unchanged. `StreamEvents`
   has only labels. Both exit 0 without a payload event.

Java also warns on mixed method casing (`HttpMethodSemantics`), OPTIONS
(`HttpMethodSemantics.OPTIONS`) and the missing `@readonly` on the corrected
WebSocket operations (`HttpMethodSemantics.MissingReadonlyTrait`). Native
validation here covers only the payload rule.
