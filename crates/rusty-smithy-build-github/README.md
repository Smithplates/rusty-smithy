# GitHub catalogs and release verification

`resolve` checks one GitHub release and returns bytes. It never installs,
loads or runs them. `catalog` only reads registry metadata.

## Browse a registry

Use the merged `GitHubConfig`. Omitted `github.repositories` selects ID
`default`, `Jacoby6000/rusty-smithy-plugin-registry`, branch `db`. An
explicit list replaces that default. `[]` disables registry queries.

```json
{"github":{"repositories":[{"id":"team","repository":"Example/Registry","ref":"review/db"}]}}
```

Bare refs name branches. Use `refs/heads/...`, `refs/tags/...` or a full
40-digit commit SHA for an explicit selection. Registry IDs, refs and tags
are case-sensitive. Repository lookup ignores ASCII case. Review configured
registries and refs before trusting them. A project can choose its own catalog.

```rust
use rusty_smithy_build_config::GitHubConfig;
use rusty_smithy_build_github::{GitHub, catalog::Catalog};

fn browse(config: &GitHubConfig) -> Result<(), String> {
    let github = GitHub::new(None);
    let catalog = Catalog::online(config, &github)?;
    for snapshot in catalog.snapshots() {
        for row in &snapshot.releases {
            println!("{} {}:{} {:?}", snapshot.source.id, row.repository, row.tag, row.status);
        }
    }
    if let Some(record) = catalog.package("example/tools", None)? {
        println!("{}: {} bytes", record.source.commit, record.raw.len());
    }
    Ok(())
}
```

Each query resolves one commit per registry. It checks GitHub's canonical
name and numeric ID, walks Git trees and verifies regular blobs up to 8 MiB
each. It checks the list against every search row, including withdrawn
versions. `package` reads the full history on demand and checks every
projected field. A missing name returns `None`. A listed but missing file
is an error. If multiple registries claim a name or numeric ID, pass
`Some("team")` to select one. `repository_by_id` can locate a renamed
package. Review its full release evidence before changing coordinates.

### Offline replay on Linux

Open `catalog::CatalogCache::new(path)` in a dedicated private directory
outside the checkout. Use trusted parents and a trusted temporary directory.
The cache requires Linux procfs, advisory locks and atomic rename.

- `cache.refresh(config, &github)` resolves each ref again. It publishes
  each registry's latest pointer after checking both indexes. Errors never
  select a stale fallback. A new commit must retain all previously observed
  withdrawals by repository ID and tag, even after a rename. This check
  needs the prior cached indexes. `package` records only requested histories.
- `cache.offline(config)` replays the latest selected commits.
  `cache.pinned(config, &source)` reopens one historical commit without
  moving the pointer. Neither accepts a transport. Check `is_offline()`
  and display the commit: cached policy may be stale.
- Both paths require private receipts for the exact source and file paths.
  They recheck byte counts, SHA-256 and index agreement. A project lock or
  a cached blob alone cannot establish provenance. The cache trusts the
  local user. Keep its receipts separate from the project lock and consent.

For locked builds check the latest known withdrawal status as well as the
original evidence. Historical replay cannot detect later withdrawals.
Treat missing metadata as unknown. Never infer approval from discovery.

## Verify a release

```rust
use rusty_smithy_build_github::{
    GitHub, ReleaseRequest, ReleaseTrust, VerifiedRelease, parse_package, resolve,
};

fn fetch(record: &[u8], host: &str) -> Result<VerifiedRelease, String> {
    let package = parse_package(record)?;
    let tag = "tools-v1.2.3";
    let release = package.release(tag).ok_or("unregistered tag")?;
    resolve(&GitHub::new(None), ReleaseRequest {
        repository: "example/tools",
        tag,
        host,
        dependencies: &[],
        trust: ReleaseTrust::Reviewed(release),
    })
}
```

## Trust

- Read the full package record from a registry commit you trust. Keep that
  source and commit alongside the pin. Parsing checks the entire history;
  the caller authenticates its source. A search result cannot supply review.
  Report deprecated advisories to users. Withdrawn releases fail resolution.
- Use `ReleaseTrust::UnregisteredExplicit` only for an explicit opt-in to
  publisher-controlled bytes for this coordinate. A publisher could replace
  both the files and their digests. Never select this mode on registry error.
- For a private repository pass a read-only token to `GitHub::new(Some(token))`.
  Private access establishes no review. Keep tokens out of configuration,
  lockfiles and logs. Disable `ureq` and `ureq_proto` wire tracing.
- Pass the exact host target triple and separately declared prerequisites.
  Each plugin needs a host executable. The resolver checks dependency
  coordinates against those declarations. After resolving or replaying every
  declared release, call `validate_release_set(releases.iter().map(|r| &r.pin))`
  across all registries. It checks repository names (ignoring ASCII case),
  repository, release and asset IDs, exact prerequisite tags and cycles.
  It preserves declaration order and never fetches missing prerequisites.
  Require separate consent before any execution.

## Evidence and limits

`ReleasePin` records canonical repository and release IDs, tag, publication
time, metadata source, parsed manifest and every advertised asset's identity,
size and expected digest. `downloads` holds the original `rusty-smithy.json`,
all models and each distinct host executable. Other targets retain their
declared hashes until fetched and verified on that host.

The resolver checks the paginated release inventory, Git tag object and
peeled commit before and after downloading. It rejects a short page with
forward or ambiguous pagination links. Only an absent metadata upload
permits reading a regular root blob from the
peeled tag. The resolver verifies GitHub's SHA-1 object ID over the Git blob
header and original bytes. Pins and replay use SHA-256 for both metadata
sources. A broken upload fails. Manifest JSON has no comments, environment
substitution or duplicate keys.

Limits: 8 MiB per API JSON response or package record, 256 KiB for metadata,
1,000 release assets, 256 MiB per selected payload and 512 MiB of payloads
per call. The HTTPS transport allows two retries for transient failures and
two redirects with a 60-second timeout per request. HTTP 403, 429 and
non-200 responses carrying `Retry-After` stop the operation immediately.
Only binary downloads may redirect to
`release-assets.githubusercontent.com` or `objects.githubusercontent.com`.
Only `api.github.com` receives the bearer token.

For offline replay, use `pin.metadata.content()` and `pin.required_assets(request)`
to retrieve original files by digest. Supply the exact filename map to
`pin.replay(request, downloads)`. It rechecks policy, original bytes and parsed
metadata without network access. An offline snapshot cannot detect subsequent
withdrawals. Project-controlled pins never authorize code.

### Validate cached models without executables

After checking the project lock, trusted snapshot, latest known policy and
declared prerequisites, a Linux host can import just the models. For example,
a package with an x86-64 generator can supply model imports on ARM64. Check
the original metadata even for a package with no models. Keep the returned
guards alive while loading their `path()` values as imports.

```rust
# #[cfg(target_os = "linux")]
# mod linux {
use rusty_smithy_build_github::{ReleasePin, ReleaseRequest};
use rusty_smithy_dependency_cache::{Blob, Cache, Materialized};

fn models(
    cache: &Cache,
    pin: &ReleasePin,
    request: ReleaseRequest<'_>,
) -> Result<Vec<Materialized>, Box<dyn std::error::Error>> {
    let assets = pin.required_models(request)?;
    let (size, digest) = pin.metadata.content();
    let metadata = cache.open_verified(Blob { size, sha256: digest.parse()? })?;
    pin.validate_metadata(std::io::read_to_string(metadata)?.as_bytes())?;
    let mut imports = Vec::new();
    for asset in assets {
        let blob = Blob { size: asset.size, sha256: asset.sha256.parse()? };
        imports.push(cache.materialize(blob, &asset.asset, false)?);
    }
    Ok(imports)
}
# }
```

For generation, select executable assets for the exact host target and
check execution consent separately.

## Contract fixtures

The [v1 contract](https://github.com/Jacoby6000/rusty-smithy-plugin-registry/tree/e80954ce8aa51b2dfc8636f82498badb5398a29c)
defines the schemas and semantic checks. `fixtures/` preserves its
`examples/package.json` and `examples/rusty-smithy.json` byte for byte.
`fixtures/catalog/` contains test-only output from
[`indexes.generate`](https://github.com/Jacoby6000/rusty-smithy-plugin-registry/blob/e80954ce8aa51b2dfc8636f82498badb5398a29c/indexes.py)
using `fixtures.package` and `next_release` with two publishers and a withdrawal.
