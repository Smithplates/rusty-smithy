# Resource bindings and target elision

Smithy 2.0, [Java 4a9450b](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model).
With compiled classes and model resources on `CP`, run here:

```sh
java -cp "$CP" ../assembly/Interchange.java first api.smithy data.smithy
java -cp "$CP" ../assembly/Interchange.java second data.smithy api.smithy
diff -ru first second
diff -ru expected first
java -cp "$CP" ../assembly/Interchange.java third composition.smithy
diff -ru composed third
```

Both orders produced identical JSON and IDL. Offline tests compare the
complete JSON and reload explicit Java IDL with its 2.1 header adapted to
2.0. `for` is syntax only. `ItemId` resolves in the resource's namespace;
the consuming file imports only `Item`. The Java advisory about missing
`@references` on `Key` is outside this comparison.

`composition.smithy` combines resource traits, a resource-bound structure
mixin and two agreeing parents on inline input. Java retains mixin references
and emits member overrides as `apply` entries. Compare effective models after
expansion, including `count = 2` on input and `count = null` on output.
The live check regenerates `composed/` and sends Rust IDL with `with` and
member `apply` statements to Java.

Additional probes used `$version: "2.0"` and `namespace example.weather`
on separate lines. `R` below is `resource R {identifiers: {id: String}}`.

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
allows `ForResource` on all aggregates. Java also accepted union, list
and map probes using matching identifiers. The [elision prose](https://smithy.io/2.0/spec/idl.html#target-elision)
describes identifiers; follow `ApplyResourceBasedTargets` for properties
and cross-namespace private access. Unlike its property overwrite, compare
absolute targets before selecting one. Equal candidates do not conflict,
but an identifier and property still cannot share a name.

With `@mixin structure A {id: String}` and `@mixin structure B {id: Integer}`
on lines 3 and 4, `structure S with [A B] {$id}` produces `Model` at 5:25.
With `B` and `R` instead, `structure S for R with [B] {$id}` produces `Model`
at 5:29. Rust highlights `$id` and links the conflicting parent. Java rejects
identifiers directly on a resource mixin; inherit resource traits only.

If `R` instead targets `Unknown` and `S` uses `[A]`, Java reports the unresolved
ID and a mixin conflict. Rust reports the unresolved target and compares only
resolved candidates.
