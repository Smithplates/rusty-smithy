# Simulate a GitHub plugin install with a local catalog

Practice discovery, dependency edits and execution approval without
contacting GitHub. The catalog `fixture=example/catalog@main` and release
`example/tools:v1.0.0` are synthetic. The **generator is real**: you'll run
a staged Smithplates executable to produce a Python client that exposes
`ReadItem` but not `ReadSecret`.

To use your own registry, [install a reviewed GitHub plugin](plugin-install.md).
To generate the client and a SQLite repository directly from a Rust
checkout, [run the Catalog example](../crates/rusty-smithy-smithplates/README.md#run-the-example).

## Prepare a private cache

Use Linux x86-64 with glibc, procfs and a trusted build from the checkout
containing these docs. Put the [staged CLI](maintainers/releases.md#install-the-staged-linux-cli)
on `PATH`. Check its archive against the trusted `.sha256` file **before**
extracting it. A matching checksum detects changed bytes; it doesn't identify
the publisher.

If you have a preloaded cache, skip the setup block only if you also have
the fixture helper's JSON report for that cache and an independently trusted
copy of the matching Smithplates distribution. You'll need its
`rusty-smithy.json` manifest and the SHA-256 hashes of the manifest and assets.
Insert `--cache-dir /absolute/path/to/cache` immediately after `rusty-smithy`
in every command below.

Otherwise, put the prebuilt [fixture helper](../crates/rusty-smithy-cli/examples/staged-release-fixture/README.md)
on `PATH`. In a new shell, set `DIST` to the absolute path of your trusted
[Smithplates distribution](maintainers/releases.md#check-installed-plugins)
(`rust/target/dist`). The smoke test's staged files suffice for client
generation. Only the [optional template exercise](#edit-a-checked-template)
needs the [full distribution with source pages](maintainers/releases.md#run-the-full-installed-check).
Create a disposable cache outside the project:

```sh
XDG_CACHE_HOME=$(mktemp -d /var/tmp/smithy-example.XXXXXXXX) || exit 1
export XDG_CACHE_HOME
staged-release-fixture --cache-dir "$XDG_CACHE_HOME/rusty-smithy" online --dist "$DIST"
```

The helper's `online` mode serves local files without network requests.
Check its JSON report for `fixture=example/catalog@main`. Stay in this shell
so discovery, edits and builds use the same cache.

## Choose a provider

In a new project directory, save the [Catalog model](../crates/rusty-smithy-smithplates/examples/catalog/model.smithy)
as `model.smithy`. Save this as `smithy-build.json` beside it. The `public`
projection drops the operation and table tagged `internal`. In
`smithplates::python`, `smithplates` names the provider and `python` names
its output directory.

```json
{
  "version": "1.0",
  "sources": ["model.smithy"],
  "outputDirectory": "output",
  "github": {
    "repositories": [{"id": "fixture", "repository": "example/catalog", "ref": "main"}]
  },
  "projections": {
    "public": {
      "transforms": [{"name": "excludeShapesByTag", "args": {"tags": ["internal"]}}],
      "plugins": {
        "smithplates::python": {
          "python": {
            "http": {
              "client": {"httpLibrary": "httpx"},
              "outputs": [{"sourceOutputDir": "src", "testOutputDir": "tests"}]
            }
          }
        }
      }
    }
  }
}
```

From that directory, check which release supplies the provider:

```console
$ rusty-smithy plugin -c smithy-build.json --offline search smithplates --language python --platform x86_64-unknown-linux-gnu
```

```console
$ rusty-smithy plugin -c smithy-build.json --offline info example/tools
```

Look for `example/tools:v1.0.0`, `compatible CLI; supported platform` and
`Plugin: smithplates (smithy-run-v1)`. Check the authors, target, manifest
and asset hashes against your distribution. Stop if they differ or the
release is withdrawn. Discovery only reads metadata.

## Add an exact release

Check the registry ID, repository and ref against the fixture report, not
just the project's configuration. Authorize that registry for a preview:

```console
$ rusty-smithy plugin -c smithy-build.json --offline add example/tools:v1.0.0 --trust-registry fixture=example/catalog@main
```

The preview leaves the project untouched. On stderr, check the destination
`smithy-build.json`, registry commit, provider, five model files and host
executable, including sizes and SHA-256 hashes. If you accept the edit,
assign the 64 hexadecimal characters on stdout to the shell variable
`APPROVED_EDIT`. Repeat with that approval:

```console
$ rusty-smithy plugin -c smithy-build.json --offline add example/tools:v1.0.0 --trust-registry fixture=example/catalog@main --approve-edit "$APPROVED_EDIT"
```

Check for `example/tools:v1.0.0` in both `github.dependencies` and the
`packages` map in `rusty-smithy.lock`. Keep the two files together in
version control, not the cache or approvals. This edit doesn't authorize
the executable. For an interrupted edit, [recover the pair](github-releases.md#edit-github-dependencies)
before continuing.

## Verify and run

Verify the locked files, validate Catalog with the five imported models,
then request an execution digest. None of these commands runs the provider.

```console
$ rusty-smithy fetch --offline --locked --trust-registry fixture=example/catalog@main
```

```console
$ rusty-smithy validate --trust-registry fixture=example/catalog@main
```

```console
$ rusty-smithy plan --trust-registry fixture=example/catalog@main --projection public
```

**The next command runs code with your privileges.** `--offline` restricts
dependency resolution, not the provider's network or file access. Review
the model, `public` projection and Python settings yourself. Compare the
registry commit and executable hash on `plan`'s stderr with the edit you
approved. Only then set `APPROVED_PLAN` to the 64-character digest on
stdout. Never pipe `plan` into `build`; in CI supply approval from protected
configuration outside the checkout.

```console
$ rusty-smithy build --locked --offline --trust-registry fixture=example/catalog@main --projection public --approve-plan "$APPROVED_PLAN"
```

In `output/public/python/src/example/catalog/client/items_client.py`,
look for `async def read_item(`. Confirm there's no `internal_client.py`
in the same directory. Smithplates groups operations by tag, so `ReadSecret`
would appear there without the `public` filter.

You don't need Rust, Java or Python to regenerate the client with these
prebuilt tools. To run the client, install Python and its dependencies.
Offline checks reject known withdrawals but can't see new ones. See
[cache and withdrawal checks](github-releases.md).

## Edit a checked template

**Optional.** If you don't have the matching source archive, skip to
[Remove the dependency](#remove-the-dependency).

1. Verify the matching `smithplates-*-src.tar.gz` against its trusted
   `.sha256` file. Copy the archive's `generator/templates` directory to
   `pages` beside `model.smithy`, so `pages/py_models/structure.py` exists.
2. In `smithplates::python` → `python`, add `"enableExternalTemplates": true`
   and `"templateSourcesDirectory": "pages"` alongside `http`. These settings
   invalidate your old approval. Repeat the `plan` command, review the change
   and replace `APPROVED_PLAN` with the new digest.
3. Append `# Generated model: {{ class }}` on its own line in
   `pages/py_models/structure.py`. Review the file before repeating `build`:
   the plan covers the configured path, not the template or model contents.
4. Find `item.py` under `output/public/python/src` and check for
   `# Generated model: Item`. An unknown template field fails checking even
   in an unused branch. For authenticated or signed operations, keep the
   bundled HTTP sources unchanged.

## Remove the dependency

Removing the release also removes Catalog's trait imports. Keep a copy of
the working config and lock if you want to return to this example. Remove
the projection's `smithplates::python` entry, leaving `"plugins": {}`.
Preview by repository name, without a tag:

```console
$ rusty-smithy plugin -c smithy-build.json --offline remove example/tools --trust-registry fixture=example/catalog@main
```

Check that the preview removes only `example/tools:v1.0.0`. Replace
`APPROVED_EDIT` with this preview's digest, not the addition's digest:

```console
$ rusty-smithy plugin -c smithy-build.json --offline remove example/tools --trust-registry fixture=example/catalog@main --approve-edit "$APPROVED_EDIT"
```

Confirm the coordinate is absent from the configuration and the lock's
`packages` map is empty. Restore the pair or supply the trait models as
local imports before validating Catalog again.

If you created a disposable cache, inspect `echo "$XDG_CACHE_HOME"` and
remove only the temporary `smithy-example` directory you created. Exit the
shell to restore your normal cache settings.
