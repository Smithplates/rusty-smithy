# Smithy 2.0 mixins

`Record` inherits `Base$id` through `Left` and `Right`, overrides its
documentation and applies `required` to the inherited `left` member.
`Base` shares `tags` but keeps its shape documentation local.

[Pinned Java](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a)
produces identical `expected/` files in either input order. It emits both
member changes as `apply` entries. For these 2.0 inputs, change only the
generated IDL version header from 2.1 to 2.0 before parsing. Compare effective
models: Rust retains mixin declarations but writes flattened consumers.

From this directory with JDK 25 and `root` set to the compiled Java checkout:

```sh
mkdir -p ../../../../target/tmp
scratch=$(mktemp -d "$PWD/../../../../target/tmp/mixins.XXXXXXXX")
java -Djava.io.tmpdir="$scratch" -cp "$root/classes:$root/smithy-model/src/main/resources" \
    ../assembly/Interchange.java "$scratch/output" base.smithy record.smithy
diff -r expected "$scratch/output"
```
