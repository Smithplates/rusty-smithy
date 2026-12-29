# Smithy IDL design

The parser answers **what did this file say?** The interpreter answers
**what does it mean with the other files?** Writers and generators consume
the resolved model. Keep an error in the earliest stage that has enough
information to prove it.

## Data flow

| Task | Source | Evidence |
| --- | --- | --- |
| Preserve a new spelling, order or range | [Owned AST](crates/rusty-smithy-ast/src/lib.rs), [shared lexical rules](crates/rusty-smithy-ast/src/lexical.rs) | [Headers](crates/integration-tests/tests/integration/headers.rs), [nodes](crates/integration-tests/tests/integration/nodes.rs) |
| Recognize or reject IDL | [Lexer](crates/rusty-smithy-parser/src/lexer.rs), [parser](crates/rusty-smithy-parser/src/parser.rs), [literal decoding](crates/rusty-smithy-parser/src/literal.rs) | [Grammar matrix](crates/integration-tests/fixtures/compatibility/grammar.md), [lexical spans](crates/integration-tests/tests/integration/lexical.rs) |
| Resolve a reference | [Assembly](crates/rusty-smithy-interpreter/src/lib.rs), [ID lookup](crates/rusty-smithy-interpreter/src/shape_id.rs), [targets](crates/rusty-smithy-interpreter/src/target.rs) | [Resolution tests](crates/integration-tests/tests/integration/resolution.rs) |
| Combine declarations | [Mixins](crates/rusty-smithy-interpreter/src/mixins.rs), [bindings](crates/rusty-smithy-interpreter/src/binding.rs), [reconciliation](crates/rusty-smithy-interpreter/src/reconcile.rs) | [Composition tests](crates/integration-tests/tests/mixins.rs), [repeated definitions](crates/integration-tests/fixtures/reconcile/README.md) |
| Change a diagnostic | [Validation passes](#validation-passes), [diagnostic types](crates/rusty-smithy-interpreter/src/diagnostic.rs) | [Diagnostic cases](crates/integration-tests/tests/integration/diagnostics.rs), [Java differences](docs/semantics.md#diagnostics) |
| Change a wire format | [JSON](crates/rusty-smithy-serialization/src/json.rs), [IDL](crates/rusty-smithy-serialization/src/idl.rs) | [Alternating exchanges](crates/integration-tests/fixtures/compatibility/README.md), [snapshot tests](crates/integration-tests/tests/integration/snapshots.rs) |
| Change what runs or gets written | [Build and provider boundaries](#build-and-provider-boundaries) | [CLI tests](crates/rusty-smithy-cli/tests/), [installed checks](docs/maintainers/releases.md#check-installed-plugins) |

### One document

`rusty-smithy-parser::parse_document` consumes UTF-8 by recursive descent.
Distinguish spaces, general whitespace and required line breaks. Check
section order, nesting and trailing input. Preserve raw documentation
tokens separately from attached text. [Version discovery and block retries](docs/semantics.md#versions-and-controls)
must not let one document use two grammars.

`rusty-smithy-ast::Document` owns ordered statements, members and object
entries, not a formatting tree or symbol table. `effective_version` selects
the grammar; `StatementKind::Version` retains the decoded spelling and span.
`operation_input_suffix()` and `operation_output_suffix()` read file-local
controls. Bare IDs remain distinct from strings and numbers retain their
lexemes. Assembly pairs half-open byte ranges with source names.

Keep repeated declarations for assembly, but reject a repeated aggregate
member at its second name, as in [Java's member parser](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/IdlModelLoader.java#L746-L820).

### One model

`rusty-smithy-interpreter` indexes all declarations, including generated
operation I/O, before resolving any file's references. For `city: City`,
choose the file import, same-namespace declaration across files or visible
prelude entry, in that order. Check existence **after** choosing. A missing
import must not silently redirect the member. Absolute IDs bypass selection.
[Metadata](crates/rusty-smithy-interpreter/src/metadata.rs) has a separate
[lookup scope](docs/semantics.md#metadata-and-node-values). `Model::traits`
indexes applications by absolute shape or member ID, then absolute trait ID.

The [offline prelude](crates/rusty-smithy-interpreter/prelude/README.md)
contains public data, trait schemas and private dependencies. A private
prelude data shape is a member target only from `smithy.api`; a trait
definition is never a data target. Callers can construct syntax directly,
so the interpreter also checks number spellings using the parser's
re-export of the AST grammar.

Keep the first declaration for lookup. Resolve repeats in their own file
scopes, then compare effective definitions after expansion. Combining
incompatible edges could invent a cycle. Instead, run local checks for
each declaration and use [bounded compatible document sets](crates/integration-tests/fixtures/reconcile/README.md#graph-diagnostics)
for additional graph findings. No choice makes an incompatible model valid.

## Mixins

`with` is an acyclic dependency, unlike a data reference. A consumer can
name an inherited member in `apply` or a node before all traits are known.
Resolve the dependencies in this order:

1. Index distinct direct parents in first-occurrence order. Collect the
   relationship markers and `localTraits` needed to determine eligibility.
   Lower other applications in file order.
2. Revisit inherited names and marker dependencies together. Losing privacy
   can restore a name. Switch to removals only after a repeated state or
   more changes than an acyclic dependency path can explain.
3. Resolve resource fields in their declaring file. `Shape::resource` retains
   the clause and ID spans; `Target::Elided` spans `$` and the name.
   For `$name`, compare identifier and property targets by absolute ID.
   If neither supplies a target, use the inherited slot. A resource target
   must agree with that slot just like an explicit target. Keep local traits
   and defaults on the consuming member. `for` does not imply containment.
4. Expand parents before consumers in `with` order. First occurrence fixes
   member position; all targets for that slot must agree. Later parent
   traits win, then local traits. Exclude `mixin` and listed `localTraits`
   from shape inheritance. If an elision conflict changes relationship
   markers, resolve again before reporting it. Trace unstable cycles through
   both resource and member dependencies.

Keep the authored `with` list in syntax and the direct edges in `Model`
for selectors. Effective values alone cannot distinguish a local restatement
from an inherited value. Record local service bindings and operation errors
for replay. Rebuild errors in first-seen order across parents, then locals;
read I/O from the current operation. See [replay and visitor contracts](docs/interchange.md#constructing-and-visiting-models).

## Validation passes

Trace `assemble_model` → `assemble_pass` → `finish_assembly` in the
[interpreter](crates/rusty-smithy-interpreter/src/lib.rs). The
[entry point](docs/semantics.md#diagnostics) chooses when to stop, not
which rules apply.

- After indexing and mixin cycle checks, report imports and source-ordered
  findings per file. Preserve the original application and value locations
  through inheritance and merging.
- Check expanded enum wires, aggregate constraints and defaults. An
  unassigned redeclaration can retain an inherited wire. Resolve shape
  traits before deciding whether operation relationships are legal.
- Check entity targets and graph, protocol indexes, merged trait schemas,
  resource bindings and directed trait conflicts. Reconciliation can defer
  graph findings until local checks finish.
- Evaluate [selectors](crates/rusty-smithy-interpreter/src/selector.rs)
  over effective shapes, members and relationships. The [selector parser](crates/rusty-smithy-interpreter/src/selector/parser.rs)
  parses decoded text, not IDL. Keep [graph construction](crates/rusty-smithy-interpreter/src/selector/graph.rs)
  separate from [attribute evaluation](crates/rusty-smithy-interpreter/src/selector/attribute.rs)
  and [capture state](crates/rusty-smithy-interpreter/src/selector/variables.rs).
  Test both complete and broken edges against the [selector probes](crates/integration-tests/fixtures/selectors/README.md).
- Report metadata after selectors. Only run [HTTP checks](crates/rusty-smithy-interpreter/src/http.rs)
  when critical checks pass. Suppression and severity rules need resolved
  metadata. Test both assembly and [projection changes](docs/maintainers/fixtures.md#http-request-payloads).

On multicore hosts, collecting assembly with at least 512 shapes can run
one [selector probe](crates/rusty-smithy-interpreter/src/selector.rs)
alongside aggregate and relationship checks. Only success without recovery
can replace ordered validation. Diagnostics stay on the caller thread.
Failure to spawn falls back to serial execution.

## Interchange and reuse

`rusty-smithy-serialization` owns [JSON and IDL](docs/interchange.md#json-ast-and-idl).
Test both standalone decoding and joint assembly through the [build loader](crates/rusty-smithy-build/src/loader.rs)
when changing application order or required targets. Only an
[immutable snapshot](docs/interchange.md#validation-reuse) can share
validation across JSON encoders. Decoding a projection does not prove
that it is valid for generation.

## Build and provider boundaries

| Task | Owner | Proof |
| --- | --- | --- |
| Read build settings and dependency requests | [Build config](crates/rusty-smithy-build-config/src/lib.rs) | [Config cases](crates/integration-tests/tests/integration/build_config.rs) |
| Discover files, assemble and reuse the base | [SmithyBuild](crates/rusty-smithy-build/src/lib.rs) and its loader | [Session invalidation](crates/rusty-smithy-build/src/session_tests.rs) |
| Transform a projection, select providers and track outputs | [Transforms](crates/rusty-smithy-build-transforms/src/lib.rs), [registry](crates/rusty-smithy-build/src/registry.rs), [manifest](crates/rusty-smithy-build/src/manifest.rs) | [CLI builds](crates/rusty-smithy-cli/tests/build.rs) |
| Verify releases, cache bytes, lock dependencies and approve execution | [GitHub resolution](crates/rusty-smithy-build-github/src/lib.rs), [cache](crates/rusty-smithy-dependency-cache/src/lib.rs), [Linux CLI consumer](crates/rusty-smithy-cli/src/consumer.rs) | [Consumer tests](crates/rusty-smithy-cli/tests/github_consumer.rs) |

`validate` loads sources and shared imports without invoking plugins.
`BuildSession` can reuse one successful base when input paths, roles,
bytes, discovery order and discovery warnings agree. A build still loads
projection-specific imports and runs selected transforms and plugins again.
Check the final projection before generation. Diagnostic plugins such as
`build-info` can inspect failures that block ordinary generators.

Keep adapters outside the core: [Java SPI](crates/rusty-smithy-build-jvm/src/lib.rs)
uses a supplied classpath, [linked Smithplates](crates/rusty-smithy-smithplates/README.md)
requires a custom host, and the [executable adapter](crates/rusty-smithy-build-executable/src/lib.rs)
expects an already verified, approved provider. `run::` executes a configured
command. These all run with caller privileges. See the [build settings](docs/build-config.md),
[CLI reference](docs/reference.md) and [provider examples](docs/providers.md).

## Java loader design references

[IdlModelLoader](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/IdlModelLoader.java#L121-L140)
defers operations. Rust exposes owned unresolved syntax instead of callbacks.
[ModelAssembler](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/ModelAssembler.java#L601-L645)
and [LoadOperationProcessor](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader/LoadOperationProcessor.java#L129-L205)
separate loading and resolution.

## Compatibility checks

The [pinned Java loader](docs/semantics.md#versions-and-controls) is a
behavioral reference. Rust `5e73537` rejected explicit 2.1 and read bare
`2` as 2.0. The [version probes](crates/integration-tests/tests/integration/versions.rs)
now check both spellings together, with explicit 2.0 and omission as
separate controls.

- Pair each [grammar case](crates/integration-tests/fixtures/compatibility/grammar.md)
  with a near miss. Check syntax spans and the resolved value or diagnostic.
  Include multibyte text, CRLF, large numbers and deeply malformed input.
- Reverse file order. Check repeated declarations, recursive data versus
  cyclic mixins, and locations on generated and inherited shapes. A
  [metadata conflict](crates/integration-tests/tests/integration/metadata.rs)
  must identify both values. Array concatenation order is a Rust guarantee,
  not a cross-loader requirement.
- Use [checked-in results](crates/integration-tests/tests/integration/assembly.rs)
  offline. A changed target, missing definition, reordered member or
  unexpected diagnostic must fail the comparison. The [live Java check](docs/maintainers/fixtures.md#live-java-comparison)
  also tests [alternating writer outputs](docs/interchange.md#comparing-rust-and-java-output).
