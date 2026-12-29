# CLI and build configuration reference

Use the CLI from a trusted checkout containing these docs.
[Install from source](../README.md#install-from-source) or start with
[Weather](../README.md#build-your-first-model).

- [Commands and flags](#commands) · [Diagnostics](#diagnostics)
- [Configuration and paths](#configuration-and-paths) · [Input discovery](#input-discovery)
- [Maven](#maven) · [GitHub coordinates](#github) · [Catalog queries](#browse-github-plugins)
- [Locks and caches](#github-release-consumer) · [Execution approval](#execution-approval) · [Edits and recovery](#edit-github-dependencies)
- [Projections and transforms](#projections-and-transforms) · [Plugin selection](#plugin-precedence-and-selection) · [Output layout](#output-layout)
- [Rust release APIs](#github-release-verification-and-offline-replay) · [Build crates](#build-crates)

## Commands

**Build only trusted projects.** A build can launch commands, download
code and run Java provider constructors before plugin selection. Use
`validate` to check the base model without executing providers.

| Invocation | Result |
| --- | --- |
| `rusty-smithy validate [OPTIONS] [SOURCES]...` | Check the config, assemble sources and shared imports, and validate the base model. Skip projection imports, transforms and plugins. No dependency downloads. |
| `rusty-smithy build [OPTIONS] [SOURCES]...` | Validate the base model and build selected concrete projections serially. |
| `rusty-smithy fetch [OPTIONS]` | Linux: verify and cache GitHub releases and create or check the project lock. No providers. |
| `rusty-smithy plan [OPTIONS] [SOURCES]...` | Linux: check cached GitHub evidence and print the execution digest. No model assembly, JVM, Maven resolution or providers. |
| `rusty-smithy plugin [OPTIONS] COMMAND` | [Browse metadata](#browse-github-plugins) or, on Linux, [edit dependencies](#edit-github-dependencies). |

Use `-h` or `--help` at any command level. `rusty-smithy -V` or
`rusty-smithy --version` prints the CLI version. The default build uses
the system allocator. The install feature `--features mimalloc` selects
mimalloc v2; it requires a C compiler and can trade memory for speed.

| Option | Commands | Effect |
| --- | --- | --- |
| `-c, --config FILE` | `validate`, `build`, `plan`, `fetch` | Default: `smithy-build.json` in your working directory. Explicit files replace that default. Repeat to merge in order. For `plugin`, see [config placement](#browse-github-plugins). |
| `SOURCES` | `validate`, `build`, `plan` | Append files or directories after configured sources. You still need a config file. |
| `--projection NAME` | `build`, `plan` | One concrete projection. Default: all concrete projections. |
| `--plugin ARTIFACT` | `build`, `plan` | Select by output name across selected projections. For `run::client`, use `client`, not `run`. |
| `-o, --output DIR` | `build`, `plan` | Override `outputDirectory`. Fallback: `build/smithy`. |
| `--classpath PATHS` | `build`, `plan` | Enable Java SPI discovery and Java projection validation. Use trusted absolute entries separated by your platform's classpath separator. |
| `--bridge-classes DIR` | `build`, `plan` | Put a trusted precompiled `SmithyBridge.class` directory first. Requires `--classpath`. |
| `--resolve-maven` | `build`, `plan` | Permit [Maven resolution](#maven) during the build. Requires `--classpath`. |
| `--cache-dir DIR` | Global | Override the Linux [user cache](#user-cache). |
| `--quiet`, `--logging LEVEL` | Top level or after `validate`, `build`, `plan`, `fetch` | Control CLI warnings and [Java logging](#diagnostics). |

`plan` records build choices; it doesn't run projections or check that
your filters will match.

### GitHub release options

GitHub dependency consumption requires Linux. Put trust and edit options
after the command or edit verb. For `plugin` discovery options, see
[Browse GitHub plugins](#browse-github-plugins).

| Option | Commands | Effect |
| --- | --- | --- |
| `--trust-registry REGISTRY` | `fetch`, `validate`, `plan`, `build`, `plugin add/remove` | Trust `default` for the implicit catalog or `ID=OWNER/REPO@REF` for an explicit one. Repeat for every configured registry when consuming releases. ID and ref are case-sensitive. |
| `--allow-unregistered OWNER/REPO:TAG` | `fetch`, `validate`, `plan`, `build`, `plugin add/remove` | Permit [publisher-only verification](#unregistered-releases) for one exact coordinate. Repeat for each allowance. |
| `--locked` | `fetch`, `build` | Require a matching lock even for zero dependencies. On `build`, also require `--approve-plan`. |
| `--update` | `fetch` | Resolve afresh and replace the lock after verification. Conflicts with `--locked`. |
| `--offline` | `fetch`, `build`, `plugin` | Use cached GitHub data only. `validate` and `plan` already work offline. You can't resolve Maven dependencies offline. This flag doesn't restrict provider network access. |
| `--approve-plan SHA256` | `build` | Require the exact [execution digest](#execution-approval). Mandatory with GitHub dependencies or `--locked`. |
| `--approve-edit SHA256` | `plugin add/remove` | Apply only this reviewed [edit](#edit-github-dependencies), without execution permission. |

### Diagnostics

Exit status is `0` on success (including empty listings), `1` on operation
failure and `2` for invalid CLI syntax. Errors and warnings go to stderr.
Missing packages, ambiguous lookups, unknown registries and config, cache
or network failures are operation failures.

- `--quiet` hides CLI warnings on success and sets Java Util Logging (JUL)
  to `SEVERE`. Failed validation can still include warnings.
- `--logging LEVEL` changes JUL, not native diagnostics. The last logging
  or quiet option sets the threshold. A later `--logging` doesn't undo
  warning suppression.
- Levels: `OFF`, `SEVERE`, `WARNING`, `INFO`, `CONFIG`, `FINE`, `FINER`,
  `FINEST`, `ALL` or a signed 32-bit integer. The CLI uses `WARNING` unless
  the JVM has an explicit JUL configuration file, class or log manager.
- The threshold affects the root logger and its handlers. `OFF` doesn't
  silence direct writes or other logging frameworks. Java provider stdout
  goes to stderr. See [JVM logging](../crates/rusty-smithy-build-jvm/README.md#logging).

## Configuration and paths

Each [smithy-build.json](https://smithy.io/2.0/guides/smithy-build-json.html)
is a JSON object. The build format version is independent of the IDL version.

| Top-level key | Type, default and merge rule |
| --- | --- |
| `version` | String required in every file, for example `"1.0"`. Last value wins. |
| `sources` | Array of source paths, initially empty. Append in file order. |
| `imports` | Array of shared model paths, initially empty. Append in file order. Imports participate in assembly but aren't copied as sources. |
| `outputDirectory` | Nonempty path. Last supplied value wins; otherwise `build/smithy`. |
| `ignoreMissingPlugins` | Boolean, default `false`. Last supplied value wins. |
| `projections` | Map of [projection objects](#projections-and-transforms). Later definitions replace whole projections by name. Add `source` if missing. |
| `plugins` | Map of full plugin IDs to settings objects. Later entries replace whole objects by ID, subject to [built-in defaults](#plugin-precedence-and-selection). |
| `maven` | Object with `dependencies` and `repositories` arrays. Both append in file order. [Maven defaults](#maven). |
| `github` | Object with `dependencies` and `repositories` arrays. [Exact tags](#github) and [registry selection](#github-catalogs) have separate merge rules. |

Resolve relative source and import paths, including projection imports,
from the **declaring file's directory**. Resolve `-c`, positional inputs,
`outputDirectory` and `-o` from **where you run the CLI**. For example,
`rusty-smithy build -c a/base.json -c b/public.json extra` with
`"sources": ["model"]` in each file reads `a/model`, `b/model`, then `extra`.
`"outputDirectory": "out"` in `b/public.json` writes to `out/`, not `b/out/`.

The [reader](../crates/rusty-smithy-build-config/src/json.rs) accepts `//`
line comments. It expands `${NAME}` in keys and string values. Missing
variables fail loading. `${SMITHY_ROOT_DIR}` means your invocation directory.
Write `"\\${NAME}"` in JSON for literal `${NAME}`. Separate adjacent
substitutions: in `${A}${B}`, the second expression stays literal.

On Linux, the CLI takes shared edit locks when reading regular configs.
Their parent directories and the parents of symlink targets need read and
search permission. Other ancestors need search permission.

## Dependency requests

Put the provider first: `maven.dependencies` and `github.dependencies`,
not a shared top-level `dependencies` list. This example illustrates the
schema; it doesn't identify a live registry or published packages.

```json,ignore
{
  "version": "1.0",
  "maven": {"dependencies": ["example:model:1.0"]},
  "github": {
    "dependencies": ["owner/repo:v1.2.3", "team/generator:rust-v0.1.0"],
    "repositories": [{"id": "team", "repository": "team/catalog", "ref": "db"}]
  }
}
```

Loading configuration alone makes no network requests. In Rust,
[`BuildConfig::load_with_requests`](../crates/rusty-smithy-build-config/src/lib.rs)
returns the merged config and both unresolved requests. Your host must
handle each request and obtain consent. `load` and `load_many` reject
unresolved dependencies. `load_with_resolver` accepts a Maven resolver
but rejects GitHub dependencies before calling it.

### Maven

| Setting | Meaning |
| --- | --- |
| `maven.dependencies` | Coordinate strings, default `[]`. Nonempty requests require `--classpath` and `--resolve-maven` on `build` and `plan`. |
| `maven.repositories` | Repository objects for Java Smithy, default `[]`. For example, `{"url": "https://repo.example.org/maven"}`. |
| `SMITHY_MAVEN_REPOS` | Pipe-separated URLs. The resolver trims them, adds them before configured repositories and deduplicates entries in insertion order. |
| `SMITHY_MAVEN_CACHE` | Cache path passed to Java's `MavenDependencyResolver`. Unset leaves the resolver's default. |

The [resolver](../crates/rusty-smithy-build-jvm/src/Resolve.java) adds Maven
Central (`https://repo.maven.apache.org/maven2`) **only** when
`SMITHY_MAVEN_REPOS` is unset and the configured list is empty. Unset the
variable rather than setting it to an empty string.

`build` resolves once after merging, in a separate JVM. Resolved JARs
become shared imports and join the classpath for provider discovery.
`--classpath` alone doesn't resolve or import JARs. For `validate` or
`build --offline`, remove Maven dependencies and supply model JARs as
local `imports`. For Java providers, keep a trusted local classpath on
`build`. See [bootstrap requirements](plugins.md#resolve-maven-dependencies-explicitly).
GitHub locks don't pin Maven contents; mixed builds need both permissions.

### GitHub

`github.dependencies` accepts exact `OWNER/REPO:TAG` strings. Declare
prerequisites separately. Omitted or empty lists add nothing. Identical
coordinates keep their first position and spelling. Repository identity
ignores ASCII case; different tags for one repository conflict, even if
only the case differs.

| Part | [Accepted syntax](../crates/rusty-smithy-build-config/src/github.rs) |
| --- | --- |
| Owner | 1–39 ASCII letters or digits with optional single hyphens between groups. |
| Repository | 1–100 ASCII letters, digits, dots, underscores or hyphens. Not `.` or `..`; omit the `.git` suffix. |
| Tag | `[A-Za-z0-9][A-Za-z0-9._+-]*`, at most 255 bytes. No `..`, trailing dot, `.lock` suffix, `latest`, URL or version range. `1.3+` and `rust-vX` fail; `1.2.3+build.x` and `x-v1.2.3` are exact. |

Neither owner nor repository stem before the first dot may be `CON`, `PRN`,
`AUX`, `NUL`, `COM1`–`COM9` or `LPT1`–`LPT9` in any case. Registry repositories
follow the same rules. Unknown GitHub or registry fields fail. Each file
may have only one `github` key; nested keys must also be unique, including
after environment expansion.

Rust callers can parse with `str::parse::<GitHubDependency>()`, check
separate parts with `validate_github_coordinate(repository, tag)` or
check a catalog name with `is_github_repository(repository)`.

### GitHub catalogs

Omitting `github.repositories` in **all** inputs selects ID `default`,
repository `Jacoby6000/rusty-smithy-plugin-registry`, branch `db`.
This is a configured default, not a guarantee of availability. Explicit
arrays replace the implicit default and append in file order. `[]` adds
nothing; an empty combined list disables registry queries.

| Registry key | Meaning |
| --- | --- |
| `id` | Required, `[A-Za-z0-9][A-Za-z0-9_.-]*`. Repeated identical definitions coalesce. Changing ID case, repository identity or ref for an existing ID fails. |
| `repository` | Required `OWNER/REPO`. |
| `ref` | Case-sensitive, default `db`. Bare names select branches. Use `refs/heads/...`, `refs/tags/...` or a full 40-digit commit SHA to be explicit. Up to 255 bytes total; slash-separated components follow the tag character and Git naming rules. |

Each registry's indexes and package records come from one immutable commit.
If multiple registries claim a repository name or numeric ID, disambiguate
lookups with `--registry ID`. Release resolution rejects ambiguity.

#### Browse GitHub plugins

Use `rusty-smithy plugin [OPTIONS] VERB`. Without `-c`, browsing uses the
implicit catalog **without reading the local build config**. For project
registries, repeat `-c FILE` or `--config FILE` in merge order before the
verb. Discovery loads all configured registries before filtering.

| Verb | Result |
| --- | --- |
| `list` | Indexed release rows, including withdrawals. |
| `search QUERY` | Rows matching a substring of the repository, package name, plugin name, authors, description or keywords. |
| `versions OWNER/REPO` | Full tag history, newest publication first, including compatibility, status and advisories. |
| `info OWNER/REPO` | History plus publisher details, prerequisites, provider IDs, targets, manifest source, sizes and hashes. |

| Discovery option | Effect |
| --- | --- |
| `--keyword TEXT` | `list` and `search`: another substring match over the same fields as `QUERY`. |
| `--language NAME` | `list` and `search`: match a declared language. Text and language comparisons use Unicode case folding. All filters must match the same release. |
| `--registry ID` | Limit results to this exact configured ID. This doesn't grant trust. |
| `--platform TARGET` | Exact target triple. `list` and `search` include model-only releases or rows where **any** plugin supports the target. Compatibility reports whether **all** do. History keeps all releases. |
| `--json` | One document on stdout with registry IDs and commits, CLI version, platform or `null`, offline status and results. |
| `--offline` | Linux: use the latest cached snapshot. Stale results are possible. Other platforms support online discovery without caching. |

The CLI compares its version with the declared minimum. Without a target,
platform support is unchecked. Discovery doesn't resolve prerequisites,
download release payloads, execute providers, start Java, change the project
lock or require build consent.

Examples for the illustrative `team` registry above:

```console,ignore
$ rusty-smithy plugin -c smithy-build.json list --keyword codegen --json
$ rusty-smithy plugin -c smithy-build.json search reports --language python --platform x86_64-unknown-linux-gnu
$ rusty-smithy plugin -c smithy-build.json info owner/repo --registry team
$ rusty-smithy plugin -c smithy-build.json --offline versions owner/repo --registry team
```

Online discovery refreshes refs. Errors don't fall back to stale data.
On Linux, `list` and `search` populate indexes. `info` and `versions`
also cache the requested package history. If the ref advances, offline
history needs a receipt for the new commit. For a local-only example,
use the [fixture catalog](github-plugins.md).

#### Browse from Rust

Pass `requests.github` and a transport to [`Catalog::online`](../crates/rusty-smithy-build-github/README.md#browse-a-registry).
Use `snapshots()` for release rows, including withdrawals, and `package()`
for a full record. Confirm the source and commit before trusting it.
On Linux, [`CatalogCache`](../crates/rusty-smithy-build-github/README.md#offline-replay-on-linux)
supports `refresh`, `offline` for the latest cached snapshots and `pinned`
for a historical source without moving the latest pointer.

### GitHub release consumer

Follow [Run a reviewed GitHub plugin](plugins.md#run-a-reviewed-github-plugin)
on Linux. Keep the following decisions separate:

| Evidence or permission | What it establishes |
| --- | --- |
| `--trust-registry` | You chose the registry identity and ref independently of the project. |
| `rusty-smithy.lock` | Exact ordered dependency selection, registry source, commit and record digest for reviewed pins, repository and release IDs, publication time, manifest evidence and asset identities, sizes and SHA-256 hashes. |
| Private cache | Independently checked registry or publisher receipts and verified files. Neither a project lock nor a cached payload alone proves provenance. |
| `--approve-edit` | You authorize a specific config and lock change. |
| `--approve-plan` | You authorize a particular execution plan, not arbitrary changes to the checkout. |

Keep the canonical v1 lock beside the **first** config. Commit it with
the config, not credentials, cache files or consent. Don't reformat it:
locked comparisons check exact bytes. `fetch` and approved edits can
write the lock; `validate`, `plan` and `build` don't update it.

| Operation | Verification and writes |
| --- | --- |
| `fetch` | Create a missing lock, even for an empty set. Otherwise require the existing selection and evidence. Online fetch refreshes registry and publisher evidence even for cached payloads. |
| `fetch --locked` | Check an existing lock without replacing it. Use online to populate a private cache before offline CI. |
| `fetch --update` | Re-resolve all current requests rather than replay old pins. Review the resulting diff and plan again. Not a checksum bypass. |
| `validate` | With GitHub dependencies, require the lock, receipts, original manifests and cached models. No executables or matching host targets needed. |
| `plan` | Verify the locked cache offline, including host executables. With no dependencies, an absent lock is allowed, but an existing lock must match the empty set. |
| `build` | With dependencies, require a matching lock and approval. Online builds refresh catalog policy and can retrieve missing pinned files. Offline builds require all selected files locally. |

`fetch`, `plan` and `build` require a matching executable for every provider
in the release, even with an artifact filter. Other targets retain declared
hashes until verified on those hosts. GitHub models become shared imports
in declaration order. Model JARs follow [input discovery](#input-discovery)
and stay off the JVM classpath.

The [resolver](../crates/rusty-smithy-build-github/src/release.rs) checks
the release inventory and tag before and after downloading. It reads
`rusty-smithy.json` from the tagged commit only if the upload is absent,
not if the upload fails verification. It checks original byte counts and
SHA-256 hashes. Limits: 256 KiB for the manifest, 256 MiB per selected
payload and 512 MiB of payloads per release.

#### Execution approval

`plan` prints provenance and host executable hashes on stderr and one
SHA-256 digest (64 lowercase hex digits) on stdout. Review the expanded
configuration and provider settings separately. The [digest](../crates/rusty-smithy-cli/src/approval.rs)
covers:

- CLI version and target, ordered config paths, merged settings, sources,
  imports, output directory, projection and artifact filters;
- GitHub requests, registry selection and release lock;
- when using Java, classpath, bridge directory, logging, `JAVA_TOOL_OPTIONS`,
  `JDK_JAVA_OPTIONS`, `_JAVA_OPTIONS` and, for Maven resolution, the request
  and `SMITHY_MAVEN_REPOS` and `SMITHY_MAVEN_CACHE` values.

Use the same checkout-relative invocation for `plan` and `build`. Paths
under the invocation directory become relative in the plan. Opaque setting
strings retain expanded values. File contents such as local models, templates,
scripts and JARs aren't pinned by their paths.

`build` checks approval before GitHub network access and rechecks the lock
and known policy before provider execution. On `execution plan changed`,
review the inputs and obtain new approval. In CI supply a trusted CLI,
registry choices and the approved digest from a protected step outside the
checkout. Use `--locked --approve-plan "$APPROVED_PLAN"` even when the
project declares no GitHub dependencies. Never feed a fresh plan directly
into the build.

#### User cache

Use a private directory outside the checkout and config directories,
without `..` components. Linux storage needs procfs, advisory locks and
atomic rename. Keep cache parents and temporary storage trusted.

| Location | Contents |
| --- | --- |
| `--cache-dir DIR` | Explicit root. Otherwise use `$XDG_CACHE_HOME/rusty-smithy` for an absolute `XDG_CACHE_HOME`, then `$HOME/.cache/rusty-smithy` for an absolute `HOME`. |
| `github/catalog` | Registry indexes, requested histories and receipts. |
| `github/releases` | Verified `rusty-smithy.json`, models and host executables. |
| `github/unregistered` | Private publisher-only receipts. |

For GitHub API authentication, the first nonempty `GH_TOKEN` or
`GITHUB_TOKEN` wins. Use read-only access and keep tokens out of project
files, diagnostics and logs. Authentication doesn't establish review.

The CLI stages verified copies and provider scratch in a private directory.
It tries `TMPDIR`, `/tmp`, then `/var/tmp`, outside the checkout, config
directories, model roots and output. Use a writable location that allows
execution for builds. Never run cache entries directly.

#### Missing files, changed bytes and withdrawals

- **Cache miss:** Offline operations stop. Restore a trusted cache or use
  online `fetch --locked` with the same registry choices and cache location.
  A missing historical receipt can be fetched this way only while the
  configured ref still selects the locked commit. If it moved, restore the
  original private receipts or review a `fetch --update` against current policy.
- **Checksum or evidence mismatch:** Stop. A corrupt file isn't a cache miss.
  Check the source, manifest, sizes and SHA-256 values against trusted
  records. Restore verified bytes and receipts before retrying. Don't
  change the lock to match unexpected bytes. A hash alone doesn't
  authenticate a publisher.
- **Withdrawn release:** Both online and offline use check the latest
  known policy as well as the original review. Refresh online to learn new
  withdrawals; historical replay can't discover them. A refresh must retain
  previously observed withdrawals by repository ID and tag. Preserve the
  private cache. [Remove or replace the pin](#edit-github-dependencies);
  don't fall back to publisher-only trust.

#### Unregistered releases

For an unlisted development publisher, use an online `fetch` first and
pass `--allow-unregistered OWNER/REPO:TAG` on every operation consuming
that exact release. The publisher controls both files and hashes. A private
receipt doesn't authorize execution. Restore a missing receipt or review
a fresh online `fetch --update`.

This opt-in can't override registry errors, withdrawals or a listed
publisher missing review of that exact tag. If the release becomes
reviewed, refresh the pin to use the review. An explicit empty
`github.repositories` array disables catalog queries if no other input
adds registries; it doesn't confer trust.

#### Edit GitHub dependencies

On Linux, use `rusty-smithy plugin -c FILE [OPTIONS] VERB`. Include every
config in merge order before the verb. Use distinct regular files, not
symlinks. For existing dependencies, create a matching lock with `fetch`
first. The lock stays beside the first input.

| Verb or option | Effect |
| --- | --- |
| `add OWNER/REPO:TAG` | Add an exact coordinate. To change an existing tag, include `--replace`. |
| `remove OWNER/REPO` | Remove by repository name, without a tag. |
| `--edit-config FILE` | After `add` or `remove`, select one of the input files. Required with multiple inputs. A declaration outside the selected file or with multiple owners fails. |
| `--offline` | Require previously verified evidence and assets. A new unregistered coordinate needs online preview and application with its exact opt-in. |
| `--approve-edit SHA256` | After the verb, apply the matching preview. Omit to preview only. |
| `recover-edit` | Recover an interrupted publication with the original ordered `-c` inputs. No trust flags or network needed. |

Supply trust flags after `add` or `remove`. `--registry`, `--platform` and
`--json` are discovery-only. An online preview can populate the cache but
doesn't change project files or establish a new publisher-only project pin.
Check the destination, added, retained and removed releases, provenance,
providers and hashes on stderr. Repeat with `--approve-edit` and the
reviewed digest from stdout. If the inputs or digest change, preview again.

Edits preserve unrelated text, comments, interpolation, Maven and plugin
settings, file permissions and verified unchanged pins. Repeating an
already effective change preserves bytes. Resolve missing prerequisites,
duplicate provider names and references to retiring providers first.
References include settings in all input files and retained providers'
ordering constraints. A replacement must keep the repository ID.

To retire a withdrawn pin, remove it or replace it with an allowed tag.
The CLI checks the original cached receipt to identify the old providers
without needing the old models or executables. Restore that receipt if
missing. Remaining pins still undergo withdrawal checks.

**Interrupted edit:** If verification or staging fails before publication,
correct the error and preview again. A pending journal blocks operations
on affected files, including validation, builds, fetches and further edits.
Keep the staged files. Run `rusty-smithy plugin -c FILE recover-edit`,
repeating the original `-c` arguments in order. Recovery rolls back an
uncommitted pair or finishes cleanup after a committed edit. It preserves
later independent edits in other config directories and their locks.
Review the combined config, use `fetch --update` if the original lock is
now stale, and preview again before any further change.

### GitHub release verification and offline replay

In a Rust host, use the [release APIs](../crates/rusty-smithy-build-github/README.md#verify-a-release)
and [dependency cache](../crates/rusty-smithy-dependency-cache/README.md)
instead of treating the project lock as authority.

1. Select an exact tag from a full package record at a trusted registry
   commit. Keep its source and commit. Supply a `ReleaseRequest` with the
   host target, declared prerequisites and `ReleaseTrust::Reviewed`.
   Reserve `ReleaseTrust::UnregisteredExplicit` for explicit publisher
   consent, never a registry failure.
2. Call `resolve` for each declaration. It verifies one release and returns
   a pin and original files without installing or executing them. [Check
   the release set](#check-the-release-set) before storing validated pins
   in the project lock and verified bytes in the private cache.
3. For offline builds, check the lock against project inputs, trusted
   receipts and latest known policy. Use `ReleasePin::required_assets`
   for the host. Pass the request and original files keyed by filename,
   including `rusty-smithy.json`, to `ReleasePin::replay`. Replay verifies
   bytes and evidence without contacting GitHub.
4. Check the complete set again and obtain separate execution consent
   before [registering executables](plugins.md#register-a-local-executable).

### Check the release set

Call [`validate_release_set`](../crates/rusty-smithy-build-github/src/release_set.rs)
once across **all registries**, for example
`validate_release_set(releases.iter().map(|r| &r.pin))?;`. Stop on error.
The check preserves declaration order and rejects duplicate repository
names ignoring ASCII case, repeated repository, release or asset IDs,
missing prerequisites, tag mismatches and dependency cycles. It doesn't
fetch prerequisites or replace [trust and withdrawal checks](../crates/rusty-smithy-build-github/README.md#trust).

### Validate cached models

For model-only validation, check the lock, receipts, latest known policy
and complete set, even for packages without models. `ReleasePin::required_models`
returns metadata without opening the cache or requiring a host executable.
Check the original manifest with `validate_metadata` even if the list is
empty. Materialize each verified model with execution disabled and retain
its guard while importing the path. See the [Linux example](../crates/rusty-smithy-build-github/README.md#validate-cached-models-without-executables).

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

Each concrete projection starts from the base model plus its own imports.
The builder applies transforms to the JSON AST in order, validates the
result, then calls plugins. The round trip loses original literal syntax
and source locations. `source` cannot declare transforms.

| Projection key | Meaning |
| --- | --- |
| `abstract` | Boolean, default `false`. An abstract projection supplies transforms only: no nonempty imports or plugins, output or direct selection. |
| `imports` | Array of additional model paths, default `[]`. |
| `transforms` | Ordered array, default `[]`. Each entry requires `name`; `args` defaults to `{}`. Legacy arrays become `{"__args": [...]}`. |
| `plugins` | Local settings map, default `{}`. Overrides global entries by full ID. |

`apply` expands the transforms of abstract or concrete projections in
place, without their imports or plugins. Order and repetitions matter.
The [planner](../crates/rusty-smithy-build-config/src/plan.rs) checks
references and cycles after merging. Expansion stops at 100,000 traversal
steps.

Example: `rusty-smithy build --projection public --plugin client` excludes
`@internal` shapes and writes `build/smithy/public/client/model.json`.

```json,ignore
{
  "version": "1.0",
  "sources": ["model"],
  "projections": {
    "strip": {
      "abstract": true,
      "transforms": [{"name": "excludeShapesByTrait", "args": {"traits": ["internal"]}}]
    },
    "public": {
      "transforms": [{"name": "apply", "args": {"projections": ["strip"]}}],
      "plugins": {"model::client": {}}
    }
  }
}
```

### Native transform arguments

In this table, `[]` means an array of strings. See the [implementation](../crates/rusty-smithy-build-transforms/src/lib.rs)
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
artifact directory, not the filenames within it.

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
  workspace run `cargo test -p rusty-smithy-cli compare_all_builtin -- --ignored`.

## Build crates

| Crate | Use it for |
| --- | --- |
| [rusty-smithy-cli](../crates/rusty-smithy-cli/src/main.rs) | Commands, flags and diagnostics |
| [rusty-smithy-build-config](../crates/rusty-smithy-build-config/src/lib.rs) | Config merging, path resolution and projection planning |
| [rusty-smithy-build](../crates/rusty-smithy-build/src/lib.rs) | `SmithyBuild`, discovery, standard plugins, contexts and manifests |
| [rusty-smithy-build-transforms](../crates/rusty-smithy-build-transforms/src/lib.rs) | Native transforms |
| [rusty-smithy-build-github](../crates/rusty-smithy-build-github/README.md) | Catalog snapshots, release verification and replay |
| [rusty-smithy-dependency-cache](../crates/rusty-smithy-dependency-cache/README.md) | Linux locks, recoverable edits and verified file storage |
| [rusty-smithy-build-executable](../crates/rusty-smithy-build-executable/README.md) | `smithy-run-v1` providers |
| [rusty-smithy-build-jvm](../crates/rusty-smithy-build-jvm/README.md) | Java SPI providers and Maven resolution |
| [rusty-smithy-smithplates](../crates/rusty-smithy-smithplates/README.md) | Native Smithplates generation |
