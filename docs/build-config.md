# Build configuration

Look up how `rusty-smithy` reads `smithy-build.json` and turns a model
into artifacts. For a working project, see [Build Weather](build.md).

- [Configuration and paths](#configuration-and-paths) · [Input discovery](#input-discovery) · [Dependencies](dependencies.md)
- [Projections and transforms](#projections-and-transforms) · [Native transform arguments](#native-transform-arguments)
- [Plugin precedence and selection](#plugin-precedence-and-selection) · [Output layout](#output-layout) · [Failures](#failure-and-compatibility-notes)

## Configuration and paths

Each [smithy-build.json](https://smithy.io/2.0/guides/smithy-build-json.html)
is a JSON object. The build format version is independent of the IDL version.
Repeat [`-c FILE`](reference.md#commands) to merge files from left to right.

| Top-level key | Type, default and merge rule |
| --- | --- |
| `version` | String required in every file, for example `"1.0"`. Last value wins. |
| `sources` | Array of source paths, initially empty. Append in file order. |
| `imports` | Array of shared model paths, initially empty. Append in file order. Imports participate in assembly but aren't copied as sources. |
| `outputDirectory` | Nonempty path. Last supplied value wins; otherwise `build/smithy`. Override with `-o DIR`. |
| `ignoreMissingPlugins` | Boolean, default `false`. Last supplied value wins. |
| `projections` | Map of [projection objects](#projections-and-transforms). Later definitions replace whole projections by name. The loader adds `source` if missing. |
| `plugins` | Map of full plugin IDs to settings objects. Later entries replace whole objects by ID, subject to [built-in defaults](#plugin-precedence-and-selection). |
| `maven` | Object with `dependencies` and `repositories` arrays. Both append in file order. See [Maven defaults](dependencies.md#maven). |
| `github` | Object with `dependencies` and `repositories` arrays. [Exact tags](dependencies.md#github) and [registry selection](github-releases.md#github-catalogs) have separate merge rules. |

Relative paths have two bases:

- **Declaring file's directory:** `sources` and `imports`, including
  projection imports.
- **Working directory:** `-c`, positional sources, `outputDirectory` and `-o`.

For example, `rusty-smithy build -c a/base.json -c b/public.json extra`
with `"sources": ["model"]` in each file reads `a/model`, `b/model`, then
`extra`. `"outputDirectory": "out"` in `b/public.json` writes to `out/`,
not `b/out/`.

The [reader](../crates/rusty-smithy-build-config/src/json.rs) accepts `//`
line comments. It expands `${NAME}` in keys and string values. Missing
variables fail loading. `${SMITHY_ROOT_DIR}` means the working directory.
Write `"\\${NAME}"` in JSON for literal `${NAME}`. Separate adjacent
substitutions: in `${A}${B}`, the second expression stays literal.

On Linux, the CLI takes shared edit locks when reading regular configs.
Their parent directories and the parents of symlink targets need read and
search permission. Other ancestors need search permission.

## Input discovery

The [loader](../crates/rusty-smithy-build/src/loader.rs) reads sources
before imports, resolves explicit roots and walks directories in sorted
depth-first order. Repeated paths count once. Conflicting relative source
output paths fail assembly.

- Supported files: `.smithy` (IDL), `.json` (Smithy JSON AST) and `.jar`.
  An unsupported explicit file warns; traversal skips other extensions.
  Keep unrelated JSON, including build configs, outside model directories.
- Traversal skips symlinks, the existing output tree, edit staging files
  and directories starting with `.rusty-smithy-release-staging-`, including
  those of concurrent builds. Explicit staging paths can still load.
  An explicit input at or below the output directory fails.
- In JARs, list `.smithy` and `.json` resources relative to `META-INF/smithy/`
  in `META-INF/smithy/manifest`. Empty lines, `#` comments and repeated
  lines are skipped. Source JARs require the manifest; imports without
  one are skipped. Limits: 1 MiB manifest, 64 MiB per model, 128 MiB of
  models per archive. Nested JARs and empty JSON member `apply` entries
  aren't supported.

## Projections and transforms

`validate` checks the base model only. `build` starts each concrete
projection from that model plus its own imports, applies transforms to the
JSON AST in order, validates the result, then calls plugins. The round trip
loses original literal syntax and source locations. `source` cannot declare
transforms.

| Projection key | Meaning |
| --- | --- |
| `abstract` | Boolean, default `false`. An abstract projection supplies transforms only: no nonempty imports or plugins, output or direct selection. |
| `imports` | Additional model paths, default `[]`. |
| `transforms` | Ordered array, default `[]`. Each entry requires `name`; `args` defaults to `{}`. Legacy arrays become `{"__args": [...]}`. |
| `plugins` | Local settings map, default `{}`. Overrides global entries by full ID. |

`apply` expands the transforms of abstract or concrete projections in
place, without their imports or plugins. Order and repetitions matter.
For example, `{"name":"apply","args":{"projections":["strip","rename"]}}`
runs `strip`'s transforms before `rename`'s. The [planner](../crates/rusty-smithy-build-config/src/plan.rs)
checks references and cycles after merging. Expansion stops at 100,000
traversal steps. See the [Weather transform example](plugins.md#run-a-subprocess)
for a projection that renames a shape before running a plugin.

### Native transform arguments

`[]` means an array of strings. See the [implementation](../crates/rusty-smithy-build-transforms/src/lib.rs)
for validation and [rewrites](../crates/rusty-smithy-build-transforms/src/rewrite.rs)
for conversion limits.

| Transform | `args` fields |
| --- | --- |
| `apply` | `projections[]` or legacy array |
| `includeNamespaces`, `includeServices` | `namespaces[]` or `services[]` respectively; use absolute service IDs |
| `includeClosures` | Nonempty `closures[]` of IDs from model metadata `shapeClosures` |
| `includeShapesBySelector`, `excludeShapesBySelector` | `selector` string |
| `includeShapesByTag`, `excludeShapesByTag`, `includeTraitsByTag`, `excludeTraitsByTag`, `includeTags`, `excludeTags` | `tags[]` |
| `excludeShapesByTrait`, `includeTraits`, `excludeTraits` | `traits[]`; bare names use `smithy.api`. The latter two also accept namespace prefixes ending in `#`. |
| `includeMetadata`, `excludeMetadata` | `keys[]` |
| `filterSuppressions` | `eventIdAllowList[]` or `eventIdDenyList[]`, `namespaceAllowList[]` or `namespaceDenyList[]`, booleans `removeReasons` and `removeUnused` (default `false`). `removeUnused: true` needs original Java events via `--classpath`. |
| `removeUnusedShapes`, `removeTraitDefinitions` | Optional `exportTagged[]` |
| `removeDeprecatedShapes` | `relativeDate` (`YYYY-MM-DD`) or `relativeVersion` (SemVer). Removes shapes with a comparable `since` earlier than either supplied cutoff. |
| `renameShapes` | Nonempty `renamed` map from existing absolute shape IDs to new absolute IDs |
| `flattenNamespaces` | `service` ID, destination `namespace`, optional `includeTagged[]` |
| `flattenClosureNamespaces` | `closure` ID and destination `namespace` |
| `changeTypes` | Nonempty `shapeTypes` map from IDs to type names; `synthesizeEnumNames` defaults to `false` |
| `changeStringEnumsToEnumShapes` | `synthesizeNames` defaults to `false` |
| `flattenAndRemoveMixins`, `makeIdempotencyTokensClientOptional` | No arguments |

Each `shapeClosures` entry identifies a closure by `id` and can specify
`includeNamespaces`, `includeBySelector`, `rename` and `documentation`.

## Plugin precedence and selection

Use `[A-Za-z0-9][A-Za-z0-9_.-]*` for projection, transform, provider and
artifact names. A plugin ID is `provider` or `provider::artifact`.
The artifact defaults to the provider name. `run` requires an alias.
See [Choose a plugin](plugins.md) for the available execution methods.

1. After merging files, the loader resets global `model`, `build-info`
   and `sources` to `{}`, even if you supplied settings for those exact IDs.
2. Each concrete projection inherits global plugins. Its local settings
   replace entire objects by full ID. To include prelude shapes, configure
   `model` locally or add a global `model::full` with
   `{"includePreludeShapes": true}`.
3. The [registry](../crates/rusty-smithy-build/src/registry.rs) checks
   artifact uniqueness within each projection. `model::sources` conflicts
   with the default `sources`. Unknown providers fail unless
   `ignoreMissingPlugins` is `true`, which skips them with a warning.
4. Provider `before` and `after` constraints refer to full IDs when present.
   The builder resolves ordering and rejects cycles before filtering by
   artifact. `--plugin` doesn't skip imports or transforms. No matching
   concrete projection or no matching artifact across selected projections
   is an error.

The [executable adapter](../crates/rusty-smithy-build-executable/README.md#publication-and-trust)
requires portable projection and artifact names. It reserves `shared` in
any ASCII case for shared output. Selected siblings differing only by
ASCII case or trailing dots conflict if either uses this adapter. These
extra rules don't apply to builds using only standard plugins.

## Output layout

Read paths relative to `<output>/<projection>/`. An alias changes the
artifact directory, not the filenames within it. For example, `model::client`
in `public` writes `build/smithy/public/client/model.json` by default.

| Provider | Files |
| --- | --- |
| `model` | `model/model.json`: projected AST with imports. `includePreludeShapes` defaults to `false`. |
| `sources` | `sources/manifest` plus original sources on `source`. Other projections write the manifest and `sources/model.json` with source and newly created shapes and metadata. No import files are copied. |
| `build-info` | `build-info/smithy-build-info.json`: projection settings, metadata, shape and trait IDs and validation events. Review expanded settings before sharing this file. |
| `nullabilityReport` (opt in) | `nullabilityReport/nullability-report.json`: member nullability for nonempty source structures. |
| `run::client` (opt in) | `client/`: working directory. The [subprocess](plugins.md#subprocess-contract) writes its own files. |

## Failure and compatibility notes

- A base model error stops the build. A projection parse or composition
  error stops that projection. A decoded but semantically invalid projection
  skips valid-only plugins but can still emit `build-info`. Rust reports
  the first projected validation error and can retain independent [HTTP
  request](semantics.md#http-request-payloads) and [response diagnostics](semantics.md#http-response-codes).
  Other projections can still run. Failure doesn't roll back artifacts.
- Shape filters check inherited traits before pruning mixins. Removing a
  required list or map target removes its dependent collection. The
  [Java reference at `4a9450b`](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-build)
  can leave a dangling target.
- `flattenAndRemoveMixins` needs a valid intermediate model in Rust.
  Java `4a9450b` can flatten between removing a union's sole member target
  and removing the union. In Rust, flatten before or after both exclusions.
- To [compare all five standard plugins](../crates/rusty-smithy-cli/tests/build.rs)
  with Java, use a compatible JDK and set `SMITHY_BUILD_JAVA_CP` to an
  absolute classpath containing Smithy Build and model resources. From the
  workspace run `cargo test --locked -p rusty-smithy-cli compare_all_builtin -- --ignored`.

For the crates and tests behind these rules, see
[Build and provider boundaries](../DESIGN.md#build-and-provider-boundaries).
