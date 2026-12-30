# Registered release set fixture

Warm a disposable Linux CLI cache from a trusted local registry rehearsal.
The example answers GitHub requests from local files and calls the CLI's
release resolver. It never contacts GitHub, runs a provider, edits a project
lock or grants approval. The catalog `fixture=example/catalog@main` and its
Git revisions are synthetic.

## Inputs

Set `ROOT` to the rehearsal directory. Keep the registry-generated snapshot
and original publisher files together. For a repository named `Smithplates/Tools`:

```text
plugin_db/plugin_list_index.txt
plugin_db/search-index.json
plugin_db/packages/smithplates/tools.json
releases/Smithplates/Tools/rusty-smithy.json
releases/Smithplates/Tools/<each declared asset>
```

Include every listed repository with one release and an uploaded
`rusty-smithy.json` declaring version `0.1.0`. All packages accept `v0.1.0`.
Only `Smithplates/Smithplates` also accepts `rust-v0.1.0`. Package paths use lowercase;
release paths preserve the repository and asset spelling in the package JSON.
Use regular files and flat asset names. The fixture rejects symlinks in input
paths below `ROOT`. Keep the directory unchanged during resolution. Every
prerequisite must have its own entry in the snapshot at the exact tag.

## Rehearse the five Smithplates packages

Stage the publisher files under `ROOT/releases/Smithplates/<repo>/` for these pins:

```text
Smithplates/Smithplates:rust-v0.1.0
Smithplates/smithplates-capn-proto-core:v0.1.0
Smithplates/smithplates-capn-proto-rust:v0.1.0
Smithplates/smithplates-cli:v0.1.0
Smithplates/smithplates-cli-rust:v0.1.0
```

Check that any manifest requiring `Smithplates/Smithplates` specifies
`"tag": "rust-v0.1.0"`. Set `ROOT` to the absolute staging path and `CATALOG`
to a [registry checkout](https://github.com/Smithplates/rusty-smithy-plugin-registry)
with `--tag` support. Generate `plugin_db/` before warming the cache:

```sh
(cd "$CATALOG" && uv run --locked python -I -m registry_tools.rehearse \
  --tag Smithplates/Smithplates:rust-v0.1.0 "$ROOT")
```

The [six-package provider example](../../../../examples/registered-providers/README.md#prepare-a-disposable-cache)
includes the report plugin and uses `v0.1.0` throughout. Omit `--tag` for that rehearsal.

## Warm the cache

Use a Linux host with procfs and a matching target for each plugin. From the
workspace root, with `ROOT` set, create a private cache outside the consumer
checkout. Its path must have no `..` components.

```sh
CACHE=$(mktemp -d /var/tmp/registered-set.XXXXXXXX)
cargo build --locked -p rusty-smithy-cli --example registered-set-fixture
"${CARGO_TARGET_DIR:-target}/debug/examples/registered-set-fixture" \
  --cache-dir "$CACHE" --root "$ROOT"
```

The fixture checks the size and SHA-256 of every upload, including executables
for other targets, on every run. The resolver verifies the catalog and release
set and caches the catalog, manifests, models and host executables. The fixture
checks that the project lock can be encoded in memory. Use a fresh cache for
each rehearsal. A failed run can leave verified files in the cache.

## Use the report

On success stdout contains one JSON object. Review `advisories` when present:
each entry gives the repository, tag, status and registry advisory, including
deprecations. Withdrawn releases fail resolution. Review the `github` object
and copy it into the consumer's `smithy-build.json`. It lists every exact pin
in catalog order. Check `trust_registry` against `fixture=example/catalog@main`.
To create the project lock separately, run this from the consumer directory:

```sh
rusty-smithy --cache-dir "$CACHE" fetch --offline --trust-registry fixture=example/catalog@main
```

Keep using the same cache and offline resolution for the rehearsal.
[Review the execution plan](../../../../docs/github-plugins.md#verify-and-run)
before approving any executable. Verify publisher identity and origin
independently.

Run the focused tests from the workspace root:

```sh
cargo test --locked -p rusty-smithy-cli --example registered-set-fixture
```
