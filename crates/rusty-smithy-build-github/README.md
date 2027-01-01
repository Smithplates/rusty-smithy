# GitHub catalogs and release verification

Use `rusty-smithy-build-github` in a Rust host to answer two questions:
which releases did a registry review, and do a publisher's files match
that review? `catalog` reads metadata only. `resolve` downloads and checks
one release for one host. Neither installs or executes plugins.

Add this crate and `rusty-smithy-build-config` as path dependencies. Online
calls need HTTPS access to GitHub. For project locks and execution approval
from the Linux CLI, use `rusty-smithy fetch`, `plan` and `build` instead.

## Browse a registry

Inspect the merged `GitHubConfig` before querying it. A project can choose
its own registry. Without `github.repositories` the resolver uses
`default=Smithplates/rusty-smithy-plugin-registry@main`. Explicit lists append
across configs and replace that default. An empty combined list disables
queries. For example, this fragment selects a single registry:

```json
{"github":{"repositories":[{"id":"team","repository":"Example/Registry","ref":"review/db"}]}}
```

Omitting `ref` selects `main`. Bare refs are branches. You can also specify
`refs/heads/...`, `refs/tags/...` or a full 40-digit commit SHA. Registry
IDs, refs and tags are case-sensitive; repository names ignore ASCII case.
See [Migrate existing pins and caches](../../docs/github-releases.md#migrate-existing-pins-and-caches).

The example lists indexed versions and reads one publisher's full package
record if present. `example/tools` is a fixture name, not a live release.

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

`Catalog::online` resolves one commit per registry, checks repository
identity, verifies regular Git blobs and compares the name and search
indexes, including withdrawals. `package` checks the full history against
the index on demand. An unlisted name returns `None`; a listed but missing
record is an error. If names or numeric IDs overlap, select a registry
with `Some("team")`. Use `repository_by_id` to investigate a rename,
then review the evidence before changing coordinates.

### Offline replay on Linux

Create `catalog::CatalogCache::new(path)` outside the checkout, in a
dedicated private directory. Use trusted parents and temporary storage
with procfs, advisory locks and atomic rename.

1. Call `cache.refresh(config, &github)`, then `package` for each history
   you will need offline. Refresh selects each commit only after both
   indexes agree. It rejects lost withdrawals by repository ID and tag,
   even after a rename, provided the previous indexes are still cached.
   Errors do not silently select older data.
2. Use `cache.offline(config)` for the latest selections or
   `cache.pinned(config, &source)` for one historical commit without
   changing the selection. Both recheck sizes, SHA-256 and index agreement
   against private receipts for the exact source and paths. Neither uses
   a transport. A project lock or blob alone is not a receipt.
3. Show the commit and `is_offline()` status. Compare the original review
   with the latest known policy, even for a locked build. Missing evidence
   is not approval. Offline data cannot reveal later withdrawals.

## Verify a release

Pass the full record's `raw` bytes and the exact host triple, including
ABI. This example uses the v1 contract fixture's tag and assumes no
prerequisites. For a live request, select a reviewed, published release
and replace the repository and tag. A Git tag alone or a draft won't work.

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

Check `VerifiedRelease.downloads` for the original `rusty-smithy.json`,
all models and each distinct host executable. Every plugin must support
that host. `pin` records the repository and release IDs, tag, publication
time, metadata source, manifest and all advertised asset identities, sizes
and hashes. **Other targets' hashes are declarations, not verified bytes.**

## Trust

- Authenticate the registry and commit independently. Keep `record.source`
  beside the pin. `parse_package` checks history, not its origin. A search
  row is not a review. Show deprecation advisories; withdrawn releases fail.
- Only use `ReleaseTrust::UnregisteredExplicit` with specific permission
  for that coordinate, never as a fallback. An unreviewed publisher could
  replace both the files and the expected digests.
- For private access use a read-only token via `GitHub::new(Some(token))`.
  Keep it out of config, locks and logs. Disable `ureq` and `ureq_proto`
  wire tracing, which can expose tokens and signed URLs.
- Declare prerequisites explicitly in `dependencies`. Check all releases
  across registries before importing models or registering providers:
  - **Model validation without executables:**
    [Verify cached models and metadata](#validate-cached-models-without-executables)
    for every pin, including releases with no models. Collect the verified
    pins in `pins: Vec<ReleasePin>` and call `validate_release_set(&pins)?`.
  - **Generation:** Resolve or replay every release for the exact host,
    then call `validate_release_set(releases.iter().map(|r| &r.pin))?`.
    Obtain separate consent before execution.

`validate_release_set` checks duplicate repository names and IDs, exact
prerequisite tags and cycles without fetching or sorting dependencies.

## Evidence and limits

`ReleasePin` records canonical repository and release IDs, tag, publication
time, metadata source, parsed manifest and every advertised asset's identity,
size and expected digest. `downloads` holds the original `rusty-smithy.json`,
all models and each distinct host executable. Other targets retain their
declared hashes until fetched and verified on that host.

The resolver compares the paginated asset inventory, tag object and peeled
commit before and after download. Only an **absent** metadata upload allows
the regular root blob at that commit; a broken upload fails. It verifies
the Git blob ID and uses SHA-256 for pins from either source. Manifests
must be JSON without comments, duplicate keys or environment expansion.

### Reviewed plugin documentation

`plugins[].docsDir` names a directory at the release tag's peeled commit,
even for an uploaded manifest. For example, `"docsDir": "docs/report/"`
selects `docs/report/index.md` as the landing page. The package's optional
HTTPS `documentation` link is independent. Publishers who opt in confirm
permission to redistribute the Markdown and images with attribution.
Reviewers check that permission, the authors and the license.

Use `package.release_by_version("1.2.3")` for an exact manifest version
or `package.release("build-1")` for an exact tag. Check `release.status()`
before use. `release.docs()` exposes the reviewed commit and each opted-in
plugin's file paths, byte counts and SHA-256 digests. Paths are relative
to `docsDir`. The release limit is 128 files and 8 MiB across plugins,
with up to 512 KiB per Markdown file and 2 MiB per image.

The resolver checks the reviewed commit against the tag. It keeps `docsDir`
in the pinned manifest and the inventory in the package record. It never
downloads documentation files or adds them to the executable and model set.

### Download limits and replay

Limits are 8 MiB per API JSON response or package record, 256 KiB for
metadata, 1,000 release assets, 256 MiB per selected payload and 512 MiB
of payloads per call. HTTPS allows 60 seconds per request, two transient
retries and two redirects. HTTP 403, 429 and non-200 responses with
`Retry-After` stop the request. Only `api.github.com` gets the token.
Only binary downloads can redirect to `release-assets.githubusercontent.com`
or `objects.githubusercontent.com`.

For offline generation, retrieve the original files by size and digest
from `pin.metadata.content()` and `pin.required_assets(request)`. Pass
the exact filename-to-bytes map to `pin.replay(request, downloads)`.
Replay rechecks policy, metadata and bytes against the request without
network access. It cannot authorize a project-supplied pin.

### Validate cached models without executables

On Linux add `rusty-smithy-dependency-cache` as a path dependency. After
checking the lock, review, latest known policy and prerequisites, use
`required_models` to validate on a different architecture. For example,
an ARM64 host can import models from an x86-64-only generator package.
Always check the original manifest, even when the model list is empty.

```rust
#[cfg(target_os = "linux")]
pub mod linux {
    use rusty_smithy_build_github::{ReleasePin, ReleaseRequest};
    use rusty_smithy_dependency_cache::{Blob, Cache, Materialized};

    pub fn models(
        cache: &Cache,
        pin: &ReleasePin,
        request: ReleaseRequest<'_>,
    ) -> Result<Vec<Materialized>, Box<dyn std::error::Error>> {
        let assets = pin.required_models(request)?;
        let (size, digest) = pin.metadata.content();
        let metadata = cache.open_verified(Blob {
            size,
            sha256: digest.parse()?,
        })?;
        pin.validate_metadata(std::io::read_to_string(metadata)?.as_bytes())?;
        let mut imports = Vec::new();
        for asset in assets {
            let blob = Blob {
                size: asset.size,
                sha256: asset.sha256.parse()?,
            };
            imports.push(cache.materialize(blob, &asset.asset, false)?);
        }
        Ok(imports)
    }
}
```

Call `linux::models` for each pin. After the [release set check](#trust)
passes, add each guard's `path()` as an import, not a project source.
Retain the guards through assembly. These copies are not executable.
Generation still needs verified assets for the exact host and separate
execution approval.

## Regenerate the registry client

The CLI compiles the checked-in [request bindings](src/client/bindings.rs).
The [adapter](src/client.rs) passes the modeled URL and `Accept` header to
the resolver's [transport](src/transport.rs). Normal builds need no installed
generator or async runtime.

To change a route or media type, edit the [Smithy service](codegen/registry.smithy).
From the workspace root, fetch dependencies once and regenerate offline:

```sh
cargo fetch --locked
cargo run --frozen -p rusty-smithy-smithplates --example registry_client
cargo run --frozen -p rusty-smithy-smithplates --example registry_client -- --check
```

The [example](../rusty-smithy-smithplates/examples/registry_client/main.rs)
uses `smithplates-http-rust` with [bindingsOnly](codegen/smithy-build.json)
and rustfmt. `--check` compares a fresh render with the committed file.
Commit the model and generated file together.

Keep `{reference+}` greedy. [GitHub refs](https://docs.github.com/en/rest/git/refs#get-a-reference)
include slashes, as in `heads/feature/tools`. The bindings preserve those
slashes and encode `+` as `%2B`. The [registry checks](../rusty-smithy-smithplates/examples/registry_client/contract.rs)
require six GETs, HTTP 200, one defaulted `Accept` header and the expected
document or blob payload. The resolver parses [strict JSON](src/json.rs)
and checks [raw blob sizes and Git object IDs](src/tagged.rs).

## Contract fixtures

`fixtures/` copies `examples/package.json` and `examples/rusty-smithy.json`
byte for byte from the [v1 registry contract](https://github.com/Smithplates/rusty-smithy-plugin-registry/tree/e80954ce8aa51b2dfc8636f82498badb5398a29c).
`fixtures/catalog/` exercises two publishers and a withdrawal using
[`indexes.generate`](https://github.com/Smithplates/rusty-smithy-plugin-registry/blob/e80954ce8aa51b2dfc8636f82498badb5398a29c/indexes.py)
with `fixtures.package` and `next_release`. These files are test inputs,
not trusted registry receipts.
