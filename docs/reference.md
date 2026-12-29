# CLI reference

Use `rusty-smithy --version` (`-V`) to check the CLI version. Use `--help`
(`-h`) at any command level. For a first build, follow
[Weather](../README.md#build-your-first-model).

- [Commands](#commands) · [GitHub release options](#github-release-options) · [Diagnostics](#diagnostics)
- [Build configuration](build-config.md) · [Output layout](build-config.md#output-layout)
- [Dependencies and locks](dependencies.md) · [GitHub catalogs and verification](github-releases.md)

## Commands

**Build only trusted projects.** A build can download code, run commands
and execute Java constructors before plugin selection. Use `validate` to
check the base model without executing providers.

| Invocation | Result |
| --- | --- |
| `rusty-smithy validate [OPTIONS] [SOURCES]...` | Check the configuration and validate sources with shared imports. Skip projection imports, transforms and plugins. No dependency downloads. |
| `rusty-smithy build [OPTIONS] [SOURCES]...` | Validate the base model and build selected concrete projections serially. |
| `rusty-smithy fetch [OPTIONS]` | Linux: verify and cache GitHub releases and create or check the [project lock](dependencies.md#locks-and-offline-use). No providers. |
| `rusty-smithy plan [OPTIONS] [SOURCES]...` | Linux: check cached GitHub evidence and print the [execution digest](github-releases.md#execution-approval). No model assembly, filter matching, JVM, Maven resolution or providers. |
| `rusty-smithy plugin [OPTIONS] VERB` | [Browse](github-releases.md#browse-github-plugins) with `list`, `search`, `versions` or `info`. On Linux, [edit dependencies](github-releases.md#edit-github-dependencies) with `add`, `remove` or `recover-edit`. |

| Option | Commands | Effect |
| --- | --- | --- |
| `-c, --config FILE` | `validate`, `build`, `plan`, `fetch` | Replace the default `smithy-build.json` in the working directory. Repeat to [merge in order](build-config.md#configuration-and-paths). |
| `-c, --config FILE` | `plugin` | Place before the verb. Required for edits. Without it, discovery ignores local configuration. |
| `SOURCES` | `validate`, `build`, `plan` | Append files or directories after configured sources. A config file is still required. |
| `--projection NAME` | `build`, `plan` | Select one concrete projection. Default: all concrete projections. |
| `--plugin ARTIFACT` | `build`, `plan` | Select by [artifact name](build-config.md#plugin-precedence-and-selection) across selected projections. For `run::client`, use `client`, not `run`. |
| `-o, --output DIR` | `build`, `plan` | Override `outputDirectory`. Fallback: `build/smithy`. |
| `--classpath PATHS` | `build`, `plan` | Enable Java SPI discovery and projection validation at build time. Use trusted absolute paths separated by the platform classpath separator. |
| `--bridge-classes DIR` | `build`, `plan` | Put a trusted precompiled `SmithyBridge.class` directory first. Requires `--classpath`. |
| `--resolve-maven` | `build`, `plan` | Permit [Maven resolution](dependencies.md#maven) during the build. Requires `--classpath`. |
| `--cache-dir DIR` | Global | Override the Linux [user cache](github-releases.md#user-cache). |
| `--quiet`, `--logging LEVEL` | Top level or after `validate`, `build`, `plan`, `fetch` | Control CLI warnings and [Java logging](#diagnostics). |

`plan` records build options. Pass the same options to `build` after review.
See [Build a projection](build.md) for a worked example of `-c` and `--projection`.

### GitHub release options

Consuming GitHub releases requires Linux. Put trust and approval flags
after the command or edit verb. See [discovery options](github-releases.md#browse-github-plugins)
for catalog filters.

| Option | Commands | Effect |
| --- | --- | --- |
| `--trust-registry REGISTRY` | `fetch`, `validate`, `plan`, `build`, `plugin add/remove` | Trust `default` for the implicit catalog or `ID=OWNER/REPO@REF` for an explicit one. Repeat for every configured registry. ID and ref are case-sensitive. |
| `--allow-unregistered OWNER/REPO:TAG` | Same as `--trust-registry` | Permit [publisher-only verification](github-releases.md#unregistered-releases) for this exact coordinate. Repeat for each allowance. |
| `--locked` | `fetch`, `build` | Require a matching lock even for zero dependencies. On `build`, also require `--approve-plan`. |
| `--update` | `fetch` | Resolve afresh and replace the lock after verification. Conflicts with `--locked`. |
| `--offline` | `fetch`, `build`, `plugin` | Use cached GitHub data only. No Maven resolution. Doesn't restrict provider network access. `validate` and `plan` already work offline. |
| `--approve-plan SHA256` | `build` | Require the exact execution digest. Mandatory with GitHub dependencies or `--locked`. |
| `--approve-edit SHA256` | `plugin add/remove` | Apply only the reviewed edit. Doesn't authorize execution. |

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

### Allocator

The CLI uses the system allocator by default. The install feature
`--features mimalloc` selects mimalloc v2, requires a C compiler and can
trade memory for speed.
