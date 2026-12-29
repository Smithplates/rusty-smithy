# Reproduce the Smithy 2.0 assembly reference

On Linux with JDK 25, Bash, curl and Cargo, run the comparison here:

```sh
bash check.sh
```

The script downloads and builds [pinned Java](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a)
in a temporary directory. To reuse a build, set `root` to the compiled
checkout's absolute path and export `SMITHY_JAVA_CP` before running the script:

```sh
export SMITHY_JAVA_CP="$root/classes:$root/smithy-model/src/main/resources"
```

With precompiled classes, set [SMITHY_LOADER](../compatibility/README.md#pinned-java-loader-fixtures)
to include upstream loader tests. Only run `bash check.sh --regenerate` to
overwrite references, including `../compatibility/model.json`. Review the diff.

## Verify the exchanges

1. Assemble `weather.smithy` and `types.smithy` in both orders. They cover
   every simple type, empty and populated structures, imports, absolute and
   forward targets, prelude lookup and metadata.
2. For JSON AST and IDL separately, feed each output into the next reader:
   Rust → Java → Rust → Java, then repeat starting with Java. Compare every
   compact JSON AST with `expected/`. Reparse IDL unchanged: Java emits 2.1
   even for this subset; Rust defaults to 2.0. The [mixed-service fixture](../compatibility/README.md)
   also checks opt-in Rust 2.1 output.
3. Require each writer's second output to match its first. Unlike JSON, IDL
   sorts shapes case-insensitively first (`active`). Emoji and private-use
   keys distinguish UTF-16 from UTF-8 order. Members stay in nonalphabetical
   order. In the `metadata` namespace collision case, Java must load both Rust files.

Offline Rust tests use Java's native JSON AST and IDL in `expected/` and the
metadata conflict with both value positions in `rejected/`. A partial Java
model with errors fails the check. Assemble each `diagnostics/*.smithy` alone
and compare its `.txt` events in source order: `severity ID line:column`.

## Shape IDs

Check the import, absolute root and absolute member ID in `weather.smithy`.
`Forecast$label` uses the local `String`; bare `String` in metadata still
names `smithy.api#String`. Rust checks that the member exists even when
Java validates only the syntactic ID's root.

## Lexical cases

`lexical.smithy` adapts the comma-only line from
[optional-commas](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/test/resources/software/amazon/smithy/model/loader/valid/optional-commas.smithy)
to a metadata-only 2.0 document. Compare `lexical.json` with both LF and
CRLF inputs. The final text-block line sets the six-space common indent.

`incomplete-decimal.smithy` changes only the version in
[decimal-with-no-digit-after-metadata](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/test/resources/software/amazon/smithy/model/loader/invalid/numbers/decimal-with-no-digit-after-metadata.smithy)
from 2.1 to 2.0. Java reports `1.` at 4:16. Rust tokenizes `1` and points
at the unexpected dot at 4:17, keeping punctuation separate for member indexes.
