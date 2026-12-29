# Dependency locks and offline replay

Use `rusty-smithy-dependency-cache` to record which dependency bytes a
project expects and to reuse verified copies offline. Commit the reviewed
`rusty-smithy.lock` with the build config. Keep the cache, credentials
and execution approvals outside the checkout.

Add this crate as a path dependency. `Blob` and `Digest` are portable;
storage requires Linux with procfs, advisory locks and atomic rename.
Use trusted parent directories and temporary storage. The cache trusts
processes running as your user. It neither fetches dependencies nor
decides which publishers or executables to trust.

## Project lock

`Lock<T>` maps exact coordinates to provider-defined pins. Your resolver
must validate the coordinates, dependencies and evidence. For a GitHub
release, preserve the registry snapshot, repository and release IDs,
manifest source and digest, models, all executable targets, sizes, hashes,
protocol and ordered arguments. A digest from the project alone does not
authenticate a release.

Choose the operation that matches your intent:

- **Check only:** derive `expected` from the inputs and verified pins.
  `expected.require_locked(project)` fails on a missing or different lock
  without modifying it. `Lock::load(project)` alone only reads the lock.
- **Create or update:** `next.write(project, previous)` requires the
  previous lock to match, or the file to be absent for `None`. It locks
  the directory, syncs and atomically replaces the file. On conflict,
  reload and review the new state.
- **Accept an identical concurrent update:** use
  `next.write_or_require_locked(project, previous)`. A fresh read must
  match the intended bytes exactly. A conflicting result stays untouched.

Use `Lock::encode` rather than hand-editing. Canonical v1 JSON has sorted
object keys at every level, ordered arrays, two-space indentation and one
final LF. Pins must round-trip through JSON. The limit is 16 MiB.

## Recoverable config edits

Use `EditSnapshot::read` for a preview of ordered config files and the
lock beside the first one. After approval, `publish` rechecks the bytes
and metadata under directory locks. It preserves existing ownership,
mode and POSIX access ACLs. Each replacement is atomic; the pair relies
on a journal. Processes ignoring advisory locks can see an intermediate
state or interfere with recovery.

If an interrupted edit blocks a preview or lock read, keep the journal.
Call `EditSnapshot::recover` with the original paths in order, or use
the Linux CLI with the same `-c` inputs, for example:

```sh
rusty-smithy plugin -c smithy-build.json -c local.json recover-edit
```

Recovery verifies protected files before rolling back an uncommitted
edit or finishing committed cleanup. Review the resulting config and lock
together before retrying. An interruption before journal creation can
leave `.rusty-smithy-edit-*` temporary files but does not replace either
original.

## User cache

`Cache::new(root)` creates or checks a dedicated directory owned by you
with mode `0700`. Use `Cache::open` if a missing cache should fail.
`put_verified` stages a stream privately and publishes it by digest only
after the exact size and SHA-256 match.

Add `tempfile = "3"` to your dependencies for this Linux example. It pins
the three bytes `abc`, creates the lock and cache separately, then checks
both without a network client. In a real build, supply the size and digest
from verified release evidence, not from the stream you are checking.

```rust
use rusty_smithy_dependency_cache::{Blob, Cache, Lock};

fn main() -> std::io::Result<()> {
    let project = tempfile::tempdir()?;
    let user = tempfile::tempdir()?;
    let cache = Cache::new(user.path().join("objects"))?;
    let blob = Blob {
        sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
            .parse()
            .unwrap(),
        size: 3,
    };
    let expected = Lock {
        schema_version: 1,
        packages: [("example/models:v1".to_owned(), blob)].into(),
    };
    expected.write(project.path(), None)?;
    cache.put_verified(blob, &b"abc"[..])?;

    expected.require_locked(project.path())?;
    let snapshot = cache.open_verified(expected.packages["example/models:v1"])?;
    assert_eq!(std::io::read_to_string(snapshot)?, "abc");
    Ok(())
}
```

`open_verified` returns a rewound anonymous snapshot after rechecking the
bytes. A missing or corrupt object fails locally. Restore it with a fresh
stream through `put_verified`; do not weaken the pin.

For a path-based import use `materialize(blob, filename, false)` to keep
the original `.smithy`, `.json` or `.jar` name on a private `0400` copy.
Keep the returned guard alive while using `path()`. **Never run a cache
entry directly.** Only after independent execution approval, pass `true`
to create a `0500` copy on a filesystem that allows execution. Keep its
guard until the process finishes.

`prune(&keep)` removes unretained digests and abandoned downloads, not
existing snapshots or materialized copies. Retry `WouldBlock` after
readers and writers finish. Offline replay cannot discover new advisories
or withdrawals, and it does not restrict a plugin's network or file access.
