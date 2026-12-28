# rusty-smithy

A Rust implementation of [Smithy IDL](https://smithy.io/2.0/spec/idl.html)
in early development. `rusty_smithy_parser::parse_document` parses controls,
`metadata`, `namespace`, `use`, all 13 simple shape types, `enum`, `intEnum`,
services, resources, operations, structures, lists, maps and unions into an
owned, unresolved AST. See the [design](DESIGN.md),
[2.1 delivery plan](PLAN.md)
and [implementation backlog](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/1).

Develop on [Forgejo](https://git.jacoby6000.com/JayKobe6k/rusty-smithy).
GitHub mirrors Git branches and tags. Open issues and pull requests on Forgejo.

`$version: "2.1"` and `"2"` select Smithy 2.1. Explicit `"2.0"` and an
omitted directive select 2.0. `Document::effective_version` applies per file;
`StatementKind::Version` retains the decoded declaration and its byte span.
Version text blocks must decode to an accepted value without a trailing
newline. The version applies even to [earlier controls](crates/integration-tests/fixtures/controls).
Controls precede metadata and namespace. Keys are unique
after decoding. `Document::operation_input_suffix()` and `operation_output_suffix()`
read `$operationInputSuffix` and `$operationOutputSuffix` per file, defaulting
to `Input` and `Output`. Unknown controls remain in the syntax tree only.
The parser retains shape and member annotations, leading documentation and
single or block `apply` statements. Assembly merges them into `Model::traits`,
keyed by absolute shape or member ID, then by trait ID. Unattached
documentation groups produce warnings.
Assembly and interchange check merged trait values against user definitions
and the generated prelude, including required fields, enum values, unions,
sparse collections, length and range. Unknown structure fields warn;
unknown union members fail. Assembly and interchange also check declared
trait conflicts and [trait selectors](crates/integration-tests/fixtures/selectors)
against effective shapes and members after mixin expansion and reconciliation.
See the [trait value comparison](crates/integration-tests/fixtures/traits#trait-values)
and [recursive service validation corpus](crates/integration-tests/fixtures/graph).
`@pattern` uses a backtracking ECMAScript engine without a match-time limit.
When processing untrusted models, run validation in a process with a time limit.
Enum members target `smithy.api#Unit`. Assembly infers missing string values
from member names after merging applications. Integer values must be explicit
signed 32-bit integers. String enums can be map keys.
See the [Java comparison](crates/integration-tests/fixtures/enums).
`with` clauses preserve mixin order. Assembly expands inherited members,
traits and service relationships before validation. Member-qualified
aggregate targets are unsupported. Statements, imports and aggregate
documentation remain in source order. Statements,
values and errors use half-open UTF-8 byte spans. Use LF or CRLF between
statements; the final line break is optional.

Load the [protocol model](crates/integration-tests/fixtures/protocol-index)
as a separate document for `smithy.protocols#idx` and `#indexed`.
Indexes belong on consuming members, including `$name`, never on mixins.
Assembly checks effective indexes for gaps, duplicates and the 1–65535 range.
Smithy 2.1 accepts index shorthand such as `1. name: String`.

Smithy 2.1 also supports [tagged literals](crates/integration-tests/fixtures/tagged)
(`#re`, `#b`, `#hex`, `#timestamp`) and [inline collections](crates/integration-tests/fixtures/inline)
(`[T]` and `{K: V}`) nested up to three levels. Assembly adds
`smithy.api#synthetic` lists and maps to `Model::shapes`. Avoid `_Synthetic`
names: assembly reserves generated IDs in the declaring namespace. The suffix
is private. Use a named collection for shape-level traits.

JSON AST input accepts `"2"`, `"2.0"` and `"2.1"`. Both writers emit
explicit 2.0 definitions. See the [mixed-version checks](crates/integration-tests/fixtures/compatibility).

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

The parser preserves `City` as a relative target and `smithy.api#Double` as
an absolute target. It accepts forward and unknown references. A repeated
member name is a syntax error at the second name.

## Assemble a model

Pass each parsed document and its source name to `rusty_smithy_interpreter::assemble`.
The interpreter indexes all declarations before resolving members, so file
order does not affect target lookup.

Across files, matching IDs must have the same kind, ordered mixin parents and
effective relationships. Aggregate members match by name and resolved target.
An elided `$id` matches an explicit `id: Key` when both resolve to the same
shape. A `for` binding alone does not change identity.
Assembly keeps the first declaration's member order and merges traits, including
defaults and protocol indexes, from all files. Inline input or output
structures can repeat when generated by the same operation for the same role.
Same-file duplicates, other generated name collisions, case-only ID conflicts
and collisions with built-in prelude shapes are errors. See the
[Java comparison](crates/integration-tests/fixtures/reconcile).

Assembly checks every declaration locally and rejects incompatible definitions.
For rejected models, additional graph diagnostics require a concrete selection
of definitions. See the [selection policy and limits](crates/integration-tests/fixtures/reconcile#graph-diagnostics).

Metadata may stand alone or precede the namespace. Keys are literal.
Unquoted IDs resolve in `smithy.api` unless explicitly qualified, while
quoted strings and text blocks stay literal. The example above produces
`["example.weather#Forecast", "Forecast"]`. Values also support numbers
without rounding, booleans, null, arrays and objects (64 nested containers).
Repeated top-level arrays concatenate in input order. Equal non-array
values coalesce; conflicts identify both definitions.

```rust
use rusty_smithy_interpreter::assemble;
use rusty_smithy_parser::parse_document;

let weather = parse_document("namespace weather\nuse places#City\nstructure Forecast { city: City }")?;
let places = parse_document("namespace places\nstring City")?;
let model = assemble(&[("weather.smithy", &weather), ("places.smithy", &places)])?;
assert!(model.shapes.contains_key("weather#Forecast"));
```

Relative targets use file-local imports, then the current namespace across
all files, then the supported prelude. Absolute targets bypass lookup.
Private prelude shapes can be imported or targeted only within `smithy.api`.
Metadata cannot reference private prelude IDs. Absolute metadata IDs can
reference user-defined shapes and members. Trait definitions cannot be
member targets.
The model contains assembled shapes with absolute member targets. Errors
identify the source file and byte range. See the [Java parity fixture](crates/integration-tests/fixtures/assembly).

Lists require `member`; maps require `key` targeting a string or string enum
(including visible catalog enums), and `value`. Shape and member IDs cannot differ only
in case. Unions require at least one alternative and may target
`smithy.api#Unit`. Collection recursion must pass through a
structure or union. A union needs a terminating alternative; a structure needs
all of its required targets to terminate. See the [aggregate fixtures](crates/integration-tests/fixtures/aggregates).

Structure member assignments (`enabled: Boolean = true` followed by a line
break) merge with explicit `@default` and `apply` traits. A structure member
targeting a shape with a root default must repeat it or use `= null`. This
includes prelude primitive aliases and inline operation I/O. Defaults support
simple types and empty lists and maps. Enum defaults must match an effective
enum value. See the [default fixtures](crates/integration-tests/fixtures/defaults).

### Operations

`ShapeKind::Operation` retains property order, named references and inline
structures. `input := { ... }` and `output := { ... }` generate file-local
names using the configured suffixes. Assembly indexes these structures with
ordinary declarations and applies `smithy.api#input` or `smithy.api#output`.
Named references add no traits. Omitted I/O resolves to `smithy.api#Unit`.
`ResolvedOperation` stores absolute IDs and retains distinct `@error` structures
in first-seen order. Both writers reject repeated errors in constructed models.
IDL output uses named structures and explicit I/O. See the
[Java comparison](crates/integration-tests/fixtures/operations).

### Services and resources

Aggregates and inline operation I/O can bind a resource with `for Item`.
Each `$id` takes the target of a resource identifier, property or inherited
member with the same case-sensitive name. All candidates must agree.
Explicit targets are independent of the resource. `Shape::resource`
retains the clause and ID spans; `Target::Elided` covers `$` and the name.
Both serializers write explicit targets. See the [Java comparison](crates/integration-tests/fixtures/bindings).

`ShapeKind::Service` and `ShapeKind::Resource` retain ordered, typed
properties and reference spans. Assembly resolves direct bindings, shared
errors, resource fields and lifecycle operations. `ResolvedService::rename`
maps absolute IDs to contextual names without changing targets. Shared errors
stay on the service. `ModelVisitor::visit_entity` borrows either definition.

Service mixins combine operation, resource and error sets. Later parents
override earlier renames and defined versions, including `""`; local values
take precedence.
Resource mixins contribute traits only. Ordinary relationships cannot target
mixins. IDL and JSON writers preserve direct mixins and emit only locally
introduced applications on inherited members. They also preserve local
service properties and operation errors, including explicit repeats of inherited
values. Operation input and output are local and can be edited directly on
`ResolvedOperation` before re-expansion or serialization.

Assembly and interchange check relationship kinds, identifier and property
bindings, lifecycle traits, containment cycles and case-insensitive collisions
across the service closure. See the [Java comparison](crates/integration-tests/fixtures/entities)
for coverage and limits.

### Collect diagnostics

`assemble` stops at the first finding, including an undefined import.
`assemble_with_diagnostics` checks all files and returns an `AssemblyReport`.
Inspect `diagnostic.kind`, `diagnostic.severity()`, `diagnostic.primary`
and `diagnostic.related` without parsing messages. A warning alone permits
`report.model`; `Danger` or `Error` leaves it `None`. Both APIs use the
same resolver. A missing import never falls back to a local or prelude shape.

## Exchange assembled models

When upgrading hand-built models, add `..Model::default()` to struct literals
to initialize the new `introduced_bindings` field. For models with mixins,
start with local declarations and call `model.expand_mixins(&parents)?`.
This records local service bindings and operation errors before inheritance.
Setting `model.mixins` on already expanded shapes cannot recover that information.

`Model::visit` lends metadata and all assembled shapes, including synthetic
collections, to a fallible visitor. The writers in `rusty_smithy_serialization`
use `Model::visit_introduced_bindings` to borrow local service bindings and
operation errors. `ModelVisitor::visit_operation_bindings` receives either
error list according to the traversal, along with the current input and output:

```rust
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};

let json = to_json_ast(&model)?;
let restored = from_json_ast(&json)?;
assert_eq!(model, restored);
let files = to_idl(&restored)?; // filename -> Smithy 2.0 source
```

The interchange contract covers the supported semantic model, not original
file layout, comments or imports. Shapes are ordered by absolute ID. Members
and arrays retain their order. JSON input rejects unsupported fields and
duplicates. The raw JSON decoder reserves `$serde_json::private::RawValue`
as an object key; both JSON directions reject it. IDL has no such restriction.

## Build projections and run generators

Install a [staged Linux CLI](#linux-cli-dry-run) or build from the workspace root:

```sh
cargo install --locked --path crates/rusty-smithy-cli
```

For large projects, append `--features mimalloc` to try the CLI with
mimalloc v2. It needs a C compiler and can trade higher peak memory for
shorter builds. The default CLI uses the system allocator.

In a project with a `model/` directory, create
[`smithy-build.json`](https://smithy.io/2.0/guides/smithy-build-json.html).
The build format version is independent of the IDL version.

```json
{
  "version": "1.0",
  "sources": ["model"],
  "projections": {
    "public": {
      "transforms": [
        {"name": "excludeShapesByTrait", "args": {"traits": ["internal"]}}
      ],
      "plugins": {
        "run::client": {"command": ["my-generator", "--client"]}
      }
    }
  }
}
```

Replace `my-generator` with your executable. **Only build trusted projects.**
Commands and Java providers run with your privileges, not in a sandbox.

```sh
rusty-smithy validate
rusty-smithy build
rusty-smithy build --projection public --plugin client
```

Use `--quiet` to hide CLI warnings while retaining errors. Java provider
logging defaults to JUL `WARNING` (or an explicit JVM logging configuration);
`--quiet` sets it to `SEVERE`. Use `--logging FINE` for more Java detail or
`--logging OFF` to disable root JUL output. `--logging` by itself leaves
native diagnostics unchanged. See the [JVM adapter](crates/rusty-smithy-build-jvm)
for logging controls and output routing.

`validate` assembles sources and shared imports without running plugins.
`build` applies transforms in order, validates the result and runs plugins.
The `source` projection keeps the original model. `apply` runs another
projection's transforms in place, without its imports or plugins. Abstract
projections never emit artifacts. Global plugins run on each concrete
projection; local settings replace global settings by full plugin ID.

`run::client` receives the projected JSON AST on stdin and runs in
`build/smithy/public/client/`. No implicit shell is used. The plugin accepts
`env` and `sendPrelude` and provides `SMITHY_ROOT_DIR`, `SMITHY_PLUGIN_DIR`,
`SMITHY_PROJECTION_NAME`, `SMITHY_ARTIFACT_NAME` and `SMITHY_INCLUDES_PRELUDE`.
Nonzero exits fail the build. Use `--plugin` with the artifact alias, not `run`.

`model`, `build-info` and `sources` run by default. Add `nullabilityReport`
to request member nullability. `sources` copies original source files for
`source` and writes source-only `model.json` for other projections. Imports
contribute to assembly but are not copied. Paths in `sources` and `imports`
are relative to their declaring config. `outputDirectory` or `--output` is
relative to the invocation directory. Repeat `--config` to merge files.

### Dependency requests

Group dependencies and repositories under their provider in `smithy-build.json`.
`maven` follows Java Smithy. `github` is a Rust extension for declaring exact
release tags and selecting trusted catalogs.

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
  Tags must match `[A-Za-z0-9][A-Za-z0-9._+-]*` within
  255 bytes. URLs, `latest`, ranges, `..`, trailing dots and `.lock` suffixes
  are rejected. For example, `1.3+` and `rust-vX` are ranges;
  `1.2.3+build.x` and `x-v1.2.3` are exact tags.
  Unknown GitHub and registry fields are errors. Each file
  may contain only one `github` key. Keys inside it must also be unique,
  including after environment expansion.
- Omitting `github.repositories` everywhere selects the resolver default,
  `Jacoby6000/rusty-smithy-plugin-registry` at `db`. Explicit lists replace
  that default and append in file order. `[]` contributes no registries;
  by itself it disables the default. Registry declarations alone request no
  downloads.
- Each registry needs an `id` and `repository`. IDs start with an ASCII
  letter or digit and may also contain `.`, `_` and `-`. The case-sensitive
  `ref` defaults to `db`. Refs allow slash-separated components using the
  same character and Git naming rules as tags, up to 255 bytes total.
  Identical entries coalesce. Reusing an ID with different casing,
  repository or ref fails.

In `rusty_smithy_build_config`, parse `owner/repo:tag` with
`str::parse::<GitHubDependency>()`. Use `validate_github_coordinate(repository, tag)`
for separate fields and `is_github_repository(repository)` for a catalog.

`BuildConfig::load_with_requests` returns the merged config and both requests
without contacting either provider. Embedders must handle every dependency
and obtain explicit authorization before downloading or running code.
`BuildConfig::load`, `load_many` and `load_with_resolver` cannot resolve GitHub
dependencies. On the CLI, `build --resolve-maven --classpath ...` opts into
[Maven resolution and executable providers](crates/rusty-smithy-build-jvm).
This permission covers Maven only.

### Build with a reviewed GitHub release (Linux)

Replace the example repository, tag and provider ID below with those for a
reviewed release. The provider ID comes from the release manifest and can differ
from the repository name. Replace one `run::` command with one configuration
entry per artifact you want generated.

```json
{
  "version": "1.0",
  "sources": ["model"],
  "github": { "dependencies": ["team/generator:rust-v0.1.0"] },
  "plugins": {
    "report::client": { "service": "example#Api" },
    "report::admin": { "service": "example#Admin" }
  }
}
```

Use `--trust-registry default` to trust the implicit catalog. For an explicit
registry, use `--trust-registry team=team/catalog@db`. Repeat this option for
each configured registry. The ID, repository and ref must match; take those
values from a source you trust. The checkout's registry settings and lockfile
cannot establish trust. The user cache defaults to `$XDG_CACHE_HOME/rusty-smithy`
or `$HOME/.cache/rusty-smithy`. A trusted `--cache-dir DIR` overrides both.
Keep the cache outside the checkout.

```sh
rusty-smithy fetch --trust-registry default
rusty-smithy validate --trust-registry default
rusty-smithy plan --trust-registry default
rusty-smithy build --trust-registry default --locked --offline --approve-plan "$APPROVED_PLAN"
```

1. `fetch` checks registry and release evidence, caches the original manifest,
   models, and target binaries, and creates `rusty-smithy.lock` beside the
   first config. It runs no provider code. Review and commit the lock.
   Repeating `fetch` checks the existing lock; `--locked` requires one.
   Use `fetch --update` to change pins after reviewing dependency or catalog
   changes. `fetch --offline` uses verified private cache entries only.
2. `validate` always works offline. It assembles sources, local imports and
   cached GitHub model imports without opening cached executables or starting
   providers. Model JARs use `META-INF/smithy/manifest` and never enter the
   Java classpath. Missing assets report the cache miss; populate the cache
   with `fetch` first.
3. `plan` checks the locked cache offline, shows provenance and executable
   hashes on stderr, and prints a SHA-256 digest on stdout. Review the
   effective configuration and selected providers before supplying that
   digest as `APPROVED_PLAN`. Use the same `--config`, source paths, projection
   and artifact filters, output override, and JVM options for plan and build.
   The digest changes with effective settings, environment expansion and
   release pins. It grants consent for the invocation, without pinning edits
   to model files, templates, local commands or JVM libraries.
4. `build` requires the matching digest and locked evidence for GitHub
   dependencies. `build --locked` requires approval even for an empty lock.
   The CLI verifies every selected release before starting providers.
   Online builds refresh registry policy and can fill missing pinned payloads.
   Offline builds see only withdrawals known to the local cache. A cold cache
   can hydrate a lock from the current catalog commit; if that ref moved,
   restore the original trusted cache or explicitly update and reapprove.

In CI, set `APPROVED_PLAN` in protected configuration from a separately
reviewed `plan` run. Never compute it from the checkout being approved. Keep
passing `--approve-plan` on every invocation, even if the checkout removes
all GitHub dependencies. Build from the same checkout-relative layout and
target; paths in opaque settings are hashed as expanded strings. For an
empty GitHub dependency set, `fetch` can write an empty lock before a
`--locked` build.

Publisher-only development releases require an explicit
`--allow-unregistered owner/repo:tag` per coordinate, in addition to the
execution plan for builds. Use online `fetch` first to record publisher
evidence. Registry errors, renamed or withdrawn publishers, and listed
publishers without a review of the exact tag cannot use this opt-in.

Mixed builds still require `--resolve-maven --classpath ...` for Maven.
Java discovery runs provider constructors and can only report a conflicting
Java provider name after discovery. The GitHub lock does not pin Maven JAR
contents. Maven resolution is unavailable for `validate` or `build --offline`;
use local model imports and, for builds, an explicit trusted local classpath.
`run::` and Java providers retain their existing permissions. `--offline`
governs dependency resolution; it does not restrict what plugins can do.

### Browse GitHub plugins

```sh
rusty-smithy plugin list
rusty-smithy plugin search reports --language python --platform x86_64-unknown-linux-gnu
rusty-smithy plugin list --keyword codegen --json
rusty-smithy plugin --config smithy-build.json info owner/repo --registry team
rusty-smithy plugin --config smithy-build.json versions owner/repo --registry team --offline
```

Use `--config FILE` before the verb to read registry settings from a valid Smithy
build configuration. Repeat it to merge files in order. With no flag, browsing uses the default
registry and can run from any directory. Browsing reads registry metadata
without asking for build trust, downloading release assets, invoking plugins,
starting Java or changing the project lockfile.

- `list` and `search` show release rows, including withdrawn releases. Search
  and `--keyword` match substrings of the repository, package or plugin name,
  authors, description and keywords. `--language` matches a declared language.
  These comparisons ignore case; filters must match the same release.
- `--platform` is an exact target triple. For `list` and `search`, a release
  matches if any plugin advertises that target, or if it has no executables.
  Compatibility reports whether **all** executables advertise the target and
  whether the current CLI meets the declared minimum. Without `--platform`,
  platform compatibility is unchecked. Availability and prerequisites are
  separate from these checks.
- `info` and `versions` keep the full reviewed history in publication order,
  with exact tags, compatibility and advisories. `info` also displays targets,
  publisher details and recorded hashes. Use `owner/repo`, regardless of case.
  If multiple registries list the same package identity, choose an exact
  `--registry ID`. All configured registries are read before selecting results;
  configure only the catalogs you want to read.
- `--json` writes a single document to stdout, with the registry IDs and commit
  SHAs, CLI version, requested platform (or `null`) and an `offline` flag.
  Browse rows carry indexed metadata; history rows carry reviewed release
  evidence and advisory state. Errors are written to stderr.

Linux refreshes the configured refs online and caches the resulting metadata
under `github/catalog` in the user cache. Set `--cache-dir DIR` to override
`${XDG_CACHE_HOME}/rusty-smithy` or, if unset, empty or relative,
`$HOME/.cache/rusty-smithy`. Online requests use the fixed GitHub API; optionally
set `GH_TOKEN` or `GITHUB_TOKEN` (in that order) for authenticated requests.
Online errors fail without falling back to cached data. On other platforms
browsing runs online without caching.

Use `--offline` on Linux to replay the cached registry commits without
network access. The results may be stale. Run `list` or `search` online to
cache the indexes, and `info` or `versions` online to cache a package's
history at that commit. If a later refresh advances a registry, fetch the
package history again for the newly selected commit before going offline.

Exit status: `0` for success (including empty list/search results), `1` for
missing packages, ambiguous or unknown registries, and configuration,
network or cache errors, and `2` for invalid command-line usage.

### Embedding and compatibility

| Crate | Responsibility |
| --- | --- |
| `rusty-smithy-build-config` | Config parsing, environment substitution, projection traversal |
| `rusty-smithy-build-transforms` | Built-in model transforms |
| `rusty-smithy-build` | Model discovery, `SmithyBuild`, `SmithyBuildPlugin`, contexts, manifests and standard plugins |
| `rusty-smithy-build-executable` | [Run verified local `smithy-run-v1` providers](crates/rusty-smithy-build-executable) |
| `rusty-smithy-smithplates` | [Opt-in native Smithplates generator and runnable catalog example](crates/rusty-smithy-smithplates) |
| `rusty-smithy-build-jvm` | [Opt-in Java SPI providers and Maven resolution](crates/rusty-smithy-build-jvm) |
| `rusty-smithy-build-github` | [Exact release verification and offline replay](crates/rusty-smithy-build-github) |
| `rusty-smithy-cli` | `validate` and `build` commands |

Use `SmithyBuild::try_register_plugin` and `register_transform` to extend a
build in Rust. For example, add `"inventory": {}` to `plugins` and register
the provider in your own executable:

```rust
use rusty_smithy_build::{BuildConfig, PluginContext, SmithyBuild, SmithyBuildPlugin};
use std::path::Path;

struct Inventory;

impl SmithyBuildPlugin for Inventory {
    fn name(&self) -> &str { "inventory" }

    fn execute(&self, ctx: &mut PluginContext<'_>) -> Result<(), String> {
        let ids = ctx.model.shapes.keys().map(String::as_str).collect::<Vec<_>>();
        ctx.manifest.write("shapes.txt", ids.join("\n"))
    }
}

fn main() -> Result<(), String> {
    let config = BuildConfig::load(Path::new("smithy-build.json"))?;
    let mut build = SmithyBuild::new(config);
    build.try_register_plugin("inventory crate", Inventory)?;
    build.build()?;
    Ok(())
}
```

Register each provider once by base name. Supply a source label for errors
such as ``duplicate plugin `model`: provided by `built-in` and `inventory crate` ``.
`try_register_plugins` takes `(source, plugin)` pairs and rejects the whole
batch on an invalid or duplicate name, including collisions within the batch.
For compatibility, `register_plugin` still replaces any provider of the same
name, including a built-in. Checked registrations identify those replacements
by Rust type.

Configure aliases such as `inventory::client` and `inventory::server` with
separate settings. Ordering uses the full IDs. Each alias gets its own
manifest. Reusing an output name in one projection fails during planning
with ``multiple plugins use artifact `client` ``.

Use `ctx.projected_document()?` to borrow the projected Smithy AST as a
`serde_json::Value` directly from the validated model. Use `ctx.warn(message)`
to report a warning with the projection and plugin ID in `BuildResult`.
For compact JSON text, use `ctx.projected_json()?` or, before transforms,
`ctx.original_json()?`. The build
validates and encodes each immutable model on first use. Aliases share the
result; projection imports and transforms get separate models. Diagnostic
plugins can read the invalid document from `ctx.invalid`. Plugins that never
read `ctx.prelude` can return `false` from `requires_prelude` to skip loading
the catalog when no transform or other plugin needs it.

`AssembledModel::assemble` retains successful entity graph, resource binding,
trait conflict and ordinary selector checks, including when files repeat
compatible declarations. `ModelSnapshot::from` reuses them when encoding JSON
and checks entity targets against the merged definitions. Recovery and
suppressed selector findings require a fresh selector check.
`ModelSnapshot::inspect` retains the semantic checks from
decoding a transformed JSON model. Both paths check mixin provenance and
encoding constraints. Compact and pretty writers share validation on the
same snapshot. `into_model()` discards the evidence; ordinary writers
always validate mutable models.

On multicore hosts, diagnostic assembly of at least 512 shapes can check
selectors on one helper thread while validating aggregates and relationships.
Only a successful selector check on a complete graph can replace the
ordered check. Recovery and diagnostic emission stay on the caller thread.
If spawning fails, validation runs serially.

For repeated in-process builds, keep a session with a fixed configuration:

```rust
let mut session = build.session();
let (model, warnings) = session.validate()?;
println!("{} shapes, {} warnings", model.shapes.len(), warnings.len());
let result = session.build()?;
```

Each call rediscovers the inputs and reads their contents, including model
resources listed in JAR manifests. If paths, source/import roles, order,
bytes and discovery warnings match, the session reuses the validated base
model and its JSON encodings. Otherwise it loads and validates from scratch.
Projection-specific imports are loaded at execution time. Transforms and
plugins run again with fresh manifests, even if the model is unchanged.
Reload the config and create a new build when settings or providers change.
Separate CLI invocations do not share a session.

Native builds need no JVM. Java SPI discovery, transforms and generators
share a single JVM. Use [precompiled bridge classes](crates/rusty-smithy-build-jvm)
with `--bridge-classes` to avoid compiling the adapter at startup.
The reference is Java
[`4a9450b`](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-build).
The [live comparison](crates/rusty-smithy-cli/tests/build.rs) checks all
five built-in plugins. Set `SMITHY_BUILD_JAVA_CP` to the absolute classpath
including build and model resources, then run
`cargo test -p rusty-smithy-cli compare_all_builtin -- --ignored`.

Compatibility limits:

- Builds run serially. A semantic error in a decoded projection skips
  generators but allows diagnostic plugins such as `build-info`. Parsing
  or composition failures stop the affected projection. Rust reports the
  first projected validation error, not the full Java event list.
  `filterSuppressions.removeUnused` requires Java validation via `--classpath`.
- Closure metadata supports `includeNamespaces`, `includeBySelector` and
  `rename`. Transforms use JSON ASTs; source locations and original literal syntax do not survive.
  Projection expansion is limited to 100,000 traversal steps.
- Shape filters check inherited traits before pruning mixins. If filtering
  removes a required list or map target, Rust also removes the dependent
  collection. Java `4a9450b` can leave a dangling target in this case.
- Rust's `flattenAndRemoveMixins` requires a semantically valid intermediate
  projection. Java `4a9450b` can flatten between excluding a union's only
  member target and excluding the union. In Rust, flatten before either
  exclusion or after both.
- JAR inputs use `META-INF/smithy/manifest` only. Limits are 1 MiB for the
  manifest, 64 MiB per model and 128 MiB of models per archive. Nested JARs
  and empty JSON member `apply` entries are unsupported.

## Dependency storage

The [dependency cache library](crates/rusty-smithy-dependency-cache)
stores project pins and revalidates local assets for offline replay.
The CLI does not yet download GitHub release assets or ask for permission to run them.

## Development

The [generation benchmarks](benchmark/README.md) compare OpenJDK, the GraalVM
JVM, GraalVM Native Image and Rust. They include Smithplates HTTP client
generation for Python, Rust and TypeScript.

Use stable Rust with rustfmt and Clippy. Unix integration tests use
`/usr/bin/python3` for the executable provider fixture. From the workspace root:

```sh
cargo fmt --all
cargo fmt --all --check
cargo xtask code-search duplicates --base origin/main --threshold 1 --ignore-matches ignore-matches.txt --fail-on-match
cargo clippy --locked --workspace --all-features --all-targets -- -D warnings
cargo test --locked --workspace --all-features --all-targets
cargo test --locked --workspace --all-features --doc
```

See [AGENTS.md](AGENTS.md) for the contribution workflow.

## Local code search

From the workspace root:

```sh
cargo xtask code-search find "validate a Smithy identifier" --exclude-tests
cargo xtask code-search semantic-similarity --symbol Extractor::record --module xtask::extract
cargo xtask code-search duplicates --delta origin/main..HEAD --format json
cargo xtask code-search semantic-similarity --delta HEAD~1..HEAD --threshold 0.75
```

`duplicates` compares Rust token structure without a model. It ignores
formatting and comments, numbers identifiers in first-use order, and preserves
keywords, delimiters, operators and literal spelling. A score of 1 means
identical normalized tokens. Near matches use the Dice similarity of token
triples. Renamed types and calls can look identical even when behavior differs.

`semantic-similarity` compares functions using code embeddings. `find` embeds
a description or snippet to search the working tree. The two embedding
commands require [uv](https://docs.astral.sh/uv/) for local CPU inference.

Both comparison modes scan all functions by default. Narrow the query sources:

- `--delta A..B` compares the two commits directly, without checking them out.
  Only functions added or changed in B are queries. Candidates include unchanged
  functions in B, so a new copy of an old helper is discoverable. Deleted
  functions, the working tree and the index are excluded.
- `--base REV` instead compares the working tree to the merge base of `HEAD`
  and `REV`. This includes staged, unstaged and nonignored untracked changes.
- `--symbol NAME` selects one function. Combine with either revision option
  to query it only if it changed. Use a unique bare name, `Type::method`,
  a qualified symbol or the printed `path:line:column`.

All three commands accept:

- `--module xtask::extract`: limit both sources and candidates to a module
  and its descendants. Names follow `crates/<package>/src`, conventional
  Rust file paths and inline modules. Package hyphens become underscores.
  These are search labels; custom `#[path]` mappings are not resolved.
- `--exclude-tests`: skip modules named `tests`, `crates/integration-tests`
  and functions under `#[test]` or simple `#[cfg(test)]` attributes in the
  same file (file, inline module, trait, impl or function). No compound `cfg`
  evaluation. `#[cfg(test)] mod support;` does not exclude `support.rs`.
- `--threshold`: inclusive minimum score. Structural scores range from 0 to 1
  (default cutoff 0.8). Cosine scores range from -1 to 1 (default no cutoff).
- `--limit`: neighbors per query before mirrored pairs are removed (default 5).
- `--format text|json`: JSON returns `candidate`, `score` and, for pairs,
  `source`. Locations include file, one-based start line and column including attributes, module
  and qualified symbol.

The scanner reads UTF-8 Rust
sources, including methods, nested functions and tests. It skips symlinks,
reports and skips non-UTF-8 paths, and does not expand macros.

For change detection, each function matches at most one identical function
at the same file path in the earlier snapshot. The comparison includes attributes,
comments and whitespace within the function span, inline module, simple
owner name and test scope. Reordering functions is unchanged; extra copies
count as changed. All functions in
new, renamed or untracked files count as changed, as do those whose previous
file was binary, non-UTF-8 or unparseable.

CI checks new and changed functions, including tests, against every function
in the tested revision. Existing pairs outside the diff do not block CI.
PRs compare the base branch tip to the tested merge result. Pushes to `main`
compare the previous tip to the new one. Tags check the tagged commit
against its first parent.
Near matches and embedding scores are advisory. Check contracts before reusing code.
`duplicates --fail-on-match` prints results and exits with status 3 if any
meet the selected threshold. Searches without this flag remain advisory.

For an intentional exception, copy one fully qualified symbol from the output
into [ignore-matches.txt](ignore-matches.txt), for example `xtask::extract::Extractor::record`.
Use one name per line. `--ignore-matches FILE` excludes a function with
that exact name from both sides before ranking. If a name matches multiple
functions, the command reports the ambiguous name and fails. Blank lines,
repeated names and stale entries have no effect. An unreadable file is an error.

The first embedding search downloads Python dependencies and about 164 MB of pinned,
checksum-verified [Jina model assets](https://huggingface.co/jinaai/jina-embeddings-v2-base-code/tree/516f4baf13dec4ddddda8631e019b5737c8bc250).
Source and queries stay local. Each input is capped at 32,768 characters
then 512 tokens. Model files and vectors are cached by revision and content
under `$XDG_CACHE_HOME/rusty-smithy` (default `~/.cache/rusty-smithy`).
Ordinary workspace tests require neither uv nor model downloads.
Run `cargo test -p xtask -- --ignored` for the real-model retrieval check.

## Linux CLI dry run

From the workspace root on x86-64 GNU/Linux, build and check the stock CLI:

```sh
bash scripts/package-linux-cli.sh
```

The builder needs the workspace Rust toolchain, Bash, Python 3.11+, GNU
coreutils and tar, gzip, binutils, `ldd` and `cmp`. Run in a disposable
container with `chroot` permission or as a regular user with `unshare`
and unprivileged user namespaces. The script builds with default features
and `--release --locked`. An optional tag argument must match
`scripts/release-tag.py`.

The script checks the native Rust host, verifies the archive checksum and
rejects a damaged copy. It installs the extracted CLI and a local `dd`
recorder under `/installed tools/` and `/plugin tools/` in a temporary
root with only runtime libraries and local fixtures. It checks `--version`,
validates an imported shape and checks the JSON sent to `run::record`.
No checkout, Rust tools or Java are needed there.

The packager checks execute permission, ELF class, machine and loader on
both binaries. It looks for `record-<target>` by exact name. It rejects a
missing GNU recorder when only the musl name exists, a renamed copy with
a substituted musl loader, an invalid machine and a missing execute bit.
Each error names the requested target and leaves no `build/` directory.
These checks cover local packaging; `run::` still executes the configured
command.

### Native CLI and recorder coverage

| Target | Dry-run evidence or reason deferred |
| --- | --- |
| `x86_64-unknown-linux-gnu` | Passed locally with Rust 1.100.1 and glibc 2.44 (`GLIBC_2.39` highest): checksum, isolated startup, all four rejections and generation through both paths with spaces. |
| `aarch64-unknown-linux-gnu` | Deferred: no verified arm64 Linux runner and recorder pair. |
| `aarch64-apple-darwin` | Deferred: no verified Apple silicon macOS runner and recorder pair. |
| `x86_64-apple-darwin` | Deferred: no verified Intel macOS runner and recorder pair. |
| `x86_64-pc-windows-msvc` | Deferred: no verified x64 Windows runner and MSVC fixture pair. |

On 2026-12-27 the repository's `actions/runners` query returned `[]`.
The [CI job](.forgejo/workflows/ci.yml) uses `docker` with `rust:1-bookworm`;
[the previous dry run](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/pulls/63)
verified Linux amd64. Require a native run with a matching executable
before adding a target. Cross-compilation alone cannot verify startup.

### Install the staged Linux CLI

The CI target is `x86_64-unknown-linux-gnu` on Debian 12 (glibc 2.36),
with `/lib64/ld-linux-x86-64.so.2`, `libc.so.6` and `libgcc_s.so.1`.
Use that builder for the supported baseline. Local builds can require a
newer glibc. The log shows the compiler, builder glibc, highest referenced
`GLIBC_*` symbol version and `ldd` output.

Copy the `.tar.gz` and `.tar.gz.sha256` from `target/dist/` to an empty
directory on the target. Use a trusted source for both files. The checksum
detects corruption; it cannot authenticate the publisher. For version
`0.1.0`, run there with a free install path:

```sh
set -eu
name=rusty-smithy-v0.1.0-x86_64-unknown-linux-gnu
sha256sum --check "$name.tar.gz.sha256"
tar -xzf "$name.tar.gz"
install -Dm755 "$name/rusty-smithy" "$HOME/.local/bin/rusty-smithy"
"$HOME/.local/bin/rusty-smithy" --version
```

Add `$HOME/.local/bin` to `PATH` to use `rusty-smithy` by name. Remove
the extracted directory and both archive files after installation.
Uninstall with `rm "$HOME/.local/bin/rusty-smithy"`.

## Forgejo releases

Update `workspace.package.version` in `Cargo.toml` and regenerate `Cargo.lock`
in a PR. From a clean checkout of the merged `main`, use Python 3.11+ to
derive and push the release tag:

```sh
tag=$(python3 scripts/release-tag.py) && git tag "$tag" && git push origin "refs/tags/$tag"
```

CI stages and tests the Linux archive on PRs, manual runs, `main` and tag
pushes. Only a push of `v<workspace.package.version>` can publish a Forgejo
release with commit notes after all checks pass. CI does not upload the
archive or checksum. Public distribution awaits the license and notice
review in [#62](https://git.jacoby6000.com/JayKobe6k/rusty-smithy/issues/62).
