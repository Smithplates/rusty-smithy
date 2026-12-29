# Rust model interchange

`rusty-smithy-serialization` exchanges **resolved definitions**, not source
files. Keep the original text and parser spans for edits that must preserve
imports, layout or comments. For a working round trip, follow the
[two-file Rust example](model.md).

## JSON AST and IDL

Choose the reader by where the referenced definitions live:

- **Standalone [Smithy JSON AST](https://smithy.io/2.0/spec/json-ast.html):**
  `from_json_ast` reads `"2"`, `"2.0"` and `"2.1"` directly. It rejects
  duplicate keys, unsupported fields and invalid targets.
- **JSON mixed with other inputs:** the [build loader](../crates/rusty-smithy-build/src/loader.rs)
  uses [`json_ast_to_idl`](../crates/rusty-smithy-serialization/src/json/decode.rs).
  Assemble all returned documents with the files that supply external
  shapes, traits or mixins. Conversion alone does not resolve references.
  An empty member `apply` cannot be represented in IDL.

Both writers validate constructed models, reject repeated operation errors,
preserve member and array order and sort metadata keys by UTF-16 code units.
The [input version](semantics.md#versions-and-controls) does not select the
output version.

| Writer | Output |
| --- | --- |
| [`to_json_ast`](../crates/rusty-smithy-serialization/src/json.rs) | `"smithy":"2.0"` with explicit collections and absolute shape IDs in case-sensitive order. Both JSON reader and writer reserve the object key `$serde_json::private::RawValue`; IDL permits it. |
| [`to_idl`](../crates/rusty-smithy-serialization/src/idl.rs) | Byte-identical to `to_idl_with_version(&model, Version::V2_0)`. Named structures, explicit I/O and explicit collections. |
| `to_idl_with_version(&model, Version::V2_1)` | A 2.1 header in every file, including metadata. Declared `@smithy.protocols#idx(1)` becomes `1. name: Target`; an inherited member's index stays in `apply`. Eligible synthetic collections become inline targets. |

IDL groups shapes by namespace, sorting names without regard to ASCII case,
then by spelling. Metadata goes in `metadata.smithy` or, on collision,
`model-metadata.smithy`. Both versions write decoded values: `#hex "c3 a9"`
becomes `"w6k="`.

### When collections stay named

IDL 2.1 can inline shared synthetic lists and maps up to three levels deep.
Named collections stay named. The [writer](../crates/rusty-smithy-serialization/src/idl/inline.rs)
keeps a declaration when inlining would lose traits, references or identity.
It can revalidate a copy of the model under predicted Rust and Java IDs.
Collisions, unstable rewrites, name-sensitive selectors or Java validation
rules can keep **all** collections explicit. See the [fallback cases](../crates/integration-tests/fixtures/compatibility/README.md#collection-names-and-validation).

## Constructing and visiting models

Start a `Model` literal with local declarations and `..Model::default()`.
Call [`model.expand_mixins(&parents)?`](../crates/rusty-smithy-interpreter/src/mixins.rs)
to capture `introduced_bindings`. Assigning `model.mixins` after expansion
cannot distinguish a local restatement from an inherited value. Edit I/O
on `ResolvedOperation` before re-expansion or serialization.

Implement [`ModelVisitor`](../crates/rusty-smithy-interpreter/src/lib.rs)
to borrow metadata by key, then shapes by absolute ID. Both traversals
stop at the first visitor error. Choose the view your consumer needs:

- `Model::visit` exposes effective definitions. Implement `visit_aggregate`
  for enums and collections, including synthetic lists and maps. The default
  forwards only structures to `visit_structure`. Override `visit_entity`
  for services and resources.
- `Model::visit_introduced_bindings` exposes local service bindings and
  operation errors for replay. Override `visit_operation_bindings` to read
  those errors with the **current** input and output. The default forwards
  the effective operation to `visit_operation`, even in this traversal.

Both writers retain direct mixins, member `apply` overrides and explicit
restatements of service bindings and operation errors. Reloading can still
lose details such as a [resource binding on an inherited member](../crates/integration-tests/fixtures/mixins/README.md).

## Validation reuse

An immutable [`ModelSnapshot`](../crates/rusty-smithy-serialization/src/json.rs)
carries validation results across JSON encodings. Choose its source before
taking a mutable `Model`:

- **Assembled documents:** `AssembledModel::assemble` returns an optional
  result and [diagnostics](semantics.md#diagnostics). Pass the successful
  result to `ModelSnapshot::from`. It reuses entity graph, resource binding,
  trait conflict and ordinary selector checks, including compatible repeats.
  It checks entity targets against merged definitions. Selector recovery or
  suppressed findings can require another check.
- **Transformed JSON:** `ModelSnapshot::inspect` can succeed with an invalid
  projection. Check `error()` before generation. `has_critical_error()` only
  tells you whether downstream validators can run. Even a noncritical error
  blocks generation and serialization.

Both paths check mixin provenance and encoding constraints. Compact and
pretty JSON [share validation](../crates/integration-tests/tests/integration/snapshots.rs).
Borrow with `model()` to keep the results. `into_model()` discards them;
ordinary writers revalidate mutable models.

## Comparing Rust and Java output

Use the [pinned Java loader](semantics.md#versions-and-controls) and the
[assembly fixture](../crates/integration-tests/fixtures/assembly/README.md#verify-the-exchanges).
For each input order, test JSON and IDL separately. Feed each writer's
unchanged output to the next reader: Rust → Java → Rust → Java, then start
with Java. A partial Java model with error events fails the comparison.

1. Compare each hop with the baseline: IDs, kinds, ordered members,
   relationships, traits, defaults and metadata. Check emitted definition
   order and arrays explicitly; unordered map equality can hide a change.
2. JSON retains generated IDs. For independently assembled inline collections,
   [match incoming edges](../crates/integration-tests/fixtures/compatibility/README.md#verify-the-service-and-writer-output).
   Java flattens namespace dots to underscores and rejects collisions.
   Rust escapes dots and underscores separately.
3. Require byte-identical repeated output **per writer**, not across writers.
   Java preserves trait object order where Rust sorts keys. For the mixed
   service starting with Java, [check the first JSON against the fixture](../crates/integration-tests/tests/integration/assembly.rs)
   before counting four hops. Java emits IDL 2.1 even for 2.0 input; Rust
   defaults to 2.0. Test opt-in 2.1 separately.
