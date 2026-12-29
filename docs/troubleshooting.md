# Diagnose a failed build

Run from the same directory as the failing command. Drop `--quiet` so you
can see warnings. Exit status `2` means the CLI rejected the invocation:
check `rusty-smithy build --help`. Status `1` means the operation failed.

## Is the base model valid?

For [Weather](../README.md#build-your-first-model), run:

```sh
rusty-smithy validate -c smithy-build.json
```

For another project, repeat the original `-c` arguments in order and
include the same source arguments. `validate` checks the base model without
running providers. It can still need cached models and registry trust.

- **Missing source:** `sources` and `imports` resolve beside the config that
  declares them. A source on the command line resolves from the working directory.
- **Unknown shape:** check the namespace, `use` declarations and shared imports.
  An import in a projection can't fix a reference in the base model.
- **Validation event:** start at the reported shape or member and compare
  the [validation rules and Java differences](semantics.md#diagnostics).

## Validation passed. Why did the build fail?

A build can run code with your permissions. Only retry a project you trust.
For Weather, isolate one projection and one artifact in an unused directory:

```sh
rusty-smithy build --offline --projection source --plugin model -o inspect
cat inspect/source/model/model.json
```

This selects an output; imports, transforms and provider ordering can still
fail. In a project with GitHub dependencies, changing any of these flags
requires a [new plan review](github-releases.md#execution-approval).

| Symptom | What to check |
| --- | --- |
| Wrong output directory | Resolve `-o` or `outputDirectory` from the invocation directory. Look under `<output>/<projection>/<artifact>/`. |
| No matching plugin | `--plugin` takes the artifact name. For `run::client`, select `client`. Check the [merged plugin settings](build-config.md#plugin-precedence-and-selection). |
| Plugin skipped | Look for `ignoreMissingPlugins` or an invalid transformed model. A projection can write `build-info` even when other plugins can't run. |
| Old files after an error | A failed build can leave partial output. Compare with a fresh directory before using any files. |

Inspect `build-info/smithy-build-info.json` under the affected projection
when available. It can include expanded settings. Remove sensitive values
before sharing it.

## A dependency works locally but fails in CI

Check the [dependency declarations](dependencies.md) and the cache used by
the failing account. A successful catalog search only proves that the index
was available.

- **Lock mismatch:** compare the requested versions and registry choices
  with the committed lock. Restore the reviewed lock if it was reformatted.
  Use `fetch --update` only for an intentional change and review the diff.
- **Missing offline evidence:** in a trusted connected setup, use
  `fetch --locked` with the same registry trust options, cache and platform.
  A valid model cache can still lack the executable needed for a build.
- **Hash mismatch or withdrawal:** stop. Check the
  [release evidence and policy](github-releases.md) before selecting a replacement.
- **Execution plan changed:** compare the checkout, paths, environment,
  filters and lock. Review the next digest independently before approving it.
- **Maven resolution requested offline:** `build --offline` rejects nonempty
  `maven.dependencies` even with a warm cache. Remove those requests from
  all input configs and list local model JARs in `imports`. For Java
  providers, also pass a [trusted local `--classpath`](plugins.md#use-java-providers).
  The classpath alone doesn't import models.
