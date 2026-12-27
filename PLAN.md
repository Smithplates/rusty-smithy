# Smithy IDL 2.1 delivery plan (historical)

This archive preserves the original baseline, completed stages and proposed
verification gates. For behavior at `ac763b76`, see the [semantics reference](docs/semantics.md)
and [version probes](crates/integration-tests/fixtures/compatibility/README.md#file-version-selection).

## Historical baseline

The plan started from Rust `5e73537`, the [IDL grammar](https://smithy.io/2.0/spec/idl.html),
[model rules](https://smithy.io/2.0/spec/model.html) and
[Java `4a9450b`](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/loader).
The specification was normative. The plan called for recording the version,
input, observed output and chosen behavior for each Java difference and
rechecking the pin before claiming parity.

At `5e73537`, `parse_document` handled optional version, namespace, imports,
13 simple types and explicit structure members. `assemble` indexed declarations
and resolved root targets through file imports, namespace and a limited prelude.
The original two-file Java fixture verified only that subset. At this baseline
Rust rejected `"2.1"` and treated `"2"` as 2.0. The plan paired enabling
explicit 2.1 with changing bare `"2"` after the same compatibility review.

**Original goal:** parse a file into owned, ordered syntax, then assemble one or
more files into a validated model equivalent to the Java loader's observable
IDL output. The comparison covered normalized models and diagnostics.
Code generation, build plugins, protocol implementations and source-preserving
formatting were outside this plan. The [Smithy JSON AST](https://smithy.io/2.0/spec/json-ast.html)
served as the shared model interchange format.

## Completed stage: ordered interchange (#18)

1. **Define the comparison boundary.** The syntax tree preserves source order,
   documentation and spans. Java's assembled model cannot reconstruct those or the
   original imports. Compare the complete *semantic* AST of the supported
   subset, not source bytes or a sorted subset of names. Reuse a read-only
   model visitor to transform one model into each output without mutating it.
2. **Exchange native JSON ASTs.** Write version 2.0, metadata when present
   and shapes by absolute ID. Read back all supported definitions, validating
   IDs, targets and duplicates. Fail on unsupported fields rather than dropping
   them. Keep model construction separate from the IDL syntax tree.
3. **Exchange IDL.** Emit deterministic namespace files with absolute targets
   and separate metadata. Configure Java for alphabetical shape order. Pinned
   Java emits a 2.1 header even for 2.0 inputs. Assert each writer's header
   and reload the emitted files unchanged.
4. **Exercise the matrix.** For both file orders and each format, run
   Rust → Java → Rust → Java and Java → Rust → Java → Rust. Each hop must
   consume the last output, compare against the baseline, then serialize.
   Check repeated outputs from each writer for convergence. Compare JSON
   definitions in emitted order, not unordered map equality. Preserve
   nonalphabetical member order and array order; canonicalize top-level
   shapes and metadata object keys like Java. Do not compare whitespace.
5. **Make failures observable.** Include a metadata conflict with both
   locations. Reject Java error events even if a partial model exists.
   Mutate targets, member order, definitions and diagnostics to verify the
   checks fail. Commit Java fixtures for offline tests and provide a live
   cross-language command. Extend fixtures with each new shape or trait.

## Completed stage: nodes and metadata (#5)

1. **Establish the oracle.** Run explicit 2.0 metadata-only and mixed files
   with the pinned assembler. Check array order in both file orders, literal
   keys, bare versus quoted references, and failing merges. Save a small
   projection and regeneration instructions. Keep CI independent of Java.
2. **Own the syntax.** Add metadata statements between controls and namespace.
   Preserve statement, key and recursive value spans, original numeric
   lexemes, ordered entries and unresolved shape IDs. Keep strings distinct
   from references. Reject duplicate decoded object keys at the second key.
3. **Read literals.** Reuse the header string path. Normalize line endings,
   handle escapes and Unicode, strip incidental text-block indentation before
   decoding, and validate number grammar without floating-point conversion.
   Test malformed tokens, multibyte input and indentation boundaries.
4. **Parse containers.** Share one bounded node parser across arrays and
   objects. Check optional commas, comments, whitespace around punctuation,
   required statement breaks, section order, EOF, nesting limits and progress.
5. **Assemble.** After indexing shapes, resolve metadata IDs under `smithy.api`
   or their explicit namespace, independent of imports. Check member IDs.
   Compare values without spans or object order. For #5, append top-level
   arrays in input order as a deterministic local choice; the [spec](https://smithy.io/2.0/spec/model.html#metadata-conflicts)
   requires concatenation but leaves the resulting order unspecified. Retain
   equal non-arrays and report both locations on conflicts.
6. **Verify.** Parse and assemble through public APIs. Test missing targets,
   local shadowing, lossless numbers, mixed files, exact array order under
   the local contract in both input orders, and diagnostics. Update
   coverage and limitations. Keep traits, defaults, general controls and
   tagged literals out of this increment.

## Completed 2.1 stages

These were the planned dependencies and exit checks. The
[grammar coverage matrix](crates/integration-tests/fixtures/compatibility/grammar.md)
links the resulting examples, near misses and limits.

| Stage | Prerequisites | Deliverable and exit check |
| --- | --- | --- |
| Controls and version policy | Nodes | Preserve control key/value syntax, reject duplicate keys, handle input/output suffixes and verify explicit, bare, absent and mixed file versions. |
| Member IDs and diagnostics | Assembly | Resolve `$member` where legal, validate existence, retain related locations, distinguish warnings, danger and errors. Reject member IDs where roots are required. |
| Traits and prelude | Nodes, member IDs | Parse annotations, shorthand, omitted values, documentation and `apply` blocks. Resolve definitions and merge applications; test invalid targets, duplicate traits and conflicts. |
| Defaults and enums | Nodes, traits | Validate explicit defaults and null overrides, `enum` and `intEnum` members, assigned values and collisions. Compare effective traits. |
| Named aggregates | Assembly | Support list, map and union declarations; check member sets, key types, forbidden defaults and invalid cycles. |
| Service graph | Named aggregates, nodes | Assemble service, operation and resource bodies; validate relationship types and references. Test inline operation input/output synthesis, naming controls and conflicts. |
| Composition | Traits, aggregates, service graph | Expand mixins, resource `for` bindings and elided targets; check inherited traits, order, overrides, missing sources and cycles. |
| Model reconciliation | Shape families, traits | Merge equivalent definitions, reject incompatible or case-colliding IDs, implement prelude visibility and reserved namespace checks. Revisit strict undefined imports. |
| Inline collections (2.1) | Named aggregates | Lower `[T]` and `{K: V}` to shared, namespace-local `_Synthetic` shapes. Compare resolved structure, not implementation-specific suffixes. Check nesting at three and four levels and reject under 2.0. |
| Member indexes (2.1) | Traits, aggregates | Preserve unbounded digit spelling, check integer overflow in assembly, lower to `smithy.protocols#idx`. Test explicit and shorthand conflicts. |
| Index validation | Index syntax, composition | Load the matching [protocol traits model](https://smithy.io/2.0/spec/protocol-traits.html#idx-trait) separately from the prelude. Check range, contiguity, uniqueness, inherited and streaming members. |
| Tagged literals (2.1) | Nodes | Decode raw quoted and block forms for `re`, `b`, `hex` and `timestamp`. Check malformed inputs, unknown tags and 2.0 rejection. |
| Compatibility gate | All rows | Exercise the complete grammar and model corpus under explicit 2.0, explicit 2.1 and bare 2. Enable 2.1 and change bare 2 together only after review. |

## Historical verification and release gates

The original verification plan used these checks:

First generalize the Java fixture to capture properties, traits, metadata
and diagnostics with the file order and language version. Add stable
diagnostic categories, severities and related locations before expanding
validation. Replace the prelude whitelist with a versioned catalog. Keep
ordinary recursive references distinct from acyclic mixin dependencies.
Pin the operation suffix controls before testing generated I/O collisions.
Test omitted versions separately from bare `2`: at the baseline, Java
started at 1.0 while Rust used the supported 2.0 subset.

- Track each missing production against a positive example, a near miss,
  its AST location and an assembled projection or diagnostic. Include
  multibyte text, CRLF, comments, multiple files and ordering permutations.
- Keep the AST independent of resolution. Index before lookup, expand
  synthetic and inherited shapes before final validation, and retain source
  locations for generated IDs. Avoid depending on input order except for
  explicitly chosen behavior, such as the #5 metadata array contract.
- Compare shape IDs, kinds, effective members, relationships, traits,
  defaults and metadata. Normalize only incidental ordering; do not treat a
  different spec-conforming metadata merge order as incompatible. Record any
  intentional difference instead of silently weakening expected outputs.
- Exercise deep, malformed and adversarial inputs without panics or
  unbounded recursion. Include large numbers, Unicode, cycles and repeated
  definitions. Keep fixtures deterministic and runnable offline.
- Per PR: formatting, Clippy, tests, doctests, exact structural gate,
  independent review including both searches, and green exact-head CI.
  Verify the merge on `main`. No release or tag is implied.
