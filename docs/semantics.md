# Smithy semantics and compatibility

Use the [IDL specification](https://smithy.io/2.0/spec/idl.html) and
[model rules](https://smithy.io/2.0/spec/model.html) to decide what a rule
requires. This page describes the Rust checkout. **Java** means observations
at [smithy-lang/smithy `4a9450b5a32d46e16cec876c0c1c0ec0948d593a`](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a),
not a promise of identical diagnostics or support for every Java validator.

| Investigate | Start with | Verify against |
| --- | --- | --- |
| A file parses differently | [Version choice](#versions-and-controls), [token boundaries](#lexical-differences) | [Grammar cases and near misses](../crates/integration-tests/fixtures/compatibility/grammar.md) |
| A reference resolves to the wrong shape | [Lookup](#syntax-and-name-resolution), [composition](#mixins-and-resource-bindings) | [Resolution tests](../crates/integration-tests/tests/integration/resolution.rs) |
| A trait is rejected | [Merging](#traits), [selectors](#selectors) | [Application tests](../crates/integration-tests/tests/integration/traits.rs), [selector probes](../crates/integration-tests/tests/integration/selectors.rs) |
| A build stops or issues a warning | [Diagnostics](#diagnostics), [HTTP events](#http-request-payloads) | [Build reference](reference.md), [projection checks](../CONTRIBUTING.md#http-request-payloads) |
| Reloading changes a model | [Interchange](#interchange), [validation reuse](#validation-reuse) | [Mixed-version exchanges](../crates/integration-tests/fixtures/compatibility/README.md) |

See the [Rust tutorial](model.md) for a working caller, [design](../DESIGN.md)
for implementation boundaries and [contributor guide](../CONTRIBUTING.md#start-with-a-focused-test)
for the live Java comparison.

## Versions and controls

Select the grammar **per file**. The [twelve live probes](../crates/integration-tests/tests/integration/versions.rs)
vary only the header for each of three features: a tagged literal, an
inline list and a member index.

| `$version` | Rust | [Java](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/Version.java#L63-L89) | Both loaders |
| --- | --- | --- | --- |
| Omitted | 2.0 | 1.0 | Reject all three |
| `"2.0"` | 2.0 | 2.0 | Reject all three |
| `"2.1"` | 2.1 | 2.1 | Accept all three |
| `"2"` | 2.1 | 2.1 | Accept all three |

Omission is not shorthand for `"2"`. For example, Rust accepts an
unversioned inline operation input; Java rejects it under 1.0. Rust does
not support explicit 1.0 or legacy `set`. Use an explicit minor for
portable input. Choose the [output version](model.md#choose-the-idl-output-version)
separately.

[`Document::effective_version`](../crates/rusty-smithy-ast/src/lib.rs)
holds the selection. `StatementKind::Version` keeps the decoded spelling
and byte span. A version block must decode to a supported string without
a trailing newline. Controls precede metadata and namespace. Duplicate
decoded keys fail at the second key.

Rust applies the version to the **whole** control section. In the
[late-version case](../crates/integration-tests/fixtures/controls/README.md),
`$operationInputSuffix: #re "Request"` before `$version: "2.1"` produces
`ReadRequest` for `Read`'s inline input. Java reads sequentially and rejects
the tag. `Document::operation_input_suffix()` and `operation_output_suffix()`
read the declaring file's `$operationInputSuffix` and `$operationOutputSuffix`
(defaults `Input` and `Output`). Unknown controls survive in syntax only;
Java can warn and check references in them.

### Smithy 2.1 syntax

| Input | Rust result | Boundary to test |
| --- | --- | --- |
| [Tagged literals](../crates/integration-tests/fixtures/tagged/README.md) | Raw quoted strings and blocks with `#re`, `#b`, `#hex` or `#timestamp` decode to ordinary values. `#hex "61"` gives `"YQ=="`. | `[demo#hex "hello"]` contains an ID and a string in Rust. Java attempts hex decoding. Separate adjacent values. |
| [Inline collections](../crates/integration-tests/fixtures/inline/README.md) | `[T]` and `{K: V}` generate namespace-local entries in `Model::shapes` marked `smithy.api#synthetic`. Equivalent targets share shapes. | Three nested levels pass; the fourth opener fails. Avoid reserved `_Synthetic` names. Use named collections for shape-level traits. |
| [Member indexes](../crates/integration-tests/fixtures/indexes/README.md) | `1. name: String` applies `smithy.protocols#idx`. Syntax retains the digits. | Java checks integer overflow during loading; Rust checks it during assembly. Put indexes on consumers, including `$name`, not on mixins. |

Load the [protocol definitions](../crates/integration-tests/fixtures/protocol-index/indexed.smithy)
for `smithy.protocols#idx` and `smithy.protocols#indexed` as a separate
document, not as prelude shapes. Rust checks [range (1–65535), uniqueness,
continuity and streaming exemptions](../crates/integration-tests/fixtures/protocol-index/README.md).
Even with the minimal definitions in Java loader fixtures, Rust rejects
a gap or oversized index. During recovery a disputed index cannot establish
coverage; a possible correction can defer a gap but not an independent duplicate.

## Syntax and name resolution

[`parse_document`](../crates/rusty-smithy-parser/src/parser.rs) returns
owned, unresolved syntax for [13 simple types](../crates/integration-tests/tests/integration/shapes.rs),
enums, aggregates, operations, services and resources. Statements, imports,
members, documentation and object entries retain source order. Spans are
half-open UTF-8 byte ranges. Use LF or CRLF between statements. Rust accepts
EOF after the last statement or comment even where the grammar calls for a newline.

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

The parser accepts the forward reference `City` and would accept an unknown
target. A second `city` in `Forecast` fails during parsing. [Assembly](../crates/integration-tests/fixtures/assembly/README.md)
indexes every file first. It resolves `City` to `example.weather#City` and
leaves the absolute target `smithy.api#Double` unchanged.

For a relative root, [lookup](../crates/rusty-smithy-interpreter/src/shape_id.rs)
selects the file's import, then a declaration in the same namespace across
files, then the visible prelude. A missing import still shadows later
choices. Check a member suffix only on the selected root. Aggregate targets
must be absolute roots after resolution, not members or trait definitions.

Only `smithy.api` can import or target private [prelude data](../crates/rusty-smithy-interpreter/prelude/README.md).
Metadata cannot name private prelude IDs. The catalog owns reserved roots
even during recovery from an attempted redeclaration.

### Metadata and node values

Metadata may stand alone or precede the namespace. Keys are literal.
Unqualified IDs in values use `smithy.api`, ignoring imports and local
shadowing. Absolute IDs can name user shapes and members. Rust checks the
member even where Java checks only the root. Quotes and text blocks keep
text literal. The example yields `["example.weather#Forecast", "Forecast"]`.

[Nodes](../crates/rusty-smithy-parser/src/parser/node.rs) also represent
booleans, null, numbers, arrays and objects. Allow at most 64 nested
containers. Reject duplicate decoded object keys. For [metadata merges](../crates/integration-tests/tests/integration/metadata.rs):

- Resolve references first. An invalid ordinary value cannot establish a
  definition or conflict. Conflicts identify both value locations.
- Concatenate repeated top-level arrays in input order. The [specification](https://smithy.io/2.0/spec/model.html#metadata-conflicts)
  requires concatenation but leaves that order open.
- Coalesce equal non-arrays, keeping the first spelling. Object order is
  immaterial; array order matters. Compare numbers exactly within two
  categories: `1` differs from `1.0`, while `1.0` and `1e0` compare equal.

### Lexical differences

Use the [lexer](../crates/rusty-smithy-parser/src/lexer.rs) to check token
boundaries and the [public parser cases](../crates/integration-tests/tests/integration/lexical.rs)
to check errors. A token boundary need not be a legal statement boundary.

- **Numbers.** Rust rejects leading zeroes and invalid object separators
  that Java accepts. Java reports `1.` at the number; Rust points at the dot.
  In [adjacent arrays](../crates/integration-tests/tests/integration/nodes.rs),
  `[1e2example#City]` starts with `1e2`. An unsigned exponent stays with
  the ID if consuming it would strand `.`, `#`, `$` or an underscore-only
  identifier. Rust splits `[1e2#City]` into `1` and `e2#City`; Java rejects
  it. A lone `e` or `E` still starts an incomplete exponent.
- **Blocks.** After three quotes, allow spaces or tabs before LF or CRLF.
  For [incidental indentation](https://smithy.io/2.0/spec/idl.html#incidental-white-space-removal),
  ignore interior lines of only spaces and tabs but count the final line.
  Java counts interior tab-only lines and rejects an opening tab. Rust can
  split `["""hello"]` into `""` and `"hello"`; Java commits to a block.
- **Retries.** Prefer a complete block. Ambiguous delimiters can trigger
  up to 64 retries per statement and 64 document retries per pass. A block
  can hide a `$version` line. A successful strict replay must find the
  same declaration as discovery. Compare [ordinary and tagged failures](../crates/integration-tests/fixtures/compatibility/grammar.md#limits-and-differences)
  separately; their diagnostic spans differ.
- **Comments.** Both loaders accept U+11000 immediately after `//` despite
  the grammar's first-scalar ceiling of U+10FFF. Inside `#hex`, Rust enforces
  that limit and requires complete byte pairs.
- **Documentation.** Like the [Java tokenizer](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/DefaultTokenizer.java#L305-L324),
  Rust retains raw `///` tokens and spans even inline. Only consecutive
  [documentation lines](https://smithy.io/2.0/spec/idl.html#documentation-comment)
  starting after optional indentation immediately before the first annotation
  or declaration attach. Keep normalized text separate from annotations.
  Unattached groups warn. Java can join groups across blank lines.

## Assembly and validation

### Repeated declarations

Compare [cross-file repeats](../crates/integration-tests/fixtures/reconcile/README.md)
after resolving each file in its own scope. Require the same kind, ordered
direct mixins and effective relationships. Compare aggregate members by
name and target: `$id` and `id: Key` can agree. A `for` clause alone does
not change identity. Rust keeps the first member order and merges traits,
including defaults and indexes. Java rejects reordered structure members
and can emit notes for equivalent duplicates that Rust merges silently.

Generated I/O may repeat for the same operation and role across files.
Same-file duplicates, other generated-name collisions, redeclarations of
built-ins and case-only differences in shape or member IDs fail.

### Traits

Syntax retains shape and member annotations, singular and block `apply`,
unresolved suffixes and argument spans. `@t` and `@t()` omit the value;
`@t(null)` supplies null. Shorthand is one object. Rust can split
[adjacent pairs](../crates/integration-tests/fixtures/traits/README.md)
such as `@t(x:truey:false)` and `@t(x:1E2:true)` where Java rejects them.
An ambiguous block opener can become `""` followed by a multiline quoted
key on retry. Use spaces between pairs for portability.

1. Resolve arguments in the applying file. Infer `{}` for omitted structure
   and map values, `[]` for lists and `null` otherwise. An `apply` can supply
   `@trait`, so collect applications before checking definitions. Rust reports
   each non-trait use; Java can also report a value conflict.
2. Key `Model::traits` by absolute shape or member ID, then absolute trait
   ID. Count each declaration's inline applications once. [Merge lists](https://smithy.io/2.0/spec/model.html#trait-conflict-resolution)
   in input order. Other kinds must agree; conflicts link to the first
   application. Java also concatenates arrays on `document` traits. Both
   merge [JSON `apply`](https://smithy.io/2.0/spec/json-ast.html#ast-apply-type)
   and inline values in entry order, which the specification leaves open.
3. Check [merged values](../crates/integration-tests/fixtures/traits/README.md#trait-values)
   against user and prelude schemas, including required fields, enum wires,
   unions, sparse collections, length and range. Unknown structure fields
   warn in assembly; unknown union alternatives fail. Rust counts Unicode
   scalars for string length and decoded bytes for blobs; Java can count
   UTF-16 units and Base64 characters instead.
4. Check [declared conflicts](../crates/integration-tests/fixtures/traits/README.md#declared-conflicts)
   and selectors on effective definitions in both assembly and interchange.

**Untrusted models:** `@pattern` uses a backtracking ECMAScript engine
without a match timeout. Enforce a time limit outside the validating process.

### Selectors

Separate a malformed [selector](https://smithy.io/2.0/spec/selectors.html)
(`InvalidTraitSelector` at a decoded offset) from a valid selector that
excludes an application (`InvalidTraitTarget`). An `idRef` selector tests
the referenced shape. In the [recursive service fixture](../crates/integration-tests/fixtures/graph/README.md),
changing `Branch$label` from `String` to `Integer` breaks the target match;
changing `@rank(5)` to `@rank(6)` breaks the value constraint instead.

- [Parsing](../crates/rusty-smithy-interpreter/src/selector/parser.rs):
  count the outer expression toward the 100-level limit. Unknown selector
  functions yield no shapes; unknown relationship labels add no edges.
  Unsupported attribute functions fail. Rust treats quoted `'(length)'`
  as a key; Java invokes the function. Both count selector string lengths
  in UTF-16 units, unlike Rust schema lengths.
- [Traversal](../crates/integration-tests/fixtures/selectors/README.md):
  test forward and reverse neighbors, effective inherited members and
  direct `mixin` edges. `~>` reaches ancestors transitively. `:test` needs
  a result; `:in` needs the starting shape among the results. Rust exposes
  the derived `smithy.synthetic#enum` for string enums through the `enum`
  alias without storing or serializing that entry.
- [Projections and captures](../crates/integration-tests/fixtures/selectors/README.md#variables):
  `(first)` consumes even an empty projection in Rust, yielding absence.
  Java can stop before that step. Captures belong to one starting shape.
  Test both branch orders: in `:test(:is($s(*), $s(integer)))` on a
  structure, the first emission ends the test before the second arm can
  clear `s`.
- [Recovery](../crates/integration-tests/tests/integration/selectors.rs):
  a missing edge isn't proof of absence. Test the unresolved input and
  each legal resolution. For example, a missing operation error can be
  client or server, but two reads of that same error cannot use opposite
  values on one path. Recovery diagnostics do not certify a valid model.

### Aggregates, enums and defaults

| Check | Effective rule |
| --- | --- |
| [Aggregates](../crates/integration-tests/fixtures/aggregates/README.md) | Lists need `member`; maps need `key` and `value`. Keys target strings or string enums, including visible catalog enums. Rust preserves a value-first map; Java writes `key` first. A union needs an alternative and may target `smithy.api#Unit`. |
| Recursion | Collection cycles must pass through a structure or union. At least one union alternative and every required structure target must terminate. |
| [Enums](../crates/integration-tests/fixtures/enums/README.md) | Members target `smithy.api#Unit`. Infer missing string wires from names after merging. A redeclaration without assignment keeps an inherited value. `intEnum` requires explicit signed 32-bit values. An empty local body can inherit members despite the grammar's `1*` rule. |
| [Defaults](../crates/integration-tests/fixtures/defaults/README.md) | A structure assignment such as `enabled: Boolean = true` followed by a line break merges with `@default` and `apply`. Members must repeat a root default or override with `= null`, including primitive aliases and inline I/O. Use simple values or empty lists and maps. Enum defaults match effective wire values. |

### Mixins and resource bindings

Expand [mixins](../crates/integration-tests/fixtures/mixins/README.md) in
`with` order. First occurrence fixes member position; overlapping targets
must agree by absolute ID. Later parents override earlier traits and local
values win. Consumers do not inherit `mixin` or listed `localTraits`.
Ordinary relationships cannot target mixins.

Aggregates and inline I/O can [bind a resource](../crates/integration-tests/fixtures/bindings/README.md)
with `for Item`. Match `$id` by case-sensitive name against identifiers,
properties and inherited members. All suppliers must agree. Explicit
targets are independent of the resource. `Shape::resource` retains clause
and ID spans; `Target::Elided` spans `$` and the name. `for` is not containment.

### Operations, services and resources

[`ShapeKind::Operation`](../crates/integration-tests/fixtures/operations/README.md)
keeps property order, named references and inline structures. `input :=`
and `output :=` create structures with file-local suffixes and
`smithy.api#input` or `smithy.api#output`. Named references add no marker.
Omitted I/O resolves to `smithy.api#Unit`. `ResolvedOperation` holds
absolute I/O IDs and distinct `@error` structures in first-seen order
across parents, then local errors. Java sorts errors on output.

[Services and resources](../crates/integration-tests/fixtures/entities/README.md)
retain typed properties and reference spans in syntax. Assembly resolves
direct bindings, resource fields and lifecycle operations. Shared errors
stay on the service. `ResolvedService::rename` changes contextual names,
not target IDs. Service mixins combine operation, resource and error sets.
Later parents override renames and defined versions (including `""`), then
locals win. Resource mixins contribute traits only.

Assembly and interchange check relationship kinds, identifier and property
bindings, lifecycle traits, containment cycles and case-insensitive name
collisions across each service closure.

## Diagnostics

`assemble` stops at the first finding, **even a warning**, and returns
`AssemblyError`. `assemble_with_diagnostics` checks all files. Inspect
`diagnostic.kind`, `severity()`, `primary` and `related` in the
[`AssemblyReport`](../crates/rusty-smithy-interpreter/src/diagnostic.rs).
Each location names the source and byte range. Only clean and warning-only
reports contain a model. Java's `getResult()` can expose a partial model
after failure; check its events.

| [Input](../crates/integration-tests/tests/integration/diagnostics.rs) | Collecting API |
| --- | --- |
| Unused missing import | `Warning`, model available |
| Missing import used as member target | `Warning` and `Error`, target linked to import |
| Other unknown member target | `Error` at target; Java marks the member name |
| Unresolved syntactic ID in ordinary metadata | `Danger`, no model |

[Java events](../crates/integration-tests/fixtures/assembly/diagnostics)
use one-based lines and UTF-16 columns. Rust links collisions to the first
binding. Merged trait findings follow first-application order and identify
the contributing application. Unresolved slots skip conflict checks.
A rejected override can leave the inherited slot and sibling traits eligible.

Every declaration gets local checks. Incompatible repeats always block
the model. Additional [graph checks](../crates/integration-tests/fixtures/reconcile/README.md#graph-diagnostics)
select compatible documents rather than combining mutually exclusive edges.
They stop after all documents participate or eight witness passes, not
after testing every combination.

### HTTP request payloads

For GET, HEAD, TRACE and DELETE (case-insensitive), a request body causes
`HttpMethodSemantics.UnexpectedPayload` (`DANGER`) on the operation at
`@http`. The event names the explicit `@httpPayload` member or lists
unbound document members in sorted order. Bind inputs to URI labels,
query parameters or headers to exclude them from the body.

To permit a body, put `@suppress(["HttpMethodSemantics.UnexpectedPayload"])`
on that operation, not the shared input. The parent `HttpMethodSemantics`
matches all its subevents. Neither ID covers responses. A `WARNING`
override cannot lower this `DANGER`.

Assembly and final projections use effective bindings. Removing `@httpQuery`
or a suppression can block generation. `build-info` can retain both the
payload event and a separate response warning. The [Java comparison](../crates/integration-tests/fixtures/http-method/README.md)
distinguishes this native rule from Java's method warnings and separate
checks for malformed payload bindings.

### HTTP response codes

Check [effective HTTP traits](../crates/rusty-smithy-interpreter/src/http.rs),
including inherited and applied bindings, in assembly and final projections.

| Condition | Native result |
| --- | --- |
| Malformed `@http` URI pattern or code outside 100–999 | Trait-value `ERROR` before either HTTP check |
| `@http` code within 100–999 but outside 200–299 | `HttpResponseCodeSemantics` `DANGER`; omission defaults to 200 |
| `@httpError` outside 400–499 for client or 500–599 for server | `DANGER` |
| Document or payload output with status 204 or 205 | `WARNING` at the operation name |

Use `@suppress(["HttpResponseCodeSemantics"])` on the affected shape.
For either HTTP validator, `metadata suppressions` matches an event ID
and namespace or `"*"`. `metadata severityOverrides` can promote a warning
to `DANGER`. Native validation omits suppressed events and findings in
the exact `smithy.api` namespace.

Warnings permit generation. `DANGER` after a transform blocks generators.
If critical checks and event rules pass, native `build-info` can report
independent HTTP events alongside the first projected validation error.

An unresolved bare ID still has an absolute spelling for schema checks.
`data: Integer = Missing` blocks both HTTP checks; `data: String = Missing`
can leave a 204 body warning visible. Both fail assembly. Java 1.75.1 also
reports a separate integer default error. Compare the [response tests](../crates/integration-tests/tests/integration/http_response.rs)
with the [Java validator](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/validation/validators/HttpResponseCodeSemanticsValidator.java).

## Interchange

Exchange [model definitions](../crates/rusty-smithy-interpreter/src/lib.rs),
not source text. Both writers validate constructed models, reject repeated
operation errors, preserve member and array order and sort metadata keys
by UTF-16 code units. Keep the original text and syntax spans for edits
that must preserve layout, imports, `///` or ordinary `//` comments.

| Path | Contract |
| --- | --- |
| [JSON AST](../crates/rusty-smithy-serialization/src/json.rs) | `from_json_ast` reads `"2"`, `"2.0"` and `"2.1"`. Reject duplicate keys and unsupported fields. `to_json_ast` writes `"smithy":"2.0"` with case-sensitive absolute ID ordering. Both reject `$serde_json::private::RawValue` as an object key; IDL permits it. |
| [IDL](../crates/rusty-smithy-serialization/src/idl.rs) | `to_idl` equals `to_idl_with_version(&model, Version::V2_0)` byte for byte. `Version::V2_1` changes every header, including metadata. Write one file per namespace with named structures and explicit I/O. Sort names ignoring ASCII case, then by spelling. Use `metadata.smithy` or, on collision, `model-metadata.smithy`. |

JSON and IDL 2.0 emit explicit collection definitions. IDL 2.1 can inline
shared synthetic lists and maps up to three levels deep. It renders a
declared member with `@smithy.protocols#idx(1)` as `1. name: Target`;
an inherited member's index stays in `apply`. Both IDL versions emit
decoded values: `#hex "c3 a9"` becomes `"w6k="`.

Named collections stay named. Keep a synthetic declaration when inlining
would lose traits, references or identity. The [writer](../crates/rusty-smithy-serialization/src/idl/inline.rs)
can clone and revalidate predicted Rust and Java IDs. Collisions, unstable
rewrites, name-sensitive selectors or Java validation rules can keep
**all** collections explicit. See [fallback cases](../crates/integration-tests/fixtures/compatibility/README.md#collection-names-and-validation).

Both writers retain direct mixins, member `apply` overrides and local
service bindings and operation errors, including explicit restatements.
Reload can lose replay details, such as a [resource binding on an inherited
member](../crates/integration-tests/fixtures/mixins/README.md).

The [four-hop exchanges](../crates/integration-tests/fixtures/compatibility/README.md)
reverse input order and starting writer. Each writer must reproduce its
own output. Java preserves authored trait object order; Rust sorts keys.
Java emits IDL 2.1 even for 2.0 input. JSON retains generated IDs. Match
independently generated collections by incoming edges: Java flattens
namespace dots to underscores and rejects collisions; Rust escapes dots
and underscores separately.

### Constructing and visiting models

Start a `Model` literal with local declarations and `..Model::default()`
for bookkeeping. Call [`model.expand_mixins(&parents)?`](../crates/rusty-smithy-interpreter/src/mixins.rs)
to record `introduced_bindings`. Assigning `model.mixins` after expansion
cannot recover local service bindings or operation errors. Edit I/O on
`ResolvedOperation` before re-expansion or serialization.

`Model::visit` lends metadata and all effective shapes, including synthetic
collections, to a fallible visitor. `ModelVisitor::visit_entity` borrows a
service or resource. `Model::visit_introduced_bindings` gives writers local
bindings instead. `visit_operation_bindings` receives the corresponding
error list and always the current I/O.

### Validation reuse

`AssembledModel::assemble` retains successful entity graph, resource binding,
trait conflict and ordinary selector checks, including compatible repeats.
`ModelSnapshot::from` reuses them for JSON while checking entity targets
against merged definitions. Selector recovery or suppressed findings can
require a new check.

`ModelSnapshot::inspect` retains semantic results for transformed JSON.
Inspect `error()` even when decoding succeeded. Both snapshot paths check
mixin provenance and encoding constraints. Compact and pretty output share
the [same validation](../crates/integration-tests/tests/integration/snapshots.rs).
`into_model()` discards the evidence. Ordinary writers revalidate mutable models.

On multicore hosts, collecting assembly with at least 512 shapes can run
one [selector probe](../crates/rusty-smithy-interpreter/src/selector.rs)
alongside aggregate and relationship checks. Only success without recovery
can replace ordered validation. Diagnostics stay on the caller thread.
Failure to spawn falls back to serial execution.
