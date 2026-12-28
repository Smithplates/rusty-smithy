# Smithy semantics and compatibility

This reference describes the Rust checkout containing this guide.
The [IDL specification](https://smithy.io/2.0/spec/idl.html)
and [model rules](https://smithy.io/2.0/spec/model.html) are normative.
All Java comparisons use [smithy-lang/smithy `4a9450b5a32d46e16cec876c0c1c0ec0948d593a`](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a).
See the [Rust model tutorial](model.md) for API examples and the
[build reference](reference.md) for projections and generators.

## Versions and controls

Choose the IDL version **per file**. The [twelve version probes](../crates/integration-tests/tests/integration/versions.rs)
test a tagged literal, an inline list and a member index under each header.

| `$version` | Rust selects | Pinned Java selects | Result for the three probes in both loaders |
| --- | --- | --- | --- |
| omitted | 2.0 | 1.0 | Reject all three |
| `"2.0"` | 2.0 | 2.0 | Reject all three |
| `"2.1"` | 2.1 | 2.1 | Accept all three |
| `"2"` | 2.1 | 2.1 | Accept all three |

Use an explicit version for portable input. For example, Rust accepts
unversioned inline operation input where Java starts in 1.0 and rejects it.
Rust rejects explicit 1.0 and legacy `set` declarations. Input versions do
not select the output version. Rust writes JSON AST 2.0 and defaults to
IDL 2.0. [Select IDL 2.1](model.md#choose-the-idl-output-version) with
`to_idl_with_version`. Java writes 2.1 IDL.
See [Java version selection](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/Version.java#L63-L89)
and the [mixed-version checks](../crates/integration-tests/fixtures/compatibility/README.md).

`Document::effective_version` records the selection. `StatementKind::Version`
retains the decoded declaration and byte span. A version text block must
decode to an accepted string without a trailing newline. Controls precede
metadata and namespace; decoded keys must be unique. Rust applies the version
even to [earlier controls](../crates/integration-tests/fixtures/controls/README.md).
Java reads them sequentially. Rust retains unknown controls only in the AST.

`Document::operation_input_suffix()` and `operation_output_suffix()` read
`$operationInputSuffix` and `$operationOutputSuffix` from the declaring file.
Their defaults are `Input` and `Output`.

### Smithy 2.1 syntax

- [Tagged literals](../crates/integration-tests/fixtures/tagged/README.md)
  accept raw quoted strings and blocks with `#re`, `#b`, `#hex` and
  `#timestamp`. For example, `#hex "61"` becomes `"YQ=="`. Separate adjacent
  values: Rust reads `[demo#hex "hello"]` as a qualified ID and a string;
  Java attempts to decode `hello` as hex.
- [Inline collections](../crates/integration-tests/fixtures/inline/README.md)
  allow `[T]` and `{K: V}` up to three levels deep. Assembly shares equivalent
  lists and maps within the declaring namespace and adds them to `Model::shapes`
  with `smithy.api#synthetic`. Avoid `_Synthetic` names: generated IDs are
  reserved and their suffixes are private. Use named collections for shape-level traits.
- [Member index shorthand](../crates/integration-tests/fixtures/indexes/README.md)
  such as `1. name: String` applies `smithy.protocols#idx`. Load the
  [protocol model](../crates/integration-tests/fixtures/protocol-index/indexed.smithy)
  separately for `smithy.protocols#idx` and `smithy.protocols#indexed`.
  Place indexes on consuming members, including `$name`, never on mixins.
  Rust checks [continuity, uniqueness and range](../crates/integration-tests/fixtures/protocol-index/README.md)
  (1–65535), even with the minimal trait definitions in Java's loader fixtures.

## Syntax and name resolution

`parse_document` returns owned, unresolved syntax for all [13 simple types](../crates/integration-tests/tests/integration/shapes.rs),
enums, aggregates, operations, services and resources. Statements, imports,
members, documentation and object entries retain source order. Spans are
half-open UTF-8 byte ranges. Use LF or CRLF between statements; the final
line break is optional. See the [grammar coverage and limits](../crates/integration-tests/fixtures/compatibility/grammar.md).

```smithy
$version: "2.0"
metadata examples = [example.weather#Forecast, "Forecast"]
namespace example.weather

structure Forecast {
    city: City
    temperature: smithy.api#Double
}
string City
```

Parsing preserves `City` as relative and `smithy.api#Double` as absolute.
It accepts forward and unknown references. A repeated member name fails at
the second name. [Assembly](../crates/integration-tests/fixtures/assembly/README.md)
indexes declarations across files before resolving targets. Relative roots
select a file-local import, then the current namespace across files, then
the prelude. An undefined import still shadows later choices. Absolute IDs
bypass lookup. Resolved member targets are absolute root IDs; member-qualified
aggregate targets and trait definitions are invalid targets.

Only `smithy.api` can import or target private [prelude shapes](../crates/rusty-smithy-interpreter/prelude/README.md).
Metadata cannot refer to private prelude IDs. Reserved roots use the catalog
even during recovery from a redeclaration.

### Metadata and node values

[Metadata](../crates/integration-tests/tests/integration/metadata.rs) may
stand alone or precede the namespace. Keys are literal. Unqualified IDs in
values resolve in `smithy.api`, independently of imports. Absolute IDs can
name user shapes or members. Rust checks the member even when Java checks
only the root. Quoted strings and text blocks stay literal. The example
above yields `["example.weather#Forecast", "Forecast"]`.

Values also include booleans, null, numbers, arrays and objects. Parsing
allows 64 nested containers and rejects duplicate decoded object keys.
Resolve IDs before comparing values. Repeated top-level arrays concatenate
in input order, a choice the [metadata rules](https://smithy.io/2.0/spec/model.html#metadata-conflicts)
leave open. Equal non-arrays coalesce, preserving the first spelling.
Object key order is immaterial; array order matters. Numbers compare without
rounding, with integers distinct from decimal or exponent forms (`1` differs
from `1.0`). Conflicts identify both values. Invalid values skip the merge.

### Lexical differences

- Rust follows the grammar for object separators and leading zeroes where
  Java accepts more. [Adjacent array values](../crates/integration-tests/tests/integration/nodes.rs)
  favor an exponent when another value can follow: `[1e2example#City]`
  starts with `1e2`. An unsigned exponent stays with the ID if consuming
  it would strand `.`, `#`, `$` or an underscore-only identifier.
  `[1e2#City]` gives `1` and `e2#City`; Java rejects it. A lone `e` or `E`
  after a number still signals an incomplete exponent.
- [Text blocks](https://smithy.io/2.0/spec/idl.html#incidental-white-space-removal)
  open with three quotes, optional spaces or tabs, then LF or CRLF.
  Interior lines containing only spaces and tabs do not set indentation;
  the final line counts. Java lets interior tab-only lines reduce the indent
  and rejects a tab before the opening newline. Rust reads `["""hello"]`
  as `""` and `"hello"`; Java commits to a block and rejects the array.
- Like Java's [tokenizer](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/DefaultTokenizer.java#L305-L324),
  Rust retains raw `///` tokens and spans even inline or next to braces.
  Only lines starting with `///` after optional indentation qualify for
  [documentation](https://smithy.io/2.0/spec/idl.html#documentation-comment).
  Consecutive lines attach immediately before the first annotation or
  declaration. Normalized text stays separate from explicit annotations in
  the AST. Unattached groups warn. Java can join groups across blank lines.

## Assembly and validation

### Repeated declarations

[Cross-file declarations](../crates/integration-tests/fixtures/reconcile/README.md)
of the same ID must agree on kind, ordered mixin parents and effective
relationships. Compare aggregate members by name and resolved target.
`$id` and `id: Key` match if they resolve alike; `for` alone does not affect
identity. Rust preserves the first member order and merges all traits,
including defaults and protocol indexes. Java rejects reordered structure
members and reports notes on equivalent duplicates that Rust merges silently.

Generated inline I/O may repeat for the same operation and role. Same-file
duplicates, other generated name collisions, collisions with built-in prelude
shapes and case-only differences in shape or member IDs are errors.

### Traits

The AST preserves shape and member annotations, single and block `apply`
statements, unresolved member suffixes and argument spans. `@t` and `@t()`
omit the value; `@t(null)` supplies null. Shorthand counts as one object.
[Adjacent pairs](../crates/integration-tests/fixtures/traits/README.md)
can split before a key ending at `:`, as in `@t(x:truey:false)` and
`@t(x:1E2:true)`. Java rejects both. Rust prefers a complete text block
but can retry an ambiguous opener as `""` followed by a multiline quoted key.
Use whitespace between pairs for portability.

Assembly resolves arguments in the applying file's scope. Omission gives
`{}` for structure and map traits, `[]` for lists and `null` otherwise.
`Model::traits` maps absolute shape or member IDs to applications keyed by
absolute trait ID. Each declaration contributes its inline traits once.
`apply` can supply `@trait`, so assembly checks definitions after collecting
applications. Rust reports each non-trait use separately; Java can also
report a value conflict.

[Trait merging](https://smithy.io/2.0/spec/model.html#trait-conflict-resolution)
concatenates list values in input order and coalesces equal values for other
kinds. Conflicts link to the first application. Java also concatenates arrays
on `document` traits. For [JSON AST `apply`](https://smithy.io/2.0/spec/json-ast.html#ast-apply-type),
both loaders merge inline and external applications in entry order, which
the specification leaves open.

After composition and reconciliation, assembly and interchange validate
[merged values](../crates/integration-tests/fixtures/traits/README.md#trait-values)
against user and prelude schemas, including required fields, enum values,
unions, sparse collections, length and range. Unknown structure fields warn
in assembly; unknown union members fail. Both paths check [declared conflicts](../crates/integration-tests/fixtures/traits/README.md#declared-conflicts)
and [selectors](../crates/integration-tests/fixtures/selectors/README.md)
on effective shapes, inherited members and direct mixin edges. An `idRef`
selector checks the referenced shape. See the [recursive service example](../crates/integration-tests/fixtures/graph/README.md).

**Untrusted models:** `@pattern` uses a backtracking ECMAScript engine
without a match-time limit. Run validation in a process with a time limit.

### Aggregates, enums and defaults

- [Lists](../crates/integration-tests/fixtures/aggregates/README.md) require
  `member`. Maps require `key` and `value`; keys target strings or string
  enums, including visible catalog enums. Unions need at least one alternative
  and may target `smithy.api#Unit`. Collection recursion must pass through a
  structure or union. A union needs a terminating alternative; all required
  targets of a structure must terminate.
- [Enum members](../crates/integration-tests/fixtures/enums/README.md)
  target `smithy.api#Unit`. After merging applications, assembly infers
  missing string values from member names. Redeclarations without assignments
  retain inherited values. `intEnum` requires explicit signed 32-bit integers.
- [Structure member assignments](../crates/integration-tests/fixtures/defaults/README.md)
  such as `enabled: Boolean = true` followed by a line break merge with
  `@default` and `apply`. Members must repeat a target's root default or
  override it with `= null`, including prelude primitive aliases and inline
  operation I/O. Defaults support simple types and empty lists and maps.
  Enum defaults must match an effective wire value.

### Mixins and resource bindings

[Mixins](../crates/integration-tests/fixtures/mixins/README.md) expand in
`with` order before validation. The first occurrence fixes member order.
Overlapping members must agree on the absolute target. Later parents override
earlier traits; local traits take precedence. Consumers do not inherit
`mixin` or the traits listed in `localTraits`. Ordinary relationships cannot
target mixins.

Aggregates and inline operation I/O can [bind a resource](../crates/integration-tests/fixtures/bindings/README.md)
with `for Item`. Each `$id` uses the same case-sensitive name from resource
identifiers, properties or inherited members. All candidates must agree.
Explicit targets are independent of the resource. `Shape::resource` retains
clause and ID spans; `Target::Elided` covers `$` and the name. `for` does
not imply containment.

### Operations, services and resources

[`ShapeKind::Operation`](../crates/integration-tests/fixtures/operations/README.md)
retains property order, named references and inline structures. `input := { ... }`
and `output := { ... }` generate structures with the file's suffixes. Assembly
indexes them with ordinary declarations and adds `smithy.api#input` or
`smithy.api#output`. Named references add no traits. Omitted I/O resolves
to `smithy.api#Unit`. `ResolvedOperation` holds absolute IDs and distinct
`@error` structures in first-seen order across parents, then local errors.

[`ShapeKind::Service` and `ShapeKind::Resource`](../crates/integration-tests/fixtures/entities/README.md)
retain ordered, typed properties and reference spans. Assembly resolves
direct bindings, resource fields and lifecycle operations. Shared errors
stay on the service. `ResolvedService::rename` maps absolute IDs to contextual
names without changing targets. Service mixins combine operation, resource
and error sets. Later parents override earlier renames and defined versions
(including `""`); local values win. Resource mixins contribute traits only.

Assembly and interchange check relationship kinds, identifier and property
bindings, lifecycle traits, containment cycles and case-insensitive name
collisions across the service closure.

## Diagnostics

`assemble` stops at the first finding, including a warning, and returns an
`AssemblyError` on failure. `assemble_with_diagnostics` uses the same resolver
and checks all files. In its [AssemblyReport](../crates/rusty-smithy-interpreter/src/diagnostic.rs),
inspect `diagnostic.kind`, `diagnostic.severity()`, `diagnostic.primary`
and `diagnostic.related`. Each location identifies a source and byte range.
Only clean and warning-only reports carry `report.model`. Java's `getResult()`
can expose a partial model after a failure.

| [Diagnostic cases](../crates/integration-tests/tests/integration/diagnostics.rs) | Rust result |
| --- | --- |
| Missing import, unused | `Warning`; model available |
| Missing import used as a member target | `Warning` plus `Error`; target links to the import |
| Other unresolved member target | `Error`; Rust highlights the target, Java the member name |
| Missing syntactic ID in metadata | `Danger`; no model |

The [Java events](../crates/integration-tests/fixtures/assembly/diagnostics)
use one-based lines and UTF-16 columns. Rust keeps the first binding on
collisions and links later findings to it. Merged trait diagnostics follow
first-application order and identify the contributing application.
Unresolved member slots skip conflict checks; a rejected override can leave
an inherited member eligible alongside independent shape and sibling traits.

Every declaration gets local checks. Incompatible definitions always reject
the model. Further [graph diagnostics](../crates/integration-tests/fixtures/reconcile/README.md#graph-diagnostics)
use compatible selections of documents to avoid combining mutually exclusive
edges. Graph checks stop once every document has participated or after eight
passes. They need not cover every possible selection.

### HTTP request payloads

GET, HEAD, TRACE and DELETE operations with a request body produce
`HttpMethodSemantics.UnexpectedPayload` (`DANGER`) at `@http`. The check
ignores method casing. It names the `@httpPayload` member or lists the
unbound document members in sorted order. Bind inputs to URI labels,
query parameters or headers to keep them out of the request body.

To allow a body on one operation, put
`@suppress(["HttpMethodSemantics.UnexpectedPayload"])` on that operation.
Suppression on a shared input has no effect. The parent ID
`HttpMethodSemantics` covers all its subevents. Neither ID suppresses
response diagnostics. A `WARNING` override cannot lower this `DANGER`.

Assembly and final projections check effective bindings. Removing
`@httpQuery` or a suppression can block generation. `build-info` can
retain both the payload event and an independent response warning.
Native validation omits suppressed events and findings in the exact
`smithy.api` namespace. See the [Java comparison](../crates/integration-tests/fixtures/http-method/README.md)
for method warnings and malformed payload bindings that Java checks separately.

### HTTP response codes

Assembly and final build projections check `HttpResponseCodeSemantics`
on effective traits, including applied and inherited bindings.

| Condition | Diagnostic |
| --- | --- |
| Malformed `@http` URI pattern | Trait-value `ERROR` before request and response checks |
| `@http` code outside 100–999 | Trait-value `ERROR` |
| `@http` code in 100–999 but outside 200–299 | `DANGER` (an omitted code defaults to 200) |
| `@httpError` outside 400–499 for a client error or 500–599 for a server error | `DANGER` |
| Document or payload output with status 204 or 205 | `WARNING` |

Use `@suppress(["HttpResponseCodeSemantics"])` on the affected shape or
`metadata suppressions` with its namespace or `"*"`. `metadata severityOverrides`
can raise a body warning to `DANGER`. Native diagnostics omit suppressed
events and response findings in the exact `smithy.api` namespace.

Warnings alone allow generation. A `DANGER` exposed by a transform blocks
generators. Native `build-info` can include independent response events
alongside the first projected validation error when critical checks and
event rules pass.

For a bare unresolved ID, assembly reports the reference and checks its
absolute spelling against the trait or default schema. For example,
`data: Integer = Missing` blocks both HTTP checks; `data: String = Missing`
leaves a 204 body warning visible. Java 1.75.1 also reports a separate
default error for the integer. Both models fail assembly. See the
[response cases](../crates/integration-tests/tests/integration/http_response.rs)
and [Smithy Java 1.75.1 validator](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/validation/validators/HttpResponseCodeSemanticsValidator.java).

## Interchange

The [model API](../crates/rusty-smithy-interpreter/src/lib.rs) exchanges
effective definitions, direct mixins and binding provenance. The syntax tree
retains source spans, imports and `///` documentation comments. To preserve
layout and ordinary `//` comments, use the spans to edit the original text.

Both writers validate constructed models, reject repeated operation errors
and preserve member and array order. Metadata keys sort by UTF-16 code units.

- [JSON AST](../crates/rusty-smithy-serialization/src/json.rs): `from_json_ast`
  accepts `"2"`, `"2.0"` and `"2.1"` and rejects unsupported fields and
  duplicate keys. `to_json_ast` writes `"smithy":"2.0"` and sorts shapes by
  case-sensitive absolute ID. Both directions reject the reserved object key
  `$serde_json::private::RawValue`. IDL allows it.
- [IDL](../crates/rusty-smithy-serialization/src/idl.rs): `to_idl` and
  `to_idl_with_version(&model, Version::V2_0)` produce byte-identical
  `$version: "2.0"` files. `Version::V2_1` selects `$version: "2.1"` for
  every file, including metadata. Both modes write one file per namespace
  with named structures and explicit I/O. Shape names sort ignoring ASCII
  case first, then by spelling.
  Metadata goes in `metadata.smithy` or, on collision, `model-metadata.smithy`.

JSON and IDL 2.0 write explicit collection definitions and resolved targets.
IDL 2.1 can write shared synthetic lists and maps inline, up to three levels
deep. It writes `1. name: Target` for a declared member with
`@smithy.protocols#idx(1)`. An index on an inherited member stays in `apply`.
Both IDL versions write decoded literals: `#hex "c3 a9"` becomes `"w6k="`.

Named collections stay named. A synthetic collection keeps its declaration
when inlining would lose traits, identity or references. The writer can
clone and revalidate the model to check predicted Rust and Java IDs.
Name collisions, name-sensitive selectors and Java validation rules can
keep **all** collections explicit. See [collection names and validation](../crates/integration-tests/fixtures/compatibility/README.md#collection-names-and-validation)
for the fallback conditions.

Both writers retain direct mixins and use member `apply` for local trait
overrides on inherited members. Only local service bindings and operation errors are
written, including explicit repeats of inherited values. Reloading can lose
details needed for later parent replacement, such as a [resource binding
on an inherited member](../crates/integration-tests/fixtures/mixins/README.md).

The [alternating Java/Rust exchanges](../crates/integration-tests/fixtures/compatibility/README.md)
reload both formats unchanged in both input orders. Each writer must reproduce
its own output over four hops. Java preserves authored trait object key order;
Rust sorts those keys. JSON retains generated IDs. Compare independently
generated collections by their incoming edges:
Java flattens namespace dots to underscores and rejects collisions, while
Rust escapes dots and underscores separately.

### Constructing and visiting models

For hand-built `Model` literals, `..Model::default()` initializes
`introduced_bindings` and other bookkeeping fields. Start with local
declarations and call [`model.expand_mixins(&parents)?`](../crates/rusty-smithy-interpreter/src/mixins.rs)
to capture local service bindings and operation errors. Setting `model.mixins`
after expansion cannot recover them. Input and output stay local; edit
`ResolvedOperation` directly before re-expansion or serialization.

`Model::visit` lends metadata and all assembled shapes, including synthetic
collections, to a fallible visitor. `ModelVisitor::visit_entity` borrows a
service or resource. Writers use `Model::visit_introduced_bindings` for local
bindings. `ModelVisitor::visit_operation_bindings` receives the effective or
local error list according to the traversal, plus the current I/O.

### Validation reuse

`AssembledModel::assemble` retains successful entity graph, resource binding,
trait conflict and ordinary selector checks, including for compatible repeats.
`ModelSnapshot::from` reuses them for JSON and checks entity targets against
merged definitions. Recovery or suppressed findings require a fresh selector
check. `ModelSnapshot::inspect` retains semantic results from decoding a
transformed JSON model. Both paths check mixin provenance and encoding
constraints. Compact and pretty writers share validation on the same
[snapshot](../crates/integration-tests/tests/integration/snapshots.rs).
`into_model()` discards that evidence. Ordinary writers revalidate mutable models.

On multicore hosts, diagnostic assembly with at least 512 shapes can run a
[selector check](../crates/rusty-smithy-interpreter/src/selector.rs) on one
helper thread during aggregate and relationship validation. Only success
on a complete graph can replace the ordered check. Recovery and diagnostics
stay on the caller thread. If spawning fails, validation runs serially.
