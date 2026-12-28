# CLI and build configuration reference

The pinned quickstart applies to `c21ad01f`. GitHub discovery and release
commands require a CLI built from a checkout containing them.
See [Install from source](../README.md#install-from-source),
[Build your first model](../README.md#build-your-first-model) and the
[plugin guide](plugins.md).

The CLI uses the system allocator by default. For large projects, append
`--features mimalloc` to the installation command to try mimalloc v2.
It requires a C compiler and can trade higher peak memory for shorter builds.

## Commands

| Usage | Behavior |
| --- | --- |
| `rusty-smithy validate [OPTIONS] [SOURCES]...` | Load and check the configuration, then assemble and validate sources and shared imports. Skips projection imports, transforms and plugins. |
| `rusty-smithy build [OPTIONS] [SOURCES]...` | Validate the base model, then build the selected concrete projections serially. |
| `rusty-smithy fetch [OPTIONS]` | On Linux, verify GitHub releases and record exact pins without running any providers. |
| `rusty-smithy plan [OPTIONS] [SOURCES]...` | On Linux, verify cached GitHub evidence and print the execution digest without starting providers. |
| `rusty-smithy plugin [OPTIONS] <COMMAND>` | [Browse GitHub metadata](#browse-github-plugins) or [edit GitHub dependencies](#edit-github-dependencies) on Linux. |

**Build only trusted projects.** Commands and providers execute with your
privileges. Java discovery can run code before plugin selection.

Use `-h` or `--help` at the top level or after a command. Use
`rusty-smithy --version` (`-V`) for the installed version.

| `validate`, `build`, `fetch` and `plan` | Meaning |
| --- | --- |
| `-c, --config FILE` | Repeat to merge files in order. With no flag, load `smithy-build.json` in the invocation directory. Explicit files replace that default list. |
| `[SOURCES]...` | Append files or directories to configured sources. Available with `validate`, `build` and `plan`. A config file is still required. |
| `--quiet` | Hide CLI warnings on success and set Java provider logging to `SEVERE`. |
| `--logging LEVEL` | Set the Java Util Logging (JUL) threshold. Native diagnostics are unchanged. |

| `build` and `plan` | Meaning |
| --- | --- |
| `--projection NAME` | Select one concrete projection. Defaults to all concrete projections. `plan` records the filter without building. |
| `--plugin ARTIFACT` | Select plugins with this output name across the selected projections. For `run::client`, use `--plugin client`. `plan` records the filter without running plugins. |
| `-o, --output DIR` | Override `outputDirectory`. Defaults to `build/smithy` if neither is set. |
| `--classpath PATHS` | Discover Java SPI providers and enable Java projection validation in `build`. `plan` records the classpath without starting Java. |
| `--bridge-classes DIR` | Load a precompiled `SmithyBridge.class` from a trusted directory. Requires `--classpath`. |
| `--resolve-maven` | Allow Maven resolution for `build`. Requires `--classpath`. Pass the same option to `plan` for a mixed build; planning does not start Java or resolve Maven. |

| GitHub release options (Linux) | Meaning |
| --- | --- |
| `--trust-registry REGISTRY` | Explicitly trust `default` for the implicit catalog, or `ID=OWNER/REPO@REF` for an explicit catalog. Repeat for each configured registry. |
| `--allow-unregistered OWNER/REPO:TAG` | Explicitly permit an unlisted publisher-only release. Repeat for each permitted coordinate. |
| `--locked` | Require a matching GitHub lock for `fetch` or `build`, even for an empty dependency set. Also requires `--approve-plan` on `build`. |
| `--update` | Let `fetch` replace pins after successful verification. Incompatible with `--locked`. |
| `--offline` | Use only the cache for `fetch`, `build`, and `plugin` edits. `validate` and `plan` are always offline. Maven resolution is unavailable offline. |
| `--approve-plan SHA256` | Require the exact execution digest on `build`. Required for GitHub dependencies and all locked builds. Use protected approval in CI. |

Global `--cache-dir DIR` selects the [user cache](#browse-github-plugins).

### Diagnostics

`--quiet` and `--logging` can precede or follow the command. The last of
these flags sets the Java threshold. On success, the CLI prints warnings
to stderr by default. `--quiet` suppresses them even if `--logging FINE`
follows it. On failure, the CLI prints errors to stderr and exits nonzero.
Failed validation can include warnings alongside errors even with `--quiet`.

The CLI defaults to `WARNING` unless the JVM has an explicit JUL config
file, config class or log manager. Levels are `OFF`, `SEVERE`, `WARNING`,
`INFO`, `CONFIG`, `FINE`, `FINER`, `FINEST`, `ALL` or a signed 32-bit
integer. `OFF` disables root JUL output. These controls affect the root
logger and its handlers; direct output and other logging frameworks can
still emit messages. Java provider stdout goes to stderr. See
[JVM logging](../crates/rusty-smithy-build-jvm/README.md#logging).

## Configuration and paths

Each [smithy-build.json](https://smithy.io/2.0/guides/smithy-build-json.html)
file requires a string `version`. The build format version (`"1.0"` in
the examples) is independent of the Smithy IDL version.

| Key | Default and merge rule |
| --- | --- |
| `version` | Required in each file. Last value wins. |
| `sources`, `imports` | Empty lists. Append paths in file order. |
| `outputDirectory` | Last supplied directory wins. An empty string is invalid. |
| `ignoreMissingPlugins` | `false`. Last supplied boolean wins. |
| `projections` | Replace the entire definition by projection name. Add `source` if absent. |
| `plugins` | Replace the entire settings object by full plugin ID. See [precedence](#plugin-precedence-and-selection). |
| `maven.dependencies`, `maven.repositories` | Append coordinate strings and repository objects respectively. Resolution requires explicit opt-in. |
| `github.dependencies`, `github.repositories` | Exact release coordinates and [catalog selection](#github-catalogs). |

Relative `sources` and `imports`, including projection imports, start at
the directory of the file declaring them. Relative `--config` paths,
positional sources, `outputDirectory` and `--output` start at the directory
where you invoke the CLI.

On Linux, reading regular config files requires shared edit locks on their parent
directories, including the parents of symbolic link targets. These directories
need read and search permission; their ancestors need only search permission.

**Illustrative merge:** `rusty-smithy build -c a/base.json -c b/public.json extra`
with `"sources":["model"]` in both files reads `a/model`, `b/model`, then
`extra`. If `b/public.json` sets `"outputDirectory":"out"`, output goes
to `out/` alongside `a/` and `b/`.

The [config reader](../crates/rusty-smithy-build-config/src/json.rs)
accepts `//` line comments. It expands `${NAME}` in keys and string values
from the environment. Missing variables fail loading. `${SMITHY_ROOT_DIR}`
means the invocation directory. Write `"\\${NAME}"` in JSON for a literal
`${NAME}`. Separate adjacent substitutions: in `${A}${B}` the second
expression stays literal.

## Dependency requests

Group dependencies and repositories under their provider in `smithy-build.json`.
`maven` follows Java Smithy. `github` is a Rust extension for declaring exact
release tags and selecting trusted catalogs:

```json
{
  "version": "1.0",
  "maven": { "dependencies": ["example:model:1.0"] },
  "github": {
    "dependencies": ["owner/repo:v1.2.3", "team/generator:rust-v0.1.0"],
    "repositories": [{ "id": "team", "repository": "team/catalog", "ref": "db" }]
  }
}
```

The [loader](../crates/rusty-smithy-build-config/src/lib.rs) returns the
merged configuration and both requests without contacting either provider.
Embedders must handle every dependency and obtain authorization before
downloading or running code. The core loaders `BuildConfig::load`, `load_many`
and `load_with_resolver` do not resolve GitHub dependencies. The stock Linux
CLI has a separate [release consumer](#github-release-consumer).

### Maven

For `validate` or `build --offline`, remove Maven requests and add the needed
model JARs as local `imports`. For builds, pass a trusted local `--classpath`
if you still need Java providers. With nonempty `maven.dependencies`, run
`rusty-smithy build --classpath "$smithy_cli_cp" --resolve-maven` with the
[required Java dependencies](plugins.md#resolve-maven-dependencies-explicitly).
Resolution runs once after merging. The returned JARs become shared imports
and can load executable providers. `--classpath` alone enables discovery
without Maven resolution. Mixed builds also require approval for the
GitHub dependencies. The GitHub lock does not pin Maven contents.

### GitHub

- `github.dependencies` appends in file order. Omitted and empty lists add
  nothing. Repository names are case-insensitive. Repeating a coordinate keeps
  its first spelling and position. Different tags for one repository conflict,
  including case-only differences.
- Use `owner/repo:tag`. Owners accept up to 39 ASCII letters and digits
  separated by single hyphens. Repository names allow up to 100 ASCII letters,
  digits, dots, underscores and hyphens. Omit the `.git` clone suffix.
  Neither the owner nor the repository name before its first dot can be
  `CON`, `PRN`, `AUX`, `NUL`, `COM1`–`COM9` or `LPT1`–`LPT9`, in any case.
  This also applies to registry repositories.
- Tags must match `[A-Za-z0-9][A-Za-z0-9._+-]*` within 255 bytes. URLs,
  `latest`, ranges, `..`, trailing dots and `.lock` suffixes are rejected.
  For example, `1.3+` and `rust-vX` are ranges; `1.2.3+build.x` and
  `x-v1.2.3` are exact tags. Unknown GitHub and registry fields are errors.
  Each file may contain only one `github` key. Keys inside it must also be
  unique, including after environment expansion.
- Omitting `github.repositories` everywhere selects the [default catalog](#github-catalogs).
  Explicit lists replace that default and append in file order. `[]`
  contributes no registries; by itself it disables registry queries.
  Loading the configuration alone makes no network requests.
- Each registry needs an `id` and `repository`. IDs start with an ASCII
  letter or digit and may also contain `.`, `_` and `-`. The case-sensitive
  `ref` defaults to `db`. Refs allow slash-separated components using the
  same character and Git naming rules as tags, up to 255 bytes total.
  Identical entries coalesce. Reusing an ID with different casing,
  repository or ref fails.

In [rusty_smithy_build_config](../crates/rusty-smithy-build-config/src/github.rs),
parse `owner/repo:tag` with `str::parse::<GitHubDependency>()`. Use
`validate_github_coordinate(repository, tag)` for separate fields and
`is_github_repository(repository)` for a catalog.

### GitHub catalogs

The default registry is `default` (`Jacoby6000/rusty-smithy-plugin-registry`,
branch `db`).
Bare names select branches. Use `refs/heads/...`, `refs/tags/...` or a full
40-digit commit SHA for an explicit selection.

Each registry's indexes and package records come from one immutable commit.
If registries claim the same repository name or numeric ID, select one by
its case-sensitive registry ID when browsing. Release resolution rejects
ambiguity. Browsing fetches metadata only.

#### Browse GitHub plugins

The examples with `--config` use the `team` registry configured above.
Replace `owner/repo` with a repository from that registry's listing. The
offline command requires Linux.

```console
$ rusty-smithy plugin list
$ rusty-smithy plugin search reports --language python --platform x86_64-unknown-linux-gnu
$ rusty-smithy plugin list --keyword codegen --json
$ rusty-smithy plugin --config smithy-build.json list --registry team
$ rusty-smithy plugin --config smithy-build.json info owner/repo --registry team
$ rusty-smithy plugin --config smithy-build.json versions owner/repo --registry team --offline
```

Use `--config FILE` before the verb to read registry settings from a valid
Smithy build configuration. Repeat it to merge files in order. With no flag,
browsing uses the default registry and can run from any directory. Discovery
does not require build trust, resolve project dependencies, download release
assets, invoke plugins, start Java or change the project lockfile.

- `list` and `search` show indexed release rows, including withdrawals.
  Search and `--keyword` match substrings of the repository, package or plugin
  name, authors, description and keywords. `--language` matches a declared
  language. Comparisons use Unicode case folding. All filters must match
  the same release.
- `--platform` takes an exact target triple. A list or search row matches if
  any plugin advertises the target or the release has no executables. The
  report checks whether all executables advertise the target and whether the
  CLI meets the declared minimum. Without a target, platform compatibility
  is unchecked. These checks do not resolve prerequisites.
- `info` and `versions` look up `owner/repo` regardless of case and show full
  history, newest publication first, with exact tags, compatibility and
  advisories. `info` also shows publisher details, targets and recorded hashes.
  Use `--registry ID` to disambiguate. Configure only the catalogs you want to
  read: discovery loads all configured registries before selecting results.
- `--json` writes one document to stdout including registry IDs and commits,
  CLI version, requested platform (or `null`) and `offline`. Errors go to stderr.

On Linux, online browsing refreshes the configured refs and caches metadata
under `github/catalog` in the user cache. `--cache-dir DIR` overrides
`$XDG_CACHE_HOME/rusty-smithy`. If `XDG_CACHE_HOME` is unset, empty or relative,
the default is `$HOME/.cache/rusty-smithy`. Set `GH_TOKEN` or `GITHUB_TOKEN`
(in that order) to authenticate to the fixed GitHub API. Online errors fail
without falling back to cached data. Other platforms browse online without
caching.

Use `--offline` on Linux to replay cached snapshots, which may be stale.
Run `list` or `search` online to cache indexes and `info` or `versions`
online to cache a package's history at the selected commit. If a later
refresh advances the ref, discovery needs the history for the new commit.

Exit status: `0` for success, including empty lists; `1` for missing or
ambiguous packages, unknown registries, and configuration, network or cache
errors; `2` for invalid command-line usage.

#### Browse from Rust

Pass `requests.github` to
[`Catalog::online`](../crates/rusty-smithy-build-github/README.md#browse-a-registry)
with a GitHub transport. `snapshots()` lists releases, including withdrawals.
Use `package()` for complete history. Check the configured registry and commit
before trusting a record. Browsing grants no execution permission.

On Linux, [CatalogCache](../crates/rusty-smithy-build-github/README.md#offline-replay-on-linux)
can refresh the indexes, replay the latest cached snapshots with `offline`
or reopen a specific source with `pinned`. Only requested package histories
are cached. Keep private receipts outside the project. A project lock alone
cannot establish provenance. Check the latest known withdrawals before using
an older pin; offline data may be stale.

### GitHub release consumer

Use the [stock CLI walkthrough](plugins.md#run-a-reviewed-github-plugin) on
Linux. The project lock records the declared order, registry provenance and
record digests, exact release evidence and asset pins. `fetch` and approved
`plugin` edits can write it.
The cache holds manifest, model and selected executable files under
`github/releases`, separate from `github/catalog`. Keep the cache outside
the checkout. Verified release copies and provider scratch use a private
directory under `TMPDIR` when it is writable and outside the checkout,
configuration directories, model roots and build output. Otherwise the CLI
tries `/tmp` and `/var/tmp`. Directory names starting with
`.rusty-smithy-release-staging-` are reserved: recursive model discovery skips
them, including staging owned by another build. Explicit model paths can still
be loaded. An offline cache miss stops the operation.

Before offline CI, restore the trusted cache outside the checkout or run
`fetch --locked` online with the same trust flags and cache location. An
online fetch can hydrate a reviewed receipt while the ref points to the
locked commit. If it moved, restore the original private cache or review a
`fetch --update` and approve a new plan. Offline replay checks the latest
known withdrawals; refresh the catalog to learn of new ones.

For an unlisted development release, fetch online first and pass
`--allow-unregistered OWNER/REPO:TAG` on every invocation that consumes it.
The private receipt under `github/unregistered` does not grant execution
approval. If it is missing, restore it or review a new online `fetch --update`.
Registry errors, withdrawals and publishers listed without a review of
the exact tag cannot use this opt-in. To use no catalog, explicitly set
`github.repositories` to `[]`.

#### Edit GitHub dependencies

On Linux, `plugin -c FILE add OWNER/REPO:TAG` and
`plugin -c FILE remove OWNER/REPO` preview changes to `github.dependencies`
and `rusty-smithy.lock`. Repeat `-c FILE` in merge order before the verb.
For layered configurations, use `--edit-config FILE` after the verb to select
the input to edit; it is required when multiple inputs are supplied. The lock
stays beside the first input. If the project already declares GitHub
dependencies, run `fetch` first to create a matching lock. Ambiguous
dependency ownership is rejected.

Use an exact, case-sensitive tag with `add`. To change a declared tag, add the
same repository with the new tag and `--replace`. `remove` takes only the
repository. The edit preserves unrelated source text, comments, interpolation,
Maven settings, opaque settings and file permissions, and retains verified
unchanged pins. Repeating an edit that is already in effect preserves bytes.
Missing prerequisites and references to removed providers must be resolved
before applying the edit.

Pass `--trust-registry` after the verb. To add a new unlisted release, preview
and apply online with `--allow-unregistered OWNER/REPO:TAG`. The opt-in is for
that exact tag. An online preview caches verified evidence but does not create
a project pin for offline replay. Offline edits need existing verified evidence
and assets in the cache.

A preview shows the file to edit, release provenance, verified model and
executable identities, and affected plugin names. Repeat the invocation with
`--approve-edit SHA256` using the digest printed to stdout. If approval is stale
or inputs have changed, preview again and review the new digest. Edit approval
grants no permission to execute providers; use `plan` and `build --approve-plan`
separately.

To recover from a withdrawn pin, remove it or replace it with an allowed
exact tag. The edit verifies the old pin using its original cached receipt to
identify affected providers; it does not need the old executable or model
files. Restore that receipt from a trusted cache if it is missing. Pins
remaining after the edit are still checked for known withdrawals.

If verification or staging fails, correct the error and preview again. If
publication was interrupted, builds, validation, fetches and further edits
using the affected files stop until recovery. Keep the staged recovery files.
Run `rusty-smithy plugin -c FILE recover-edit` with the original `-c` inputs in
the same order. Recovery rolls back an uncommitted edit or finishes cleanup
for a committed edit. It needs no trust flags or network access. If a later
edit in a separate config directory succeeded, recovery preserves that edit
and its lock. Review the combined inputs and run `fetch --update` if the
original project lock needs updating. Preview again before approving any
further change.

### GitHub release verification and offline replay

These are separate Rust APIs for embedding the same verification and cache
workflow in an application.

1. Read the full package record from a trusted registry commit and select
   the exact reviewed tag. Keep the registry source and commit with the pin.
   [rusty-smithy-build-github](../crates/rusty-smithy-build-github/README.md#verify-a-release)
   accepts a release request with the host target triple, declared
   prerequisites and trust decision. Use `ReleaseTrust::UnregisteredExplicit` only with
   explicit consent to trust the publisher for that coordinate. Never fall
   back to it on a registry error.
2. `resolve` verifies one release and returns a pin and the original
   manifest, models and host executables. Resolve every declared prerequisite
   separately, then [check the release set](#check-the-release-set).
   The resolver does not install or execute files.
3. To support offline use, store validated pins in the project lock and
   verified bytes in a private user cache outside the checkout. The
   [dependency cache](../crates/rusty-smithy-dependency-cache/README.md)
   requires Linux, procfs, advisory locks and atomic rename. Keep credentials
   and execution consent out of the lock.
4. For executable builds, check the lock against project inputs. Use
   `ReleasePin::required_assets` for the exact host target. Give `ReleasePin::replay` the
   request and the exact original files keyed by filename, including
   `rusty-smithy.json`. Replay rechecks the files and trust policy without
   contacting GitHub. It cannot detect later withdrawals. Check the full
   set again after replay. Obtain separate permission before executing
   any plugin. A Rust host can then
   [register a verified local executable](plugins.md#register-a-local-executable).

### Check the release set

After independently verifying every declared release, a Rust host must call
[`validate_release_set`](../crates/rusty-smithy-build-github/src/release_set.rs)
once with all pins across all registries. For a collection of `VerifiedRelease`
values, use `validate_release_set(releases.iter().map(|r| &r.pin))?;`.
Stop on error before using the releases.

The check rejects duplicate repository names (ignoring ASCII case), repeated
repository, release or asset IDs, missing prerequisites, mismatched tags and
dependency cycles. It preserves declaration order. The host remains responsible
for fetching prerequisites, checking [trust and withdrawals](../crates/rusty-smithy-build-github/README.md#trust)
and obtaining execution consent.

### Validate cached models

For offline validation in a Linux Rust host, follow the
[model-only import example](../crates/rusty-smithy-build-github/README.md#validate-cached-models-without-executables).
Check the project lock, trusted registry snapshot, latest known withdrawals
and [complete set of pins](#check-the-release-set), including packages with
no models. `ReleasePin::required_models` selects model files
without requiring an executable for the current host. It returns file
metadata and does not open the cache.

Verify the original manifest with `validate_metadata` even when the model
list is empty. Materialize each verified model with execution disabled and
keep the guards alive while loading their paths as imports. Stock Linux
`rusty-smithy validate` follows this model-only path for locked GitHub requests.

## Input discovery

- The [loader](../crates/rusty-smithy-build/src/loader.rs) visits sources
  before imports. It resolves explicit roots, walks directories recursively
  in sorted depth-first order and skips symlinks within them. Repeated
  paths count once. Conflicting relative source output paths fail assembly.
- Recognized extensions are `.smithy` (IDL), `.json` (Smithy JSON AST)
  and `.jar`. An unsupported explicit file produces a warning. Other files
  encountered during traversal are skipped. Keep unrelated JSON, including
  the build config, outside model directories.
- The loader skips the existing output tree during traversal. An explicit
  input root at or beneath that output directory is an error.
- JARs contribute only `.smithy` and `.json` resources listed relative to
  `META-INF/smithy/` in `META-INF/smithy/manifest`. A source JAR needs the
  manifest; imports without one are skipped. Limits: 1 MiB per manifest,
  64 MiB per model and 128 MiB of models per archive. Nested JARs and
  empty JSON member `apply` entries are unsupported.

## Projections and transforms

`source` keeps the untransformed model and rejects transforms. Each
concrete projection starts from the base inputs plus its own `imports`.
The builder runs `transforms` in array order on the JSON AST, validates
the result and invokes plugins. Source locations and original literal
syntax do not survive the AST round trip.

An `abstract: true` projection supplies reusable transforms. It cannot
declare nonempty imports or plugins, emit artifacts or be selected alone.
`apply` expands another projection's transforms in place, without its
imports or plugins. Targets can be abstract or concrete. Order and
repetitions matter. The [planner](../crates/rusty-smithy-build-config/src/plan.rs)
checks references and cycles after merging. Expansion is limited to
100,000 traversal steps.

**Illustrative config:** `public` removes shapes marked `@internal` and
writes the result to `build/smithy/public/client/model.json`. Select it
with `rusty-smithy build --projection public --plugin client`.

```json
{
  "version": "1.0",
  "sources": ["model"],
  "projections": {
    "strip": {
      "abstract": true,
      "transforms": [
        {"name": "excludeShapesByTrait", "args": {"traits": ["internal"]}}
      ]
    },
    "public": {
      "transforms": [{"name": "apply", "args": {"projections": ["strip"]}}],
      "plugins": {"model::client": {}}
    }
  }
}
```

Each transform requires a `name`. `args` defaults to `{}`. The loader
wraps legacy arrays as `{"__args":[...]}`; `apply` also accepts this form.
The [native transforms](../crates/rusty-smithy-build-transforms/src/lib.rs)
include:

| Purpose | Names |
| --- | --- |
| Select shapes | `includeNamespaces`, `includeServices`, `includeClosures`, `includeShapesBySelector`, `excludeShapesBySelector`, `includeShapesByTag`, `excludeShapesByTag`, `excludeShapesByTrait` |
| Filter traits and tags | `includeTraits`, `excludeTraits`, `includeTraitsByTag`, `excludeTraitsByTag`, `includeTags`, `excludeTags`, `removeTraitDefinitions` |
| Filter metadata and diagnostics | `includeMetadata`, `excludeMetadata`, `filterSuppressions` |
| Prune shapes | `removeUnusedShapes`, `removeDeprecatedShapes` |
| Rewrite the model | `renameShapes`, `flattenNamespaces`, `flattenClosureNamespaces`, `flattenAndRemoveMixins`, `changeTypes`, `changeStringEnumsToEnumShapes`, `makeIdempotencyTokensClientOptional` |

Closure metadata (`shapeClosures`) supports `includeNamespaces`,
`includeBySelector` and `rename`. `filterSuppressions` with `removeUnused`
set to `true` needs original Java validation events via `--classpath`.

## Plugin precedence and selection

Projection, transform, plugin and artifact names match
`[A-Za-z0-9][A-Za-z0-9_.-]*`. Plugin IDs take the form `name` or
`name::artifact`. Settings must be objects. The artifact defaults to the
provider name. `run` requires an explicit alias.

1. After merging files, the loader sets global `model`, `build-info` and
   `sources` to `{}`, replacing even explicit settings for those exact IDs.
2. Each concrete projection inherits global plugins. Local settings
   replace whole objects by full ID. To include prelude shapes, set
   `model` locally or add a separate global `model::full` alias with
   `{"includePreludeShapes":true}`.
3. The [registry](../crates/rusty-smithy-build/src/registry.rs) checks
   artifact uniqueness within each projection. `model::sources` collides
   with the default `sources`. Unknown plugins fail unless
   `ignoreMissingPlugins` is `true`, which skips them with a warning.
4. Provider `before` and `after` constraints refer to full IDs. The
   builder resolves ordering and checks for cycles before filtering by
   artifact. `--plugin` leaves projection imports and transforms active.
   No matching concrete projection or no matching artifact across the
   selected projections is an error.

The [local executable adapter](../crates/rusty-smithy-build-executable/README.md#publication-and-trust)
also requires portable projection and artifact names. Executable artifacts
cannot use `shared` in any ASCII case. Selected sibling names that differ
only in ASCII case or trailing dots conflict if either side uses the adapter.
The stock CLI's built-in `run` plugin keeps its existing naming rules.

## Output layout

Paths below are relative to `<output>/<projection>/` and assume unaliased
defaults. An alias replaces the artifact directory name.

| Plugin ID | Files and contents |
| --- | --- |
| `model` | `model/model.json`: projected AST including imports. `includePreludeShapes` defaults to `false`. |
| `build-info` | `build-info/smithy-build-info.json`: projection settings, metadata, shape and trait IDs, validation events. |
| `sources` | `sources/manifest` plus original source files on `source`; on other projections, the manifest and `sources/model.json` with source and newly created shapes and metadata. Import files are never copied. |
| `nullabilityReport` (opt in) | `nullabilityReport/nullability-report.json`: member nullability for source shapes. |
| `run::client` (opt in) | `client/`: working directory for the command. The command writes its own files. |

## Failure and compatibility notes

- A base model error stops the build. Parsing or composition errors during
  projection stop that projection. A decoded projection with a semantic
  error skips valid-only plugins but can still produce `build-info`. Rust
  reports the first projected validation error and can retain independent
  [HTTP request](semantics.md#http-request-payloads) and
  [response diagnostics](semantics.md#http-response-codes).
  A failed build can leave artifacts on disk.
- Shape filters check inherited traits before pruning mixins. Removing a
  required list or map target also removes the dependent collection. The
  [Java reference at `4a9450b`](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-build)
  can leave a dangling target.
- Rust's `flattenAndRemoveMixins` requires a valid intermediate model.
  Java `4a9450b` can flatten between removing a union's sole member target
  and removing the union. In Rust, flatten before or after both exclusions.
- The [live comparison](../crates/rusty-smithy-cli/tests/build.rs) covers
  all five standard plugins. With a compatible JDK, set `SMITHY_BUILD_JAVA_CP`
  to the absolute classpath including Smithy Build and model resources.
  Illustrative workspace command:
  `cargo test -p rusty-smithy-cli compare_all_builtin -- --ignored`.

## Build crates

| Crate | Responsibility |
| --- | --- |
| [rusty-smithy-cli](../crates/rusty-smithy-cli/src/main.rs) | Commands, flags and diagnostics |
| [rusty-smithy-build-config](../crates/rusty-smithy-build-config/src/lib.rs) | Config parsing, path resolution and projection planning |
| [rusty-smithy-build-transforms](../crates/rusty-smithy-build-transforms/src/lib.rs) | Native transforms |
| [rusty-smithy-build](../crates/rusty-smithy-build/src/lib.rs) | Discovery, `SmithyBuild`, plugin contexts, manifests and standard plugins |
| [rusty-smithy-build-executable](../crates/rusty-smithy-build-executable/README.md) | Opt-in local `smithy-run-v1` providers |
| [rusty-smithy-build-github](../crates/rusty-smithy-build-github/README.md) | Registry snapshots, exact release verification and offline replay |
| [rusty-smithy-dependency-cache](../crates/rusty-smithy-dependency-cache/README.md) | Project locks and verified file storage on Linux |
| [rusty-smithy-smithplates](../crates/rusty-smithy-smithplates/README.md) | Opt-in native Smithplates generator |
| [rusty-smithy-build-jvm](../crates/rusty-smithy-build-jvm/README.md) | Opt-in Java SPI providers and Maven resolution |
