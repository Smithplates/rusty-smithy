# Generate a Python client with a prebuilt plugin

This walkthrough uses a **disposable, preloaded catalog** on Linux x86-64
with glibc. `example/tools:v1.0.0` is a test release. The package provides
the `smithplates` plugin and five Smithy model files. No live registration
or public release is assumed.

Start with a trusted [installed CLI](../CONTRIBUTING.md#install-the-staged-linux-cli)
on `PATH`. For this example you also need the prebuilt
[fixture](../crates/rusty-smithy-cli/examples/staged-release-fixture/README.md)
on `PATH` and the staged [Smithplates distribution](../CONTRIBUTING.md#check-installed-plugins).
In a new shell, set `DIST` to the absolute path of the distribution's
`rust/target/dist` directory. Create a private cache outside the checkout:

```sh
XDG_CACHE_HOME=$(mktemp -d /var/tmp/smithy-example.XXXXXXXX)
export XDG_CACHE_HOME
staged-release-fixture --cache-dir "$XDG_CACHE_HOME/rusty-smithy" online --dist "$DIST"
```

The fixture serves local files even in `online` mode. Keep using this shell
so the CLI reads the same cache. If you already have a preloaded cache,
skip setup and put `--cache-dir /absolute/path/to/cache` immediately after
`rusty-smithy` in each command. For a real catalog, substitute its trusted
identity and a reviewed coordinate. Omit `--offline` during discovery and
the first download.

## Choose a provider

Save the [Catalog model](../crates/rusty-smithy-smithplates/examples/catalog/model.smithy)
as `model.smithy` in a new directory. In that directory save this
`smithy-build.json`:

```json
{
  "version": "1.0",
  "sources": ["model.smithy"],
  "outputDirectory": "output",
  "github": {
    "repositories": [{"id": "fixture", "repository": "example/catalog", "ref": "db"}]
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

```console
$ rusty-smithy plugin -c smithy-build.json --offline search smithplates --language python --platform x86_64-unknown-linux-gnu
$ rusty-smithy plugin -c smithy-build.json --offline info example/tools
```

Check the publisher, version, target, hashes and advisories. The part before
`::` is the plugin ID in the release manifest. The part after it names the
output directory. This projection excludes the internal operation and table.

## Add an exact release

Trust a registry only after checking its repository and branch independently.
Preview the dependency and lock changes:

```console
$ rusty-smithy plugin -c smithy-build.json --offline add example/tools:v1.0.0 --trust-registry fixture=example/catalog@db
```

Review the destination, provider, model and executable hashes. Set
`APPROVED_EDIT` to the 64-character digest from the preview. Apply it:

```console
$ rusty-smithy plugin -c smithy-build.json --offline add example/tools:v1.0.0 --trust-registry fixture=example/catalog@db --approve-edit "$APPROVED_EDIT"
```

Check that `github.dependencies` now contains `example/tools:v1.0.0`.
Review and commit `smithy-build.json` and `rusty-smithy.lock` together.

## Verify and run

`fetch --locked` verifies the cached files against the lock. `validate`
checks the sources and automatically imported models. Neither command
starts a generator.

```console
$ rusty-smithy fetch --offline --locked --trust-registry fixture=example/catalog@db
$ rusty-smithy validate --trust-registry fixture=example/catalog@db
$ rusty-smithy plan --trust-registry fixture=example/catalog@db --projection public
```

Check the settings and `public` projection in `smithy-build.json`. Review
the provenance and executable hashes that `plan` prints to standard error.
Plugins run with your privileges. After approval, set `APPROVED_PLAN` to the
64-character digest on standard output. In CI keep the approved value in
protected configuration outside the checkout. Never pipe a plan directly
into a build.

```console
$ rusty-smithy build --locked --offline --trust-registry fixture=example/catalog@db --projection public --approve-plan "$APPROVED_PLAN"
```

Open `output/public/python/src/example/catalog/client/items_client.py`.
You can regenerate it with the same command without Rust, Java or Python
installed. Running the resulting client requires Python and its dependencies.
Offline builds cannot learn of new withdrawals. See
[cache and withdrawal checks](reference.md#github-release-consumer).

## Edit a checked template

Verify the matching Smithplates source archive and copy its
`generator/templates` directory to `pages` beside `model.smithy`.
Inside the `python` object, alongside `http`, set
`"enableExternalTemplates": true` and `"templateSourcesDirectory": "pages"`.
Run `plan` again, review it and replace `APPROVED_PLAN` with the new digest.
Review template contents and model edits separately. The plan records the
settings, including the path.

Append `# Generated model: {{ class }}` on its own line in
`pages/py_models/structure.py`. Rebuild and look for
`# Generated model: Item` in the generated `item.py`. An unknown field
fails template checking even in a branch that never renders.
Authenticated or signed operations require unmodified bundled HTTP sources.

## Remove the dependency

Delete `smithplates::python` and its settings from the projection, leaving
`"plugins": {}`. Preview the removal by repository name:

```console
$ rusty-smithy plugin -c smithy-build.json --offline remove example/tools --trust-registry fixture=example/catalog@db
```

Review the removal. Set `APPROVED_EDIT` to the **new** digest before applying:

```console
$ rusty-smithy plugin -c smithy-build.json --offline remove example/tools --trust-registry fixture=example/catalog@db --approve-edit "$APPROVED_EDIT"
```

The example model still uses Smithplates traits. Restore the dependency or
provide those models separately before validating it again.
If you created the disposable cache above, remove the temporary directory
printed by `echo "$XDG_CACHE_HOME"` after checking its path. Exit the shell
to restore your usual cache settings.
