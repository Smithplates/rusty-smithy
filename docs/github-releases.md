# GitHub catalogs and release verification

Browsing a catalog reads metadata. It doesn't download release payloads
or authorize an edit or a build. Consuming releases requires Linux.
For a walkthrough, [install a reviewed plugin](plugin-install.md) or
[simulate an install with a local catalog](github-plugins.md).

- [Catalog settings](#github-catalogs) · [Discovery commands](#browse-github-plugins)
- [Release verification](#github-release-consumer) · [Locks and offline use](dependencies.md#locks-and-offline-use) · [Execution approval](#execution-approval)
- [User cache](#user-cache) · [Missing files and withdrawals](#missing-files-changed-bytes-and-withdrawals) · [Unregistered releases](#unregistered-releases)
- [Edits and recovery](#edit-github-dependencies) · [Rust APIs](#github-release-verification-and-offline-replay)

## GitHub catalogs

`github.repositories` selects registries, not the [release coordinates](dependencies.md#github).
Omitting it in **all** inputs selects ID `default`, repository
`Jacoby6000/rusty-smithy-plugin-registry`, branch `db`. This default
doesn't guarantee availability. Explicit arrays replace the implicit
default and append in file order. `[]` adds nothing; an empty combined
list disables queries. See the [combined config example](dependencies.md#dependency-requests).

| Registry key | Meaning |
| --- | --- |
| `id` | Required, `[A-Za-z0-9][A-Za-z0-9_.-]*`. Repeated identical definitions coalesce. Changing ID case, repository identity or ref for an existing ID fails. |
| `repository` | Required `OWNER/REPO`. Identity ignores ASCII case. |
| `ref` | Case-sensitive, default `db`. Bare names select branches. Use `refs/heads/...`, `refs/tags/...` or a full 40-hex-digit commit SHA to be explicit. Up to 255 bytes total; slash-separated components follow the tag character and Git naming rules. |

Each registry's indexes and package records come from one immutable commit.
If multiple registries claim a repository name or numeric ID, disambiguate
lookups with `--registry ID`. Release resolution rejects ambiguity.

## Browse GitHub plugins

Use `rusty-smithy plugin [OPTIONS] VERB`. Without `-c`, discovery uses
the implicit catalog **without reading the local build config**. To use
project registries, repeat `-c FILE` or `--config FILE` in merge order
before the verb. The CLI loads all configured registries before filtering.

| Verb | Result |
| --- | --- |
| `list` | Indexed releases, including withdrawals. |
| `search QUERY` | Releases matching a substring of the repository, package name, plugin name, authors, description or keywords. |
| `versions OWNER/REPO` | Full tag history, newest publication first, including compatibility, status and advisories. |
| `info OWNER/REPO` | History plus publisher details, prerequisites, provider IDs, targets, manifest source, sizes and hashes. |

| Discovery option | Effect |
| --- | --- |
| `--keyword TEXT` | `list` and `search`: another substring match over the same fields as `QUERY`. |
| `--language NAME` | `list` and `search`: match a declared language. Text and language comparisons use Unicode case folding. All filters must match the same release. |
| `--registry ID` | Limit results to this exact configured ID. Doesn't grant trust. |
| `--platform TARGET` | Exact target triple. `list` and `search` include model-only releases or rows where **any** plugin supports the target. Compatibility reports whether **all** do. History keeps all releases. |
| `--json` | One document on stdout with registry IDs and commits, CLI version, platform or `null`, offline status and results. |
| `--offline` | Linux: use the latest cached snapshot, which may be stale. Other platforms support online discovery without caching. |

The CLI compares its version with the declared minimum. Without a target,
platform support is unchecked. Discovery doesn't resolve prerequisites,
start Java, run providers or change the project lock.

Online discovery refreshes refs. Errors don't fall back to stale data.
On Linux, `list` and `search` cache indexes. `info` and `versions` also
cache the requested package history. If the ref advances, offline history
needs a receipt for the new commit.

## GitHub release consumer

**Choose each registry independently of the checkout.** Neither the
project lock nor a cached payload proves provenance. Keep these decisions
separate:

| Evidence or permission | What it establishes |
| --- | --- |
| `--trust-registry` | Trust `default` only for the implicit catalog. For explicit catalogs supply `ID=OWNER/REPO@REF` once per registry, matching ID and ref case. |
| [Project lock](dependencies.md#locks-and-offline-use) | Which releases, reviews and asset identities the project expects. |
| [Private cache](#user-cache) | Independent registry or publisher receipts and verified files. The CLI checks the original evidence and latest known policy. |
| `--approve-edit` | Authorization for one [config and lock change](#edit-github-dependencies), not execution. |
| `--approve-plan` | Authorization for one [execution plan](#execution-approval), not arbitrary changes to the checkout. |

A reviewed pin requires a full package record for the exact tag, not
a search result. The [resolver](../crates/rusty-smithy-build-github/src/release.rs)
checks the published release inventory and tag before and after downloading.
It reads `rusty-smithy.json` from the tagged commit only if the upload is
absent, **not** if the upload fails verification. It checks original byte
counts and SHA-256 hashes. Limits: 256 KiB for the manifest, 256 MiB per
selected payload and 512 MiB of payloads per release.

## Execution approval

`plan` prints provenance and host executable hashes on stderr and one
SHA-256 digest (64 lowercase hex digits) on stdout. Review expanded
configuration, provider settings and code separately. The [digest](../crates/rusty-smithy-cli/src/approval.rs)
covers:

- CLI version and target, ordered config paths, merged settings, sources,
  imports, output directory, projection and artifact filters;
- GitHub requests, registry selection and release lock;
- when using Java, classpath, bridge directory, logging, `JAVA_TOOL_OPTIONS`,
  `JDK_JAVA_OPTIONS`, `_JAVA_OPTIONS` and, for Maven resolution, the request
  and `SMITHY_MAVEN_REPOS` and `SMITHY_MAVEN_CACHE` values.

Use the same checkout-relative invocation for `plan` and `build`. Paths
under the working directory become relative in the plan. Opaque setting
strings retain expanded values. Paths don't pin the contents of local
models, templates, scripts or JARs.

`build` checks approval before GitHub network access and rechecks the lock
and known policy before provider execution. On `execution plan changed`,
review the inputs and obtain new approval. In CI supply a trusted CLI,
registry choices and the approved digest from a protected step outside the
checkout. Use `--locked --approve-plan "$APPROVED_PLAN"` even when the
project declares no GitHub dependencies. Create the empty lock with
`fetch` first. **Never feed a fresh plan directly into the build.**

## User cache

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

The CLI stages verified copies and provider scratch files in a private
directory. It tries `TMPDIR`, `/tmp`, then `/var/tmp`, outside the checkout,
config directories, model roots and output. Use a writable location that
allows execution for builds. Never run cache entries directly.

## Missing files, changed bytes and withdrawals

- **Cache miss:** Offline operations stop. Restore a trusted cache or use
  online `fetch --locked` with the same registry choices and cache location.
  A missing historical registry receipt can be fetched this way only while
  the configured ref still selects the locked commit. If it moved, restore
  the original private receipts or review a `fetch --update` against current
  policy.
- **Checksum or evidence mismatch:** Stop. A corrupt file isn't a cache miss.
  Check the source, manifest, sizes and SHA-256 values against trusted
  records. Restore verified bytes and receipts before retrying. Don't
  change the lock to match unexpected bytes. A hash alone doesn't
  authenticate a publisher.
- **Withdrawn release:** Online and offline operations check the latest
  known policy as well as the original review. Refresh online to learn new
  withdrawals; historical replay can't discover them. A refresh must retain
  previously observed withdrawals by repository ID and tag. Preserve the
  private cache. [Remove or replace the pin](#edit-github-dependencies);
  don't fall back to publisher-only trust.

## Unregistered releases

For an unlisted development publisher, pass `--allow-unregistered OWNER/REPO:TAG`
on every operation consuming that exact release. The publisher controls
both files and hashes. A private receipt doesn't authorize execution.
Establish the pin online with `fetch` for a declared dependency or with
both preview and approval for a new `plugin add`. Restore a missing
publisher receipt or review a fresh online `fetch --update`.

This opt-in can't override registry errors, withdrawals or a listed
publisher missing review of that exact tag. If the release becomes
reviewed, refresh the pin to use the review. Disabling catalog queries
with an empty combined registry list doesn't confer trust.

## Edit GitHub dependencies

On Linux, use `rusty-smithy plugin -c FILE [OPTIONS] VERB`. Include every
config in merge order before the verb. Use distinct regular files, not
symlinks. Existing dependencies require a matching lock beside the first
input. See [preview and approval](plugin-install.md#add-an-exact-release).

| Verb or option | Effect |
| --- | --- |
| `add OWNER/REPO:TAG` | Add an exact coordinate. To change an existing tag, include `--replace`. |
| `remove OWNER/REPO` | Remove by repository name, without a tag. |
| `--edit-config FILE` | After `add` or `remove`, select one of the input files. Required with multiple inputs. A declaration outside the selected file or with multiple owners fails. |
| `--offline` | Require previously verified evidence and assets. Can't establish a new unregistered pin. |
| `--approve-edit SHA256` | After the verb, apply the matching preview. Omit to preview only. |
| `recover-edit` | Recover an interrupted edit with the original ordered `-c` inputs. No trust flags or network needed. |

Supply [trust flags](reference.md#github-release-options) after `add` or
`remove`. `--registry`, `--platform` and `--json` are discovery-only. An
online preview can populate the cache but doesn't change project files.
The [edit digest](../crates/rusty-smithy-cli/src/plugin_edit.rs) covers
the CLI version and target, ordered absolute input paths, file hashes and
modes, destination, staged config, previous and proposed locks, merged
settings, Maven requests and registry selection. If anything changes,
preview again.

Edits preserve unrelated text (including comments and interpolation),
Maven and plugin settings, permissions and verified unchanged pins.
Repeating an already effective change preserves config bytes. Resolve
missing prerequisites, duplicate provider names and references to retiring
providers first. References include settings in all input files and retained
providers' ordering constraints. A replacement must keep the repository ID.

**Retiring a withdrawn pin:** Remove it or replace it with an allowed tag.
The CLI checks the original cached receipt to identify the old providers
without needing the old models or executables. Restore that receipt if
missing. Remaining pins still undergo withdrawal checks.

**Interrupted edit:** If verification or staging fails before publication,
correct the error and preview again. A pending journal blocks operations
on affected files, including validation, builds, fetches and further edits.
Keep the journal and staged files. Run `rusty-smithy plugin -c FILE recover-edit`,
repeating the original `-c` arguments in order. Recovery rolls back an
uncommitted pair or finishes cleanup after a committed edit. It preserves
later independent edits in other config directories and their locks.
Review the combined config, use `fetch --update` if the original lock is
now stale, and preview again before any further change.

## GitHub release verification and offline replay

In a Rust host, use the [release APIs](../crates/rusty-smithy-build-github/README.md#verify-a-release)
and [dependency cache](../crates/rusty-smithy-dependency-cache/README.md)
instead of treating the project lock as authority.

### Browse from Rust

Pass `requests.github` and a transport to [`Catalog::online`](../crates/rusty-smithy-build-github/README.md#browse-a-registry).
Use `snapshots()` for release rows and `package()` for a full record.
Confirm the source and commit before trusting it. On Linux,
[`CatalogCache`](../crates/rusty-smithy-build-github/README.md#offline-replay-on-linux)
supports `refresh`, `offline` for the latest cached snapshots and `pinned`
for a historical source without moving the latest pointer.

### Check the release set

For each declaration, supply a `ReleaseRequest` with the host target,
declared prerequisites and `ReleaseTrust::Reviewed` from the exact tag's
record. Reserve `ReleaseTrust::UnregisteredExplicit` for explicit publisher
consent, never a registry failure. Keep the registry source and commit.

- **Online:** `resolve` verifies one release and returns a pin and original
  files without installing or executing them.
- **Offline:** Check the lock against project inputs, trusted receipts and
  latest known policy. Use `ReleasePin::required_assets` for the host.
  Pass the request and original files keyed by filename, including
  `rusty-smithy.json`, to `ReleasePin::replay`.

After resolution or replay, call [`validate_release_set`](../crates/rusty-smithy-build-github/src/release_set.rs)
across **all registries**. It rejects duplicate repository names ignoring
ASCII case, repeated repository, release or asset IDs, missing prerequisites,
tag mismatches and cycles. It doesn't fetch or reorder dependencies.
Stop on error. Store only validated pins and verified bytes. Obtain separate
execution consent before [registering executables](providers.md#register-a-local-executable).

### Validate cached models

Check the lock, receipts, latest known policy and complete set even for
packages without models. `ReleasePin::required_models` returns metadata
without requiring a host executable. Check the original manifest with
`validate_metadata` even if the list is empty. Materialize each verified
model with execution disabled and retain its guard through assembly.
See the [Linux example](../crates/rusty-smithy-build-github/README.md#validate-cached-models-without-executables).
