# Check Smithy 2.0 service and resource relationships

Reproduce the independent `model.json` and `idl/` references with
[Java `4a9450b`](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model).
Set `CP` to the compiled classes and model resources. Run here with
unused output paths `first` and `second`:

```sh
java -cp "$CP" ../assembly/Interchange.java first api.smithy types.smithy
java -cp "$CP" ../assembly/Interchange.java second types.smithy api.smithy
diff -ru first second
cmp model.json first/model.json
diff -ru idl first/idl
```

Both orders produced identical output. Offline tests compare compact JSON
bytes and reload Java and Rust IDL with unchanged headers. Run
`bash ../assembly/check.sh` to send Rust IDL through Java as well.

Trace `Store` → `Catalog` → `Item` → `GetItem`. The contextual rename
distinguishes `GetItem`'s `Result` from `Ping`'s. Check that `Unavailable`
is both shared and explicitly bound to an operation, and that `Search`
binds to the collection.

## Probe invalid relationships

Put `$version: "2.0"` and `namespace example.weather` on separate lines
before each body.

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

## Check closure names and property usage

For [closure name conflicts](https://smithy.io/2.0/spec/service-types.html#shape-types-allowed-to-conflict-in-a-closure),
both accept same-kind `enum` or `intEnum` shapes with equal shape traits,
even if member names or values differ. Different kinds or shape traits
conflict. For `double` defaults, `1.0` and `1.00` agree; `1.0` and `1.01` conflict.

Rust sorts resolved field maps by key and omits advisories. An explicit
empty service version survives mixin inheritance in Rust but counts as unset
in Java. The
[mixin specification](https://smithy.io/2.0/spec/mixins.html#mixins-on-shapes-with-non-member-properties)
keeps defined scalars. Java accepts a collection operation naming an
undeclared identifier. Rust rejects it under the
[`resourceIdentifier` trait](https://smithy.io/2.0/spec/resource-traits.html#resourceidentifier-trait).

Check direct, renamed, nested and list-element properties. On a collection,
`@nestedProperties` targeting a plain structure prevents inference and binds
no properties; Java warns. These probes exclude custom lifecycle association
traits and general trait selector validation.

## Entity mixins

From `mixins/`, use the same `CP` and fresh output paths:

```sh
java -cp "$CP" ../../assembly/Interchange.java first base.smithy store.smithy
java -cp "$CP" ../../assembly/Interchange.java second store.smithy base.smithy
diff -ru first second
diff -ru expected first
```

Java retains `with` and JSON `mixins`. Compare the expanded models:

- `Store` inherits `Base` through `Regional`, adds `Local`'s operations and
  errors, and uses `RegionalReply` to avoid a closure collision.
- `Item` and `Cart` inherit `Tagged`'s tags.
- The live check reloads Rust IDL in Java. After four alternating hops per
  format, `Store` still declares `Sell` without restating `Ping` or `Item`.

Reuse the 2.0 probe header. Resource mixins cannot define identifiers:

- `@mixin resource R { identifiers: {k: String} }` fails Java's `Model`
  check. A lone `collectionOperations` binding fails `ResourceIdentifierBinding`.
  Rust rejects both as `MixinResource`.
- For `@mixin resource R {}` then `service S { resources: [R] }`, Java
  reports `Target`; Rust marks the reference with `MixinTarget`.
