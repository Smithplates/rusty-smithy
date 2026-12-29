# Install and run a reviewed GitHub plugin

Add an exact release to a Linux project, review the files it will run and
build one artifact. Installation pins the release in the project and
caches its files for your user. It doesn't put a program on `PATH`.

You need a [trusted CLI](../README.md#install-from-source), Linux with
procfs, network access, a [private cache](github-releases.md#user-cache)
outside the checkout and a registry that lists a suitable release.
No particular registry or release is guaranteed to be available.
To practice without GitHub, [simulate an install locally](github-plugins.md).
To generate Python and SQLite code without a registry, [run the Rust
Catalog example](../crates/rusty-smithy-smithplates/README.md#run-the-example).

Start in a trusted project with one regular `smithy-build.json`, a valid
local model and no Maven dependencies. These commands use one registry
and the `source` projection. For layered configs, multiple registries or
interrupted edits, see [GitHub release verification](github-releases.md).

## Browse GitHub plugins

Check your project's [GitHub settings](dependencies.md#github) before
contacting a registry. Set `QUERY` to a search term and `TARGET` to the
CLI's Linux target triple, such as `x86_64-unknown-linux-gnu`.

```console,ignore
$ rusty-smithy plugin -c smithy-build.json search "$QUERY" --platform "$TARGET"
```

Set `REPO` to the `OWNER/REPO` of a candidate. Keep `-c` before the verb:
without it, discovery uses the implicit catalog even inside a project.

```console,ignore
$ rusty-smithy plugin -c smithy-build.json info "$REPO" --platform "$TARGET"
```

Check the publisher, registry commit, advisories, prerequisites, provider
IDs, manifest and asset hashes. Choose an active tag compatible with your
CLI. **Every provider in the release must support your target**, even if
you select just one. A search hit alone doesn't establish that. Discovery
reads metadata, not executable payloads, and grants no permission to run.

Use JSON to see the arguments and ordering constraints omitted from the
text report:

```console,ignore
$ rusty-smithy plugin -c smithy-build.json info "$REPO" --platform "$TARGET" --json
```

In `releases`, find the entry whose `release.tag` matches your chosen tag.
For each provider in `release.manifest.plugins`, check `name`, `protocol`,
the executable in `targets` for your platform and the ordered `args`.
Review any `before` and `after` lists. They set the order relative to
other configured plugins by full ID. Repeat for each prerequisite release.

## Add an exact release

Verify the [registry identity and ref](github-releases.md#github-catalogs)
independently of the project and lockfile. Set `REGISTRY` to
`ID=OWNER/REPO@REF` for the explicit registry you trust, or to `default`
only if you trust the implicit catalog and the project uses it.
`--trust-registry` doesn't approve an edit or a build.

Save the current config and any existing lock before editing. If the
project already declares GitHub dependencies, start with a matching
`rusty-smithy.lock`. If those dependencies have no lock yet,
run `rusty-smithy fetch --trust-registry "$REGISTRY"` and review the new
lock. If your chosen release is already declared, skip the edit and
[configure the provider](#configure-the-provider).

Set `TAG` to the exact tag from `info`. Add any prerequisites separately,
in dependency order, repeating this preview and approval for each release
with its own `REPO` and `TAG`.

```console,ignore
$ rusty-smithy plugin -c smithy-build.json add "$REPO:$TAG" --trust-registry "$REGISTRY"
```

The preview can download files to the cache but leaves the project
unchanged. On stderr, check the destination, added and retained releases,
registry commits, provider names, sizes and hashes. If you accept the
change, set `APPROVED_EDIT` to the 64 hex digits on stdout. Repeat the
same command with that approval:

```console,ignore
$ rusty-smithy plugin -c smithy-build.json add "$REPO:$TAG" --trust-registry "$REGISTRY" --approve-edit "$APPROVED_EDIT"
```

Check for the coordinate in both `github.dependencies` and the lock's
`packages` map. Keep the config and lock together in version control,
not the cache or approvals. **The edit doesn't authorize execution.**

## Configure the provider

Add the provider to the top-level `plugins` object in `smithy-build.json`.
Use its advertised ID, not the repository name. For example, if the ID is
`report` and it accepts a `service` setting, the entry could be
`"report::client": {"service": "example#Api"}`. Substitute your provider,
settings and model ID. Keep `client` as the unique artifact name here.

Use a fresh output directory to rule out stale files. If you override the
path, use the same `-o` on `plan` and `build`. Verify the lock online,
validate the base model with the imported models and request a plan for
just that artifact:

```console,ignore
$ rusty-smithy fetch --locked --trust-registry "$REGISTRY"
$ rusty-smithy validate --trust-registry "$REGISTRY"
$ rusty-smithy plan --trust-registry "$REGISTRY" --projection source --plugin client
```

None of these [commands](reference.md#commands) runs a provider. `plan`
checks cached evidence and executables, not whether the filter matches.
Compare its registry commits and host executable hashes on stderr against
the releases you reviewed.

## Run a reviewed GitHub plugin

**The build runs code with your permissions.** Review the provider code,
expanded settings, model and templates separately. The plan doesn't pin
local file contents. Only after review, set `APPROVED_PLAN` to the 64 hex
digits on `plan`'s stdout. Never feed a fresh digest directly into `build`.
In CI supply trust decisions and [execution approval](github-releases.md#execution-approval)
from outside the checkout.

Run from the same directory with the same CLI, target, config, inputs,
output and filters:

```console,ignore
$ rusty-smithy build --locked --offline --trust-registry "$REGISTRY" --projection source --plugin client --approve-plan "$APPROVED_PLAN"
```

`--offline` checks known withdrawals but can't discover new ones. It
doesn't restrict the provider's network or file access. If the plan
changes, review it again rather than reusing the old approval.

Check the provider's expected files and contents under
`build/smithy/source/client/` with the default output directory. For
missing files, check
[plugin selection](build-config.md#plugin-precedence-and-selection) and
[output layout](build-config.md#output-layout).

## Add, upgrade or remove a GitHub dependency

For an upgrade, repeat [the add workflow](#add-an-exact-release) with
the new exact tag and `--replace` on both commands. To remove a release,
clear references to its providers first, then replace `add "$REPO:$TAG"`
with `remove "$REPO"` on both commands. Review each preview, use a new
edit approval and check the config and lock together. Review the next
execution plan separately. For a pending journal, [recover the edit](github-releases.md#edit-github-dependencies)
before changing either file.
