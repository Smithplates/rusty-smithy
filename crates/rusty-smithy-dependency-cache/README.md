# Dependency locks and offline replay

Commit `rusty-smithy.lock` with the project. Keep the cache in a dedicated
user directory outside the checkout. The filesystem backend requires Linux,
procfs, local advisory file locks and atomic rename. Use trusted parent
directories and a trusted temporary directory. Other processes running as
the same user can change files; this library provides no sandbox.

## Project lock

`Lock<T>` stores exact coordinates and provider-defined pins. The provider
validates coordinates, relationships and release evidence. Include the
registry snapshot, repository and release IDs, manifest source and digest,
model assets, all plugin targets, sizes, hashes, protocol and ordered arguments.
Keep credentials and execution consent out of the lock.

- `Lock::load(project)` reads canonical v1 JSON, up to 16 MiB. Keys sort
  recursively, arrays keep their order, indentation is two spaces and the
  file ends in one LF. Pins must round-trip through JSON.
- `expected.require_locked(project)` compares the exact expected bytes and
  never writes. A missing or stale lock fails. Derive expectations from
  project inputs and validated pins before using cached bytes.
- `next.write(project, previous)` locks the project directory, compares the
  previous lock (`None` requires absence), then syncs and atomically replaces
  the file. On conflict, reload and reconsider the update.
- `next.write_or_require_locked(project, previous)` also accepts a concurrent
  writer's result if a fresh read matches the exact expected canonical bytes.
  A different result fails and stays in place.

## Recoverable config edits

`EditSnapshot::read` takes a read-only snapshot of the ordered config inputs and
the lock beside the first config. Publication takes advisory directory locks in
filesystem identity order and rechecks the bytes and file metadata. It stages
the replacement config and lock in their own directories, preserving ownership,
mode bits and POSIX access ACLs where a file already exists. Each replacement
is atomic; a durable journal coordinates rollback and cleanup across the pair.

Normal lock operations and edit previews refuse a pending journal. Run `plugin
recover-edit` with the original ordered `-c` inputs to restore an interrupted
edit or finish cleaning up a committed pair. Recovery checks the project lock,
stages and any config still protected by the edit marker. It preserves later
edits made in a separate config directory before marker creation or after
marker removal. Processes that ignore advisory locks may observe an
intermediate pair or interfere with publication or recovery. An interruption
before the journal is installed leaves the original pair unchanged but may
leave unreferenced `.rusty-smithy-edit-*` temporary files.

## User cache

`Cache::new(root)` requires a 0700 directory owned by the caller.
`put_verified` streams supplied bytes into a private staging file. Only
complete, size- and SHA-256-verified objects become visible under their
digest. An interrupted write leaves the previous object intact. Supply a
fresh verified stream to replace corrupt bytes.

Offline replay uses only the lock and cache. No resolver or network client
is involved. For example, with a single blob per package:

```rust
use rusty_smithy_dependency_cache::{Blob, Cache, Lock};

# fn main() -> std::io::Result<()> {
let project = tempfile::tempdir()?;
let user = tempfile::tempdir()?;
let cache = Cache::new(user.path().join("objects"))?;
let blob = Blob {
    sha256: "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        .parse().unwrap(),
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
# Ok(())
# }
```

`open_verified` rechecks every byte into an anonymous snapshot. For path-based
imports, use `materialize(blob, filename, false)` to preserve `.jar`, `.smithy`
or `.json`. For a separately authorized executable, pass `true`. Use the
guard's `path()` and retain the guard until the import or process finishes.
The private copy is read-only (0400) or executable (0500). Execution needs
an executable temporary filesystem. Never run a cache entry directly.

`prune(&keep)` retains the supplied digests. It returns `WouldBlock` during
active reads and downloads. Retry later to remove unretained objects and
abandoned staging files. Existing snapshots and materialized copies survive.

Offline replay cannot discover new withdrawals or advisories. External
processes retain the caller's privileges and network access. The caller
handles refresh, network policy, trust decisions and execution consent.
