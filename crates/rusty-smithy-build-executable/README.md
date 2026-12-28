# Executable build providers

Register one provider per base plugin ID. The caller resolves the release
manifest, selects the host asset, verifies its bytes and obtains permission
to run it. Keep the executable and its path stable throughout the build.
Use `try_register_plugin` to reject conflicting registrations. The source
label identifies the release in diagnostics.

```rust
use rusty_smithy_build_executable::{ExecutableInput, ExecutablePlugin};

let provider = ExecutablePlugin::new(ExecutableInput {
    name: "report".into(),
    protocol: "smithy-run-v1".into(),
    args: vec!["--config".into(), "{settings}".into(), "{output}".into()],
    before: vec![],
    after: vec!["inventory::public".into()],
    executable: verified_path,
})?;
build.try_register_plugin("example/tools:v1", provider)?;
```

Configure `report::client` and `report::server` in `plugins` to run the
same executable twice. Each invocation gets its own effective settings,
working directory and artifact manifest. Ordering uses full plugin IDs.
`validate` never launches a provider. The built-in `run` plugin is unchanged.

## smithy-run-v1

- Stdin contains the validated projection's compact Smithy JSON AST after
  transforms, with the original numeric precision and no prelude shapes.
- Arguments are literal. Only whole `{settings}` and `{output}` arguments
  expand. Both are optional. Other braces are invalid. There is no shell,
  setup hook or command lookup on `PATH`. Windows requires a `.exe` file.
- `{settings}` names a private JSON file outside staging. Build configuration
  substitutions and projection overrides have already been applied.
  Treat settings and diagnostics as potentially sensitive.
- `{output}` names the fresh staging directory, also the working directory.
  Both substitutions are absolute paths.
- The host clears the environment and sets only `SMITHY_ROOT_DIR` (the build
  invocation directory), `SMITHY_PLUGIN_DIR` (staging), `SMITHY_PROJECTION_NAME`,
  `SMITHY_ARTIFACT_NAME` (the alias or base ID) and `SMITHY_INCLUDES_PRELUDE=false`.
- Stdout is discarded. The first 64 KiB of stderr become a build warning on
  success or accompany a nonzero exit. The provider has five minutes to exit
  and close stderr. On timeout the host terminates the child and, on Unix,
  signals its process group.

## Publication and trust

**Only run trusted providers.** They run with the caller's privileges and
can access files and the network directly. Staging is not a sandbox. Finish
all writes and join any subprocesses before exiting. Keep the staging and
destination trees free of concurrent writers.

Before creating output, the build rejects nonportable executable artifact
and projection directory names, including Windows device names and trailing
dots. Selected artifact siblings within a projection, and selected projection
siblings, conflict if their names match after ignoring ASCII case and trailing
dots, and either side runs an executable provider. Builds without an opt-in
provider keep their existing naming rules. Executable artifacts cannot use
`shared` in any ASCII case; that name is reserved for the shared manifest.

After a successful exit the adapter checks the entire staged tree and
destination paths, buffering up to 128 MiB across at most 16,384 entries.
Use UTF-8 names without control characters, Windows device names (including
`COM¹`–`COM³` and `LPT¹`–`LPT³`), trailing dots or spaces, or `\ / : * ? " < > |`.
At each level, staged names must differ after lowercasing. For projection,
artifact and staged names, an existing destination sibling that matches after
lowercasing and dropping trailing dots and spaces must have the exact same
spelling. Links, special files and file/directory conflicts fail the invocation.
Empty directories produce no artifacts.

Process and validation failures publish nothing through `FileManifest`.
Publication replaces regular files in path order. Each write uses a temporary
file and rename. A later filesystem error can leave earlier writes in place.
Files from previous builds are not pruned. The host attempts to remove the
temporary directory and settings on success and failure.

The [Unix integration tests](../integration-tests/tests/executable.rs) run a
[local Python fixture](../integration-tests/fixtures/executable/example-tools.py)
with `/usr/bin/python3`. The provider needs no Java, Cargo or Rust installation.
