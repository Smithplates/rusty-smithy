# Verify fixtures

After the [focused tests](../../CONTRIBUTING.md#start-with-a-focused-test),
run the relevant comparison from the workspace root.

## Live Java comparison

The [IDL specification](https://smithy.io/2.0/spec/idl.html) defines the
rule. Java is a behavioral reference. Record the [Smithy version](../semantics.md#versions-and-controls),
Java revision, input order, observed result and reason for any Rust difference.

On Linux with Bash, curl, tar, Cargo and JDK 25:

```sh
bash crates/integration-tests/fixtures/assembly/check.sh
```

The [runner](../../crates/integration-tests/fixtures/assembly/check.sh)
downloads and compiles the pinned Java sources. Expect no diff in files or
diagnostics and passing version, interchange and loader tests. To reuse a build, set
[`SMITHY_JAVA_CP`](../../crates/integration-tests/fixtures/assembly/README.md)
and [`SMITHY_LOADER`](../../crates/integration-tests/fixtures/compatibility/README.md#pinned-java-loader-fixtures);
without the latter, a precompiled run skips upstream loader cases.

Add `--regenerate` only to replace checked-in results, including the
mixed-version `model.json`. Review the diff before accepting it.

## Smithplates fixtures

Use trusted templates and a Smithplates checkout at the shared
[`smithplates` and `smithplates-traits` pin](../../crates/rusty-smithy-smithplates/Cargo.toml).
Follow the [upstream parity guide](https://github.com/Jacoby6000/Smithplates/blob/f72a554fa5ed57ab21ae1e649582dbcdb310b97a/docs/contributing/rust-parity.md)
to assemble 58 projections under `rust/target/fixtures` and compare 1,083
tracked files against Scala v0.12.1 with the reviewed exceptions.
The original 55 fixtures cover 1,050 files and one path collision.
`java/sql-entities`, `python/sql-migration-engine` and `python/sql-uuid`
add 33 files.

Set `SP` to the absolute checkout path. These checks execute generated
Python clients in a `uv` environment:

```sh
SP=/path/to/Smithplates
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
host=$(rustc -vV | awk '$1 == "host:" {print $2}')
cargo build --release --locked --target "$host" -p rusty-smithy-smithplates --example catalog
cargo build --release --locked --manifest-path "$SP/rust/Cargo.toml" \
  --target "$host" --target-dir "$SP/rust/target" --bin smithplates
generator="$SP/rust/target/$host/release/smithplates"
uv sync --locked --project "$SP/language-test-harnesses/python"
check_fixtures() {
  "$SP/language-test-harnesses/python/.venv/bin/python" -B \
    benchmark/smithplates_fixtures.py --host "$CARGO_TARGET_DIR/$host/release/examples/catalog" \
    --smithplates "$generator" --checkout "$SP" --check-queries "$@"
}
check_fixtures
check_fixtures --template-sources "$SP/rust/generator/templates"
```

The [checker](../../benchmark/smithplates_fixtures.py) compares both pins
with the fixture revision and runs generators with an empty `PATH`.
Preassembled replay covers all 58 projections, including models rejected
as IDL. For both the linked and stdin hosts, expect:

- **32 matches** with empty stdout and only the expected warnings.
- **25 validation failures** without output. Check diagnostic counts and
  targets, including [302 responses](../semantics.md#http-response-codes)
  on `GetAssetContent` and `GetProjectAssetContent`.
- **One path collision** without output.

The second run compares runtime files and diagnostics for Python, TypeScript
and Rust. A temporary template edit must appear in a public client and fail
without output for an authenticated client. Java JPA stays bundled:
it rejects `templateSourcesDirectory`.

`--check-queries` runs [timestamp probes](https://github.com/Jacoby6000/Smithplates/blob/f72a554fa5ed57ab21ae1e649582dbcdb310b97a/rust/generator/tests/query_timestamps.py)
on sync and async HTTPX and HTTPX2 clients. Mock requests check ordering,
member overrides, target formats and defaults. To skip client execution,
omit `uv sync`, use `python3` (3.11+) and drop `--check-queries`.

For validated counterparts, run `scripts/rust-java/smoke.py --variants`
in Smithplates with Smithy CLI 1.71.0 and `SMITHPLATES_BIN` set to the
same generator. Require exit 0 and `25 PASS`; failed API checks can leave
files behind. Set `REPORT` to the printed directory and run
`check_fixtures --java-variants "$REPORT"` here. The originals must still fail.

### Compare a registered generator

On x86-64 GNU/Linux, prepare a [disposable catalog](../../crates/rusty-smithy-cli/examples/staged-release-fixture/README.md)
for `example/tools:v1.0.0`. Set `CACHE` to its cache, `CLI` to the
[extracted CLI](releases.md#install-the-staged-linux-cli) and `generator`
to the **same staged executable** used to populate the cache. A separate
build can have a different hash. Run:

```sh
check_fixtures --registered "$CLI" "$CACHE"
```

The [registered check](../../benchmark/registered.py) creates a lock with
`fetch --offline`, verifies model and executable hashes and checks `plan`
for the `generated` alias. It passes the digest to
`build --locked --offline --approve-plan` and checks registration notices
before generator warnings. Use automatic approval only for this trusted
disposable fixture.

## HTTP request payloads

Check [requests](../../crates/integration-tests/tests/integration/http_method.rs),
[responses](../../crates/integration-tests/tests/integration/http_response.rs)
and projected models:

```sh
cargo test --locked -p integration-tests --test integration http_
cargo test --locked -p rusty-smithy-build http
```

For the [historical WebSocket comparison](../../crates/integration-tests/fixtures/http-method/README.md#smithplates-websockets),
use Smithplates `b57f0857`, **not** the current provider pin. Copy
`smithy/smithy-files.smithy` from each of `templates/python/tests/http-fastapi-websocket-api`
and `templates/typescript/tests/http-fetch-websocket-api`. Validate separately
with `rust/traits/models` from that checkout as an import.

1. Expect four invalid operation targets per file before payload checks.
2. In the copies only, replace `input: ClientMessage` with
   `input := { @httpPayload message: ClientMessage }` and each
   `output: ServerMessage` with `output := { @httpPayload message: ServerMessage }`.
   Expect [payload events](../semantics.md#http-request-payloads) on
   `ChatStream` and `SendRoomMessage`.
3. Suppress `HttpMethodSemantics.UnexpectedPayload` on those two operations.
   Both models should pass.
