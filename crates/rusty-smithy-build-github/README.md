# GitHub release verification

`resolve` checks one GitHub release and returns bytes. It never installs,
loads or runs them. This crate has no CLI, cache or registry lookup policy.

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

The [v1 contract](https://github.com/Jacoby6000/rusty-smithy-plugin-registry/tree/e80954ce8aa51b2dfc8636f82498badb5398a29c)
defines the schemas and semantic checks. `fixtures/` preserves its
`examples/package.json` and `examples/rusty-smithy.json` byte for byte.
