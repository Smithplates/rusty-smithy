`idx.smithy` is a minimal test definition, not the protocol traits model.
With the pinned Java classpath from `../assembly/check.sh`, run `Interchange`
on `idx.smithy` paired separately with `explicit.smithy` and `shorthand.smithy`.
Both produce the checked-in `model.json`.

Java checks signed integer overflow during loading. Rust retains the digits
in the AST, then diagnoses overflow in assembly. Protocol range, continuity
and selector validation are separate (#37). Tests parse shorthand under
explicit 2.1 and bare 2, and reject it under 2.0 or an omitted version.
