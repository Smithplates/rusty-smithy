# Smithy IDL 2.1 delivery plan (historical)

This is the record of the original IDL work, not a roadmap or a release
request. For a change today, start with [current semantics](docs/semantics.md),
find the [owning crate](DESIGN.md) and run the [contributor checks](CONTRIBUTING.md#checks).

## Historical baseline

At Rust `5e73537`, `parse_document` handled an optional version, namespace,
imports, 13 simple types and explicit structure members. `assemble` indexed
declarations and looked up root targets through imports, the namespace
and a limited prelude. The two-file Java fixture proved only that subset.
Rust rejected `"2.1"` and interpreted `"2"` as 2.0.

The goal was an ordered, owned syntax tree per file and a validated model
across files. The [IDL grammar](https://smithy.io/2.0/spec/idl.html) and
[model rules](https://smithy.io/2.0/spec/model.html) were normative.
[Java `4a9450b5a32d46e16cec876c0c1c0ec0948d593a`](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader)
provided observable results, not a second specification. The plan required
recording version, input, output and the chosen behavior for differences.
This pin is independent of the [generation benchmark dependencies](benchmark/README.md).

The comparison covered semantic models and diagnostics, not formatting,
code generation, plugins or protocol implementations. Explicit 2.1 and the
change to bare `2` shared one review gate. Omission was a separate case:
Rust selected 2.0, Java 1.0. The [version probes](crates/integration-tests/fixtures/compatibility/README.md#file-version-selection)
show the resulting behavior.

## Completed stage: ordered interchange (#18)

The [Smithy JSON AST](https://smithy.io/2.0/spec/json-ast.html) gave both
implementations a common model representation. Neither Java's model nor
canonical output could reconstruct imports, comments or source positions.
The comparison therefore used these controls:

| Question | Evidence required |
| --- | --- |
| Did the entire supported model survive? | Visit one model without mutation. Exchange JSON 2.0 with absolute IDs and optional metadata. Reject invalid targets, duplicates and unsupported fields rather than discarding data. |
| Did order survive? | Compare emitted definitions, nonalphabetical members and arrays in order. Canonicalize top-level shapes and metadata keys. Do not rely on unordered map equality or compare whitespace between writers. |
| Did the next loader consume the actual output? | Write one IDL file per namespace plus separate metadata. Check Rust's default 2.0 and Java's 2.1 headers even for 2.0 input. Reload without editing either header. |
| Did each writer converge? | In both input orders and both formats run Rust → Java → Rust → Java and the reverse. Feed each hop the preceding output, compare with the baseline, then compare each writer's two outputs. |
| Would the checks catch a regression? | Vary targets, order, definitions and expected diagnostics. Include both sides of a metadata conflict. Never count a partial Java model with error events as success. |

The [assembly fixture](crates/integration-tests/fixtures/assembly/README.md)
records offline outputs and the live exchange command. The [mixed service](crates/integration-tests/fixtures/compatibility/README.md)
also exercises explicit 2.1 output and generated collection identities.

## Completed stage: nodes and metadata (#5)

This increment used explicit 2.0 metadata-only and mixed files. It did not
yet cover general controls, traits, defaults or tagged literals.

1. [Parse recursive values](crates/rusty-smithy-parser/src/parser/node.rs)
   between controls and namespace. Retain statement, key and value spans,
   ordered entries, numeric lexemes and the distinction between strings
   and syntactic IDs. Reject duplicate decoded keys at the second key.
2. [Decode literals](crates/rusty-smithy-parser/src/literal.rs) using the
   header string rules. Normalize line endings and remove incidental block
   indentation before escapes. Check numbers without floating-point conversion.
   Test Unicode, comments, commas, statement breaks, depth and EOF.
3. [Resolve and merge](crates/rusty-smithy-interpreter/src/metadata.rs)
   after indexing declarations. Bare IDs use `smithy.api`, not imports.
   Check member suffixes. Ignore spans and object order for equality.
   Keep equal non-arrays and locate both conflicting values.
4. [Reverse the input files](crates/integration-tests/tests/integration/metadata.rs).
   The [specification](https://smithy.io/2.0/spec/model.html#metadata-conflicts)
   requires concatenation of top-level arrays but does not prescribe order.
   Input order was the Rust contract, not a reason to reject another
   conforming loader's result.

## Completed 2.1 stages

The rows record dependencies and exit checks, not a claim that every
feature requires 2.1. The [grammar matrix](crates/integration-tests/fixtures/compatibility/grammar.md)
maps productions to passing cases, near misses and limits.

| Stage | Built on | Evidence |
| --- | --- | --- |
| [Controls](crates/integration-tests/fixtures/controls/README.md) | Nodes | Decoded keys, duplicates, suffixes, late and mixed file versions |
| [Member IDs and diagnostics](crates/integration-tests/tests/integration/diagnostics.rs) | Assembly | Legal suffixes, root-only positions, related locations and severity |
| [Traits and prelude](crates/integration-tests/fixtures/traits/README.md) | Nodes and member IDs | Documentation, shorthand, omission, `apply`, target eligibility, merging and conflicts |
| [Defaults](crates/integration-tests/fixtures/defaults/README.md) and [enums](crates/integration-tests/fixtures/enums/README.md) | Traits | Null overrides, wire values and collisions after merging |
| [Named aggregates](crates/integration-tests/fixtures/aggregates/README.md) | Assembly | List, map and union slots, key types, forbidden defaults and recursion |
| [Services and resources](crates/integration-tests/fixtures/entities/README.md) | Aggregates and nodes | Typed edges, [operation I/O](crates/integration-tests/fixtures/operations/README.md), synthesis and naming conflicts |
| [Composition](crates/integration-tests/fixtures/mixins/README.md) | Traits and service graph | Parent order, overrides, `for`, elision, missing suppliers and cycles |
| [Reconciliation](crates/integration-tests/fixtures/reconcile/README.md) | Effective definitions | Equivalent repeats, conflicts, case collisions, prelude visibility, reserved names and missing imports |
| [Inline collections](crates/integration-tests/fixtures/inline/README.md) | Named aggregates | Namespace-local sharing by resolved structure, nesting at three versus four levels, 2.0 rejection |
| [Member indexes](crates/integration-tests/fixtures/indexes/README.md) | Traits and aggregates | Preserve digits, diagnose overflow during assembly, compare shorthand and explicit `smithy.protocols#idx` |
| [Index validation](crates/integration-tests/fixtures/protocol-index/README.md) | Index syntax and composition | Load the [protocol model](https://smithy.io/2.0/spec/protocol-traits.html#idx-trait) separately; check range, uniqueness, gaps, inheritance and streaming exemptions |
| [Tagged literals](crates/integration-tests/fixtures/tagged/README.md) | Nodes | Quoted and block `re`, `b`, `hex` and `timestamp` forms, invalid payloads, unknown tags and 2.0 rejection |
| [Compatibility gate](crates/integration-tests/tests/integration/versions.rs) | Combined model and grammar cases | Compare explicit 2.0, explicit 2.1, bare `2` and omitted headers before changing defaults |

## Historical verification and release gates

The plan paired each production with a syntax location and an assembled
projection or diagnostic. It called for multibyte and CRLF cases, file
permutations, large numbers, deep malformed inputs, cycles and repeated
definitions. Fixtures had to run offline without panics or unbounded recursion.

The model comparison covered IDs, kinds, effective members, relationships,
traits, defaults and metadata. Index before lookup, distinguish recursive
data from cyclic mixins, and validate generated and inherited shapes with
their origins intact. Record intentional differences rather than weakening
the expected output.

The PR gate combined formatting, Clippy, tests, doctests, exact duplicate
checks, independent review with both searches, green exact-head CI and
merge verification on `main`. Passing those checks did not authorize a
tag. See the [current release procedure](CONTRIBUTING.md#forgejo-releases).
