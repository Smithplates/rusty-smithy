# Smithy IDL design

The first Smithy 2.0 subset loads two files in either order and resolves
a structure member to a scalar in the other file.
The [IDL grammar](https://smithy.io/2.0/spec/idl.html) and
[shape ID rules](https://smithy.io/2.0/spec/model.html) define behavior.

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
AST or IDL with `Model::visit`. The visitor dispatches metadata, simple shapes
and ordered aggregates without cloning the model. Each writer owns its output, not the
ordering policy for traversal. JSON uses case-sensitive absolute IDs. For
IDL, match Java's `ALPHA_NUMERIC` order within each namespace: compare
ASCII names ignoring case, then break ties by spelling. Both writers order
metadata keys by UTF-16 code units. JSON input builds the resolved model directly;
it does not invent source spans or file-local imports. Both directions check
the supported subset before accepting a model. Keep wire-specific dependencies
out of the AST, parser and interpreter.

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
traits. Selectors traverse these edges. Both writers omit inherited members
and traits and emit member overrides as `apply`. They serialize only locally
declared service bindings and operation errors, including explicit restatements.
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

## Assembly diagnostics

Both entry points run the same passes. `assemble` stops at the first
finding, including warnings, and preserves `AssemblyError` formatting.
`assemble_with_diagnostics` reports declarations and mixin dependency cycles
globally, then each file's imports and source-ordered syntax findings.
Expand mixins in dependency order before checking enum values, aggregate
constraints and defaults. Check the entity graph, protocol indexes, trait
values, resource bindings and declared trait conflicts before metadata.
Check directed conflicts on effective traits. Skip member slots without a
resolved target. A rejected override leaves a resolved inherited member
eligible for conflict checks, alongside independent shape and sibling traits.
Validate merged trait values in first-application order. First declarations
and imports remain bound on collisions. Invalid metadata values do not
participate in merges. Related ranges identify the original binding or value.

As in pinned Java, missing imports warn even when used. An unresolved
member target also produces an error. Java locates the member name; Rust
highlights its target and links the failed import. Missing syntactic IDs
produce `Danger`. Unlike Java's `getResult()`, Rust exposes no partial
model on `Danger` or `Error`. Only warning-only and clean reports carry a model.

## Compatibility and verification

Select 2.0 for an absent directive or `"2.0"`. Select 2.1 for `"2.1"` or
`"2"`, enabling inline collections, member indexes and tagged literals.
Keep the decoded declaration separate from the effective file version.
Diagnose unsupported versions explicitly. See the [delivery plan](PLAN.md).

For 2.0 metadata, resolve IDs before comparing values. Check missing
members as well as roots; Java can check only the root.
Metadata lookup uses the catalog for reserved roots, even during recovery from
a redeclaration. Private prelude definitions are not visible as metadata targets.
Ignore object key order but preserve array order. Compare integers and
decimal/exponent literals as separate numeric categories (`1` differs from
`1.0`), without Java floating-point rounding. Preserve the first spelling
when values coalesce. Limit parsing to 64 containers. Follow the grammar
for object separators and leading zeroes even where Java accepts more.

Array values may touch. Prefer a numeric exponent when the remaining
input can start another value: `[1e2example#City]` starts with `1e2`.
Keep an unsigned exponent with the ID when it would strand `.`, `#`,
`$` or an underscore-only identifier. Thus `[1e2#City]` means `1` and
`e2#City`; pinned Java rejects it. A lone `e` or `E` after a number
still denotes an incomplete exponent.

Compare small fixtures against Java at `smithy-lang/smithy` commit
`4a9450b5a32d46e16cec876c0c1c0ec0948d593a`. Check
Java's [version selection](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/Version.java#L63-L89)
with the [four-header matrix](crates/integration-tests/fixtures/compatibility).

For text blocks, follow the [IDL indentation rules](https://smithy.io/2.0/spec/idl.html#incidental-white-space-removal):
interior lines containing only spaces and tabs do not set the common indent,
but the final line still counts. Pinned Java lets interior blank lines
containing tabs reduce the indent. Follow the [opening grammar](https://smithy.io/2.0/spec/idl.html#smithy-idl-abnf)
and require LF or CRLF after three quotes and optional spaces or tabs.
Without that newline, `["""hello"]` holds two quoted strings, `""` and
`"hello"`. Pinned Java commits to a text block on three quotes and rejects
this array; it also rejects a tab before the opening newline.

Like Java's [DefaultTokenizer](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/DefaultTokenizer.java#L305-L324),
the raw AST retains `///` tokens and their byte ranges even inline, before
`{` or just before `}`. This is a lexical compatibility exception. Under
the [Smithy 2.0 rule](https://smithy.io/2.0/spec/idl.html#documentation-comment),
only `///` at the first non-whitespace position on a line is eligible for
attachment. Java clears or warns about unattached comments and turns attached
lines into traits. Rust attaches consecutive lines immediately before
the first annotation or declaration. Keep their normalized text separate
from explicit annotations. Unattached groups produce assembly warnings.
See the [Java comparison](crates/integration-tests/fixtures/traits).

Keep `apply` in statement order, including its unresolved member suffix
and block form. `@t` and `@t()` both omit the value; their spans preserve
the spelling. `@t(null)` supplies a null node. Shorthand uses the object
parser and counts as one container. Shorthand pairs may touch; a colon
after a valid key suffix separates it from a keyword or number
(`@t(x:truey:false)`, `@t(x:1E2:true)`). Pinned Java rejects both.
An unterminated text block in a shorthand value can split into `""` and a
multiline quoted key followed by a colon. A closed text block takes precedence.
Pinned Java rejects the adjacent form and accepts it with a space before the key.

Assembly resolves arguments using the applying file's imports and namespace.
Omission gives `{}` for structure/map traits, `[]` for list traits and
`null` otherwise. [Trait conflict resolution](https://smithy.io/2.0/spec/model.html#trait-conflict-resolution)
concatenates list/set values in input order, coalesces equal values for other
trait kinds, and links conflicts to the first application. Pinned Java
concatenates arrays regardless of trait kind, including `document` arrays.
Check user trait definitions after all applications, since `apply` can supply
`@trait`. Each indexed occurrence contributes its inline traits once.
Rust reports non-trait uses at each application without merging their values;
Java can also report a value conflict for such uses.
Assembly and interchange validate merged trait values against effective schemas.
Assembly points to the contributing application. Trait selectors run on
the resolved graph, including inherited members and direct mixin edges.
An `idRef` selector constrains the referenced shape, not the application site.

[JSON AST `apply`](https://smithy.io/2.0/spec/json-ast.html#ast-apply-type)
entries use the same conflict rules. Rust and pinned Java merge inline and
external applications in JSON entry order; the specification
leaves concatenation order unspecified. Both serializers retain mixin
references and emit local member overrides as `apply` entries.

- [IdlModelLoader](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/IdlModelLoader.java#L121-L140)
  parses a file into deferred operations. An owned AST gives Rust callers
  access to unresolved syntax without retaining parser callbacks.
- [ModelAssembler](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/ModelAssembler.java#L601-L645)
  and [LoadOperationProcessor](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/LoadOperationProcessor.java#L129-L205)
  separate loading from resolution. Test forward references, local shadowing,
  file-local imports and unresolved targets following multibyte text.
