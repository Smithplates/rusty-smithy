# Check resource bindings and target elision

Run the Smithy 2.0 probes here with compiled [Java 4a9450b](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model)
classes and model resources on `CP`. Use fresh paths `first`, `second` and `third`:

```sh
java -cp "$CP" ../assembly/Interchange.java first api.smithy data.smithy
java -cp "$CP" ../assembly/Interchange.java second data.smithy api.smithy
diff -ru first second
diff -ru expected first
java -cp "$CP" ../assembly/Interchange.java third composition.smithy
diff -ru composed third
```

Both orders produced identical JSON and IDL. Expect silent diffs. Offline
tests compare the full JSON and reload Java's explicit 2.1 IDL. `for` is
syntax only: the consumer imports `Item`, but `ItemId` resolves in the
resource's namespace. Ignore Java's missing `@references` advisory on `Key`.

For `composition.smithy`, compare expanded models. The inline input combines
resource traits, a resource-bound structure mixin and two agreeing parents.
Check `count = 2` on input and `count = null` on output. Java retains mixin
references and writes member overrides as `apply` entries. The [live check](../assembly/check.sh)
recreates `composed/` in temporary storage and sends Rust IDL with `with`
and member `apply` statements to Java.

## Probe binding errors

Put `$version: "2.0"` and `namespace example.weather` on separate lines.
Where a case starts with `R`, declare `resource R {identifiers: {id: String}}`.

| Body | Java | Rust |
| --- | --- | --- |
| `structure S for Missing {}` or `structure S for String {}` | Accepted | Validate the binding even without elisions. |
| `structure S for Missing {$id}` | `Model` at 3:26 | Unknown target at `Missing`. |
| `structure S {$id}` | `Model` at 3:14 | Missing target at `$id`. |
| `R` then `structure S for R {$Id}` | `Model` at 4:20 | Missing target at `$Id`. |
| `R` then `structure S for R {id: Integer}` | Accepted | Keep `Integer`. |
| Add `properties: {id: Integer}` to `R`, then `structure S for R {$id}` | `ResourceIdentifier` and unused property at 3:1 | Also report conflicting targets at `$id`. |
| `R` then `operation O {input :=for R {$id } }` or `operation O {input := @sensitive()for R {$id } }` | Accepted | `ForResource` requires a space or tab immediately before `for`. |
| `R` then `structure S for R {x: String$id}` | Unresolved target `smithy.api#String$id` | Reject the member-qualified target. |
| `R` then `structure S for R {@required$id}` | Expected member name | Reject: `$id` is part of the trait ID. |

Both accept `x: String $id` and `@required()$id` as members in `S for R`.

The [IDL grammar](https://smithy.io/2.0/spec/idl.html#smithy-idl-abnf)
allows `ForResource` on every aggregate. Java accepted unions, lists and
maps with matching identifiers. The [elision prose](https://smithy.io/2.0/spec/idl.html#target-elision)
covers identifiers. For properties and cross-namespace private access,
compare with `ApplyResourceBasedTargets`. Rust compares absolute targets
instead of letting a property overwrite an identifier. Equal targets agree,
but an identifier and a property still cannot share a name.

## Compare competing parents

Put `@mixin structure A {id: String}` and `@mixin structure B {id: Integer}`
on lines 3 and 4. Java reports `Model` at 5:25 for `structure S with [A B] {$id}`.
Replace those parents with `B` and `R`: `structure S for R with [B] {$id}`
gives `Model` at 5:29. Rust highlights `$id` and links the conflicting parent.
Java rejects identifiers directly on a resource mixin; inherit only resource traits.

Finally, pair `A` with `R`. Set the identifier target in `R` to `Unknown`
and use `[A]` on `S`. Java reports the unresolved ID and a mixin conflict.
Rust reports the unresolved target and compares only resolved candidates.
