# HTTP request payloads

Compared [Smithy Java 1.75.1, `4a9450b`](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/validation/validators/HttpMethodSemanticsValidator.java)
with `rusty-smithy validate`. The Java probe printed `Model.assembler()` events
and exited 1 for `isBroken()`, 0 otherwise. Before this change Rust accepted
the validly structured requests below even when Java reported `DANGER`.

Both now report `HttpMethodSemantics.UnexpectedPayload` on the operation at
`@http`. An explicit payload names its member. Document members appear in
sorted order in one event. The [regression cases](../../tests/integration/http_method.rs)
cover effective bindings and suppression scope.

| `example#Read` input | Java and native payload event | Both exits |
| --- | --- | --- |
| GET, `gEt`, HEAD, TRACE, DELETE with a document | `DANGER` | 1 |
| GET with `@httpPayload` | `DANGER` | 1 |
| GET with empty input, label, query, query map, header or prefix headers only | None | 0 |
| POST, PUT, PATCH, OPTIONS or CUSTOM with a document | None | 0 |
| GET document with exact or parent suppression | Java `SUPPRESSED`, native omitted | 0 |
| GET document with a partial ID, trailing dot, sibling or child ID | `DANGER` | 1 |
| GET document with a `WARNING` severity override | `DANGER` | 1 |

Both `@suppress` and namespace metadata match the exact ID or its parent
`HttpMethodSemantics`. A suppression on a shared input or a neighboring
operation leaves `Read` visible. Removing `@suppress` or `@httpQuery` in a
projection blocked generation (exit 1) in native and JVM-backed builds.
Each `build-info` report retained one payload `DANGER` and one independent
`HttpResponseCodeSemantics` warning for a 204 response with a document.

For `@httpQuery(example#Missing)`, both report an unresolved reference and
exit 1. The query member stays out of the request document, including
through `apply` and mixins. `@httpLabel(Missing)` and `@httpQueryParams(Missing)`
also fail trait validation: both require objects. These errors block both
HTTP checks, even on a separate operation.

With `@suppress(["HttpMethodSemantics.UnexpectedPayload"])` on GET, Rust
accepted two [invalid payload bindings](https://smithy.io/2.0/spec/http-bindings.html#http-payload-binding)
at both `ecf09438` and `2f9073cb`. Java still reported an `ERROR` on
`example#ReadInput` in each case:

- `z: String, @httpPayload message: Blob` leaves `z` unbound (`HttpPayload`).
- Two `@httpPayload` members violate `ExclusiveStructureMemberTrait`.

## Smithplates WebSockets

Used [Smithplates `b57f0857`](https://github.com/Jacoby6000/Smithplates/tree/b57f08574181b5063244de5bc3b02d215492b0d9/templates)
with its `rust/traits/models` imports. All operations are in `example`.

- Original `http-fastapi-websocket-api` and `http-fetch-websocket-api`: both
  exit 1. Java reports four `Target` errors. Rust reports four invalid
  operation target errors: `ChatStream` input and output, `SendRoomMessage`
  output and `WatchChannel` (Python) or `WatchRoom` (TypeScript) output.
- In temporary copies, wrapped each `ClientMessage` input and `ServerMessage`
  output union in an inline structure with `@httpPayload message`. Both exit 1
  with payload `DANGER` on `ChatStream` (explicit) and `SendRoomMessage`
  (document). Label-only `WatchChannel` and `WatchRoom` have no payload event.
  Suppressing the exact event on the WebSocket operations gives exit 0.
- Original `http-fastapi-websocket-path-params-api`: `StreamEvents` has only
  labels. Both exit 0 without a payload event.

Java also warns on mixed method casing (`HttpMethodSemantics`), OPTIONS
(`HttpMethodSemantics.OPTIONS`) and the missing `@readonly` on the corrected
WebSocket operations (`HttpMethodSemantics.MissingReadonlyTrait`). Native
validation here covers only the payload rule. The historical inputs are unchanged.
