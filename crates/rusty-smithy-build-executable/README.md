# Executable build providers

Use `rusty-smithy-build-executable` when your Rust host already has a
verified generator on disk. It sends the projected Smithy model to a child
process and publishes the files the child writes. For the stock CLI, use
the [GitHub plugin workflow](../../docs/plugin-install.md) for a registered
release or the built-in [run plugin](../../docs/plugins.md#run-a-subprocess)
for an explicit command. They have different configuration and trust checks.

## Register a local executable

Add `rusty-smithy-build` and `rusty-smithy-build-executable` as path
dependencies. **Verify the release, host target, file digest and arguments
and obtain permission to run it first.** `ExecutablePlugin::new` checks the
invocation format and file type, not the publisher or bytes. Keep the file
and its path stable until the build finishes.

Try the [Unix test provider](../integration-tests/fixtures/executable/example-tools.py)
from a trusted checkout with `/usr/bin/python3`. In a local model project
without unresolved dependencies, add `"plugins": {"report::client": {}}`
to `smithy-build.json`. Pass the executable script's path to this function:

```rust
use rusty_smithy_build::{BuildConfig, SmithyBuild};
use rusty_smithy_build_executable::{ExecutableInput, ExecutablePlugin};
use std::path::{Path, PathBuf};

fn generate(verified_path: PathBuf) -> Result<(), String> {
    let mut build = SmithyBuild::new(BuildConfig::load(Path::new("smithy-build.json"))?);
    let provider = ExecutablePlugin::new(ExecutableInput {
        name: "report".into(),
        protocol: "smithy-run-v1".into(),
        args: vec!["implicit".into()],
        before: vec![],
        after: vec![],
        executable: verified_path,
    })?;
    build.try_register_plugin("local test fixture", provider)?;
    let result = build.build()?;
    println!("{:?}", result.artifacts["source"]["client"]);
    Ok(())
}
```

With the default output directory, open `build/smithy/source/client/a-valid.txt`.
It should contain your model as JSON. Register `report` once; a second
`report::server` entry invokes it again with separate settings, staging
and output. Use full IDs in `before` and `after`. Registration rejects
conflicts and identifies the provider by its source label. `validate` never
launches it. See the [alias and failure tests](../integration-tests/tests/executable.rs).

## smithy-run-v1

- Read the transformed, validated projection from stdin as compact Smithy
  JSON AST. Numbers retain their precision. Prelude shapes are absent.
- Arguments are literal, without a shell or `PATH` lookup. Windows requires
  a `.exe`. Only whole arguments expand: `{settings}` is a private JSON file
  with substitutions and projection overrides applied; `{output}` is the
  fresh working directory. Both paths are absolute and optional. Other
  braces and control characters are invalid.
- The host clears the environment and sets `SMITHY_ROOT_DIR` (invocation
  directory), `SMITHY_PLUGIN_DIR` (working directory), `SMITHY_PROJECTION_NAME`,
  `SMITHY_ARTIFACT_NAME` (alias or base ID) and `SMITHY_INCLUDES_PRELUDE=false`.
- Write files in the working directory. Stdout is discarded. The first
  64 KiB of stderr become a warning on success or accompany a failed exit.
  Keep secrets out of diagnostics. Finish all writes, join children and
  close stderr within five minutes. On timeout the host kills the child
  and, on Unix, signals its process group.

## Publication and trust

Staging is **not a sandbox**. The process has your file and network access.
Use trusted temporary storage and exclude concurrent writers from staging
and the destination. The host attempts cleanup even on failure.

Use portable UTF-8 names for projections, artifacts and files: no control
characters, `\ / : * ? " < > |`, Windows device names, trailing dots or
spaces. `shared` is reserved for the shared manifest. Avoid sibling names
that differ only in case or trailing dots or spaces, including existing
output. The build checks selected projection and artifact collisions before
writing when either side uses this adapter.

After a successful exit, the adapter checks the staged tree and destination
before publishing anything through `FileManifest`. It accepts at most
16,384 entries and 128 MiB of file data. Links, special files and path
conflicts fail the invocation. Empty directories produce no artifacts.
Each file replaces its destination by rename in path order. A later I/O
error can leave earlier writes in place. Old files are not pruned.
