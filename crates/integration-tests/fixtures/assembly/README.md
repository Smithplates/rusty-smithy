# Smithy 2.0 assembly reference

`weather.smithy` and `types.smithy` cover all simple types, empty and populated
structures, imports, absolute and forward targets, prelude lookup and metadata.
`expected/` contains Java's native JSON AST and IDL. `rejected/` records the
metadata conflict and both value positions. Ordinary Rust tests use these
files offline. A partial Java model with errors is not a successful load.

Each `diagnostics/*.smithy` file assembles independently. Its matching `.txt`
records Java events in source order as `severity ID line:column`.

From this directory on Linux with JDK 25, Bash, curl and Cargo:

```sh
bash check.sh              # compare fixtures and run live exchanges
bash check.sh --regenerate # update fixtures first; review the diff
```

The script builds [pinned Java](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a).
To reuse that build, set `SMITHY_JAVA_CP` to the absolute classpath including
the model resources. Both original file orders run through Rust → Java →
Rust → Java and the reverse, separately for JSON AST and IDL. Each hop reads
the previous output. Compare every compact JSON AST to the reference, reparse
the IDL and require each writer's second output to match its first. Shape
order in IDL ignores case first, unlike JSON. `active` tests this difference.
The emoji and private-use keys distinguish UTF-16 from UTF-8 ordering.
Members are deliberately not alphabetical. The collision fixture checks Java can load both
Rust files when the namespace is `metadata`.

Pinned Java emits a 2.1 IDL header even for this 2.0 subset. Tests check
Java's 2.1 and Rust's default 2.0 headers and reload both outputs unchanged.
The [mixed-service fixture](../compatibility/README.md) also checks Rust's
opt-in 2.1 output.

## Shape IDs

`weather.smithy` shadows `String` for `Forecast$label`, but bare `String`
in metadata still names `smithy.api#String`. The same model includes an
import, an absolute root and an absolute member ID. Rust checks member
existence even when Java validates only the syntactic ID's root.

## Lexical cases

`lexical.smithy` adapts the comma-only line from
[optional-commas](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/test/resources/software/amazon/smithy/model/loader/valid/optional-commas.smithy)
to a metadata-only 2.0 document. Compare `lexical.json` with both LF and
CRLF inputs. The final text-block line sets the six-space common indent.

`incomplete-decimal.smithy` changes only the version in
[decimal-with-no-digit-after-metadata](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/test/resources/software/amazon/smithy/model/loader/invalid/numbers/decimal-with-no-digit-after-metadata.smithy)
from 2.1 to 2.0. Java reports `1.` at 4:16. Rust tokenizes `1` and points
at the unexpected dot at 4:17, keeping punctuation separate for member indexes.
