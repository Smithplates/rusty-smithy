# Smithy 2.0 service and resource relationships

Generated `model.json` and `idl/` independently with
[Java `4a9450b`](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model).
From this directory with the compiled pin and model resources on `CP`:

```sh
java -cp "$CP" ../assembly/Interchange.java first api.smithy types.smithy
java -cp "$CP" ../assembly/Interchange.java second types.smithy api.smithy
diff -ru first second
```

Both orders produced identical output. `Store` reaches `GetItem` through
`Catalog` and `Item`. `Ping` and `GetItem` return distinct `Result` shapes.
The contextual rename disambiguates them. `Unavailable` is both a shared
error and an explicit operation error. `Search` is collection-bound.

Offline tests compare compact JSON byte for byte and reload Java and Rust
IDL. Only the fixture reader changes Java's emitted 2.1 header to 2.0.
`../assembly/check.sh` also sends Rust IDL through Java.

Additional Java probes used `$version: "2.0"` and `namespace example.weather`
on separate lines before each body:

| Body | Java | Rust |
| --- | --- | --- |
| `service S { version: 1 }` | `Model` at 3:22 | Syntax error at `1` |
| `resource R { read: String }` | `Target` at 3:1 | Invalid relationship at `String` |
| `resource R { identifiers: { k: Integer } }` | `Target` | Invalid relationship at `Integer` |
| Identifier targeting an operation or a dedicated input/output structure | `Target` | Invalid relationship at the target ID |
| Identifier targeting a custom string or string enum | Model accepted | Model accepted |
| Required matching member with `@resourceIdentifier(42)` | `Model` at the trait value | Invalid resource field; no implicit binding |
| Two required members explicitly binding `id` in one structure, even in one of two candidate output lists | `ResourceIdentifierBinding` | Invalid resource field at the duplicate member |
| `list` output with one explicit identifier and a list of property structures | Model accepted | Model accepted |
| `properties: {used: String unused: String}` with only `used` in operation output | `ResourceOperationInputOutput` at the resource | Invalid resource field at the second `String` |
| Only `@notProperty @property(name: "title") label: String` for `title: String` | `ResourceOperationInputOutput` (unused) on ordinary output; accepted on an explicitly marked list element | Same |
| `create: O` with `@nestedProperties items: Items` on either side and `title` on the list element | `title` is unused unless a sibling supplies it or `collectionOperations: [O]` also binds the operation | Same |
| Excluded alias naming an unknown property alongside real `title: String` on ordinary output | Accepted | Reject the undeclared alias separately from usage |
| Output `{@nestedProperties data: Data, @property(name: "ghost") label: String}` with `Data {title: String}` and only `title` declared | Accepted | Reject `ghost` under [resource property binding validation](https://smithy.io/2.0/spec/service-types.html#resource-property-binding-validation). Only `Data` supplies property values. |
| `@required @resourceIdentifier("missing") alias: String` and `title: Integer` for `title: String` | `ResourceOperationInputOutput` for `title` | Reject both the undeclared identifier and wrong target |
| Collection input also used as the marked output list element, with `title: String` and an undeclared `ghost` binding | One `ResourceOperationInputOutput` for a property alias; accepts a required identifier alias | Reject either undeclared binding once per operation and resource |
| Two integer members mapped to `title: String` | Two target errors and one property conflict | Same |
| `read: O operations: [O]` with required resource identifier and `@readonly operation O {}` | One `ResourceIdentifierBinding` | One invalid relationship at `read` |
| `@trait service S {}` or `@trait resource R {}` | `TraitTarget` | Invalid trait definition at `@trait` |
| `resource R { resources: [R] }` | `ResourceCycle` | Cycle at the reference |
| `resource R { read: O }` then `operation O {}` | `ResourceLifecycle` | Missing `readonly` rejects `O` |
| `service S { operations: [Missing] }` | `SyntacticShapeIdTarget` and `Target.UnresolvedShape` | One unknown-target error |
| `service S { bogus: true }` | Model accepted | Reject unknown fields to avoid lossy interchange |

For [closure name conflicts](https://smithy.io/2.0/spec/service-types.html#shape-types-allowed-to-conflict-in-a-closure),
the pin accepts same-kind `enum` or `intEnum` shapes with equal shape traits,
even when member names or values differ. It rejects different kinds and
different shape traits. For `double` defaults, `1.0` and `1.00` agree;
`1.0` and `1.01` conflict. Rust follows these results.

Rust sorts resolved field maps by key, preserves explicit empty service
versions through mixin inheritance, and omits advisory diagnostics. Pinned
Java treats empty service versions as unset. The
[mixin specification](https://smithy.io/2.0/spec/mixins.html#mixins-on-shapes-with-non-member-properties)
keeps defined scalars. Pinned Java also accepts a collection operation
that names an undeclared identifier. Rust rejects it as required by the
[`resourceIdentifier` trait](https://smithy.io/2.0/spec/resource-traits.html#resourceidentifier-trait).

Resource state checks cover direct, renamed, nested and list-element
properties. A collection `@nestedProperties` marker targeting a plain
structure suppresses inference and binds no properties; Java warns.
Custom lifecycle association traits and general trait selector validation
are outside this increment.

## Entity mixins

From `mixins/`, with the same pinned `CP`:

```sh
java -cp "$CP" ../../assembly/Interchange.java first base.smithy store.smithy
java -cp "$CP" ../../assembly/Interchange.java second store.smithy base.smithy
diff -ru first second
diff -ru expected first
```

Java preserves `with` and JSON `mixins`. Compare effective models after
expansion. `Store` inherits `Base` through `Regional`, combines `Local`'s
operations and errors, and uses `RegionalReply` to avoid a closure collision.
`Item` and `Cart` inherit `Tagged`'s tags. The live check reloads Rust IDL
with Java. Four alternating hops per format preserve the explicit `Sell`
binding on `Store` without restating the inherited `Ping` or `Item` bindings.

With the same 2.0 probe header, `@mixin resource R { identifiers: {k: String} }`
fails Java's `Model` check. A `collectionOperations` binding alone fails
`ResourceIdentifierBinding` because resource mixins cannot define identifiers.
Rust rejects both directly as `MixinResource`. Java reports `Target` for
`@mixin resource R {}` followed by `service S { resources: [R] }`; Rust
reports `MixinTarget` at the reference.
