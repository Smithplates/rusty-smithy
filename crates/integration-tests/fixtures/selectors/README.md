# Trait selectors (Smithy 2.0)

Use these fixtures to check which shapes a trait selector admits. Compare the
[Smithy selector rules](https://smithy.io/2.0/spec/selectors.html) with
[Java `4a9450b`](https://github.com/smithy-lang/smithy/tree/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model).
All Java observations below use that revision. A rejection concerns the marked
target unless the case names a definition or model error.

| Task | Checks |
| --- | --- |
| Reproduce a result | [Run the probes](#run-the-probes) · [Interpret missing references](#missing-references) |
| Check parsing | [Function syntax](#function-property-syntax) · [Quoted names](#quoted-property-names) · [Numeric spelling](#numeric-spelling) |
| Trace a path | [Shape kinds and edges](#shape-kinds-and-edges) · [Visit order](#visit-order) · [Mixins](#mixins) · [Collection slots](#collection-slots) |
| Inspect a trait | [Synthetic enums](#synthetic-enums) · [Error attributes](#error-attributes) · [Keys and member IDs](#keys-and-member-ids) |
| Compare values | [First projected value](#first-projected-value) · [Scoped assertions](#scoped-assertions) · [Comparison bounds](#comparison-bounds) |
| Check conditional paths | [Error choices](#error-choices) · [Roots and recursion](#roots-and-recursion) · [Converging paths](#converging-paths) |
| Trace a capture | [Variables](#variables) · [Missing errors](#capturing-missing-errors) · [Writes and replay](#writes-and-replay) |
| Compare historical runs | [Projection indexing](#projection-indexing) · [Repeated captures](#repeated-captures) |

## Run the probes

From the repository root, run the [named Rust probes](../../tests/integration/selectors.rs):

```sh
cargo test -p integration-tests --test integration selectors::
```

To isolate a group, append its name to `selectors::`. For example, use
`selectors::selector_sees_merged_bound_member` for both file orders,
`selectors::incomplete_relationship_preserves_independent_errors` for
missing references or `selectors::streamed_error_effects` for capture writes.

For Java, put the pinned revision's compiled classes and model resources on
`CP`. Run from this directory with fresh output paths `valid`, `bound` and
`reverse`. The [driver](../assembly/Interchange.java) creates files without
overwriting them. Expect silent `cmp` checks and a failure on the last command.

```sh
java -cp "$CP" ../assembly/Interchange.java valid valid.smithy
cmp valid/model.json model.json
java -cp "$CP" ../assembly/Interchange.java bound bound.smithy restated.smithy
java -cp "$CP" ../assembly/Interchange.java reverse restated.smithy bound.smithy
cmp bound/model.json bound.json
cmp reverse/model.json bound.json
java -cp "$CP" ../assembly/Interchange.java invalid invalid.smithy
```

- **Input edge:** Java accepts `valid.smithy` and generates `model.json`.
  Switching the edge from input to output removes the member from the result.
  In `invalid.smithy`, expect one Java `TraitTarget` at `invalid.smithy:12:18`
  for `example.selectors#key` on `example.selectors#Reply$name`. Rust highlights
  the full `@key` span.
- **Bound member:** Both orders of `bound.smithy` and `restated.smithy` produce
  `bound.json`. The resource and mixin agree on the target of `$id`; the
  explicit declaration adds `@required`. Java writes the merged applications
  as an `apply` on `Request$id`. Rust compares expanded models.

## Function property syntax

The implemented subset covers generated prelude constraints, shape categories,
all selector functions, forward and reverse neighbors, `~>`, and basic `id`,
`service` and `trait` paths with `(keys)`, `(values)`, `(first)` and `(length)`.

- **Whitespace:** The [grammar](https://smithy.io/2.0/spec/selectors.html#grammar)
  allows spaces between tokens. `SelectorFunctionProperty` consists of `(`,
  an identifier and `)`. Rust accepts `( first )` but rejects `(fir st)`.
  Java rejects both and disallows whitespace after `:` before a selector
  function name.
- **Unknown functions:** Unknown selector functions return no shapes as
  specified. Rust rejects unsupported attribute functions such as `(missing)`.
  Java accepts `[service|version|(missing) ?= false]` on a service.
- **Depth:** Both count the outer expression toward the 100-level limit.
  With nested `:test` calls, 99 pass and 100 fail. Rust traverses the model
  with visited sets rather than recursing over it.
- **Scalar properties:** Both allow repeated `(length)` on ID components and
  service versions. `[service|version|missing ?= false]` matches a service:
  versions, ID components and lengths have no `missing` field or other child.
  Unknown properties directly on an ID or service are invalid.
- **Length unit:** The spec says “characters.” Both count UTF-16 code units.
  Five `😀` characters give `10`, so `[trait|documentation|(length)|(length)=2]`
  matches.

## Quoted property names

Rust distinguishes `SelectorValue` from `SelectorFunctionProperty` as the
grammar does. `'(first)'`, `'(keys)'`, `'(values)'` and `'(length)'` name
literal object keys. Java's [parser](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/selector/SelectorParser.java#L615-L633)
stores both forms as strings and can dispatch quoted names as functions.

- `x: [{"(first)":"z"}]`: Rust matches `x|(values)|'(first)' = z`; Java
  selects the object.
- `x: {"(first)":"z"}`: Java reads the literal field `z` for `x|(first)`.
  Rust returns absence because the object is not a projection.

For quoted literals, both accept empty text, backslashes and controls despite
the grammar's nonempty character range. The IDL reader decodes escapes once.
The selector reads up to the matching quote without decoding again.

### Numeric spelling

Numeric ordering is exact. String comparisons use the node's value, but a
literal operand keeps its spelling. Rust normalizes signed zero and redundant
decimal zeros. For nonzero decimals outside `0.001 <= abs(value) < 10000000`
it uses scientific notation. Java's backing number type can preserve scale or
change exponent spelling. Rust interchange preserves the original lexemes.

For `x: {a:[1e0],b:[1.0]}`, both render the nodes as `1.0`, accept
`[@trait|example.weather#info|x: @{a|(values)} {=} @{b|(values)}]` and
reject `@{a|(values)} = 1e0`.

## Shape kinds and edges

Rust tracks possible destinations for each starting kind, including a member's
container. A root resets the kind only if the prefix reaches it. Unknown
relationship identifiers add no edges; Java warns. The prelude catalog omits
synthetic traits but retains documentation. Both match `[trait|documentation]`
on `smithy.api#required` and `smithy.api#http$method`.

### Input structure with a member

Use the input structure as the marked target. These are Java's results:

- **Identity:** Reject `string`, `string :is(*)`, `structure -[member]->`
  and nested identity variants. Reject `:test(:is(*) string)` and
  `:not(:is(*) structure)`; identity preserves the predicate input.
- **Mixed destinations:** Accept `operation :is(*, -[input]-> structure)`
  and `operation -[member, input]->` via `input`. Reject
  `structure -[member, operation]->` and `structure -[member, unknown]->`.
  Java warns about `unknown`.
- **Existence versus membership:** Accept `:test(-[member, operation]->)`
  but reject `:in(-[member, operation]->)`. A `string` union arm cannot
  return the input; `*` can. `structure <-[input, output]-` returns
  operations, so reject it but accept `:test(<-[input, output]-)`.
- **Member target:** Reject `:test(-[member]-> structure)`,
  `:test(-[unknown]->)`, `:in(-[input]->)` and `string -[input]->`.
  Accept `:test(-[member]-> > string)` and `:in(-[member]-> <-[member]-)`.
  On a string member Java also accepts `member:in(> < *)`.

### Roots, cycles and containment

- **Structure:** Java rejects `:not(:root(structure))` and
  `:not(:in(:root(structure)))`. A member reaches its owner and can return
  to itself; reject `:not(<-[member]- structure)` and
  `:not(:in(<-[member]- -[member]->))` on the member.
- **Self-reference:** For `structure S { next: S }`, the prelude supplies
  strings. Java rejects `:not(:root(string))` and
  `:not(:in(:root(string) :root(structure)))` but accepts
  `:not(:in(:root(string)))` on `S`. Reject `:in(~>)`; accept
  `:in(:recursive(>))`. Reject `:not(-[member]->)` and
  `:not(:in(-[member]-> <-[member]-))` on `S`; accept both on an empty structure.
- **Service operation:** Java rejects `:topdown(string)` and
  `:topdown(*, serviceType)` but accepts `service :topdown(service)` and
  `service :topdown(operation, service)`. A child can qualify despite an
  excluded parent.
- **Synthetic labels:** Java's deprecated `bound` selects a resource's
  containing service or resource in either direction. `instanceOperation`
  starts only at resources and includes ordinary operations, put, read,
  update and delete. For `resource R { read: Get }`,
  `resource -[instanceOperation]->` selects `Get`; `operation <-[instanceOperation]-`
  does not select `R`. Neither label affects unlabeled traversal.

### Visit order

- **Neighbors:** On `@mark structure A { a: String, b: String }`, Java accepts
  `structure :test(~> :is([id|member=b], string) $s(*)) [var|s|id|member=b]`.
  Its [walker](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/neighbor/Walker.java#L158-L195)
  visits both members before `String`. `:topdown` visits descendants before
  siblings.
- **First visit:** For `service :topdown(resource) operation`, bind `Get`
  directly to `Api` and through resource `R`. The first visit does not qualify
  `Get`. Java reports `TraitTarget` and `SingleOperationBinding` on
  `@mark operation Get {}`. Add `service Other { resources: [R] }`: the second
  service reaches `Get` through `R` first. Both implementations drop the
  target error but retain the duplicate binding error.

## Missing references

Java can skip independent mismatches, including a wrong name on an unresolved
member. Rust checks what the declared edges and possible target kinds still
guarantee. It does not start selectors at placeholders, infer missing attribute
values or search all model repairs.

- **Declared edges:** Rust rejects `member:not(>)` on a structure member and
  `resource:not(-[put]-> operation)` on a resource declaring `put` even before
  resolution. Java reports only reference errors until resolution, then rejects
  both. A rejected member target has an edge but no usable ID.
- **Identity:** Rust shares compatible named endpoints by shape ID. Failed
  mixin expansion adds anonymous edges, but a missing mixin guarantees no
  particular inherited edge. Inherited members keep the consumer's namespace
  and shape name and the supplier's unresolved target ID. For `$x` and
  `apply S$x`, Java reports the missing target on mixin and consumer; Rust
  reports it once at the original reference.
- **Data kinds:** A recovery match must survive a concrete data kind. Rust
  tries one kind at a time across generic data targets. Applications on
  unresolved members can match those kinds directly. Map keys and resource
  identifiers admit only strings and string enums.
- **Elision:** For `resource R {identifiers: {x: Missing}}`, Java reports
  both unresolved references for `$x` and `x: Missing`. Substitute `String`:
  both pass `resource -[identifier]-> string < member` and fail
  `member:test(> integer)`. Rust rules out integer before resolution. Elision
  shares a unique missing provider ID, not a choice of IDs or a private or
  otherwise ineligible resolved target.
- **Missing `put`:** The operation may have zero traits. Its count still
  satisfies `>= 0` and `!= -1`. Java accepts both on an `@idempotent`
  operation and reports an unresolved reference for missing `Put`.

## Mixins

Each consumer has a direct `mixin` edge to every declared parent. `>` reaches
direct parents, `<` direct consumers and `~>` all ancestors.

### Trait eligibility

- **Parent error:** Java accepts a plain structure mixin for
  `structure:test(-[mixin]-> :not([trait|error]))` and reports `TraitTarget`
  on the consumer for a parent with `@error("client")`. A missing parent
  guarantees `@mixin`, not absence of `@error`. The same rule applies to
  `:not(-[trait]-> [id=smithy.api#error])`. Other known trait definitions
  are possible destinations, not actual edges or ordinary neighbors.
- **Member trait:** With inherited `@required x: String`, Java accepts
  negating `required` on the input structure by name, key or either edge
  direction. Negating it on the member gives `TraitTarget`. Java reports
  model errors for missing parents. Rust checks optional applications by
  selector kind and member container, leaving attribute matches open.
- **Invalid supplier:** Java reports a model error for a prelude `String`
  parent. Rust reports `UnknownTarget` and excludes it. Named keys, key
  projections and edges require a trait definition; `smithy.api#String`
  supplies none.

### Documentation and precedence

- **Grandparent:** For `structure:not(-[mixin]-> [trait|documentation])`
  and the equivalent `-[trait]-> [id=smithy.api#documentation]` check, Java
  accepts a plain grandparent and reports `TraitTarget` if it supplies
  documentation. The same holds from an operation through its input, both
  mixin edges and the trait edge. For a missing grandparent Java reports
  model errors. Rust rejects the negation because the supplier may inherit
  documentation. Local values and the supplier's `@mixin` settings stay known.
- **Ordinary input:** It can inherit documentation, never the `@mixin`
  marker or `mixin` key. Java accepts the negated documentation attribute
  and edge with a plain parent; both fail with a documented parent.
  `localTraits` removes excluded documentation.
- **Reverse lookup:** On a documented operation Java rejects the negated
  path `-[trait]-> [id=smithy.api#documentation] <-[trait]- [id=example#Input]`
  if the input inherits documentation. Plain and `localTraits`-excluded
  parents pass. Rust probes both directions for a missing parent.
- **Order:** Give `Mid with [Earlier, Later]` documentation `old` then `new`.
  Java rejects `operation:not(-[input]-> -[mixin]-> [trait|documentation=new])`.
  Reverse the parents or add `@documentation("local")` to `Mid` to pass.
  With `Later` missing, Java reports model errors. Rust retains the key and
  edge but leaves the value open until a later known export or local
  application settles it. On matching member slots the last parent also
  wins unless the consumer overrides it. Rust applies this during recovery
  even to existing members.
- **Null:** A later parent setting a document trait to `null` preserves the
  key in Java but fails `[trait|example#data ?= true]`. Reversing the order
  restores the non-null value.

## Collection slots

Java rejects empty lists, maps and unions, but accepts empty structures.
Rust therefore excludes optional traits requiring an empty list, map or
union, not those requiring an empty structure. Missing list mixins retain
`member`; maps retain `key` and `value`; unions guarantee an unnamed member.

- **Map kinds:** Java rejects `member:test(> integer)` on a string key and
  accepts it on an integer value. Rust distinguishes missing slots for both
  optional trait attributes and edges. Java rejects `member:not(> string)`
  on string and enum keys. Rust requires the string family but leaves the
  subtype open.
- **Key round trip:** Both return the original key for `:in(> string <)`
  with either target kind, even after `<-[member]- -[member]->`. Rust rules
  out optional traits negating that trip.
- **Map round trip:** `-[member]-> > string < <-[member]-` returns to the map
  through its key. Without the owner edge, `-[member]-> > string <` guarantees
  an output (the key), not membership of the map.

## Synthetic enums

Both selector graphs derive `smithy.synthetic#enum` from effective string
enum members. The synthetic trait appears in neither stored traits nor
interchange. Integer enums do not get it. Scoped `enum`, `smithy.api#enum`
and `smithy.synthetic#enum` lookups share one entry and projection identity.
On legacy `@enum` strings the aliases find the ordinary trait.

### Map key and entry probes

- **Presence:** `@mark enum E { X }` matches `[trait|enum]` and
  `[trait|(length)=2]`. Java accepts `[trait|enum ?= true]`,
  `[trait|(keys)=smithy.synthetic#enum]` and `[trait|(length) >= 1]` on
  `enum Key { X }`. A plain `string Key` fails all three. When probing a
  missing key as an enum, Rust retains these guarantees without choosing a
  member name or wire value.
- **Fields:** For `X` and `LONG = "wire"`, Java accepts `?= true` on
  `trait|enum|(values)` and its `name` and `value` fields. Both fields have
  positive length. Each entry has at least two keys and no documentation
  in this example. On the resolved map key,
  `[trait|enum|(values)|value != '']` and
  `[trait|enum|(values)|name|x ?= false]` match. Rust retains both facts
  without a resolved key.
- **Optional fields:** During recovery `documentation` may be text,
  `deprecated` may be `true` and `tags` may be a nonempty array. No other
  fields can join `name` and `value`. Entries have two to five fields
  (one count digit). Key lengths are 4, 5, 10 or 13 (1 or 2 digits).
  These bounds survive `(first)`.
- **Empty text:** Java rejects empty wire values with `EnumShape`. A wire
  value matches an empty prefix, suffix and substring, including during
  Rust recovery. In plain and scoped comparisons the list and its entry
  objects match `''`; projected names cannot be a subset of those texts.

### Inherited enum members

- **Parent aliases:** For `enum E with [Base] { Y }`, Java accepts either
  alias on `@mixin enum Base { X }`. Negating the parent match or negating
  `[trait|enum|(length)>1]` on `E` gives `TraitTarget`. Without `Base`,
  Java reports the missing mixin. Rust knows `Base` has `@mixin` and the
  synthetic key. Its containers still compare as empty text. Documentation
  has no children; tags may have values. Rust retains `Y` and any settled
  wire value on `E`. Only a complete enum has an exact array length.
- **Order:** Java accepts `enum:test(> member [trait|enumValue=A])` if an
  inferred `A` follows an earlier mixin's explicit `A = "Z"`. Reversing
  the parents gives `TraitTarget`. Rust treats the inferred export as
  settled even if the earlier parent is missing.
- **Minimum membership:** Java follows a resolved enum mixin's member edge
  both ways and rejects empty `enum` and `intEnum` shapes. Rust supplies
  an unnamed member for a missing enum mixin or an incomplete enum without
  known members. An empty-enum selector cannot qualify another trait.
- **Effective traits:** A later resolved parent can replace documentation
  and tags in Java. Rust leaves those synthetic fields provisional until
  member traits settle. Known markers still project `@deprecated` and the
  `internal` tag.
- **Wire value:** Java exposes `enumValue` and its edge on string and
  integer enum members, accepting `[trait|enumValue=wire]` for an inherited
  wire. Rust keeps the key and edge for missing mixin members and known
  members with unsettled wires. It does not infer the missing parent's wire
  from the name.
- **Documentation:** Java rejects negating documentation supplied by the
  parent member. Rust rejects that negation for a missing parent too:
  documentation remains possible by name and in either trait-edge
  direction. Negated name and full-ID filters refer to one possible member
  with or without an `enumValue` presence filter.

## Error attributes

An `error` edge requires `@error` but does not choose `client` or `server`.
On a generic data target the trait can also be absent. Only the two present
cases add a key, value and count. When absent, no case variant of the
reserved key can appear in a projection.

### Required keys, values and counts

- **Count:** A missing error has at least one trait and no known upper
  bound. Rust rejects `-[error]-> :not([trait|error])` and
  `-[error]-> :not([trait|(length) >= 1])` even for a sole missing error.
  Java reports only the unresolved reference until definition. On errors
  with one or two traits Java accepts negating `< 1`, `<= 0` and `= 0`.
  Both resolved classes in Java and missing errors in Rust match
  `[trait|(length)|missing ?= false]`: a count is scalar.
- **Alternatives:** `[trait|(length) != 1, 2]` holds for every count
  because alternatives are disjunctive. `!= 1, 1` can fail with only
  `@error`. Java confirms both cases for one and two traits.
- **Length:** Both classes have length six, including through
  `trait|(values)`. Rust retains this for unresolved declared errors.
  Java accepts `[trait|error|(length)|(length)=1]` for both and rejects
  `=6` at the second length: the text `6` has one digit.
- **Nested keys:** For `[trait|(values)|(keys) ?= ...]`, Java accepts
  `true, false` and rejects `bogus, other` on a client error with or
  without an extra object trait. Only the object supplies a key:
  `true, other` matches with it, `bogus, false` without it. Rust leaves
  those two results open for a missing error. The required scalar always
  supplies a trait key and value but has no `foo` field.
- **Key fields:** With `@documentation`, Java accepts
  `operation:test(-[error]-> [trait|(keys)|name|missing ?= false])`
  for both classes, also with `namespace` instead of `name`. It rejects
  `?= true` for `name`. Additional keys cannot give these scalars fields.
  Java accepts `[trait|(keys)|member ?= false]` and rejects `?= true`
  on both documented errors. Trait keys are root IDs, so Rust also knows
  `member` is absent on unresolved inputs even if the map may be empty.

### Class alternatives and aliases

- **Required class:** `[trait|error != client, server]` holds for either
  class. Rust checks the full comparison under each value. Java accepts
  `= client, server`, `= CLIENT, SERVER i` and projected
  `[trait|(values)^=cl, se]` on both and rejects negating `!= other`.
  With `i`, `client` and `CLIENT` are one alternative.
- **Optional class:** An illegal class never matches; its negation holds.
  A legal class can make negation uncertain. Scoped comparisons use one
  choice for both trait-key spellings. Java confirms the absent, client
  and server controls. With `d` capturing two data targets Java accepts
  `:not([var|d|trait|error=other])` and
  `:not([var|d|trait|error|(length) != 6])` in all nine combinations.
  Rust retains both legal values for additional unresolved data targets.
- **Multiple captures in one attribute:** Aliases of one missing error
  share its value. Rust checks the first required endpoint as both classes
  and keeps only the guaranteed length for other unresolved errors in that
  attribute. This limits evaluation to two passes. A first key exists,
  but other traits can sort before `@error` and prevent a complete set
  comparison.

## Keys and member IDs

### Trait keys

- **Nonempty IDs:** On a client error Java accepts `!= ''` for
  `trait|(keys)|(first)`, its `name` and its `namespace`, and accepts
  `:not([trait|(keys)|(first)|name = ''])`. Without `(first)` it accepts
  `:not([trait|(keys)|name = ''])` and the namespace and full-ID equivalents.
  Rust excludes empty additional keys even when the required key misses.
  Object keys can be empty: both allow `''` in `trait|(values)|(keys)`.
- **Bounds:** Java accepts `>= 3` and `!= 2` on a client error's first key
  length and `:not([trait|(keys)|(length) = 2])` across all keys. With
  only `@B` in namespace `a`, `a#B` has length three and each component
  length one. Java also confirms the minimum on `a#b`. Rust preserves
  these bounds for all unresolved error keys. `2` can begin a longer
  length. An unresolved input may lack keys; absence matches neither
  `= ''` nor `!= ''`.
- **Grammar:** A trait key is an absolute root ID. Names and namespace
  components are identifiers. On an error with `@k`, Java accepts
  `:not([trait|(keys) = 'ab'])` with or without `(first)`. Both validate
  after case folding: `[trait|(keys)|name = 'K' i]` can match `k`.
  Java matches `example.weather#K` to `example.weather#K` only with `i`.
- **Fragments:** Java accepts negating `name ^= '1'` and `name *= '.'`
  on an `@input` structure's first key. Digits can end a name and dots
  can separate namespace components. Every key contains `#`, though an
  input need not have a key. `example.` can start a key and `6#item`
  can end one. `6` cannot start one, `#` cannot end one and neither `$`
  nor `##` can occur. Java confirms these exclusions and accepts folded
  prefixes. Rust retains the grammar through projection and case folding.

### Unknown member names

- **Owner:** Inherited IDs start with the consumer ID and `$`, followed by
  a nonempty member name. `id != ''` holds. The minimum UTF-16 length is
  the owner's length plus two. Java counts inherited `x` on `example#S`
  as `example#S$x` (11 characters) and matches `^= 'EXAMPLE#s$' i` and
  `*= '#S$'`. Rust excludes an incompatible owner, invalid continuation,
  trailing `$` or embedded `##` even without a name.
- **Identity:** Java cannot reach an enum member through contradictory
  full-ID and member-name filters in either `enumValue` edge direction.
  If equality supplies a candidate, Rust checks consecutive ID filters
  against that one name.
- **Case:** Insensitive equality can leave spelling open but fixes length.
  Sensitive fragments can rule out letters or a wrong owner spelling.
  Rust bounds case constraints for fragment placements and counts excluded
  complete spellings without enumerating variants. Excluding `X` and `x`
  rules out folded `X`. Rust lowercases insensitive operands before ID
  validation. As in Java on resolved members, `K` can match ASCII `K`
  in names or full IDs, including prefixes, suffixes and substrings.
  A sensitive `K` cannot occur in an ASCII member name.
- **Negation:** An unknown inherited name cannot prove graph negation in
  plain or scoped comparisons. Capture replay can keep the candidate for
  later selectors. Java agrees on resolved mixins and reports only the
  missing mixin otherwise.

## First projected value

[Projections](https://smithy.io/2.0/spec/selectors.html#projection-attribute)
are unordered even for arrays. Rely on `(first)` only for a known singleton.

### Valid paths and order

- The [trait attribute](https://smithy.io/2.0/spec/selectors.html#trait-attribute)
  takes `(keys)`, `(values)`, `(length)` or a trait ID. Both reject
  `[trait|(first)]`. Use `[trait|(keys)|(first)]` for a projected ID.
- An [ID name](https://smithy.io/2.0/spec/selectors.html#id-attribute) or
  [service version](https://smithy.io/2.0/spec/selectors.html#service-attribute)
  is text. Both match `[id|name|(first) ?= false]` and
  `[service|version|(first) ?= false]`. Further lookup on the
  [empty value](https://smithy.io/2.0/spec/selectors.html#empty-attributes)
  stays absent. Neither `id` nor `service` itself allows `(first)`.
- For `@info(x: ["z","a"]) @mark string S`, both accept `@mark` for
  `[trait|example#info|x|(values)|(first) = z]` and reject `= a`
  (Java `TraitTarget`). For `{z: 0, a: 1}`, Java takes `z` from `(keys)`;
  Rust takes `a` because it sorts resolved object keys.

### Absence and consumption

- Both flatten nested projections first. Applying `(first)` directly to
  an array, selecting a leading null or reading an empty projection gives
  no value. Named lookups drop missing and null fields before `(first)`,
  preserving a synthetic enum entry's guaranteed name even among unknown
  trait values. A later `(values)` can project nulls again.
- **Empty-set discrepancy:** Rust consumes even `[]|(values)|(first)`.
  Absence cannot equal an empty set under `{=}`. Java stops at the empty
  projection and can still compare it as a set. See [Variables](#variables).
- Java accepts `[trait|(values)|(length)|(first)]` and
  `[trait|(values)|(first)|(first) ?= false]` on both error classes.
  Rust preserves both: `@error` guarantees a length but not first position;
  the first `(first)` consumes the projection. With or without input traits,
  both match `[trait|(keys)|name|missing ?= false]` whether or not `(first)`
  follows `(keys)`.

### Length probes

- **Bounds:** On resolved errors Java accepts `>= 0` and negated `< 0` on
  the first projected value length. Rust knows the lower bound, not that
  the length is six. A projected empty list gives zero; a bare input has
  no first length. A second `(length)` before `(first)` counts digits,
  raising the minimum to one.
- **Numeric or text:** Java accepts numeric `>= '0.0'` but rejects text
  `= '0.0'` on a length. On a client error it accepts `> 'x', '9e-1'`
  on the first key length. Rust ignores invalid numeric alternatives.
- **Empty fragments:** On a client error Java accepts `^= ''` on the first
  trait name's length and `*= ''` or `$= 'x', '' i` on the first projected
  value length. Zero still renders nonempty text. An absent length fails all.
- **Invalid fragments:** On the first projected value length of a client
  error Java accepts negating `> ''`, `$= 'x'`, `^= '01', '-1'` and
  `*= '1.0', '٣'`. Rust checks ASCII decimal digits. A positive length can
  contain or end in `01` but cannot start with `0`.

## Scoped assertions

`[@: @{id} = example.weather#S]` binds the current shape. A path after `@`
binds its result instead. Each `@{...}` reads the same bound value.
Commas separate alternatives. `i` affects only its own comparison.

### Check conjunction on one element

Java accepts `@mark` on `S` in `example.weather`:

```smithy
@trait(selector: "[@trait|example.weather#info|x|(values): @{a} = yes && @{b} = yes]")
structure mark {}
@trait structure info { x: Document }
@info(x: [{a:"yes",b:"yes"}]) @mark string S
```

- Split the fields into `[{a:"yes"},{b:"yes"}]`: Java reports `TraitTarget`
  at `@mark`. One element must satisfy every assertion. A missing scope
  fails even with `?= false`.
- Use `@{}` or leave a dangling `&&`: Java rejects the trait definition.
  Rust reports `InvalidTraitSelector` once per malformed definition.

### Presence and absence

- **Trait map:** Java accepts `[trait]`, `[@trait: x = x]` and
  `[@: @{trait} = '']` on inputs with or without traits. Rust keeps the
  map present with empty text even when its entries are unknown.
- **Missing operand:** On resolved root errors Java rejects
  `@{trait|extra} != @{id|member}` and accepts its negation even with the
  trait applied. Rust also treats the missing member as a definite miss
  for inequality. Java reports only unresolved references for missing targets.
- **Projected booleans:** For `@{a} ?= @{b|(values)}`, Rust checks each
  projected boolean against the presence of `a` under the
  [projection rules](https://smithy.io/2.0/spec/selectors.html#projection-attribute).
  Java compares the entire right operand's string and ignores `i` for `?=`.
  Rust uses string comparison: `@{a} ?= TRUE i` matches a present field;
  `@{a} ?= TRUE` fails.
- **Count as boolean:** `@{id} ?= @{trait|(length)}` fails even for an
  unknown count. Its text cannot be `true` or `false`. Java confirms the
  miss on resolved errors.

### Scalar and set comparisons

Scalar operators test any pair of projected values. Set operators compare
entire projections: `{<}` subset, `{<<}` proper subset, `{=}` equality and
`{!=}` negated equality.

- **Duplicates and case:** Java accepts `["x","x"]` as a proper subset of
  `["x","y"]` and equal to `["X"]` with `i`.
- **Nulls:** Projected nulls never match, even against null. With `a:["x"]`
  and `b:[null,"X"]`, both accept `@{a|(values)} {<<} @{b|(values)} i`
  and reject equality of `b` with itself.
- **Scalars:** Scalars never satisfy set equality. Both match `a {!=} a`.
  Rust retains this when the scalar text or the other projection's values
  are unknown.
- **Empty versus missing:** An empty projection is a subset; a missing
  field is not. On a resolved error Java finds `trait|example#extra|(keys)|member`
  equal to `trait|(keys)|member` only with the empty structure trait
  `example#extra` applied. Both projections are then empty. Rust keeps the
  first optional even though it can never contain a member. The required
  `smithy.api#error` key makes `trait|(keys)` differ from the empty member
  projection in both implementations.

## Comparison bounds

### Counts versus IDs

- On errors with one or two traits Java accepts negating
  `1 > @{trait|(length)}` and `0 = @{trait|(length)}`, and accepts
  `@{trait|(keys)|name} != @{trait|(length)}`. Rust agrees for missing
  errors even if an absent operand is another alternative to the impossible
  count equality. The first key's name and namespace have positive length
  on resolved and unresolved errors, not necessarily on unresolved inputs.
- The required error key differs from every decimal in
  `trait|(values)|(length)`. Java accepts `{!=}` and negated `{<}` with or
  without extra traits. Rust retains this for unknown extra lengths, though
  an optional length can match compatible decimal text.
- The reverse subset fails with or without `i`: the required length `6`
  cannot match an absolute ID. Java confirms that no error trait key equals
  `6` or participates in numeric ordering and that the first key differs
  from `6`. Rust retains these facts. An optional key can still match
  valid absolute ID text after case folding.
- Even two unknowns cannot make a count equal a trait ID. A present count
  renders decimal text and matches `^= ''`, `$= ''` and `*= ''`. Java
  confirms the resolved cases. See [key and member bounds](#keys-and-member-ids).

### Same path on both sides

- Identical scoped paths read the same value. Relative trait keys and
  their `smithy.api#` forms refer to one path even for optional traits;
  object field names stay literal. Java confirms the resolved cases.
- A required count equals itself even if unknown. A present projection of
  trait IDs equals itself as a set. Nulls can prevent equality, but no
  projection is a proper subset of itself.
- An identical required numeric scalar matches `<=` and `>=`, never `<`
  or `>`. A projection with a required numeric element also matches itself
  for `<=` and `>=`. Distinct projected lengths can satisfy `<`. A required
  text element matches itself as prefix, suffix and substring.
- For a guaranteed nonempty, nonnullable projection, `(first)` provides a
  matching pair in either direction for `=`, prefix, suffix and substring,
  plus `<=` and `>=` for required numbers. Identical property lookups keep
  the pair when present, as with a missing error key's `name`. Functions
  after `(first)` and mismatched paths use ordinary comparison.

### Unknown text and alternatives

- Unknown right operands still constrain prefix, suffix and substring
  matches. Empty text cannot contain a nonempty fragment such as an enum
  wire value. Empty or alphabetic text cannot contain a rendered count.
  A digit run can match if it contains a decimal at or above the minimum.
  Trait IDs still require a namespace and name after case folding. Java
  confirms these comparisons on resolved errors.
- A required enum field can render empty text and still match an empty
  prefix, suffix or substring. A required projected field differs from
  at least one of two required alternatives that remain distinct under
  the comparison's case rules. Incompatible domains, such as identifier
  and decimal length, also suffice. Optional or possibly null fields prove
  neither match.
- A scalar comparison succeeds if required values on one side cover every
  possibility for a required value on the other.

## Error choices

For the following checks, resolve a missing error once as client and once
as server. For optional `@error` on a data target, also try a plain structure.
Rust evaluates local sequences and unions once per legal choice. Within a
capture-free group, nested local predicates and scoped right operands share
the input choice. Traversal or `:root` starts a fresh choice inside a
predicate; the enclosing selector keeps its own. An edge does not transfer
one endpoint's class to another.

### Local filters and shared endpoints

- **Required:** Java accepts `:is([trait|error=client], [trait|error=server])`
  and `[trait|error|foo ?= false]` for both classes. Rust can prove both.
  Other traits may supply fields through `(values)`. Java also accepts
  the error union with a third `>` arm.
- **Optional:** Java accepts `:not([trait|error=client][trait|error=server])`
  and `:is([trait|error ?= false], [trait|error=client, server])` for all
  three cases. On a structure member target `:not([trait|error])` accepts
  a plain structure but rejects a client error. Rust cannot prove that
  negation on an undeclared data target.
- **Return to operation:** `[trait|error=client] < operation` and
  `[trait|error=server] < operation` together always reach the declaring
  operation. Rust retains the choice through local prefixes and checks
  coverage separately per missing error.
- **Same destination:** Java accepts
  `operation:test(:is(-[error]-> [trait|error=client], -[error]-> [trait|error=server]))`
  and rejects its `:not` counterpart for both classes. Rust combines the
  traversals when they reach the same missing error.

### Exclusions

- **Opposites:** Java rejects consecutive `:not` filters excluding client
  and server, just like one exclusion of `client, server`. Repeating the
  client exclusion admits server; negating the opposite exclusions admits
  both. Java reports only `Target.UnresolvedShape` for a missing error.
  Rust also rejects exclusions leaving no legal class on that endpoint.
- **Contradictory arms:** Testing for client and then excluding it yields
  no match. Pairing that arm with its server equivalent cannot qualify an
  operation. Java rejects either resolution; Rust rejects the shared missing
  error too. Wrapping in `:is` or continuing through a shared `:root` does
  not remove the contradiction.
- **Exhaustive positive test:** Rust still allows an ordinary uncertain
  exclusion after a test covering both values. Insert `:is(operation)` or
  reverse the filters: Java still accepts the server control and rejects
  the client control.
- **Wrapped filters:** Even across `:is(operation, service)`, wrapping the
  client exclusion in `:test` or `:in` leaves the complementary exclusions
  unsatisfiable in Java. An alternative `operation` arm admits client;
  `service` does not. Traversing to the error before the client exclusion
  admits client under `:test`; `:in` rejects both because the path does not
  return the operation. Java also rejects both exclusions in a pure `:is` arm.

### Multiple errors

- **Two errors:** Java accepts
  `operation:not(:not(-[error]-> [trait|error=client]) :test(-[error]-> [trait|error=client]))`
  for all four assignments. Rust accepts two missing errors: the prefix
  requires two servers, ruling out the client suffix.
- **Named exclusion:** For errors `A` and `B`, Java rejects all four
  assignments for `operation:test(operation :not(-[error]-> [trait|error=client]), service) :not(-[error]-> [id|name=B][trait|error=server])`.
  The inner `operation` filter leaves the exclusion on `B` intact. Replace
  the client exclusion with `:not(:not(:not(-[error]-> [trait|error=client])))`:
  all four still fail. Rust retains both endpoint alternatives through the
  inner double negation.
- **Three errors:** At least two share a class. The six pair-and-class
  arms cover all eight Java assignments and the missing errors in Rust.
  Omitting the arm for errors two and three both being servers leaves one
  assignment uncovered. Narrower copies guarded by a fourth error do not
  change the result. Rust drops redundant, more restrictive conjunctions
  before applying its mixed-alternative limit.

### Top-down predicates

- Java rejects
  `operation:topdown(:not(-[error]-> [trait|error=client]), -[error]-> [trait|error=server])`
  for client and server. For a missing error Java reports only the reference;
  Rust rejects the target because neither class survives both conditions.
  The exclusion also rejects both inherited classes through an operation
  mixin. In `operation:test(:topdown(*, -[error]-> [trait|error=server]), -[error]-> [trait|error=server])`
  the separate server arm admits the class excluded by `:topdown`, so both
  pass even with a missing inherited error in Rust.
- Two operations sharing an error can qualify under complementary `:topdown`
  predicates. With a common `:root` suffix Java selects the same root for
  either class; Rust preserves this for a missing error. Without the suffix
  neither operation qualifies for both. The suffix also works with `:test`
  and `:in`. Negating the converged traversal fails for either class.

## Roots and recursion

### Retain the endpoint choice

- A rooted exclusion inside `:test` or `:in` keeps its condition until the
  enclosing selector is checked. Opposite exclusions of the same endpoint
  fail even across roots. Independent endpoints can satisfy both. Repeating
  an exclusion after a union preserves the positive conditions on its arms.
  Java agrees on resolved controls.
- An identity `:is(operation)` after a rooted exclusion changes nothing.
  Revisiting a guarded root recursively does not add a requirement by
  reapplying a condition. Different exits from one guarded root still
  share the continuation.
- For the client and server traversals in [local filters](#local-filters-and-shared-endpoints),
  Java accepts separate `:test` arguments or separate `:root` arms for both
  classes and rejects the negated variadic test. Wrapping either or both
  arguments in `:test` succeeds; negating with both wrapped fails.
  Java also accepts
  `operation:in(:is(:recursive(-[error]-> [trait|error=client]) < operation, -[error]-> [trait|error=server] < operation))`.
  Rust retains conditions across recursive steps and cached roots.
- Java accepts `operation:test(-[error]-> :is([trait|error=client] :root(operation -[error]-> [trait|error=client]), [trait|error=server]))`.
  Rust reuses the choice when the root reaches the same unresolved error.
  Java also accepts `operation -[error]-> :is(:root(operation), blob)`
  on an operation with a resolved client error.

### Return through an operation

Pair a client arm with a server traversal. Java accepts both classes for
each of these variants unless noted:

- In the client arm, return via `:root(operation -[error]-> ...)` or
  `< operation -[error]-> ...` and negate a server test. Alternatively wrap
  the client path in `:not(:not(...))` or `:topdown(...)`, or wrap both
  alternatives in `:test(:root(...))`. Rust retains endpoint conditions
  through the predicates and shares root existence results across inputs.
- Negate `< operation :recursive(-[error]-> [trait|error=server]) structure`
  in the client arm. An `operation` or `:is(operation, service)` filter
  before the first projected root also passes.
- Move the server test after `:recursive(-[error]-> structure)`. An
  unfiltered edge or `[trait|error]`, `:test(structure)` or
  `:is(structure, blob)` filters also pass. Testing for client instead
  rejects the client.
- On the error, `:not(< operation :recursive(:test(-[error]-> [trait|documentation][trait|error=client])) operation)`
  rejects a documented client but accepts an undocumented client and both
  servers. Substituting `:topdown` for `:test` gives the same results.
  Rust keeps the documented-client possibility through recursion.

## Converging paths

Use `:is([trait|error=client], [trait|error=server] < operation)` to emit
the error for client and its operation for server. The suffix
`:is(< operation, operation)` returns both to the operation. Rust checks
existence per class but requires the same endpoint for membership. An
unknown filter on a possible path cannot establish a miss for `:not`,
even inside nested predicates reached through a resolved operation.

### Change the suffix

- **Direct or nested:** Java accepts both classes directly and inside `:in`.
  Replacing the suffix with `:is(structure, operation)` rejects client
  in both forms. The same holds if `:is(-[error]-> :is(...), blob)` wraps
  the choice and the suffix follows that union.
- **Root:** Put `:root(operation -[error]-> :is(...))` before the suffix.
  Java accepts both classes directly, inside `:in` and through two enclosing
  unions. A suffix of `operation` rejects client; `< operation` inside `:in`
  rejects server. Rust keeps both alternatives through the suffix.
- **Reverse edge:** Java accepts both when the root reaches the error via
  `[id=smithy.api#error] <-[trait]-`. A nested `:test` can return via
  `< operation -[error]->` before the choice or evaluate the root and
  converging suffix. Requiring `operation` immediately after the choice
  or root rejects client in each case.

### Change the recursive step

- **First iteration:** On an error Java accepts
  `:test(:recursive(:is( [trait|error=client], [trait|error=server] < operation)))`
  for either class: the error or operation establishes existence.
  Inside `operation:in`, append `:is(< operation, operation)` to reach the
  declaring operation for both. A nested `:test` requiring
  `:root(operation:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=server])) operation`
  rejects both. Rust keeps recursive outputs separate through the suffix
  and checks root negations against possible matches.
- **Second iteration:** Java accepts
  `operation:test(:recursive(:is(-[error]->, [trait|error=client] <, [trait|error=server] -[trait]->)) :not(structure))`
  for both classes. The second iteration reaches the operation or the
  error trait. With `:in` and suffix `:is(operation, <-[trait]- < operation)`,
  both return to the operation. Rust checks both continuations even when
  the error first appears during recursion.

## Variables

`$s(*)` stores the current shape without replacing it. `${s}` emits the
captured set. `[var|s|id|name=A]` tests captured names. An unset variable
yields an empty projection. Bindings reset per starting shape. Nested
predicates share writes; `:root` evaluates with private bindings.

### Validate variable paths

- `structure $s(*) [var|s|id|(first)|name=A]` selects `A`. Replace `name=A`
  with `bogus ?= false`: Java throws `SelectorException`, as it does for
  `[@var|s: @{id|bogus} ?= false]`. Rust reports `InvalidTraitSelector`
  at definition time even for an unset variable. Each scoped operand starts
  on one element, so `[@var|s|id: @{(first)|name}=A]` is also invalid.
- Rust rejects `[@: @{var|missing|(first)} {=} @{var|unset}]`: `(first)`
  consumes the empty projection, leaving absence. Java accepts it because
  its [path lookup](https://github.com/smithy-lang/smithy/blob/4a9450b5a32d46e16cec876c0c1c0ec0948d593a/smithy-model/src/main/java/software/amazon/smithy/model/selector/AttributeValue.java#L62-L75)
  stops before applying `(first)` to an empty projection.

### Check starting shape and short-circuit order

The [named probes](../../tests/integration/selectors.rs) use this body
under `$version: "2.0"` and `namespace example`:

```smithy
@trait(selector: "structure $s(*) > member ${s}") structure mark {}
@mark structure A { a: String }
structure B { b: String }
```

- **Starting shape:** Both accept the selector. Filter the member with
  `[id|member=b]` and both reject `@mark` (Java `TraitTarget` at 4:1).
  Both members target `String`; a predicate there still sees the correct
  starting shape.
- **First emission:** `structure :test(:is($s(*), $s(integer))) [var|s]`
  succeeds. The first result ends the test before the second arm clears `s`.
- **Empty root:** Both accept
  `structure :not(:is($s(*), $s(integer)) :root([id=example#Missing])) [var|s]`.
  The root takes only the first union emission even for an empty result.
  Replacing the root with `integer` resumes the second arm and clears `s`.
  Wrapping the union in `:recursive` preserves the first write in both.
  Before an empty root, `:topdown(*, $s(*) integer)` likewise stops at
  the service with `s` bound to it.
- **Recursive discovery:** Java accepts
  `structure :test(:recursive(:is($s(*), $s(integer)))) [var|s]`.
  Reverse the arms for `TraitTarget` at 4:1. Each discovery reaches the
  predicate immediately; expansion follows FIFO order.
- **Top-down traversal:** With `@mark service Api { operations: [Get] }`
  and `operation Get {}`, Java accepts
  `service :test(:topdown(*, $s(*) integer)) [var|s|id|name=Api]`.
  Insert `operation` after `:topdown` inside the test and it fails: the
  parent no longer ends the test, so the child overwrites `s`.

## Capturing missing errors

Unless noted, use `@mark operation S { errors: [Missing] }`. In the next
two groups Java reports only `Target.UnresolvedShape`. Rust adds
`InvalidTraitTarget` in the first group but not the second.

### Possible membership blocks negation

Rust also rejects the target in these cases:

- After `operation $e(-[error]->)`, try `:not(${e} [trait|error=client])`
  or `:not([var|e|trait|error=client])`. The error could be client.
  Appending `$x(*)` or `${e}` inside the first negation or wrapping its
  argument in `:test` still fails in Rust. Speculative writes stay in the
  probe. Java also reports only the reference for the `$x(*)` variant.
- `operation :not(:root(operation -[error]-> [trait|error=client]) $x(*))`
- `operation $e(-[error]->) :not(:not(${e} [trait|documentation=foo]) $x(*))`
- `operation $e(-[error]->) :not([@: S = @{var|e|trait|documentation}])`
- Follow `operation $e(-[error]-> [trait|error=client])` with `:not(${e})`
  or `[var|e ?= false]`, or use
  `operation :not($e(-[error]-> [trait|error=client]) ${e})`.
  Both implementations reject resolved client and accept server.
- `operation $e(-[error]-> [trait|error=client]) :topdown(*, ${e})`:
  a client could disqualify the operation. Both reject client and accept
  server after resolution.

### One endpoint cannot change class

Rust reports only the reference for these cases:

- `operation $s(*) :not(:not(${s}))` on `@mark operation S {}` with
  `operation Other { errors: [Missing] }`.
- `operation :not(:root(operation -[error]-> [trait|error=client]) $x(*) [trait|error=server])`
  on the original `S`. The same error cannot be both classes.
- `operation :not(:root(operation $e(-[error]-> [trait|error=client]) ${e}) $x(*) [trait|error=server])`
  emits only clients from the capture. Both accept either resolution.

For the following three selectors, both report only the missing reference
and accept either resolution. Projection and replay agree on membership.
Returning to the operation preserves the class of `Missing`, though another
error could be server.

- `operation $e(-[error]-> [trait|error=client]) :topdown(*, [var|e] :not(${e}))`
- `operation $e(-[error]-> [trait|error=client]) :not([var|e] :not(${e}))`
- `operation $e(-[error]-> [trait|error=client] < operation) :not(${e} -[error]-> [trait|error=server])`

### Root and service conditions

- Java accepts both resolutions for
  `operation $e(-[error]-> [trait|error=client]) :not([var|e] :not(-[error]-> [trait|error=client]))`.
  The inner traversal sees the same error even inside `:root`. The root
  cannot read the outer `e`.
- Java rejects
  `operation :not(:root(operation $e(-[error]-> [trait|error=client]) ${e}) [trait|error=client])`
  only for client. The private `e` does not escape, but the emitted error
  keeps its client condition even after returning through the operation.
- For a service and operation sharing an error, Java accepts
  `service $e(:topdown(:test(service -[error]-> [trait|error=client])) operation) :not(${e} -[error]-> [trait|error=server])`
  for both classes. The operation inherits the service's client condition.

### Multiple captured endpoints

- **Independent errors:** With `errors: [A, B]`, Java reports two missing
  references for `operation $a(-[error]-> [id|name=A]) $b(-[error]-> [id|name=B]) :not([var|a|trait|error=client] [var|b|trait|error=server] $x(*))`.
  Rust also rejects the target because A and B can differ. Capture A twice
  instead and the mixed choice is impossible.
- **Alternatives:** Java accepts all four resolutions if capturing `S`
  requires A client or B server and negation excludes A server with B
  client. Both projected trait counts are positive; `= 0` fails with
  the projection on either side. Rust keeps up to eight alternatives per
  captured shape and eight pins per alternative. Overflow can indicate a
  possible match, not prove coverage.
- **Coverage by B alone:** With `a` and `b` bound to A and B, Java accepts
  `:test([var|a|trait|error=client], [var|b|trait|error=client], [var|b|trait|error=server])`
  and the equivalent `:is` in all four resolutions. Checking A first does
  not prevent the B arms covering both values. A later test arm cannot
  write a capture after success.
- **Recursive reachability:** If `:recursive` reaches S through either
  client error, replay can still find A server and B client. Java rejects
  the negated read only for that assignment in either arm order. Rust
  propagates new conditions to descendants while ordinary traversal emits
  each vertex once.
- **Subset:** With `errors: [A, B, C]`, Java accepts
  `operation $all(-[error]->) $c(-[error]-> [trait|error=client]) [@: @{var|c|id} {<} @{var|all|id}]`
  in all eight resolutions. Every possible client ID belongs to the known
  set. Proper subset fails when all are clients. Java also accepts
  `:not([var|c|id|namespace != example])` in all eight: membership is
  optional but every namespace is `example`.

## Writes and replay

### Check where paths meet

- **Before a binding access:** For a missing error Rust follows nested
  `:is` arms through their common suffix to the next access. A capture
  sees only common outputs; `:test` needs only a match per class. Java
  accepts the `streamed_error_effects` cases for nested convergence,
  wildcard continuation and root/traversal agreement with either class.
- **Before a store:** Java accepts both classes when a variable-free
  `:root` emits the client error or server operation and
  `:is(< operation, operation)` joins them before `$x(*) [var|x]`.
  Replaying `${x}` works too.
- **Repeated outputs:** Duplicate union emissions run downstream stores
  in order. A completed continuation that never reached an outer receiver
  can reuse store effects for identical input and bindings.
- **Single output:** Before `$x(:not([var|x])) [var|x]`, a wrapped
  alternative, membership test or filter closure emits the operation only
  once. Rust preserves this boundary when later captures can observe
  duplicates. A write between wrapped exclusions can still clear an
  existing binding only for server. A new server-only name inside negation
  stays private for a missing error; Java rejects absence on resolved server.

### Trace short-circuit writes

Use `operation $a(-[error]->)` to bind the sole error. Java accepts both
resolutions for these selectors:

- `:test(${a} [trait|error=client], ${a} [trait|error=server])`
- `:test(:is([var|a|trait|error=client], $x(*)), string) :not([var|x] [var|a|trait|error=client])`
  writes only for server, even if the union qualifies `:topdown`.
- `$x(*) :not([var|a|trait|error=client] $x(integer) integer) :not([var|x] [var|a|trait|error=client])`
  clears `x` only for client despite predicate failure. Clearing on the
  client path preserves the previous server value in either union order.
- `$c(:recursive(:is(operation [var|a|trait|error=client], operation)) $x(:not([var|x]))) [var|x]`
  adds only server on second discovery. Each class toggles `x` once.
- `:test(:not([var|a|trait|error=client] $x(*)) $x(*) integer, [var|x])`
  writes in the negated arm for client and its suffix for server. The
  sibling reads both writes. Removing the suffix gives
  `:test(:not([var|a|trait|error=client] $x(*)), [var|x])`, still successful.
  Appending `[var|x ?= false]` then fails only for client. For a missing
  error Rust keeps that speculative name inside `:test`.

Check which class reaches the store with the same prefix:

- In `:test([var|a|trait|error=client], $x(*)) [var|x]`, only server
  reaches the store. `:in(:is([var|a|trait|error=client], $x(*)))` also
  writes only for server. A different output vertex cannot end membership
  testing.
- Java rejects `$x(*) :test(:not([var|a|trait|error=client] $x(integer) integer)) [var|x]`
  only for client. The nested predicate clears `x` before failing. Move
  the first store into negation:
  `:not($x(*) [var|a|trait|error=client] $x(integer) integer) [var|x]`.
  The predicate creates `x` for both, then clears it only for client.

### Clear a capture in failing arms

With the same `a`, Java accepts both resolutions for:

`:not($x(*) :is([var|a|trait|error=client] $x(integer) integer, [var|a|trait|error=server] $x(integer) integer, [var|x]))`

Each failed arm clears `x` before the final read in its own resolution.
Removing one arm leaves a match only for the omitted class.

- **Capture instead of negation:** Start with empty `x` and put the body
  in `$y(...)`. Both `x` and `y` stay empty. Java rejects `[var|y]` for
  both classes. Replace the last `[var|x]` with `operation` to populate
  `y` but not `x`.
- **Direct union or `:test`:** Java rejects both classes. With only the
  client clear, `[var|x]` emits the operation for server. A client arm
  emitting `${a}` can meet it through `:is(< operation, operation)`.
- **Recursion or root:** Wrapping the clearing union in `:recursive` also
  rejects both. A `:root` emitting the error for client and operation for
  server matches both after `:is(< operation, operation)`. Its captures
  remain private.

### Establish or overwrite a name

- **Speculative read:** For
  `operation $e(-[error]-> [trait|error=client]) :not(${e} $x(*) integer) [var|x ?= false]`,
  Java rejects client and accepts server. Rust accepts the missing error:
  only a speculative read of `e` could introduce `x`. Append
  `:is(*, [var|unset])` or put the negation inside that union for the
  same recovery result. Conditional writes to existing names remain visible.
- **Same input:** Complementary writes establish `x` even if both arms
  fail afterward. When each stores `*`, Java rejects `[var|x ?= false]`
  for both classes. Separate recursive discoveries can also cover both.
  Empty assignment counts as a write, not a member. Repeating a client-only
  write or reaching it only through client recursion leaves the name
  private for a missing error. Java rejects absence for client and accepts
  it for server.
- **Different inputs:** With `a` bound to the error, use
  `:not(:is(${a} [trait|error=client] $x(< operation), [var|a|trait|error=server] $x(*)) integer)`.
  Both capture the operation. Java accepts `[var|x]` and rejects
  `[var|x ?= false]` for both resolutions. If client captures the error
  instead, Java still rejects absence. Rust keeps a speculative name
  private if neither the input nor the captured shape is common.
- **Third write:** After both arms capture the operation, add
  `${a} [trait|error=client] $x(*)`. Only clients replace it. Java rejects
  `[var|x ?= false]` for both. Rust retains the established name even
  without a shared member.
- **Ordered arms:** If both classes write the same capture in a failing
  arm, the next `:is` or `:test` arm can read it. A write possible for
  one class keeps that condition. Java accepts both forms for either class.

### Optional errors and private names

- **Replay:** A captured optional error can be absent, client or server,
  but cannot switch classes. Java accepts the negated contradiction in
  all three controls. Separate local arms cover all three choices; omit
  server and coverage is unproven. Java agrees on resolved controls.
- **Nested union:** A nested `:is` passes conditional introductions to its
  enclosing union. The current arm still cannot see a new speculative name.
- **Overwrite:** On a missing data target an established capture can clear
  on client or on absence without an unrelated missing error. Java confirms
  each resolved alternative. A recovery probe can read its own new name.
  Later negations in the same arm cannot read that private name via `${x}`
  or `[var|x]`. Java sees both concrete writes on a resolved client.
- **Rewrite inside another probe:** That probe can read its new value;
  on exit the name is private again. Java rejects the second negation on
  resolved client when it reads its own write. A positive overwrite exposes
  the new value only under its condition, leaving other private values
  hidden in the arm. Java sees each concrete write.
- **Projected map:** After `(first)` on captured trait maps, an optional
  error condition can still narrow a later overwrite. Plain and scoped
  comparisons, including a scoped error alias on the right, agree with
  Java for client, server and absence.

## Projection indexing

These historical runs used a local, unoptimized test build. The initial
disjoint comparisons, substring scaling and overlapping-suffix measurements
include assembly.

- Fold each concrete projected value once. Scalar equality and inequality
  reuse folded left text across right alternatives. Prefix and suffix
  comparisons use ordered lookups. Numeric ordering compares one left
  extreme against right values with exact number ordering.
- Substring comparison builds one Aho-Corasick automaton for the right
  alternatives and searches each left value separately, even for a
  singleton. Remove repeated right paths before expansion and coalesce
  equal needles after folding. Empty needles match present text including
  empty text. Only existence matters; leftmost matching avoids copying
  suffix output lists into terminal states.

### Disjoint projections

| Disjoint operands per side | Comparison | Before | After |
| --- | --- | ---: | ---: |
| 500 | Prefix | 0.06 s | 0.03 s |
| 1,000 | Prefix | 0.16 s | 0.02 s |
| 2,000 | Prefix | 0.58 s | 0.02 s |
| 2,000 | Suffix | 0.63 s | 0.03 s |
| 2,000 | Substring | 0.73 s | 0.02 s |
| 2,000 | Numeric ordering | 12.68 s | 0.03 s |

### Substring scaling

Repeated-prefix cases use two `a…` needles ending in different letters.
The haystack is twice their shared prefix length. Singleton cases grow
both the haystack and the number of disjoint needles.

| Case | Before | After |
| --- | ---: | ---: |
| 32 KiB shared prefix | 0.15 s | 0.23 s |
| 64 KiB shared prefix | 0.39 s | 0.33 s |
| 128 KiB shared prefix | 2.41 s | 0.77 s |
| Singleton, 4,096 needles | 0.68 s | 0.08 s |
| Singleton, 8,192 needles | 4.43 s | 0.09 s |
| Singleton, 16,384 needles | 11.30 s | 0.18 s |

### Duplicate needles and repeated operands

| Case | Before | After |
| --- | ---: | ---: |
| 4,096 folded duplicates | 0.28 s | 0.02 s |
| 8,192 folded duplicates | 1.45 s | 0.02 s |
| 16,384 folded duplicates | 6.19 s | 0.03 s |
| 512-element projection repeated 32 times | 0.23 s | 0.03 s |
| 512-element projection repeated 64 times | 0.49 s | 0.03 s |
| 512-element projection repeated 128 times | 0.90 s | 0.02 s |
| 512-element projection repeated 512 times | Not rerun | 0.01 s |

### Overlapping suffixes

Each case uses 256 short `a…` needles plus one long needle. Peak RSS also
includes assembly.

| Long needle | Before | After | Peak RSS before → after |
| --- | ---: | ---: | ---: |
| 32 KiB of `b` | 0.053 s | 0.057 s | 16,316 → 16,268 KiB |
| 8 KiB of `a` | 0.183 s | 0.093 s | 31,204 → 15,232 KiB |
| 16 KiB of `a` | 0.301 s | 0.119 s | 47,736 → 15,116 KiB |
| 32 KiB of `a` | 0.536 s | 0.181 s | 81,180 → 15,884 KiB |
| `z` followed by 32 KiB of `a` | 9.759 s | 0.198 s | 81,656 → 15,756 KiB |

## Repeated captures

Bind 48 members to `x`. Repeat `${x} $s(*) $y(< structure > member :not(:in(${s})))`
two or three times before `integer` inside `:not`. Both implementations
leave both captures nonempty with `s` outside `y`. Rust visits `m047`
last; Java rejected `[var|s|id|member=m047]` after two repetitions.

The following Rust debug ranges each cover three runs:

- **Cache keys:** Three repetitions timed out at 8 s before excluding
  unread overwrites from cache keys. Afterward they took 107–182 ms.
- **First emission:** Adding `member` after each `${x}` or an unrelated
  operation referencing a missing error again exceeded 8 s for three
  repetitions. Checking that the first emission reaches the stores
  unconditionally gave these timings:

| 48 members | Two repetitions | Three repetitions |
| --- | ---: | ---: |
| Unrelated missing error | 417–477 ms | 726–1,408 ms |
| `member` filter | 102–169 ms | 110–215 ms |

- **Both changes:** Three repetitions took 1,241–1,917 ms. With the
  unrelated error resolved, Java kept both captures nonempty and `s`
  outside `y`.
- **First passing member:** `[id|member!=m000]` after each read excludes
  the first member. Finding the first member passing the entire independent
  prefix reduced three repetitions from an 8 s timeout to 40–79 ms.
  Excluding `m046` took 47–90 ms. Java kept both captures nonempty and
  `s` outside `y` when excluding `m000`.
