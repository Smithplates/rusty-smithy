# Compare explicit and shorthand member indexes

Use the minimal `idx.smithy` definition here, not the protocol traits model.
Set `SMITHY_JAVA_CP` to the [pinned classpath](../assembly/README.md)
from `../assembly/check.sh`. Run `Interchange` here once per spelling:

```sh
out=$(mktemp -d)
java -cp "$SMITHY_JAVA_CP" ../assembly/Interchange.java "$out/explicit" idx.smithy explicit.smithy
java -cp "$SMITHY_JAVA_CP" ../assembly/Interchange.java "$out/shorthand" idx.smithy shorthand.smithy
cmp model.json "$out/explicit/model.json"
cmp model.json "$out/shorthand/model.json"
cargo test --locked -p integration-tests --test integration indexes::
```

Both `explicit.smithy` and `shorthand.smithy` should match `model.json`.
Rust accepts shorthand under explicit 2.1 and bare 2, but rejects it under
2.0 or an omitted version. Java checks signed integer overflow at load time.
Rust keeps the digits in the AST and reports overflow during assembly.
Check range, continuity and selectors separately in the
[protocol fixtures](../protocol-index/README.md) (#37).
