# Build dependencies

Use [local imports](build-config.md#input-discovery) for model files you
already have. For packaged dependencies, choose by what the build needs:

| Input | Configuration | Resolution |
| --- | --- | --- |
| Java libraries, providers or model JARs | [Maven](#maven) | `build` with explicit permission and a trusted JDK classpath |
| Release models or executable providers | [GitHub](#github) | Linux: verify exact tags against [registry policy](github-releases.md), a [project lock and private cache](#locks-and-offline-use) |

## Dependency requests

Declare requests under the provider, not in a top-level `dependencies`
list. This example shows the schema, not live packages or a registry:

```json,ignore
{
  "version": "1.0",
  "maven": {"dependencies": ["example:model:1.0"]},
  "github": {
    "dependencies": ["owner/repo:v1.2.3", "team/generator:rust-v0.1.0"],
    "repositories": [{"id": "team", "repository": "team/catalog", "ref": "main"}]
  }
}
```

Loading [configuration](build-config.md#configuration-and-paths) makes
no network requests. A mixed build needs both permissions. **The GitHub
lock doesn't pin Maven artifacts.**

## Maven

`build` resolves nonempty requests once after merging, in a separate JVM.
Resolved JARs become shared model imports **and** join the classpath for
provider discovery. Java constructors can run before plugin selection.
Review repositories and code before enabling resolution.

| Setting | Meaning |
| --- | --- |
| `maven.dependencies` | Coordinate strings, default `[]`. Append in file order. |
| `maven.repositories` | Java Smithy repository objects, default `[]`. Append in file order. Example: `{"url": "https://repo.example.org/maven"}`. |
| `SMITHY_MAVEN_REPOS` | Pipe-separated URLs. The resolver trims them, adds them before configured repositories and deduplicates entries in insertion order. |
| `SMITHY_MAVEN_CACHE` | Cache path passed to Java's `MavenDependencyResolver`. Unset leaves the resolver's default. |

The [resolver](../crates/rusty-smithy-build-jvm/src/Resolve.java) adds Maven
Central (`https://repo.maven.apache.org/maven2`) **only** when
`SMITHY_MAVEN_REPOS` is unset and the configured list is empty. Unset the
variable rather than setting it to an empty string.

- **`build` and `plan`:** Nonempty requests require `--resolve-maven`
  and `--classpath` with Smithy CLI, Smithy Build and their dependencies,
  including `MavenDependencyResolver`. `plan` records these choices without
  starting Java. See the [Maven command example](../crates/rusty-smithy-build-jvm/README.md#resolve-maven-dependencies).
- **`validate` and `build --offline`:** Remove Maven requests and list
  local model JARs in `imports`. Keep a trusted local `--classpath` on
  `build` for Java providers. The classpath alone doesn't import models.
- **`fetch`:** Handles GitHub only. It doesn't prepare a Maven cache.

## GitHub

`github.dependencies` accepts exact `OWNER/REPO:TAG` strings. Declare each
prerequisite separately. Omitted or empty arrays add nothing. Repeated
coordinates keep their first position and spelling across files. Repository
identity ignores ASCII case; different tags for one repository conflict,
even if only the case differs.

| Part | [Accepted syntax](../crates/rusty-smithy-build-config/src/github.rs) |
| --- | --- |
| Owner | 1–39 ASCII letters or digits with optional single hyphens between groups. |
| Repository | 1–100 ASCII letters, digits, dots, underscores or hyphens. Not `.` or `..`; omit the `.git` suffix. |
| Tag | `[A-Za-z0-9][A-Za-z0-9._+-]*`, at most 255 bytes. No `..`, trailing dot, `.lock` suffix, `latest`, URL or version range. `1.3+` and `rust-vX` fail; `1.2.3+build.x` and `x-v1.2.3` are exact. |

Neither owner nor repository stem before the first dot may be `CON`, `PRN`,
`AUX`, `NUL`, `COM1`–`COM9` or `LPT1`–`LPT9` in any case. The same name
rules apply to [catalog repositories](github-releases.md#github-catalogs).
Unknown GitHub or registry fields fail. Each file may have only one
`github` key; nested keys must be unique even after environment expansion.

GitHub models become shared imports in declaration order. Model JARs
follow [input discovery](build-config.md#input-discovery) and stay off
the JVM classpath. Configure executable providers by their manifest IDs,
not repository names. See [Install a reviewed plugin](plugin-install.md).

## Locks and offline use

The Linux CLI keeps `rusty-smithy.lock` beside the **first** config file.
It records the ordered GitHub selection, registry source, commit and record
digest for reviewed pins, repository and release IDs, publication time,
manifest evidence and asset identities, sizes and SHA-256 hashes.
Commit the reviewed lock with the config, not the cache, credentials or
approvals. Don't reformat it: locked comparisons check canonical v1 bytes.

Only `fetch` and [approved edits](github-releases.md#edit-github-dependencies)
can write the lock. Release consumers also need independent
[registry trust and private receipts](github-releases.md#github-release-consumer).

| Operation | GitHub lock and cache behavior |
| --- | --- |
| `fetch` | Create a missing lock, even for an empty set. Otherwise require the existing pins to match. Online fetch refreshes registry and publisher evidence even for cached files. |
| `fetch --locked` | Require an existing matching lock. Use online to populate a private cache before offline CI. |
| `fetch --update` | Resolve all current requests afresh and replace the lock after verification. Review the diff and plan again. This doesn't bypass checksums. |
| `validate` | With dependencies, require the lock, receipts, original manifests and cached models. No executables or matching host targets needed. |
| `plan` | Verify locked evidence and host files offline. With no dependencies, an absent lock is allowed, but an existing lock must match the empty set. |
| `build` | With dependencies, require a matching lock and [execution approval](github-releases.md#execution-approval). Online builds refresh registry policy and can retrieve missing pinned files. `--locked` requires a lock and approval even for an empty set. |

`fetch`, `plan` and `build` need a matching host executable for **every**
provider in the release, even with `--plugin`. Hashes for other targets
remain declarations until verified on those hosts.

`--offline` restricts dependency resolution, not provider network access.
It requires local evidence and all files needed by the operation. Offline
checks enforce known withdrawals but can't discover new ones. For a cache
miss or changed evidence, see [release recovery](github-releases.md#missing-files-changed-bytes-and-withdrawals).

## Rust loaders

[`BuildConfig::load_with_requests`](../crates/rusty-smithy-build-config/src/lib.rs)
returns the merged config and both unresolved requests. The host must
handle each request and obtain consent. `load` and `load_many` reject
unresolved dependencies. `load_with_resolver` accepts a Maven resolver
but rejects GitHub dependencies before calling it.

Use `str::parse::<GitHubDependency>()` for a coordinate,
`validate_github_coordinate(repository, tag)` for separate parts or
`is_github_repository(repository)` for a catalog name. Parsing doesn't
[verify a release](github-releases.md#github-release-verification-and-offline-replay).
