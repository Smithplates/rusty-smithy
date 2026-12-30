# rusty-smithy developer guides

## Build from the command line

1. [Install the CLI and build Weather](../README.md#install-from-source).
   Find the resolved target for `Forecast.city` in the JSON model.
2. [Build a different view of the model](build.md). Choose a projection
   and check the resulting files.
3. [Send the model to a subprocess](plugins.md#run-a-subprocess).
   Use a local command to produce an artifact.

Already have `smithy-build.json`? Start with [how paths and settings merge](build-config.md)
and [how to declare dependencies](dependencies.md). For a failing build,
[diagnose the first failing step](troubleshooting.md).

## Generate code

| What you have | What to do |
| --- | --- |
| A generator on `PATH` that accepts JSON | [Configure `run::`](plugins.md#run-a-subprocess) |
| A GitHub release you want to use on Linux | [Inspect, pin and approve the plugin](plugin-install.md) |
| Several installed generators for one model | [Combine providers under Smithplates](../examples/registered-providers/README.md) |
| A Java plugin or transform | [Load Java providers](plugins.md#use-java-providers) |
| A Rust build host | [Register a provider](providers.md) or [try the Catalog client and repository](../crates/rusty-smithy-smithplates/README.md#run-the-example) |

Want to practice release verification without a live registry?
[Run the local catalog walkthrough](github-plugins.md) with staged tools.

## Integrate with Rust

Start with [model assembly and validation](model.md) if your program needs
to inspect shapes. Use [the build library](embedded.md) for projections and
artifacts. See [model interchange](interchange.md) for working with the
result in code.

## Reference

[CLI flags](reference.md) · [Build settings and transforms](build-config.md) ·
[Release verification](github-releases.md) · [Smithy support and Java differences](semantics.md)

Changing rusty-smithy itself? [Find the test to run](../CONTRIBUTING.md)
or [locate the crate that owns the behavior](../DESIGN.md).
