# Smithy IDL design

At `2cdc22aa`, the parser and interpreter share an owned syntax tree.
The parser can retain unresolved syntax from a single file while the interpreter
resolves references across the whole input. See [current semantics and compatibility](docs/semantics.md)
for version selection, diagnostics and interchange limits, and the
[historical delivery plan](PLAN.md) for the original verification strategy.

## Data flow

1. `rusty-smithy-parser` reads one UTF-8 document by recursive descent. Distinguish
   spaces, general whitespace and required line breaks. Preserve documentation
   comments. Check section order, limit nesting and reject unsupported syntax
   or trailing input with a located diagnostic.
2. `rusty-smithy-ast` owns the unresolved syntax shared by parser and interpreter.
   Keep statements, members and object entries in source order. Preserve
   duplicate declarations for assembly. Like Java's [member parser](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/IdlModelLoader.java#L746-L820),
   reject repeated member names within an aggregate during parsing.
   Pair each document with its source identity. Store half-open
   byte ranges and derive display positions on demand. Preserve bare references
   separately from quoted strings. No formatting tree or semantic lookup tables.
3. `rusty-smithy-interpreter` indexes declarations across all documents before
   resolving references. Imports belong to a file. Absolute IDs bypass lookup;
   relative roots select import, same namespace, then prelude. Check existence
   after selection, without falling back from a missing import. Keep the
   resolved model separate. Check metadata member suffixes on all aggregates.

Both parser and interpreter depend on the AST. The interpreter uses the
parser's number grammar to validate numeric defaults and enum values
supplied through the public AST. `integration-tests` exercises the
pipeline through public APIs.

`rusty-smithy-serialization` transforms an assembled model into Smithy JSON
AST or IDL. `Model::visit` lends effective definitions to a visitor without
cloning the model. Writers use `Model::visit_introduced_bindings` to recover
local relationships and apply format-specific ordering. JSON input builds
the resolved model directly, without inventing source spans or file-local
imports. This keeps wire dependencies out of the AST, parser and interpreter.
Immutable [snapshots](docs/semantics.md#validation-reuse) let multiple encoders
share successful checks while keeping mutable models independently editable.

The offline [prelude catalog](crates/rusty-smithy-interpreter/prelude/README.md)
includes public data shapes, trait schemas and private dependencies. Private
data shapes can be member targets only from `smithy.api`; trait definitions
cannot be member targets. Assembly indexes the first declaration for lookup
and resolves cross-file repeats in their own scopes. Compare effective
definitions after mixin expansion, preserving the first member order.
For incompatible declarations, [bounded document witnesses](crates/integration-tests/fixtures/reconcile#graph-diagnostics)
keep conflicting edges out of the same graph.

## Mixins

Index `with` dependencies separately from ordinary data references.
Inherited names are available to `apply` and node references. Expand parents
before consumers. The first occurrence fixes member order; overlapping
members must agree on their absolute target. Later parents override earlier
traits and local traits override both. Never inherit `mixin` or the listed
`localTraits` on the consuming shape.

Recheck marker dependencies when inherited names or trait eligibility change.
Losing inherited privacy can restore a name. Allow removals only after a
state repeats or changes outlast every possible acyclic dependency path.
Mixins need only relationship markers and listed local traits early;
lower unrelated applications in file order.

Resolve shape traits before checking operation relationships. Check enum
values and defaults against expanded members. A redeclaration without an
explicit enum value keeps its inherited value.

The AST retains the original `with` list. The resolved model keeps distinct
direct parents in first occurrence order alongside effective members and
traits. Selectors traverse these edges. The model records which bindings
the consumer introduced so [interchange](docs/semantics.md#interchange)
can preserve explicit restatements of inherited values.
Replay restores local service bindings and rebuilds operation errors in first
occurrence order across parents in `with` order, then local errors. Operation
input and output always come from the current resolved operation.

Resolve resource fields in their declaring file before resolving aggregate
targets. For `$name`, compare identifier and property targets by absolute ID.
If neither matches, an inherited name uses its mixin slot directly. Otherwise
the resource target participates in the same conflict check as explicit
members. Keep local traits and defaults on the consuming member ID.
Expand inheritance in `with` order. If an elision conflict changes inherited
relationship markers, resolve targets again before publishing diagnostics.
Use the resource and member dependencies to locate unstable marker cycles.
`for` is not a containment edge.

## Validation passes

The [assembly entry points](docs/semantics.md#diagnostics) share a resolver.
The caller's diagnostic policy determines when to stop. Index declarations
and mixin dependencies globally, then process imports and source-ordered
syntax findings per file. Expand parents before checking effective enum
values, aggregate constraints and defaults. Check the entity graph, protocol
indexes, merged trait values, resource bindings and directed trait conflicts
before metadata. Keep source locations through expansion so a diagnostic can
link a failing application to the original binding or value.

## Java loader design references

- [IdlModelLoader](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/IdlModelLoader.java#L121-L140)
  parses a file into deferred operations. An owned AST gives Rust callers
  access to unresolved syntax without retaining parser callbacks.
- [ModelAssembler](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/ModelAssembler.java#L601-L645)
  and [LoadOperationProcessor](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/LoadOperationProcessor.java#L129-L205)
  separate loading from resolution. The [assembly fixtures](crates/integration-tests/fixtures/assembly/README.md)
  and [resolution tests](crates/integration-tests/tests/integration/resolution.rs)
  exercise forward references, local shadowing, file-local imports and
  unresolved targets following multibyte text.
