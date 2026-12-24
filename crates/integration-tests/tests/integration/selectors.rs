use std::fmt::Write as _;

use rusty_smithy_interpreter::{DiagnosticKind, assemble, assemble_with_diagnostics};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

const VALID: &str = include_str!("../../fixtures/selectors/valid.smithy");
const INVALID: &str = include_str!("../../fixtures/selectors/invalid.smithy");
const BOUND: &str = include_str!("../../fixtures/selectors/bound.smithy");
const RESTATED: &str = include_str!("../../fixtures/selectors/restated.smithy");
const MARKED_STRING: &str = "@mark @length(min: 2) string S\nstructure T { a: S }";
const ERROR_ROOT: &str =
    ":root(operation -[error]-> :is([trait|error=client], [trait|error=server] < operation))";
const MISSING_ERROR: &str = "@mark operation S { errors: [Missing] }";
const MISSING_ERROR_WITH_EXTRA: &str =
    "@trait structure extra {}\n@mark operation S { errors: [Missing] }";
const MISSING_INPUT: &str = "@mark operation S { input: Missing }";
const MID: &str = "@mixin structure Mid with [Missing] {}\n@mark structure S with [Mid] {}";
const NO_PARENT_DOC: &str = "structure:not(-[mixin]-> [trait|documentation])";
const NO_PARENT_DOC_EDGE: &str =
    "structure:not(-[mixin]-> -[trait]-> [id=smithy.api#documentation])";
const NO_INPUT_ANCESTOR_DOC: &str =
    "operation:not(-[input]-> -[mixin]-> -[mixin]-> -[trait]-> [id=smithy.api#documentation])";
const INPUT_CHAIN: &str = "@mixin structure Mid with [Missing] {}\nstructure Input with [Mid] {}\n@mark operation S { input: Input }";
const NO_INPUT_DOC: &str = "operation:not(-[input]-> [trait|documentation])";
const NO_INPUT_DOC_EDGE: &str =
    "operation:not(-[input]-> -[trait]-> [id=smithy.api#documentation])";
const NO_NEW_PARENT_DOC: &str = "operation:not(-[input]-> -[mixin]-> [trait|documentation=new])";
const OPEN_INPUT: &str = "structure Input with [Missing] {}\n@mark operation S { input: Input }";
const NO_INPUT_REQUIRED: &str = "operation:not(-[input]-> [trait|required])";
const ENUM_A: &str = "enum:test(> member [trait|enumValue=A])";
const LATE_ENUM: &str = "@mixin enum Known { A }\n@mark enum S with [Missing, Known] {}";
const DOC_OPERATION: &str = "structure Input with [Missing] {}\n@documentation(\"local\") @mark operation S { input: Input }";
const NO_REVERSE_DOC: &str =
    "operation:not(-[trait]-> [id=smithy.api#documentation] <-[trait]- [id=example#Input])";
const NO_INPUT_STRING: &str = "operation:not(-[input]-> [trait|String])";
const CUSTOM_OPERATION: &str = "@trait structure custom {}\nstructure Input with [Missing] {}\n@custom @mark operation S { input: Input }";
const DATA_PRESENT: &str = "operation:test(-[input]-> [trait|example#data ?= true])";
const NO_NEW_MEMBER_DOC: &str = "structure:not(> member [trait|documentation=new])";
const HIDDEN_DOC: &str = "@documentation(\"local\") @mixin(localTraits: [documentation]) structure Mid with [Missing] {}\nstructure Input with [Mid] {}\n@mark operation S { input: Input }";
const MISSING_DATA: &str = "@mark structure S { x: Missing }";
const GATED_EXCLUSION: &str = "operation:test(operation :not(-[error]-> [trait|error=client]), service) :not(-[error]-> [id|name=B][trait|error=server])";
const CONFLICTING_GATE: &str =
    "operation:not(:not(-[error]-> [trait|error=client]) :test(-[error]-> [trait|error=client]))";
const REVERSED_GATE: &str =
    "operation:not(:test(-[error]-> [trait|error=client]) :not(-[error]-> [trait|error=client]))";
const INDEPENDENT_GATE: &str = "operation:not(:not(-[error]-> [id|name=A][trait|error=client]) :test(-[error]-> [id|name=B][trait|error=client]))";
const TOPDOWN_EXCLUSION: &str =
    "operation:topdown(:not(-[error]-> [trait|error=client]), -[error]-> [trait|error=server])";
const CONTRADICTORY_FILTER_ARMS: &str = "operation:is(:test(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=client]), :test(-[error]-> [trait|error=server]):not(-[error]-> [trait|error=server]))";
const COMPLEMENTARY_FILTER_ARMS: &str = "operation:is(:test(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=server]), :test(-[error]-> [trait|error=server]):not(-[error]-> [trait|error=client]))";
const INDEPENDENT_FILTER_ARMS: &str = "operation:is(:test(-[error]-> [id|name=A][trait|error=client]):not(-[error]-> [id|name=B][trait|error=client]), :test(-[error]-> [id|name=A][trait|error=server]))";
const SPLIT_TOPDOWN: &str = "operation:topdown(:is([id|name=A] -[error]-> [trait|error=client], [id|name=B] -[error]-> [trait|error=server]))";
const SPLIT_TEST: &str = "operation:test(:is([id|name=A] -[error]-> [trait|error=client], [id|name=B] -[error]-> [trait|error=server]))";
const SPLIT_NOT: &str = ":not(:is([id|name=A] -[error]-> [trait|error=client], [id|name=B] -[error]-> [trait|error=server]))";
const ROOT_NEGATED_TEST: &str =
    "operation:test(-[error]-> [trait|error=client,server]):not(-[error]-> [trait|error=client])";
const SPLIT_IN: &str = "operation:in(:is([id|name=A] -[error]-> [trait|error=client] <-[error]- [id|name=A], [id|name=B] -[error]-> [trait|error=server] <-[error]- [id|name=B]))";
const SPLIT_ROOT: &str = " :root([id|name=Z])";
const SHARED_ERROR: &str =
    "operation A { errors: [E] }\noperation B { errors: [E] }\n@mark string Z";
const INHERITED_EXCLUSION: &str = "service:test(:topdown(:test(-[error]-> [trait|error=client]), operation :root(service -[error]-> [trait|error=client])) operation, -[error]-> [trait|error=server])";
const MISSING_PUT: &str = "@mark resource S { put: Missing }";
const FRONTIER_TEST: &str = "operation:test(:recursive(:is(-[error]->, [trait|error=client] <, [trait|error=server] -[trait]->)) :not(structure))";
const FRONTIER_IN: &str = "operation:in(:recursive(:is(-[error]->, [trait|error=client] <, [trait|error=server] -[trait]->)) :is(operation, <-[trait]- < operation))";
const RECURSIVE_WITNESS: &str = "operation:test(-[error]-> :test(:recursive(:is([trait|error=client], [trait|error=server] < operation))))";
const REVERSE_ROOT: &str = ":root([id=smithy.api#error] <-[trait]- :is([trait|error=client], [trait|error=server] < operation))";
const RETURN_CHOICE: &str =
    "< operation -[error]-> :is([trait|error=client], [trait|error=server] < operation)";
const NESTED_MEMBERSHIP: &str = "operation:in(:is(-[error]-> :is([trait|error=client], [trait|error=server] < operation), blob) :is(< operation, operation))";
const NESTED_SET: &str = "operation :is(-[error]-> :is([trait|error=client], [trait|error=server] < operation), blob) :is(< operation, operation)";

#[test_case(false; "elided then explicit")]
#[test_case(true; "explicit then elided")]
fn selector_sees_merged_bound_member(reverse: bool) {
    let bound = parse_document(BOUND).unwrap();
    let restated = parse_document(RESTATED).unwrap();
    let mut files = [("bound", &bound), ("restated", &restated)];
    if reverse {
        files.reverse();
    }
    let model = assemble(&files).unwrap();
    let java = include_str!("../../fixtures/selectors/bound.json");
    assert_eq!(model, from_json_ast(java).unwrap());
    assert_eq!(model, from_json_ast(&to_json_ast(&model).unwrap()).unwrap());
}

#[test_case(false; "selector declared first")]
#[test_case(true; "selector declared last")]
fn rejected_bound_application_keeps_its_origin(reverse: bool) {
    let text = BOUND.replace("> string", "> integer");
    let bound = parse_document(&text).unwrap();
    let restated = parse_document(RESTATED).unwrap();
    let mut files = [("bound", &bound), ("restated", &restated)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        matches!(&error.kind, DiagnosticKind::InvalidTraitTarget {target, trait_id, ..}
        if target == "example.bound#Request$id" && trait_id == "example.bound#readKey")
    );
    assert_eq!(error.primary.source, "bound");
    assert_eq!(&text[error.primary.span.clone()], "@readKey");
}

#[test_case("resource -[property]-> string < member"; "reverse property target")]
#[test_case("resource -[read]-> operation -[output]-> structure > member:test(> string)"; "elided output")]
fn resource_property_selects_elided_member(selector: &str) {
    let text = format!(
        "$version: \"2.0\"\nnamespace example\n@trait(selector: \"{selector}\") structure titleField {{}}\nresource Item {{ properties: {{ title: String }} read: Read }}\n@readonly operation Read {{ output := for Item {{ @titleField $title }} }}"
    );
    let doc = parse_document(&text).unwrap();
    let model = assemble(&[("item", &doc)]).unwrap();
    assert!(model.traits["example#ReadOutput$title"].contains_key("example#titleField"));
}

#[test]
fn mixin_only_elision_uses_inherited_target() {
    let text = "$version: \"2.0\"\nnamespace example\n@trait(selector: \"structure > member:test(> integer)\") structure numeric {}\n@mixin structure Keys { id: String }\nstructure Request with [Keys] { @numeric $id }";
    let doc = parse_document(text).unwrap();
    let report = assemble_with_diagnostics(&[("request", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        matches!(&error.kind, DiagnosticKind::InvalidTraitTarget {target, ..}
        if target == "example#Request$id")
    );
    assert_eq!(&text[error.primary.span.clone()], "@numeric");
}

#[test]
fn inherited_member_has_its_own_selector_result() {
    let base = parse_document(
        "$version: \"2.0\"\nnamespace example\n@trait(selector: \"structure[trait|mixin] > member\") structure marked {}\n@mixin structure Base { @marked value: String }",
    ).unwrap();
    let text = "$version: \"2.0\"\nnamespace example\nstructure Derived with [Base] {}";
    let derived = parse_document(text).unwrap();
    let report = assemble_with_diagnostics(&[("base", &base), ("derived", &derived)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        matches!(&error.kind, DiagnosticKind::InvalidTraitTarget {target, ..} if target == "example#Derived$value")
    );
    assert_eq!(error.primary.source, "derived");
    assert_eq!(error.related.as_ref().unwrap().source, "base");
    assert_eq!(&text[error.primary.span.clone()], "Derived");
}

#[test]
fn operation_error_suppresses_only_the_invalid_marker() {
    let document = parse_document(
        "$version: \"2.0\"\nnamespace example\noperation Get { input: Input }\n@input @required string Input",
    ).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let [operation, selector] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(
        operation.kind,
        DiagnosticKind::InvalidOperationTarget { .. }
    ));
    assert!(
        matches!(&selector.kind, DiagnosticKind::InvalidTraitTarget {trait_id, ..} if trait_id == "smithy.api#required")
    );
}

#[test_case("", "put: Missing", None; "only unresolved put is reported")]
#[test_case("@required ", "put: Missing", Some("smithy.api#required"); "unrelated trait on same resource is checked")]
#[test_case("", "read: Missing", Some("smithy.api#noReplace"); "another missing role does not suppress noReplace")]
fn unresolved_lifecycle_binding_limits_selector_diagnostics(
    marker: &str,
    binding: &str,
    rejected: Option<&str>,
) {
    let text = format!(
        "$version: \"2.0\"\nnamespace example\n@noReplace {marker}resource R {{ {binding} }}"
    );
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let (relationship, selectors) = report.diagnostics.split_first().unwrap();
    assert!(
        matches!(&relationship.kind, DiagnosticKind::UnknownTarget(id) if id == "example#Missing"),
        "{report:?}"
    );
    assert_eq!(&text[relationship.primary.span.clone()], "Missing");
    match (rejected, selectors) {
        (None, []) => {}
        (Some(expected), [error]) => {
            assert!(
                matches!(&error.kind, DiagnosticKind::InvalidTraitTarget { target, trait_id, .. }
                    if target == "example#R" && trait_id == expected),
                "{report:?}"
            );
            assert_eq!(
                text[error.primary.span.clone()].strip_prefix('@'),
                expected.strip_prefix("smithy.api#")
            );
        }
        _ => panic!("{report:?}"),
    }
}

#[test_case("resource:test(-[put]->)", "@noReplace @mark resource S { put: Missing }", false; "custom and prelude share a missing put")]
#[test_case("resource:not(-[put]->)", "@mark resource S { put: Missing }", true; "declared missing put defeats negation")]
#[test_case("resource:not(-[instanceOperation]->)", "@mark resource S { put: Missing }", true; "missing put guarantees instance binding")]
#[test_case("resource:not(-[instanceOperation]->)", "@mark resource S { list: Missing }", false; "missing list does not guarantee instance binding")]
#[test_case("resource:not(-[put]-> operation)", "@mark resource S { put: Missing }", true; "declared put requires an operation")]
#[test_case("resource:not(:root(resource -[put]->))", "@mark resource S { put: Missing }", true; "root traversal sees declared put")]
#[test_case("resource:not(-[put]-> resource)", "@mark resource S { put: Missing }", false; "declared put cannot supply a resource")]
#[test_case("operation:not(-[input]-> structure)", "@mark operation S { input: Missing }", true; "declared input requires a structure")]
#[test_case("service:not(-[operation]-> operation)", "@mark service S with [Missing] {}", false; "unavailable mixin need not declare operations")]
#[test_case("structure:not(> member > dataType)", "@mark structure S { x: Missing }", true; "declared member requires data")]
#[test_case("structure $d(> member >) :not([var|d|trait|smithy.api#error=client])", "@mark structure S { x: Missing }", true; "captured optional error can be client")]
#[test_case("structure $d(> member >) :not([var|d|trait|error=other])", "@mark structure S { x: Missing }", false; "captured optional error excludes illegal class")]
#[test_case("structure $d(> member >) :not([@: @{var|d|trait|error}=client && @{var|d|trait|smithy.api#error}=server])", "@mark structure S { x: Missing }", false; "captured optional aliases share a class")]
#[test_case("structure $d(> member >) $x(*) :is([var|d|trait|error=client] $x(integer) integer, [var|x])", MISSING_DATA, true; "direct optional error guard clears capture for client")]
#[test_case("structure $d(> member >) $x(*) :is([var|d|trait|(first)|error=client] $x(integer) integer, [var|x])", MISSING_DATA, true; "first consumes the captured projection before the error guard")]
#[test_case("structure $d(> member >) $x(*) :is([@var|d|trait|(first): @{error}=client] $x(integer) integer, [var|x])", MISSING_DATA, true; "scoped error guard after first clears capture for client")]
#[test_case("structure $d(> member >) $x(*) :is([@var|d|trait|(first): client=@{smithy.api#error}] $x(integer) integer, [var|x])", MISSING_DATA, true; "scoped error alias on the right retains the guard through first")]
#[test_case("structure $d(> member >) $x(*) :is([@var|d|trait|(first): @{error}=client && @{smithy.api#error}=server] $x(integer) integer, [var|x])", MISSING_DATA, false; "scoped aliases after first cannot disagree")]
#[test_case("structure $d(> member >) ${d} :not([trait|error=server]) $s(*) [var|s] < member < structure", "@mark structure S { x: Missing }", true; "replayed optional error cannot establish absence before store")]
#[test_case("structure $d(> member) ${d} :not([id='example#S$x']) $s(*) [var|s] < structure", "@mark structure S with [Missing] {}", true; "replayed inherited member cannot disprove a possible identity")]
#[test_case("structure $d(> member) ${d} :not([trait|error=server]) $s(*) [var|s] < structure", "@mark structure S with [Missing] {}", true; "replayed inherited member keeps uncertain traits")]
#[test_case("structure:test(> member > :not([trait|error]))", "@mark structure S { x: Missing }", true; "missing data target may carry error")]
#[test_case("structure:test(> member > :not([trait|error ?= true]))", "@mark structure S { x: Missing }", true; "missing data target may have explicit error presence")]
#[test_case("structure:test(> member > [trait|error])", "@mark structure S { x: Missing }", true; "missing data target need not carry error")]
#[test_case("structure:test(> member > [trait|error ?= false])", "@mark structure S { x: Missing }", true; "missing data target cannot prove error absence")]
#[test_case("structure:test(> member > :not([trait|error=other]))", "@mark structure S { x: Missing }", false; "optional error cannot have an unknown class")]
#[test_case("structure:test(> member > :not([trait|error|(length) != 6]))", "@mark structure S { x: Missing }", false; "optional error classes both have six characters")]
#[test_case("structure:test(> member > :not([trait|error|(length) = 6]))", "@mark structure S { x: Missing }", true; "optional error may have six characters")]
#[test_case("structure:test(> member > [trait|smithy.api#error|field ?= false])", "@mark structure S { x: Missing }", false; "optional error has no nested field")]
#[test_case("structure:test(> member > :not([trait|error=other, server]))", "@mark structure S { x: Missing }", true; "optional error preserves legal alternatives")]
#[test_case("structure:test(> member > :not([@: @{trait|smithy.api#error} = other]))", "@mark structure S { x: Missing }", false; "scoped optional error excludes an illegal class")]
#[test_case("structure:test(> member > :not([@trait: @{error|(length)} = 6]))", "@mark structure S { x: Missing }", true; "scoped optional error can have legal length")]
#[test_case("structure:test(> member > :not([@trait: client = @{smithy.api#error}]))", "@mark structure S { x: Missing }", true; "scoped optional error on right can be client")]
#[test_case("structure:test(> member > :not([@trait: @{error} = client && @{smithy.api#error} = server]))", "@mark structure S { x: Missing }", false; "scoped optional error aliases share one class")]
#[test_case("structure $d(> member >) :not(${d} [trait|error=client] $x(*) [trait|smithy.api#error=client])", "@mark structure S { x: Missing }", true; "matching optional class survives a store")]
#[test_case("structure $d(> member >) :not(${d} :not([trait|error=client]) $x(*) [trait|error ?= false])", "@mark structure S { x: Missing }", true; "excluding client retains optional absence")]
#[test_case("structure:test(> member > :not([trait|error=client][trait|error=server]))", MISSING_DATA, false; "local error choice cannot be both classes")]
#[test_case("structure:test(> member > :is([trait|error ?= false], [trait|error=client, server]))", MISSING_DATA, false; "local error choice covers absence and both classes")]
#[test_case("structure:test(> member > :is([trait|error ?= false], [trait|error], < service))", MISSING_DATA, false; "mixed union covers optional error choices despite an unreachable arm")]
#[test_case("structure:test(> member > :recursive(:is([trait|error ?= false], [trait|error], < service)))", MISSING_DATA, false; "recursive mixed union covers optional error choices despite an unreachable arm")]
#[test_case("structure:test(> member > :in(:is([trait|error ?= false], [trait|error], < service)))", MISSING_DATA, false; "mixed union retains the same endpoint for every error choice")]
#[test_case("structure:test(> member > :recursive(:is([trait|error ?= false], [trait|error], < service)) < member)", MISSING_DATA, false; "recursive mixed union covers optional choices before a suffix")]
#[test_case("structure:test(> member > :is([trait|error ?= false], [trait|error], < service) [trait|error])", MISSING_DATA, true; "mixed union suffix still depends on the optional error choice")]
#[test_case("structure:test(> member > :is([trait|error ?= false], [trait|error=client]))", MISSING_DATA, true; "local error choice still permits server")]
#[test_case("structure:test(> member > :not(:test([trait|error=client]) :in([trait|smithy.api#error=SERVER i])))", MISSING_DATA, false; "local error choice survives nested test and membership")]
#[test_case("structure:test(> member > :test(:not([trait|error]), [trait|error=client], [trait|error=server]))", MISSING_DATA, false; "local error choice exhaustive test alternatives")]
#[test_case("structure:test(> member > :not([trait|error ?= false][trait|error|(length) = 6]))", MISSING_DATA, false; "local error choice absence has no length")]
#[test_case("structure:test(> member > :not([trait|error=client][trait|error=CLIENT i]))", MISSING_DATA, true; "local error choice can satisfy compatible filters")]
#[test_case("structure:test(> member > :is([trait|error ?= false], [trait|error][trait|documentation]))", MISSING_DATA, true; "local error choice does not establish unrelated presence")]
#[test_case("structure:test(> member > :not([trait|error=client] < member [trait|error=server]))", MISSING_DATA, false; "local error choice stops at known member")]
#[test_case("structure:test(> member > :is([trait|error ?= false], [trait|(keys)=smithy.api#error]))", MISSING_DATA, false; "local error choice present key is projected")]
#[test_case("structure:test(> member > :not([trait|error ?= false][trait|(keys)=smithy.api#error]))", MISSING_DATA, false; "absent error key cannot be projected")]
#[test_case("structure:test(> member > :not([trait|error ?= false][trait|(keys)|(first)=smithy.api#error]))", MISSING_DATA, false; "absent error key cannot be first")]
#[test_case("structure:test(> member > :not([trait|error ?= false][trait|(keys)=smithy.api#error,example#other]))", MISSING_DATA, true; "absent error key permits other keys")]
#[test_case("structure:test(> member > :not([trait|error ?= false][trait|(keys)=smithy.api#error i]))", MISSING_DATA, false; "absent error key excludes other casing")]
#[test_case("structure:test(> member > :not([@trait: @{error} ?= false && @{(keys)} = smithy.api#error]))", MISSING_DATA, false; "scoped absent error key cannot match on the left")]
#[test_case("structure:test(> member > :not([@: @{trait|error} ?= false && smithy.api#error = @{trait|(keys)|(first)}]))", MISSING_DATA, false; "scoped absent error key cannot match first on the right")]
#[test_case("structure:test(> member > :not([@trait: @{error} ?= false && smithy.api#error = @{(keys)} i]))", MISSING_DATA, false; "scoped absent error key excludes folded alternatives on the right")]
#[test_case("structure:test(> member > :not([@trait: @{error} ?= false && @{(keys)} = Smithy.api#Error]))", MISSING_DATA, false; "scoped absent error key also excludes an alternate spelling")]
#[test_case("structure:test(> member > :not([trait|error ?= false][trait|(keys)|(first)=SMITHY.API#ERROR i]))", MISSING_DATA, false; "absent error key cannot be first after folding")]
#[test_case("structure:test(> member > :not([trait|error=client] :test(< member) [trait|error=server]))", MISSING_DATA, false; "nested traversal returns to same error choice")]
#[test_case("structure:test(> member > :not([trait|error=client] :test([trait|error=server] < member)))", MISSING_DATA, false; "nested traversal prefix shares the input error choice")]
#[test_case("structure:test(> member > :recursive(:not([trait|error=client] < member) < member))", MISSING_DATA, true; "recursive negation cannot assume an optional error is absent")]
#[test_case("structure:test(> member > :not([trait|error=client] < member) < member)", MISSING_DATA, true; "direct negation cannot assume an optional error is absent")]
#[test_case("structure:test(> member > :recursive(:not([trait|error=other] < member) < member))", MISSING_DATA, false; "recursive negation can exclude an impossible error class")]
#[test_case("structure:test(> member > :not([trait|error ?= false] :test([trait|error] < member)))", MISSING_DATA, false; "nested traversal prefix preserves assigned error absence")]
#[test_case("structure:test(> member > :not([@trait: @{error} ?= false] :test([@trait: client = @{smithy.api#error}] < member)))", MISSING_DATA, false; "scoped right operand sees assigned absence before nested traversal")]
#[test_case("structure:test(> member > :not([trait|error=client] :in([trait|error=server] < member >)))", MISSING_DATA, false; "nested membership prefix shares the input error choice")]
#[test_case("structure:test(> member > :not([trait|error=client] :test(:is([trait|error=server] < member, service))))", MISSING_DATA, false; "traversing union test reads the input before leaving")]
#[test_case("structure:test(> member > :not([trait|error=client] :is([trait|error=server] < member, service)))", MISSING_DATA, false; "direct traversing union reads the input before leaving")]
#[test_case("structure:test(> member > :not([trait|error=client] :is(*, < service) [trait|error=server]))", MISSING_DATA, false; "mixed union preserves choice on identity arm")]
#[test_case("structure:test(> member > :not([trait|error=client] :is(service, :is(*, < service)) [trait|error=server]))", MISSING_DATA, false; "nested mixed union keeps the input in its inner arm")]
#[test_case("structure:test(> member > :not([trait|error=client] :recursive(:is(*, < service)) [trait|error=server]))", MISSING_DATA, false; "recursive mixed union carries the input into its suffix")]
#[test_case("structure:test(> member > :not([trait|error=client] :recursive(< member) member))", MISSING_DATA, true; "recursive traversal still emits a different endpoint")]
#[test_case("structure:test(> member > :not([trait|error ?= false] :is(< service, *) [trait|error]))", MISSING_DATA, false; "mixed union preserves absence on second arm")]
#[test_case("structure:test(> member > :not([trait|error=client] :recursive([trait|error=server] < member)))", MISSING_DATA, false; "recursive first step reads the input choice")]
#[test_case("structure:test(> member > :not([trait|error ?= false] :test(:recursive([trait|error] < member))))", MISSING_DATA, false; "nested recursive first step reads assigned absence")]
#[test_case("structure:test(> member > :not([trait|error=client] :recursive([trait|error=client] < member)))", MISSING_DATA, true; "recursive first step can match the assigned class")]
#[test_case("structure:test(> member > :not([trait|error=client] :in(:is(service, [trait|error=server] < member >))))", MISSING_DATA, false; "traversing union membership reads the input in its second arm")]
#[test_case("structure:test(> member > :not([trait|error=client] :test(:is([trait|error=client] < member, service))))", MISSING_DATA, true; "traversing union allows consistent input choices")]
#[test_case("structure:test(> member > :not([trait|error=client] :test(:is(service, :is([trait|error ?= false] < member, operation)))))", MISSING_DATA, false; "nested traversing union preserves assigned absence")]
#[test_case("structure:test(> member > :not([trait|error=client] :test(:root([trait|error=server]))))", "@mark structure S { x: Missing }\n@error(\"server\") structure Failure {}", true; "nested root starts an independent error choice")]
#[test_case("structure:test(> member > :not([trait|error=client] :test(:is([trait|error=server], < member)) [trait|error=server]))", MISSING_DATA, false; "traversing predicate union preserves the outer input")]
#[test_case("operation:test([trait|error ?= false] :not(-[error]-> [trait|error=server]) [trait|error ?= false], :test(-[error]-> [trait|error=server]))", MISSING_ERROR, false; "local group retains a guarded exclusion witness")]
#[test_case("structure:test(> member > :not([trait|error=client][trait|error=server] < member))", MISSING_DATA, false; "local error choice contradiction blocks traversal")]
#[test_case("resource:not(:is(-[read]->, -[put]-> *))", "@mark resource S { put: Missing }", true; "declared missing put supplies an existence alternative")]
#[test_case("resource:not(-[put]-> [trait|documentation])", "@mark resource S { put: Missing }", false; "missing put does not guarantee a destination trait")]
#[test_case("resource[trait|error ?= false][trait|error ?= false]:not(-[put]-> [trait|documentation])", "@mark resource S { put: Missing }", false; "grouped filters retain ordinary negation on resolved resources")]
#[test_case("resource[trait|error ?= false][trait|error ?= false]:not(-[put]-> [trait|error=client])", MISSING_PUT, false; "grouped ordinary negation works without a required error target")]
#[test_case("structure:test(> member > :not(< member > [trait|error=client] [trait|error=server]))", MISSING_DATA, false; "direct traversal shares its destination error choice")]
#[test_case("structure:test(> member > :not(:is(< member > [trait|error=client]) [trait|error=server]))", MISSING_DATA, false; "union arm shares its destination choice with the suffix")]
#[test_case("structure:test(> member > :not(:is(< member > [trait|error=client]) [trait|error=client]))", MISSING_DATA, true; "union arm can share a compatible destination choice")]
#[test_case("structure:test(> member > :not(:root(member > [trait|error=client]) [trait|error=server]))", MISSING_DATA, false; "root shares its destination choice with the suffix")]
#[test_case("structure:test(> member :recursive(:is(member >, [trait|error] < member)) :is([trait|error ?= false],member))", MISSING_DATA, false; "recursive stop and continuation cover all optional error choices")]
#[test_case("structure:test(> member :recursive(:is(member >, [trait|error] < member)) :is([trait|error ?= true],member))", MISSING_DATA, true; "recursive continuation cannot cover an absent error without a stopping witness")]
#[test_case("resource:not(-[put]-> [trait|(length)=0])", "@mark resource S { put: Missing }", false; "missing put need not have zero traits")]
#[test_case("resource:test(-[put]-> [trait|(length) >= 0])", MISSING_PUT, false; "missing put trait count is nonnegative")]
#[test_case("resource:test(-[put]-> [trait|(length) != -1])", MISSING_PUT, false; "missing put trait count excludes negative text")]
#[test_case("resource:test(-[put]-> [trait|(length) > -0.1])", MISSING_PUT, false; "trait count exceeds negative fraction")]
#[test_case("resource:not(-[put]-> [trait|(length) >= 0])", MISSING_PUT, true; "cannot negate nonnegative trait count")]
#[test_case("resource:not(-[put]-> [trait|(length) != -1])", MISSING_PUT, true; "cannot negate impossible trait count inequality")]
#[test_case("resource:test(-[put]-> [trait|(length) > 0])", MISSING_PUT, true; "missing put need not have traits")]
#[test_case("resource:test(-[put]-> [trait|(length) != 0])", MISSING_PUT, true; "zero remains a possible count")]
#[test_case("resource:test(-[put]-> [trait|(length) != 0, 1])", MISSING_PUT, false; "distinct inequalities include zero")]
#[test_case("resource:test(-[put]-> [trait|(length) = 0])", MISSING_PUT, true; "zero is not an exact count")]
#[test_case("resource:test(-[put]-> [trait|(length)|(length) >= 1])", MISSING_PUT, false; "zero count still has a digit")]
#[test_case("resource:test(-[put]-> [trait|documentation|(length) >= 0])", MISSING_PUT, true; "optional trait has no guaranteed length")]
#[test_case("resource:not(-[put]-> [trait|documentation ?= false])", "@mark resource S { put: Missing }", false; "missing put need not lack documentation")]
#[test_case("resource:test(-[put]-> [trait|documentation])", "@mark resource S { put: Missing }", true; "missing put cannot supply a destination trait")]
#[test_case("resource:test(-[put]-> :not([trait|error=client] :test([trait|error=server])))", MISSING_PUT, false; "test cannot read an incompatible initial error choice")]
#[test_case("resource:test(-[put]-> :not([trait|error=client] :topdown([trait|error=server])))", MISSING_PUT, false; "topdown cannot read an incompatible initial error choice")]
#[test_case("resource:test(-[put]-> :not([trait|error=client] :topdown([trait|error=client])))", MISSING_PUT, true; "topdown admits a compatible initial error choice")]
#[test_case("resource:test(-[put]-> :not([trait|error=client] :topdown(*, [trait|error=client])))", MISSING_PUT, false; "topdown exclusion observes the initial error choice")]
#[test_case("resource:test(-[put]-> :not(:topdown([trait|error=client]) [trait|error=server]))", MISSING_PUT, false; "topdown keeps the choice on an unchanged output")]
#[test_case("service:test(-[operation]-> :not(< service :topdown([trait|error=client]) [trait|error=server]))", "@mark service S { operations: [Missing] }", false; "topdown child choice survives to an incompatible suffix")]
#[test_case("service:test(-[operation]-> :not(< service :topdown([trait|error=client]) [trait|error=client]))", "@mark service S { operations: [Missing] }", true; "topdown child can match a compatible suffix")]
#[test_case("service $x(:topdown([trait|error=client]) operation) :not(${x} [trait|error=server])", "@mark service S { operations: [Missing] }", false; "captured topdown child cannot change to an incompatible suffix choice")]
#[test_case("service $x(:topdown([trait|error=client]) operation) :not(${x} [trait|error=client])", "@mark service S { operations: [Missing] }", true; "captured topdown child can match its admitted suffix choice")]
#[test_case("service:test(:topdown([trait|error=client]) operation [trait|error=client])", "@mark service S { operations: [Missing] }", true; "topdown child match in one class is not definite")]
#[test_case("service:test(:topdown(operation:is([trait|error ?= false], [trait|error])) operation)", "@mark service S { operations: [Missing] }", false; "topdown can cover all child choices without inheriting admission")]
#[test_case("resource:test(-[put]-> :topdown(*, [trait|error=client]))", MISSING_PUT, true; "topdown single exclusion needs definite evidence on a placeholder")]
#[test_case("resource:test(-[put]-> :topdown(*, [trait|error=other]))", MISSING_PUT, false; "topdown can definitely exclude an impossible class")]
#[test_case("resource:topdown(*, -[put]-> [trait|error=client])", MISSING_PUT, false; "topdown retains ordinary exclusion on a resolved input")]
#[test_case("resource:topdown(*, :is([trait|error=client], -[put]-> [trait|error=client])) [trait|error ?= false]", MISSING_PUT, false; "layered topdown retains ordinary exclusion on a resolved input")]
#[test_case("resource:is(:not(-[put]->), :test(-[read]->))", "@mark resource S { put: Missing, read: Get }\n@readonly operation Get {}", false; "resolved read provides a positive alternative to negated put")]
#[test_case("service:not(-[operation]->)", "@mark service S with [Missing] {}", false; "unknown mixin need not supply an operation")]
#[test_case("operation:test(-[input]-> structure)", "@mark operation S { input: Missing }", false; "missing operation input")]
#[test_case("operation:test(-[error]-> [trait|error])", "@mark operation S { errors: [Missing] }", false; "missing error guarantees trait presence")]
#[test_case("operation:test(-[error]-> [@: 0 < @{trait|(length)}])", "@mark operation S { errors: [Missing] }", false; "scoped error count has a lower bound on the right")]
#[test_case("operation:test(-[error]-> [@: 0 <= @{trait|(values)|(length)|(first)}])", MISSING_ERROR, false; "scoped first length on right is nonnegative")]
#[test_case("operation:test(-[error]-> [@: 0 != @{trait|(values)|(length)|(first)}])", MISSING_ERROR, true; "scoped first length on right may be zero")]
#[test_case("operation:test(-[error]-> [@: 1 != @{trait|(length)}])", "@mark operation S { errors: [Missing] }", true; "scoped error count might equal one")]
#[test_case("operation:test(-[error]-> [trait|(length) >= 1])", "@mark operation S { errors: [Missing] }", false; "missing error guarantees one or more traits")]
#[test_case("operation:test(-[error]-> :not([trait|(length) >= 1]))", "@mark operation S { errors: [Missing] }", true; "missing error cannot negate trait minimum")]
#[test_case("operation:test(-[error]-> [trait|(length) > 0])", "@mark operation S { errors: [Missing] }", false; "missing error has positive trait count")]
#[test_case("operation:test(-[error]-> [trait|(length) != 0])", "@mark operation S { errors: [Missing] }", false; "missing error has nonzero trait count")]
#[test_case("operation:test(-[error]-> :not([trait|(length) < 1]))", "@mark operation S { errors: [Missing] }", false; "trait count cannot fall below one")]
#[test_case("operation:test(-[error]-> :not([trait|(length) <= 0]))", "@mark operation S { errors: [Missing] }", false; "trait count cannot be nonpositive")]
#[test_case("operation:test(-[error]-> :not([trait|(length) = 0]))", "@mark operation S { errors: [Missing] }", false; "trait count cannot equal zero")]
#[test_case("operation:test(-[error]-> :not([trait|(length) = 0, 2]))", "@mark operation S { errors: [Missing] }", true; "trait count may match second alternative")]
#[test_case("operation:test(-[error]-> :not([trait|(length) <= 1]))", "@mark operation S { errors: [Missing] }", true; "trait count may equal minimum")]
#[test_case("operation:test(-[error]-> :not([trait|(length) > 1]))", "@mark operation S { errors: [Missing] }", true; "trait count may exceed minimum")]
#[test_case("operation:test(-[error]-> [trait|(length)|(length) >= 1])", "@mark operation S { errors: [Missing] }", false; "trait count has decimal digits")]
#[test_case("operation:test(-[error]-> [trait|(length)|(length) = 1])", "@mark operation S { errors: [Missing] }", true; "trait count need not have one digit")]
#[test_case("operation:test(-[error]-> [trait|(length) = 1])", "@mark operation S { errors: [Missing] }", true; "missing error has no exact trait count")]
#[test_case("operation:test(-[error]-> [trait|(length) != 2])", "@mark operation S { errors: [Missing] }", true; "missing error may have two traits")]
#[test_case("operation:test(-[error]-> [trait|(length) != 1, 2])", "@mark operation S { errors: [Missing] }", false; "distinct inequalities cover every trait count")]
#[test_case("operation:test(-[error]-> [trait|(length) != 1, 1])", "@mark operation S { errors: [Missing] }", true; "repeated inequality can miss the trait count")]
#[test_case("operation:test(-[error]-> :not([trait|(length) != 1, 2]))", "@mark operation S { errors: [Missing] }", true; "cannot negate exhaustive trait count alternatives")]
#[test_case("operation:test(-[error]-> [trait|error=server])", "@mark operation S { errors: [Missing] }", true; "missing error has no known server value")]
#[test_case("operation:test(-[error]-> :not(< operation -[error]-> [trait|documentation]))", MISSING_ERROR, true; "return traversal has possible documentation")]
#[test_case("operation:test(-[error]-> :not(< operation :test(-[error]-> [trait|documentation])))", MISSING_ERROR, true; "nested test has possible documentation")]
#[test_case("operation:test(-[error]-> :not(:root(operation :test(-[error]-> [trait|documentation]))))", MISSING_ERROR, true; "nested root has possible documentation")]
#[test_case("operation:test(-[error]-> :not(< operation :in(-[error]-> [trait|documentation] < operation)))", MISSING_ERROR, true; "nested membership has possible documentation")]
#[test_case("operation:test(-[error]-> :not(< operation :test(-[error]-> service)))", MISSING_ERROR, false; "nested test has impossible type")]
#[test_case(RECURSIVE_WITNESS, MISSING_ERROR, false; "recursive existence permits different witnesses")]
#[test_case(FRONTIER_TEST, MISSING_ERROR, false; "recursive frontier has different witnesses")]
#[test_case(FRONTIER_IN, MISSING_ERROR, false; "recursive frontier converges after membership suffix")]
#[test_case("operation:in(:recursive(:is(-[error]->, [trait|error=client] <)) :is(operation, [trait|error=server] < operation))", MISSING_ERROR, false; "recursive frontier can stop at different depths")]
#[test_case("operation:in(:recursive(:is(-[error]->, [trait|error=client] <, [trait|error=server] -[trait]->)) operation)", MISSING_ERROR, true; "recursive frontier misses server membership")]
#[test_case("operation:test(-[error]-> :test(:recursive([trait|error=client])))", MISSING_ERROR, true; "recursive existence needs both choices")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server]))", "@mark operation S { errors: [Missing] }", false; "error union covers both values")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server], >))", "@mark operation S { errors: [Missing] }", false; "mixed union covers both errors")]
#[test_case("operation:test(-[error]-> :test(>, [trait|error=server], [trait|error=client]))", "@mark operation S { errors: [Missing] }", false; "mixed test covers both errors")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=client], [trait|error=server], >)))", "@mark operation S { errors: [Missing] }", true; "cannot negate exhaustive mixed union")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=client], >)))", "@mark operation S { errors: [Missing] }", true; "cannot negate possible mixed union")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=other], < service)))", "@mark operation S { errors: [Missing] }", false; "negation requires both local and graph miss")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=other], < operation)))", "@mark operation S { errors: [Missing] }", true; "local miss cannot negate reverse traversal")]
#[test_case("operation:test(-[error]-> :not(< service))", "@mark operation S { errors: [Missing] }", false; "negated traversal still checks graph")]
#[test_case("operation:test(-[error]-> :not(< operation))", "@mark operation S { errors: [Missing] }", true; "negated traversal finds operation")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=client] < operation, [trait|error=server] < operation)))", "@mark operation S { errors: [Missing] }", true; "both error prefixes reach declaring operation")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] < operation, [trait|error=server] < operation) [id|name=S])", "@mark operation S { errors: [Missing] }", false; "both prefixes emit the same operation")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=client] < operation, [trait|error=server] < service)))", "@mark operation S { errors: [Missing] }", true; "one possible traversal prevents definite negation")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=client] < service, [trait|error=server] < service)))", "@mark operation S { errors: [Missing] }", false; "both prefixed traversals miss")]
#[test_case("operation:test(-[error]-> :test([trait|error=client] < operation, [trait|error=server] -[trait]->))", "@mark operation S { errors: [Missing] }", false; "predicate witnesses may differ by choice")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] < operation, [trait|error=server] -[trait]->))", "@mark operation S { errors: [Missing] }", false; "existence permits different union witnesses")]
#[test_case("operation:in(-[error]-> :is([trait|error=client], [trait|error=server] < operation) :is(< operation, operation))", "@mark operation S { errors: [Missing] }", false; "membership suffix converges on the operation")]
#[test_case("operation -[error]-> :is([trait|error=client], [trait|error=server] < operation) :is(< operation, operation)", "@mark operation S { errors: [Missing] }", false; "set suffix converges on the operation")]
#[test_case(NESTED_MEMBERSHIP, "@mark operation S { errors: [Missing] }", false; "nested membership converges after outer union")]
#[test_case(NESTED_SET, "@mark operation S { errors: [Missing] }", false; "nested set converges after outer union")]
#[test_case(&format!("{ERROR_ROOT} :is(< operation, operation)"), MISSING_ERROR, false; "error root converges after suffix")]
#[test_case(&format!("{REVERSE_ROOT} :is(< operation, operation)"), MISSING_ERROR, false; "reverse trait root converges")]
#[test_case(&format!("{REVERSE_ROOT} operation"), MISSING_ERROR, true; "reverse trait root misses client")]
#[test_case(&format!("operation:test(-[error]-> :test({RETURN_CHOICE}))"), MISSING_ERROR, false; "nested traversal accepts different witnesses")]
#[test_case(&format!("operation:test(-[error]-> :test({RETURN_CHOICE} operation))"), MISSING_ERROR, true; "nested traversal misses client")]
#[test_case("operation:test(:root(operation) -[error]-> :is([trait|error=client], [trait|error=server] < operation))", MISSING_ERROR, false; "fixed continuation accepts different witnesses")]
#[test_case("operation:in(:root(operation) -[error]-> :is([trait|error=client], [trait|error=server] < operation))", MISSING_ERROR, true; "fixed continuation membership needs same witness")]
#[test_case("operation:test(-[error]-> :not(:recursive([trait|documentation]) structure))", MISSING_ERROR, true; "nonterminal recursion retains possible documentation")]
#[test_case("operation:in(-[error]-> :recursive(:is([trait|error=client], [trait|error=server] < operation)) :is(< operation, operation))", MISSING_ERROR, false; "recursive membership converges after suffix")]
#[test_case(":root(operation -[error]-> :recursive(:is([trait|error=client], [trait|error=server] < operation))) :is(< operation, operation)", MISSING_ERROR, false; "recursive outputs converge after enclosing root")]
#[test_case("operation:in(-[error]-> :recursive(:is([trait|error=client], [trait|error=server] < operation)) operation)", MISSING_ERROR, true; "recursive membership suffix misses client")]
#[test_case("operation:test(-[error]-> :test(:root(operation:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=server])) operation))", MISSING_ERROR, true; "nonterminal root cannot negate both possible errors")]
#[test_case("operation:test(-[error]-> :test(:root(operation:not(-[error]-> [trait|error=other])) operation))", MISSING_ERROR, false; "nonterminal root can negate impossible error")]
#[test_case("operation:test(-[error]-> :not(:recursive(:is(< operation, -[error]-> [trait|documentation])) structure))", MISSING_ERROR, true; "second recursive step retains possible documentation")]
#[test_case("operation:test(-[error]-> :recursive(< operation -[error]-> [trait|error]) structure)", MISSING_ERROR, false; "recursive return checks both fresh values")]
#[test_case(&format!("operation {} operation", nested_selector(24, ":is(operation, structure) ", ":is(-[error]->, [trait|error] < operation)")), MISSING_ERROR, false; "nested recursive choices share transitions and continuations")]
#[test_case("operation:test(-[error]-> [trait|(length)|missing ?= false])", MISSING_ERROR, false; "unknown trait count has no properties")]
#[test_case("operation:test(-[error]-> :not([trait|(length)|missing ?= true]))", MISSING_ERROR, false; "unknown trait count cannot supply a property")]
#[test_case(&format!("operation:test(-[error]-> :not({} [trait|documentation]))", nested_selector(24, ":is(operation, structure) ", ":is(< operation, -[error]->)")), MISSING_ERROR, true; "nested recursive cycle shares possible frontiers")]
#[test_case("operation:test(-[error]-> :not(:recursive([trait|error=client]) [trait|error=server]))", MISSING_ERROR, false; "recursive filter cannot switch error values")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :recursive([trait|error=client]) structure, [trait|error=server]))", MISSING_ERROR, false; "recursive filter retains client assumption")]
#[test_case("operation:test(-[error]-> :not(< operation :topdown(:test(-[error]-> [trait|documentation]))))", MISSING_ERROR, true; "topdown retains possible documentation")]
#[test_case("operation:test(-[error]-> :not(< operation :topdown(:test(-[error]-> service))))", MISSING_ERROR, false; "topdown rejects impossible type")]
#[test_case("operation:test(-[error]-> :test(< operation :topdown(*, :test(-[error]-> [trait|documentation]))))", MISSING_ERROR, true; "possible topdown exclusion prevents definite match")]
#[test_case(&format!("operation:test(-[error]-> :in({RETURN_CHOICE}))"), MISSING_ERROR, true; "nested traversal membership needs same witness")]
#[test_case(&format!("operation:test(-[error]-> :not({RETURN_CHOICE}))"), MISSING_ERROR, true; "nested traversal cannot negate different witnesses")]
#[test_case(&format!("operation:test(-[error]-> :test({ERROR_ROOT} :is(< operation, operation)))"), MISSING_ERROR, false; "nested predicate retains root suffix")]
#[test_case(&format!("operation:test(-[error]-> :test({ERROR_ROOT} operation))"), MISSING_ERROR, true; "nested predicate root misses client")]
#[test_case(&format!("operation:test(-[error]-> :not([trait|documentation] {ERROR_ROOT} :is(< operation, operation)))"), MISSING_ERROR, true; "unknown prefix cannot negate root suffix")]
#[test_case(&format!(":is(:is({ERROR_ROOT}, blob), integer) :is(< operation, operation)"), MISSING_ERROR, false; "error root converges after nested unions")]
#[test_case(&format!("operation:in({ERROR_ROOT} :is(< operation, operation))"), MISSING_ERROR, false; "error root membership converges")]
#[test_case(&format!("{ERROR_ROOT} operation"), MISSING_ERROR, true; "error root misses client")]
#[test_case(&format!("operation:in(:is({ERROR_ROOT}, blob) < operation)"), MISSING_ERROR, true; "error root membership misses server")]
#[test_case("operation :is(-[error]-> :is([trait|error=client], [trait|error=server] < operation), blob) :is(structure, operation)", "@mark operation S { errors: [Missing] }", true; "nested set needs a common result")]
#[test_case("operation -[error]-> :is([trait|error=client] :root(operation), [trait|error=server] < operation)", "@mark operation S { errors: [Missing] }", false; "root and local choices converge")]
#[test_case(&format!(":root(:is({ERROR_ROOT}, blob) operation)"), MISSING_ERROR, true; "rooted union suffix must match both choices")]
#[test_case(&format!(":root(:is({ERROR_ROOT}, blob) :is(< operation, operation))"), MISSING_ERROR, false; "rooted union choices converge through suffix")]
#[test_case(":root(:is(operation, string :root(blob)) :recursive(> :not([trait|error=client])) operation)", MISSING_ERROR, true; "rooted union does not emit an unreached start")]
#[test_case("operation -[error]-> :is([trait|error=client] :root(operation), [trait|error=server] :root(blob))", "@mark operation S { errors: [Missing] }", true; "disjoint roots do not converge")]
#[test_case("operation:test(:is(-[error]-> :is([trait|error=client], [trait|error=server] < operation), blob) :is(structure, operation))", "@mark operation S { errors: [Missing] }", false; "nested existence permits distinct witnesses")]
#[test_case("operation:in(-[error]-> :is([trait|error=client], [trait|error=server] < operation) :is(structure, operation))", "@mark operation S { errors: [Missing] }", true; "membership suffix has distinct witnesses")]
#[test_case("operation -[error]-> :is([trait|error=client], [trait|error=server] < operation) :is([trait|error=server] < operation, operation)", "@mark operation S { errors: [Missing] }", true; "set suffix cannot switch error values")]
#[test_case(&format!("operation -[error]-> {} < operation", ":is(*, < operation -[error]->) ".repeat(256)), "@mark operation S { errors: [Missing] }", false; "wide suffix shares repeated error traversals")]
#[test_case(&format!("operation -[error]-> {}*{} < operation", ":is(< operation -[error]-> ".repeat(50), ")".repeat(50)), "@mark operation S { errors: [Missing] }", false; "deep unions share repeated error traversals")]
#[test_case("operation:test(-[error]-> :in(:is([trait|error=client] < operation, [trait|error=server])))", "@mark operation S { errors: [Missing] }", true; "membership requires the starting endpoint for both choices")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=client], [trait|error=server] < operation) operation))", "@mark operation S { errors: [Missing] }", true; "mixed suffix checks traversed result under negation")]
#[test_case("operation:test(-[error]-> :not([trait|documentation] < operation))", "@mark operation S { errors: [Missing] }", true; "unknown prefix cannot prove traversal miss")]
#[test_case("operation:test(-[error]-> :not(:not(< operation)))", "@mark operation S { errors: [Missing] }", false; "double negation preserves reverse operation")]
#[test_case("operation:test(-[error]-> :not(:not(< service)))", "@mark operation S { errors: [Missing] }", true; "double negation preserves reverse miss")]
#[test_case("operation:test(-[error]-> :not(:not([trait|documentation])))", "@mark operation S { errors: [Missing] }", true; "double negation preserves uncertainty")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], > [trait|error=server]))", "@mark operation S { errors: [Missing] }", true; "traversal cannot complete local error coverage")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server], <) operation)", "@mark operation S { errors: [Missing] }", false; "mixed union still emits reverse neighbors")]
#[test_case(&format!("operation:test(-[error]-> {}:is([trait|error=client], [trait|error=server]){})", ":test(".repeat(55), ")".repeat(55)), "@mark operation S { errors: [Missing] }", false; "deep local tests share one error choice")]
#[test_case("operation:not(-[error]-> :is([trait|error=client], [trait|error=server]))", "@mark operation S { errors: [Missing] }", true; "cannot negate exhaustive error union")]
#[test_case("operation:test(:is(-[error]-> [trait|error=client], -[error]-> [trait|error=server]))", MISSING_ERROR, false; "parallel traversals cover one error")]
#[test_case("operation:test(-[error]-> [trait|error=client], -[error]-> [trait|error=server])", MISSING_ERROR, false; "variadic test covers one error")]
#[test_case("operation:test(:test(-[error]-> [trait|error=client]), -[error]-> [trait|error=server])", MISSING_ERROR, false; "nested test complements traversal")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :not(:root(operation -[error]-> [trait|error=server])), [trait|error=server]))", MISSING_ERROR, false; "client rules out possible server through root")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :not(< operation -[error]-> [trait|error=server]), [trait|error=server]))", MISSING_ERROR, false; "client rules out possible server through reverse traversal")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :not(< operation :recursive(-[error]-> [trait|error=server]) structure), [trait|error=server]))", MISSING_ERROR, false; "client rules out possible recursive server")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :not(< operation :recursive(-[error]-> [trait|error=client]) structure), [trait|error=server]))", MISSING_ERROR, true; "client cannot rule out recursive client")]
#[test_case("operation:test(-[error]-> :not(< operation :recursive(:test(-[error]-> [trait|documentation][trait|error=client])) operation))", MISSING_ERROR, true; "possible recursive test keeps conditional documentation")]
#[test_case("operation:test(-[error]-> :not(< operation :recursive(:topdown(-[error]-> [trait|documentation][trait|error=client])) operation))", MISSING_ERROR, true; "possible recursive topdown keeps conditional documentation")]
#[test_case("operation:test(-[error]-> :not(< operation :recursive(:test(-[error]-> [trait|documentation][trait|error=client])) service))", MISSING_ERROR, false; "possible recursive test still requires suffix")]
#[test_case("operation:test(-[error]-> :not(< operation :recursive(:topdown(-[error]-> [trait|documentation][trait|error=other])) operation))", MISSING_ERROR, false; "possible recursive topdown rejects impossible value")]
#[test_case("operation:test([id|name=A] :test(:root(operation -[error]-> [trait|error=client])), :test(:root(operation -[error]-> [trait|error=server])))", "@mark operation A {}\n@mark operation S { errors: [Missing] }", true; "passing gate cannot supply a failing gate")]
#[test_case("operation:test([id|name=Z] :test(:root(operation -[error]-> [trait|error=client])), :test(:root(operation -[error]-> [trait|error=server])))", "@mark operation S { errors: [Missing] }\n@mark operation Z {}", true; "failing gate cannot hide a passing gate")]
#[test_case("operation:test(:is([id|name=A], service) :test(:root(operation -[error]-> [trait|error=client])), :test(:root(operation -[error]-> [trait|error=server])))", "@mark operation A {}\n@mark operation S { errors: [Missing] }", true; "union gate distinguishes passing and failing operations")]
#[test_case("operation:test(:each(service, :is([id|name=Z], blob)) :test(:root(operation -[error]-> [trait|error=client])), :test(:root(operation -[error]-> [trait|error=server])))", "@mark operation S { errors: [Missing] }\n@mark operation Z {}", true; "nested union gate distinguishes failing and passing operations")]
#[test_case("operation:test(:is(< service, service) :test(:root(operation -[error]-> [trait|error=client])), :test(:root(operation -[error]-> [trait|error=server])))", "@mark operation A {}\n@mark operation S { errors: [Missing] }\nservice Api { operations: [A] }", true; "traversing union gate depends on actual neighbors")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :not(< operation -[error]-> [trait|error=client]), [trait|error=server]))", MISSING_ERROR, true; "client cannot rule out itself on return")]
#[test_case("operation:test(:not(:not(-[error]-> [trait|error=client])), -[error]-> [trait|error=server])", MISSING_ERROR, false; "double negation retains client witness")]
#[test_case("operation:test(:not(:not(-[error]-> [trait|error=client])), -[error]-> [trait|error=client])", MISSING_ERROR, true; "double negation cannot manufacture server witness")]
#[test_case("operation:test(:topdown(-[error]-> [trait|error=client]), -[error]-> [trait|error=server])", MISSING_ERROR, false; "topdown retains client witness")]
#[test_case("operation :is(:topdown(-[error]-> [trait|error=client]), -[error]-> [trait|error=server] < operation)", MISSING_ERROR, false; "topdown set converges with reverse operation")]
#[test_case("operation:test(:topdown(-[error]-> [trait|error=client]), -[error]-> [trait|error=client])", MISSING_ERROR, true; "topdown client alone is conditional")]
#[test_case("operation:test(:topdown(*, -[error]-> [trait|error=server]), -[error]-> [trait|error=server])", MISSING_ERROR, false; "topdown exclusion retains complementary witness")]
#[test_case("service:test(:topdown(-[error]-> [trait|error=client]) operation, -[error]-> [trait|error=server])", "operation O {}\n@mark service S { operations: [O], errors: [Missing] }", false; "topdown inherits conditional service witness")]
#[test_case("operation:test(:test(-[error]-> [trait|error=client]), :test(-[error]-> [trait|error=server]))", MISSING_ERROR, false; "two nested tests cover one error")]
#[test_case(&format!("operation:test({}-[error]-> [trait|error=client]{}, -[error]-> [trait|error=server])", ":test(".repeat(55), ")".repeat(55)), MISSING_ERROR, false; "deep nested tests preserve traversal witness")]
#[test_case("operation:not(:test(:test(-[error]-> [trait|error=client]), :test(-[error]-> [trait|error=server])))", MISSING_ERROR, true; "cannot negate exhaustive nested tests")]
#[test_case("operation:test(:test(-[error]-> [trait|error=client]), :test(-[error]-> [trait|error=client]))", MISSING_ERROR, true; "nested client alone remains conditional")]
#[test_case("operation:test(:test(-[error]-> [trait|error=client]) structure, -[error]-> [trait|error=server])", MISSING_ERROR, true; "nested test filters its input rather than emitting witness")]
#[test_case("operation:in(:is(:in(-[error]-> [trait|error=client] < operation), :test(-[error]-> [trait|error=server])))", MISSING_ERROR, false; "nested membership complements nested test")]
#[test_case("operation:test(:in(-[error]-> [trait|error=client]), -[error]-> [trait|error=server])", MISSING_ERROR, true; "nested membership rejects a different witness")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :root(operation -[error]-> [trait|error=client]), [trait|error=server]))", MISSING_ERROR, false; "client pin discharges same root endpoint")]
#[test_case("operation:test(-[error]-> :test(:is([trait|error=client] :root(operation -[error]-> [trait|error=client]), [trait|error=server])))", MISSING_ERROR, false; "pinned predicate discharges same root endpoint")]
#[test_case("operation:test(-[error]-> :is([trait|error=client] :root(operation -[error]-> [trait|error=server]), [trait|error=server]))", MISSING_ERROR, true; "client pin cannot discharge server root")]
#[test_case("operation:test(-[error]-> :is([trait|error=server] :test(:root(operation -[error]-> [trait|error=server])), [trait|error=client]))", MISSING_ERROR, false; "server pin discharges nested root test")]
#[test_case("operation:not(:test(-[error]-> [trait|error=client], -[error]-> [trait|error=server]))", MISSING_ERROR, true; "cannot negate exhaustive variadic test")]
#[test_case("operation:test(-[error]-> [trait|error=client], -[error]-> [trait|error=client])", MISSING_ERROR, true; "variadic client alone remains conditional")]
#[test_case("operation:in(:is(:recursive(-[error]-> [trait|error=client]) < operation, -[error]-> [trait|error=server] < operation))", MISSING_ERROR, false; "recursive client completes membership")]
#[test_case("operation:in(:is(:recursive(-[error]-> [trait|error=client]) < operation, -[error]-> [trait|error=server]))", MISSING_ERROR, true; "recursive membership needs common witness")]
#[test_case("operation:in(:is(:recursive(:is(operation, -[error]-> [trait|error=client])) < operation, -[error]-> [trait|error=server] < operation))", MISSING_ERROR, false; "cyclic recursive client completes membership")]
#[test_case("operation:in(-[error]-> :is([trait|error=server] < operation, [trait|error=client] < operation -[input]-> :is(:recursive(:is(< operation, operation -[error]-> [trait|error=client])) < operation, < operation -[error]-> [trait|error=server] < operation)))", "structure I {}\n@mark operation S { input: I, errors: [Missing] }", false; "pending witness propagates through recursive cycle")]
#[test_case("operation:test(:is(:root(operation -[error]-> [trait|error=client]), :root(operation -[error]-> [trait|error=server])))", MISSING_ERROR, false; "root alternatives cover one error")]
#[test_case("operation:test(:is(:root(operation -[error]-> [trait|error=client]), :root(operation -[error]-> [trait|error=client])))", MISSING_ERROR, true; "root client alone remains conditional")]
#[test_case("operation:not(:is(-[error]-> [trait|error=client], -[error]-> [trait|error=server]))", MISSING_ERROR, true; "cannot negate exhaustive parallel traversals")]
#[test_case("operation:test(:is(-[error]-> [trait|error=client], > [trait|error=server] < operation))", MISSING_ERROR, false; "parallel traversals have different witnesses")]
#[test_case("operation:in(:is(-[error]-> [trait|error=client], > [trait|error=server] < operation))", MISSING_ERROR, true; "parallel membership needs common witness")]
#[test_case("operation :is(-[error]-> [trait|error=client], > [trait|error=server]) < operation", MISSING_ERROR, false; "parallel traversals share set suffix")]
#[test_case("operation:test(:is(-[error]-> [trait|error=client], -[error]-> [trait|error=client]))", MISSING_ERROR, true; "repeated parallel client is conditional")]
#[test_case("operation:test(-[error]-> :test([trait|error=client], [trait|smithy.api#error=server]))", "@mark operation S { errors: [Missing] }", false; "error test alternatives cover both values")]
#[test_case("operation:test(-[error]-> :in(:each([trait|(values)=client], :not([trait|error=client]))))", "@mark operation S { errors: [Missing] }", false; "error membership covers complementary arms")]
#[test_case("operation:test(-[error]-> :not(:is([trait|error=client], [trait|error=server])))", "@mark operation S { errors: [Missing] }", true; "endpoint cannot negate exhaustive error union")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server][trait|error=client]))", "@mark operation S { errors: [Missing] }", true; "error arm cannot switch values")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server][trait|documentation ?= false]))", "@mark operation S { errors: [Missing] }", true; "error arm cannot assume optional trait absence")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server]:not([trait|documentation])))", "@mark operation S { errors: [Missing] }", true; "negated unknown trait cannot complete an error union")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server]))", "@mark operation S with [Missing] {}", false; "missing mixin can supply either error value")]
#[test_case("operation:not(-[error]-> :is([trait|error=client], [trait|error=server]))", "@mark operation S with [Missing] {}", false; "exhaustive union cannot guarantee a mixin edge")]
#[test_case("operation:test(-[error]-> [trait|error|foo ?= false])", "@mark operation S { errors: [Missing] }", false; "error scalar lacks fields")]
#[test_case("operation:not(-[error]-> [trait|smithy.api#error|foo ?= false])", "@mark operation S { errors: [Missing] }", true; "cannot negate absent qualified error field")]
#[test_case("operation:test(-[error]-> [trait|(values)|foo ?= false])", "@mark operation S { errors: [Missing] }", true; "other projected traits may have fields")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys) ?= bogus, other]))", MISSING_ERROR, false; "optional presence rejects nonboolean alternatives")]
#[test_case("operation:test(-[error]-> [trait|(values)|(keys) ?= true, false])", MISSING_ERROR, false; "optional presence accepts both boolean alternatives")]
#[test_case("operation:test(-[error]-> [trait|(values)|(keys) ?= true, other])", MISSING_ERROR, true; "optional presence cannot prove a key exists")]
#[test_case("operation:test(-[error]-> [trait|(values)|(keys) ?= bogus, false])", MISSING_ERROR, true; "optional presence cannot prove a key is absent")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys) ?= true]))", MISSING_ERROR, true; "optional presence cannot rule out a key")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys) ?= false]))", MISSING_ERROR, true; "optional presence cannot rule out an absent key")]
#[test_case("operation:test(-[error]-> :not([trait|(values) ?= false]))", MISSING_ERROR, false; "optional presence preserves a required value")]
#[test_case("operation:test(-[error]-> :not([trait|(keys) ?= false]))", MISSING_ERROR, false; "optional presence preserves a required key")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|name ?= bogus, false]))", MISSING_ERROR, false; "required projected key name cannot be absent")]
#[test_case("operation:test(-[error]-> :not([trait|error|foo ?= true, other]))", MISSING_ERROR, false; "known absent field cannot be present")]
#[test_case("operation:test(-[error]-> [trait|(keys)|member ?= bogus, false])", MISSING_ERROR, false; "known absent trait key member accepts false")]
#[test_case("operation:test(-[error]-> :not([trait|(length) ?= false]))", MISSING_ERROR, false; "bounded count is always present")]
#[test_case("operation:test(-[error]-> [trait|documentation|foo ?= false])", "@mark operation S { errors: [Missing] }", true; "unknown trait field is not known absent")]
#[test_case("operation:test(-[error]-> [trait|error=client, server])", "@mark operation S { errors: [Missing] }", false; "both legal error values match")]
#[test_case("operation:test(-[error]-> [trait|(values)|(first) = client, server])", "@mark operation S { errors: [Missing] }", true; "another trait value may precede error")]
#[test_case("operation:test(-[error]-> [trait|(values)|(length)|(first)])", MISSING_ERROR, false; "first projected length exists for error")]
#[test_case("operation:test(-[error]-> [trait|(values)|(length)|(first) >= 0])", MISSING_ERROR, false; "first projected length is nonnegative")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(length)|(first) < 0]))", MISSING_ERROR, false; "first projected length cannot be negative")]
#[test_case("operation:test(-[error]-> [trait|(values)|(length)|(first) > 0])", MISSING_ERROR, true; "first projected length can be zero")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(length)|(first) = 0]))", MISSING_ERROR, true; "first projected length may equal zero")]
#[test_case("operation:test(-[error]-> [trait|(values)|(length)|(first) = 6])", MISSING_ERROR, true; "first projected length need not belong to error")]
#[test_case("operation:test(-[error]-> [trait|(values)|(length)|(first) >= '0.0'])", MISSING_ERROR, false; "quoted decimal is a numeric lower bound")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(length)|(first) = '0.0']))", MISSING_ERROR, false; "length text never includes a decimal point")]
#[test_case("operation:test(-[error]-> [trait|(values)|(length)|(length)|(first) >= 1])", MISSING_ERROR, false; "first projected digit count is positive")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first)|name|(length) ^= ''])", MISSING_ERROR, false; "rendered length of first name starts with empty")]
#[test_case("operation:test(-[error]-> [trait|(values)|(length)|(first) *= ''])", MISSING_ERROR, false; "rendered length including zero contains empty")]
#[test_case("operation:test(-[error]-> [trait|(values)|(length)|(first) $= 'x', '' i])", MISSING_ERROR, false; "rendered length ends with later empty operand")]
#[test_case("operation:test(-[input]-> [trait|(keys)|(first)|name|(length) ^= ''])", MISSING_INPUT, true; "rendered length prefix requires a key")]
#[test_case("operation:test(-[input]-> [trait|(values)|(length)|(first) *= ''])", MISSING_INPUT, true; "rendered length substring requires a value")]
#[test_case("operation:test(-[error]-> [trait|(values)|(length)|(first) $= '6'])", MISSING_ERROR, true; "rendered length may lack a nonempty suffix")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(length)|(first) > '']))", MISSING_ERROR, false; "length operand empty is not numeric")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(length)|(first) >= '01', '1e', ' 0']))", MISSING_ERROR, false; "length operand invalid numeric alternatives")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first)|(length) > 'x', '9e-1'])", MISSING_ERROR, false; "length operand numeric alternative below positive bound")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(length)|(first) >= 'x', '0.5']))", MISSING_ERROR, true; "length operand possible numeric alternative above minimum")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(length)|(first) $= 'x']))", MISSING_ERROR, false; "length operand suffix must be digits")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(length)|(first) *= '1.0', '٣']))", MISSING_ERROR, false; "length operand substring requires ascii digits")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(length)|(first) ^= '01', '-1']))", MISSING_ERROR, false; "length operand prefix forbids leading zeros and signs")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|(length) ^= '0']))", MISSING_ERROR, false; "length operand positive length cannot start with zero")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(length)|(first) ^= 'x', '0']))", MISSING_ERROR, true; "length operand zero is a possible prefix")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|(length) $= 'x', '01']))", MISSING_ERROR, true; "length operand positive length can end in zero padded digits")]
#[test_case("operation:test(-[error]-> :not([trait|extra|(values)|(length)|(first) *= '00']))", MISSING_ERROR, true; "length operand optional length could contain consecutive zeros")]
#[test_case("operation:test(-[error]-> :not([trait|extra|(values)|(length)|(first) $= '0.0']))", MISSING_ERROR, false; "length operand impossible suffix also misses absent length")]
#[test_case("operation:test(-[error]-> [trait|(values)|(first)|(length)])", MISSING_ERROR, true; "first value need not have a length")]
#[test_case("operation:test(-[error]-> [trait|(values)|(first)|(first) ?= false])", MISSING_ERROR, false; "first consumes the value projection")]
#[test_case("operation:test(-[error]-> [trait|(values)|(first)|(values)|(first) ?= false])", MISSING_ERROR, true; "first value may supply another projection")]
#[test_case("operation:test(-[input]-> [trait|(keys)|(first)|name|missing ?= false])", MISSING_INPUT, false; "optional first key name has no fields")]
#[test_case("operation:test(-[input]-> [trait|(keys)|(first)|name ?= false])", MISSING_INPUT, true; "optional first key may have a name")]
#[test_case("operation:test(-[input]-> [trait|(values)|(length)|(first)])", MISSING_INPUT, true; "optional projected lengths may be empty")]
#[test_case("operation:test(-[input]-> [trait|(values)|(length)|(first) >= 0])", MISSING_INPUT, true; "numeric bound does not guarantee an optional length")]
#[test_case("operation:test(-[input]-> :not([trait|(values)|(length)|(first) < 0]))", MISSING_INPUT, false; "optional length cannot be negative")]
#[test_case("operation:test(-[error]-> :not([trait|extra|(values)|(length)|(first) >= 0]))", MISSING_ERROR, true; "optional length might be present")]
#[test_case("operation:test(-[error]-> :not([trait|extra|(values)|(length)|(first) < 0]))", MISSING_ERROR, false; "optional additional trait length cannot be negative")]
#[test_case("operation:test(-[input]-> :not([trait|(keys)|(first)|(length) = 2]))", MISSING_INPUT, false; "absolute ID length cannot be two even on optional path")]
#[test_case("operation:test(-[input]-> [trait|(keys)|(first)|(length) != 2])", MISSING_INPUT, true; "absolute ID length inequality requires presence")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first)|(length) >= 3])", MISSING_ERROR, false; "absolute ID length includes namespace separator and name")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first)|(length) != 2])", MISSING_ERROR, false; "absolute ID length differs from two")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(length) = 2]))", MISSING_ERROR, false; "projection bound rules out short additional keys")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(length) = 3]))", MISSING_ERROR, true; "projection bound allows a three character additional key")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(length) = 16])", MISSING_ERROR, false; "projection bound preserves concrete error key match")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(length) < 0]))", MISSING_ERROR, false; "projection bound excludes negative additional value lengths")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|name = '']))", MISSING_ERROR, false; "projected text excludes empty additional names")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|namespace = '' i]))", MISSING_ERROR, false; "projected text excludes empty additional namespaces")]
#[test_case("operation:test(-[error]-> :not([trait|(keys) = '']))", MISSING_ERROR, false; "projected text excludes empty additional IDs")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first) = 'ab']))", MISSING_ERROR, false; "typed equality first key requires an absolute ID")]
#[test_case("operation:test(-[error]-> :not([trait|(keys) = 'ab']))", MISSING_ERROR, false; "typed equality additional keys require absolute IDs")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first) != 'a#B$x'])", MISSING_ERROR, false; "typed equality trait key cannot be a member")]
#[test_case("operation:test(-[error]-> :not([trait|(keys) = 'ab', 'a#B']))", MISSING_ERROR, true; "typed equality valid alternative can match another key")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|name = 'a.b']))", MISSING_ERROR, false; "typed equality name cannot contain dots")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|namespace = 'a..b', 'a.1']))", MISSING_ERROR, false; "typed equality namespace needs valid components")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|namespace = 'a._1']))", MISSING_ERROR, true; "typed equality allows dotted namespaces")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|name = '\u{212a}']))", MISSING_ERROR, false; "typed equality rejects nonascii identifiers before folding")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|name = '\u{212a}' i]))", MISSING_ERROR, true; "typed equality validates the folded identifier")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first) = 'a#\u{212a}' i]))", MISSING_ERROR, true; "typed equality validates the folded absolute ID")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys) = 'a.b']))", MISSING_ERROR, true; "typed equality object keys remain arbitrary text")]
#[test_case("operation:test(-[input]-> :not([trait|(keys)|(first)|name ^= '1']))", MISSING_INPUT, false; "ID fragment optional name cannot start with digit")]
#[test_case("operation:test(-[input]-> :not([trait|(keys)|(first)|name *= '.']))", MISSING_INPUT, false; "ID fragment optional name excludes dots")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|name ^= '1']))", MISSING_ERROR, false; "ID fragment required name cannot start with digit")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|name *= '.']))", MISSING_ERROR, false; "ID fragment additional names exclude dots")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|name ^= '1', '_']))", MISSING_ERROR, true; "ID fragment underscore prefix can extend to valid name")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|name $= '1']))", MISSING_ERROR, true; "ID fragment name can end in digit")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|namespace *= '.1', '..']))", MISSING_ERROR, false; "ID fragment additional namespace must have valid components")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|namespace *= '.']))", MISSING_ERROR, true; "ID fragment namespace can contain dots")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first) ^= 'a.#']))", MISSING_ERROR, false; "ID fragment root prefix requires complete namespace before hash")]
#[test_case("operation:test(-[error]-> :not([trait|(keys) $= '#1', 'a.b']))", MISSING_ERROR, false; "ID fragment root suffix must end in name")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first) *= 'a##b', '$']))", MISSING_ERROR, false; "ID fragment root cannot include two hashes or a dollar")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first) *= '1.#', '1#_']))", MISSING_ERROR, true; "ID fragment root substring can cross hash")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first) *= 'a', '#'])", MISSING_ERROR, false; "ID fragment required key always contains hash")]
#[test_case("operation:test(-[input]-> [trait|(keys)|(first) *= '#'])", MISSING_INPUT, true; "ID fragment hash does not guarantee optional key presence")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys)|(first) ?= bogus, other]))", MISSING_ERROR, false; "optional presence rejects nonboolean alternatives")]
#[test_case("operation:test(-[error]-> [trait|(values)|(keys)|(first) ?= true, false])", MISSING_ERROR, false; "optional presence accepts both boolean alternatives")]
#[test_case("operation:test(-[error]-> [trait|(values)|(keys)|(first) ?= true, other])", MISSING_ERROR, true; "optional presence cannot prove a key exists")]
#[test_case("operation:test(-[error]-> [trait|(values)|(keys)|(first) ?= bogus, false])", MISSING_ERROR, true; "optional presence cannot prove a key is absent")]
#[test_case("operation:test(-[error]-> :not([trait|(values) ?= false]))", MISSING_ERROR, false; "optional presence preserves a required value")]
#[test_case("operation:test(-[error]-> [trait|'example#info$foo'|(values)|(first) ?= false])", MISSING_ERROR, false; "optional trait lookup cannot name a member")]
#[test_case("operation:test(-[error]-> :not([trait|'example#info$foo']))", MISSING_ERROR, false; "optional trait map has no member keys")]
#[test_case("operation:test(-[error]-> [trait|'example#info'|(values)|(first) ?= false])", MISSING_ERROR, true; "optional trait lookup can name a root")]
#[test_case("operation:test(-[error]-> [trait|(values)|'example#info$foo' ?= false])", MISSING_ERROR, true; "optional object fields can name members")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys) ^= '1.']))", MISSING_ERROR, true; "ID fragment rules do not restrict arbitrary object keys")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|name > 0]))", MISSING_ERROR, false; "numeric ordering excludes first trait name")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|name >= 0]))", MISSING_ERROR, false; "numeric ordering excludes additional trait names")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first) < 1]))", MISSING_ERROR, false; "numeric ordering excludes first absolute trait ID")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|namespace <= 1]))", MISSING_ERROR, false; "numeric ordering excludes additional namespaces")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys) > 0]))", MISSING_ERROR, true; "numeric ordering allows arbitrary object keys")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys)|(first) > 'x']))", MISSING_ERROR, false; "numeric ordering rejects text against first arbitrary key")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys) <= 'x', 'y']))", MISSING_ERROR, false; "numeric ordering rejects all text alternatives")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys)|(first) > 'x', 0]))", MISSING_ERROR, true; "numeric ordering retains a numeric alternative")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|name = '', extra]))", MISSING_ERROR, true; "projected text allows a nonempty alternative")]
#[test_case("operation:test(-[error]-> :not([trait|(values) = '']))", MISSING_ERROR, true; "projected text allows empty additional trait values")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys) = '']))", MISSING_ERROR, true; "projected text allows empty object keys")]
#[test_case("operation:test(-[error]-> [trait|(values)|(first) != ''])", MISSING_ERROR, true; "projected text first value can be null")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|(length) = 1, 2]))", MISSING_ERROR, false; "absolute ID length excludes all shorter alternatives")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|(length) = 2, 3]))", MISSING_ERROR, true; "absolute ID length may equal three")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|(length) ^= '2']))", MISSING_ERROR, true; "absolute ID length may start with two")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|(length)|(length) = 1]))", MISSING_ERROR, true; "absolute ID length may have one digit")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|namespace|(length) = 1]))", MISSING_ERROR, true; "absolute ID length bound does not apply to namespace")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first) != ''])", MISSING_ERROR, false; "first key text differs from empty")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first)|name != ''])", MISSING_ERROR, false; "first key text name differs from empty")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|name = '']))", MISSING_ERROR, false; "first key text name cannot equal empty")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first)|namespace != '' i])", MISSING_ERROR, false; "first key text namespace stays nonempty after folding")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|namespace = '', 'smithy.api']))", MISSING_ERROR, true; "first key text namespace may match another operand")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first)|name ^= ''])", MISSING_ERROR, false; "first key text name starts with empty")]
#[test_case("operation:test(-[input]-> [trait|(keys)|(first)|name != ''])", MISSING_INPUT, true; "first key text inequality requires presence")]
#[test_case("operation:test(-[input]-> :not([trait|(keys)|(first)|namespace = '']))", MISSING_INPUT, false; "first key text absence is not empty namespace")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys)|(first) = '']))", MISSING_ERROR, true; "first key text of arbitrary object may be empty")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first)|name|(length) >= 1])", MISSING_ERROR, false; "required first trait name has positive length")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(first)|namespace|(length) = 0]))", MISSING_ERROR, false; "required first trait namespace cannot be empty")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first)|name|(length) > 1])", MISSING_ERROR, true; "required first trait name need not exceed one character")]
#[test_case("operation:test(-[input]-> [trait|(keys)|(first)|name|(length) >= 1])", MISSING_INPUT, true; "optional first trait name may be absent")]
#[test_case("operation:test(-[input]-> [trait|(keys)|(first)|namespace|(length) >= 1])", MISSING_INPUT, true; "optional first trait namespace may be absent")]
#[test_case("operation:test(-[input]-> :not([trait|(keys)|(first)|namespace|(length) = 0]))", MISSING_INPUT, false; "optional first trait namespace cannot be empty")]
#[test_case("operation:test(-[error]-> :not([trait|(keys)|(length)|(first) <= '2.9']))", MISSING_ERROR, false; "absolute ID length bound survives projection before first")]
#[test_case("operation:test(-[error]-> :not([trait|(values)|(keys)|(first)|(length) = 0]))", MISSING_ERROR, true; "arbitrary object keys may be empty")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first) = smithy.api#error])", "@mark operation S { errors: [Missing] }", true; "another trait key may precede error")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first)])", "@mark operation S { errors: [Missing] }", false; "error guarantees a first trait key")]
#[test_case("operation:test(-[error]-> [trait|(keys)|(first)|name|missing ?= false])", MISSING_ERROR, false; "first trait key name has no fields")]
#[test_case("operation:test(-[error]-> [trait|(keys)|namespace|(first)|(values) ?= false])", MISSING_ERROR, false; "first projected namespace has no values")]
#[test_case("operation:test(-[error]-> [trait|(keys)|namespace|(first)|(length) >= 1])", MISSING_ERROR, false; "first projected namespace retains positive length")]
#[test_case("operation:not(-[error]-> [trait|error=client, server])", "@mark operation S { errors: [Missing] }", true; "cannot negate both legal error values")]
#[test_case("operation:test(-[error]-> [trait|error=CLIENT, SERVER i])", "@mark operation S { errors: [Missing] }", false; "fold both error alternatives")]
#[test_case("operation:test(-[error]-> [trait|(values)^=cl, se])", "@mark operation S { errors: [Missing] }", false; "projected error prefixes cover both values")]
#[test_case("operation:test(-[error]-> [trait|(values)=client])", "@mark operation S { errors: [Missing] }", true; "projected error value remains uncertain")]
#[test_case("operation:not(-[error]-> [trait|error!=other])", "@mark operation S { errors: [Missing] }", true; "both legal values differ from other")]
#[test_case("operation:not(-[error]-> [trait|error=client])", "@mark operation S { errors: [Missing] }", false; "client is not guaranteed under negation")]
#[test_case("operation[trait|error ?= false][trait|error ?= false]:not(-[error]-> [trait|error=client])", MISSING_ERROR, false; "grouped ordinary negation still accepts an unproven client")]
#[test_case("operation:test(-[error]-> [trait|error ?= true][trait|error ?= true]:not(< operation -[error]-> [trait|error=client]))", MISSING_ERROR, true; "grouped negation still checks a pinned error choice")]
#[test_case("operation:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=server])", MISSING_ERROR, true; "sequential negations cannot exclude both values")]
#[test_case("operation:is(:test(:not(-[error]-> [trait|error=client]), service) :not(-[error]-> [trait|error=server]))", MISSING_ERROR, true; "pure union arm combines wrapped exclusions")]
#[test_case("operation:not(-[error]-> [@: @{trait|error} = client]):not(-[error]-> [@: server = @{trait|smithy.api#error}])", MISSING_ERROR, true; "root scoped operands retain both required error exclusions")]
#[test_case("operation:test(:not(-[error]-> [trait|error=client])) :not(-[error]-> [trait|error=server])", MISSING_ERROR, true; "test wrapper keeps client exclusion")]
#[test_case("operation:in(:not(-[error]-> [trait|error=client])) :not(-[error]-> [trait|error=server])", MISSING_ERROR, true; "membership wrapper keeps client exclusion")]
#[test_case("operation:not(-[error]-> [trait|error=server]) [id|name=S] :in(operation :test(:not(-[error]-> [trait|error=client]) [id|name=S]))", MISSING_ERROR, true; "nested wrappers keep exclusions across filters")]
#[test_case("operation:test(:in(:not(-[error]-> [trait|error=client]))) :is(operation, service) :in(:test(:not(-[error]-> [trait|error=server])))", MISSING_ERROR, true; "local union between wrapped exclusions")]
#[test_case("operation:in(:each(operation, service) :not(-[error]-> [trait|error=client])) :test(-[error]-> structure) :test(:not(-[error]-> [trait|error=server]))", MISSING_ERROR, true; "wrapped union and intervening traversal predicate keep input")]
#[test_case("operation:test(:not(-[error]-> [trait|error=client])) :in(:not(-[error]-> [trait|error=client]))", MISSING_ERROR, false; "repeated wrapped exclusion permits server")]
#[test_case("operation:not(:test(:not(-[error]-> [trait|error=client])) :in(:not(-[error]-> [trait|error=server])))", MISSING_ERROR, false; "outer negation reverses wrapped exclusions")]
#[test_case("operation:test(service :not(-[error]-> [trait|error=client])) :not(-[error]-> [trait|error=client])", MISSING_ERROR, true; "wrapped exclusion retains failing gate")]
#[test_case("operation:test(-[error]-> :not(-[error]-> [trait|error=client])) :not(-[error]-> [trait|error=server])", MISSING_ERROR, false; "traversing test evaluates exclusion on the error")]
#[test_case("operation:in(-[error]-> :not(-[error]-> [trait|error=client])) :not(-[error]-> [trait|error=server])", MISSING_ERROR, true; "membership still needs the original operation")]
#[test_case("operation:test(:root(string) :not(-[error]-> [trait|error=client])) :not(-[error]-> [trait|error=server])", MISSING_ERROR, false; "root changes exclusion input")]
#[test_case("operation:test(:not(-[error]-> [trait|error=client]), operation) :not(-[error]-> [trait|error=server])", MISSING_ERROR, false; "independent passing arm bypasses wrapped exclusion")]
#[test_case("operation:test(:not(-[error]-> [trait|error=client]), service) :not(-[error]-> [trait|error=server])", MISSING_ERROR, true; "failing alternative cannot bypass wrapped exclusion")]
#[test_case("operation:each(:not(-[error]-> [trait|error=client]), service) :not(-[error]-> [trait|error=server])", MISSING_ERROR, true; "local alternatives retain exclusion evidence")]
#[test_case("operation:is(:not(-[error]-> [trait|error=client]), operation) :not(-[error]-> [trait|error=server])", MISSING_ERROR, false; "local alternatives can bypass an exclusion")]
#[test_case("operation:in(:is(:not(-[error]-> [trait|error=client]))) :not(-[error]-> [trait|error=server])", MISSING_ERROR, true; "singleton union exposes wrapped exclusion")]
#[test_case("operation:recursive(operation :not(-[error]-> [trait|error=client])) :in(:not(-[error]-> [trait|error=server]))", MISSING_ERROR, true; "filter closure retains wrapped exclusion")]
#[test_case("operation:test(:is(service, -[error]->) :not(-[error]-> [trait|error=client])) :not(-[error]-> [trait|error=server])", MISSING_ERROR, false; "moving union changes exclusion input")]
#[test_case(&format!("operation{}:not(-[error]-> [trait|error=client]){} :not(-[error]-> [trait|error=server])", ":test(:in(".repeat(28), "))".repeat(28)), MISSING_ERROR, true; "deep alternating wrappers retain evidence")]
#[test_case("operation:not(-[error]-> [trait|error=server]) [id|name=S] :not(-[error]-> [trait|error=client])", MISSING_ERROR, true; "local filter retains reverse order exclusions")]
#[test_case("operation:not(-[error]-> [trait|error=client]):test(operation):not(:test(-[error]-> [trait|error=server]))", MISSING_ERROR, true; "nested test retains opposite exclusion")]
#[test_case("operation:not(-[error]-> [trait|error=client]):not(:root(operation -[error]-> [trait|error=server]))", MISSING_ERROR, true; "root and direct negations share endpoint")]
#[test_case("operation:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=client])", MISSING_ERROR, false; "repeated exclusion still allows server")]
#[test_case("operation:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|documentation][trait|error=server])", MISSING_ERROR, false; "optional guard need not exclude server")]
#[test_case("operation:not(:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=server]))", MISSING_ERROR, false; "outer negation reverses exhaustive exclusions")]
#[test_case("operation:not(:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=client]))", MISSING_ERROR, true; "outer negation cannot guarantee client")]
#[test_case("operation:not(-[error]-> [trait|error=client]) :test(-[error]-> [trait|error=client])", MISSING_ERROR, true; "positive predicate cannot contradict exclusion")]
#[test_case("operation:is(operation:not(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=server]), service)", MISSING_ERROR, true; "layered arm preserves exclusions")]
#[test_case(":root(:is(operation:not(-[error]-> [trait|error=client]), blob > :is(blob, integer)))", MISSING_ERROR, false; "layered sibling preserves ordinary negation")]
#[test_case(":is(blob > :is(blob, integer), operation:not(-[error]-> [trait|error=client, server]))", MISSING_ERROR, true; "layered sibling cannot negate guaranteed error")]
#[test_case(":root(:is(operation:test(-[error]-> :not([trait|error=client])), blob > :is(blob, integer)))", MISSING_ERROR, true; "layered sibling keeps endpoint choice pinned")]
#[test_case(":root(:is(structure, operation) :recursive(> :not([trait|error=client])) < operation)", MISSING_ERROR, true; "conditional recursive exit alone cannot return to operation")]
#[test_case(":root(:is(structure, operation) :recursive(> :is([trait|error=client], [trait|error=server])) < operation)", MISSING_ERROR, false; "both recursive choices return to operation")]
#[test_case(":root(:is(structure, operation -[error]->) :recursive([trait|error=client] < operation) operation)", MISSING_ERROR, true; "split before recursion cannot use client alone")]
#[test_case(":root(:is(structure, operation -[error]->) :recursive(:is([trait|error=client], [trait|error=server]) < operation) operation)", MISSING_ERROR, false; "split alternatives converge on operation")]
#[test_case(":root(:is(operation, operation -[error]->) :recursive(:is(operation, [trait|error=client] < operation)) operation)", MISSING_ERROR, false; "independent recursive path overlaps client exit")]
#[test_case("operation:test(-[error]-> [trait|error != client, server])", "@mark operation S { errors: [Missing] }", false; "distinct inequalities cover every error value")]
#[test_case("operation:test(-[error]-> [@trait: @{error} != client, server])", "@mark operation S { errors: [Missing] }", false; "scoped alternatives cover every error value")]
#[test_case("operation:test(-[error]-> [@trait: @{error} != client, CLIENT i])", "@mark operation S { errors: [Missing] }", true; "scoped folded alternatives can coincide")]
#[test_case("operation:not(-[error]-> [trait|error != client, server])", "@mark operation S { errors: [Missing] }", true; "cannot negate exhaustive error inequalities")]
#[test_case("operation:test(-[error]-> :not([trait|error != client, server]))", "@mark operation S { errors: [Missing] }", true; "missing error cannot negate exhaustive alternatives")]
#[test_case("operation:not(-[error]-> [trait|error != client, server])", "@mark operation S with [Missing] {}", false; "unknown mixin need not supply an error")]
#[test_case("operation:test(-[error]-> [trait|error != client, CLIENT i])", "@mark operation S { errors: [Missing] }", true; "case folded error alternatives can coincide")]
#[test_case("operation:test(-[error]-> [trait|(values) != client, CLIENT])", "@mark operation S { errors: [Missing] }", false; "case sensitive alternatives cover projected error text")]
#[test_case("operation:test(-[error]-> [trait|error|(length) = 6])", "@mark operation S { errors: [Missing] }", false; "missing error value has length six")]
#[test_case("operation:test(-[error]-> [@trait: @{error|(length)} = 6])", "@mark operation S { errors: [Missing] }", false; "scoped missing error value has length six")]
#[test_case("operation:not(-[error]-> [trait|error|(length) = 6])", "@mark operation S { errors: [Missing] }", true; "cannot negate missing error value length")]
#[test_case("operation:test(-[error]-> [trait|error|(length) != 6])", "@mark operation S { errors: [Missing] }", true; "missing error value cannot have another length")]
#[test_case("operation:test(-[error]-> [trait|error|(length) != 1, 2])", "@mark operation S { errors: [Missing] }", false; "error length differs from both alternatives")]
#[test_case("operation:test(-[error]-> [trait|(values)|(length) = 6])", "@mark operation S { errors: [Missing] }", false; "projected error value has length six")]
#[test_case("operation:not(-[error]-> [trait|(values)|(length) = 6])", "@mark operation S { errors: [Missing] }", true; "cannot negate projected error value length")]
#[test_case("operation:test(-[error]-> :is([trait|error=server], [trait|error|(length)=6]))", "@mark operation S { errors: [Missing] }", false; "guaranteed length supplies a positive alternative to unknown error value")]
#[test_case("operation:not(-[error]-> [trait|error|(length) = 6])", "@mark operation S with [Missing] {}", false; "unknown mixin need not supply an error of length six")]
#[test_case("operation:test(-[error]-> [trait|(length) <= 1])", "@mark operation S { errors: [Missing] }", true; "missing error has no trait upper bound")]
#[test_case("operation:test(-[error]-> [trait|(length) > 1])", "@mark operation S { errors: [Missing] }", true; "missing error need not have extra traits")]
#[test_case("operation:test(-[error]-> :not([trait|error]))", "@mark operation S { errors: [Missing] }", true; "missing error cannot lack error trait")]
#[test_case("operation:test(-[error]-> [trait|error=client])", "@mark operation S { errors: [Missing] }", true; "missing error has no known client value")]
#[test_case("operation $e(-[error]->) [@var|e: @{trait|error} ?= true && @{trait|(keys)} = smithy.api#error]", "@mark operation S { errors: [Missing] }", false; "captured missing error exposes required trait and key")]
#[test_case("operation $e(-[error]->) [var|e] [var|e|trait|sensitive ?= false]", "@mark operation S { errors: [Missing] }", true; "required error does not prove other traits absent")]
#[test_case("operation $e(-[error]->) [var|e|trait|error=client] [var|e|id|name=Missing]", "@error(\"client\") structure Known {}\n@mark operation S { errors: [Known, Missing] }", false; "known error value survives partial capture")]
#[test_case("service:test(-[error]-> [trait|smithy.api#error ?= true])", "@mark service S { errors: [Missing] }", false; "missing service error requires qualified trait")]
#[test_case("operation:test(-[error]-> -[trait]-> [id=smithy.api#error])", "@mark operation S { errors: [Missing] }", false; "missing error exposes required trait edge")]
#[test_case("operation:test(-[input]-> string)", "@mark operation S { input: Missing }", true; "required input kind cannot match")]
#[test_case("structure:test(-[mixin]-> structure)", "@mark structure S with [Missing] {}", false; "missing direct mixin has the consumer kind")]
#[test_case("structure:test(-[mixin]-> [trait|mixin])", "@mark structure S with [Missing] {}", false; "missing direct mixin requires marker")]
#[test_case("structure $m(-[mixin]->) [@var|m: @{trait|mixin} ?= true && @{trait|(keys)} = smithy.api#mixin]", "@mark structure S with [Missing] {}", false; "captured missing mixin exposes marker and key")]
#[test_case("structure $m(-[mixin]->) :not([var|m|trait|mixin|localTraits])", "@mark structure S with [Missing] {}", true; "captured missing mixin cannot prove local traits absent")]
#[test_case("structure:test(-[mixin]-> :not([trait|error]))", "@mark structure S with [Missing] {}", true; "optional error marker may be present")]
#[test_case("structure:test(-[mixin]-> :not([trait|smithy.api#error=client]))", "@mark structure S with [Missing] {}", true; "optional error marker may be client")]
#[test_case("structure:test(-[mixin]-> [trait|error])", "@mark structure S with [Missing] {}", true; "optional error marker may be absent")]
#[test_case("structure:test(-[mixin]-> :not(-[trait]-> [id=smithy.api#error]))", "@mark structure S with [Missing] {}", true; "optional error edge may be present")]
#[test_case("structure:test(-[mixin]-> -[trait]-> [id=smithy.api#error])", "@mark structure S with [Missing] {}", true; "optional error edge may be absent")]
#[test_case("structure:test(-[mixin]-> :not(-[trait]-> [id=smithy.api#documentation]))", "@mark structure S with [Missing] {}", true; "optional documentation edge may be present")]
#[test_case("structure:not(-[mixin]-> -[trait]-> [id=smithy.api#documentation])", "@mark structure S with [Missing] {}", true; "consumer cannot negate possible documentation edge")]
#[test_case("structure:not(-[mixin]-> -[mixin]-> -[trait]-> [id=smithy.api#documentation])", "@mixin structure Mid with [Missing] {}\n@mark structure S with [Mid] {}", true; "consumer cannot negate grandparent documentation")]
#[test_case("structure:not(~> -[trait]-> [id=smithy.api#documentation])", "@mixin structure Mid with [Missing] {}\n@mark structure S with [Mid] {}", true; "closure cannot negate grandparent documentation")]
#[test_case("structure:not(-[mixin]-> -[mixin]-> -[trait]-> [id=smithy.api#String])", "@mixin structure Mid with [Missing] {}\n@mark structure S with [Mid] {}", false; "consumer can negate impossible grandparent trait")]
#[test_case("structure:not(:is(-[mixin]->, blob) -[trait]-> [id=smithy.api#documentation])", "@mark structure S with [Missing] {}", true; "consumer cannot negate union parent edge")]
#[test_case("structure:not(:test(-[mixin]-> -[trait]-> [id=smithy.api#documentation]))", "@mark structure S with [Missing] {}", true; "consumer cannot negate tested parent edge")]
#[test_case("structure:not(-[mixin]-> [trait|documentation])", "@mark structure S with [Missing] {}", true; "consumer cannot negate possible documentation attribute")]
#[test_case(NO_PARENT_DOC, MID, true; "resolved parent may inherit documentation attribute")]
#[test_case(NO_PARENT_DOC_EDGE, MID, true; "resolved parent may inherit documentation edge")]
#[test_case("structure:test(-[mixin]-> :not([trait|documentation]))", MID, true; "resolved parent cannot negate inherited documentation")]
#[test_case("structure:test(-[mixin]-> :not([trait|documentation=other]))", "@documentation(\"local\") @mixin structure Mid with [Missing] {}\n@mark structure S with [Mid] {}", false; "local documentation settles inherited value")]
#[test_case("structure:test(-[mixin]-> :not([trait|mixin|localTraits]))", MID, false; "local marker configuration is settled")]
#[test_case("structure:test(-[mixin]-> [trait|(length)>=2])", "@documentation(\"local\") @mixin structure Mid with [Missing] {}\n@mark structure S with [Mid] {}", false; "local traits establish minimum count")]
#[test_case("structure:test(-[mixin]-> [trait|(length)=1])", MID, true; "local traits do not establish exact count")]
#[test_case("operation:not(-[input]-> -[mixin]-> [trait|documentation])", "structure Input with [Missing] {}\n@mark operation S { input: Input }", true; "traversed input direct missing parent")]
#[test_case(NO_INPUT_ANCESTOR_DOC, INPUT_CHAIN, true; "traversed input transitive missing parent")]
#[test_case(NO_INPUT_DOC, OPEN_INPUT, true; "ordinary input can inherit documentation")]
#[test_case(NO_INPUT_DOC_EDGE, OPEN_INPUT, true; "ordinary input can inherit documentation edge")]
#[test_case("operation:not(:topdown(-[input]-> [trait|documentation]))", OPEN_INPUT, true; "possible inherited trait qualifies topdown")]
#[test_case("operation:not(:topdown(*, -[input]-> [trait|documentation]))", OPEN_INPUT, true; "possible inherited trait cannot guarantee topdown exclusion")]
#[test_case("operation:not(:topdown(*, -[input]-> [trait|documentation]))", "@documentation(\"local\") structure Input with [Missing] {}\n@mark operation S { input: Input }", false; "local trait guarantees topdown exclusion")]
#[test_case("operation:not(:topdown(:root([id=smithy.api#documentation]) <-[trait]- [id=example#Input]))", OPEN_INPUT, true; "fixed reverse trait probe qualifies topdown")]
#[test_case(NO_REVERSE_DOC, DOC_OPERATION, true; "possible reverse documentation edge reaches input")]
#[test_case(NO_REVERSE_DOC, &HIDDEN_DOC.replace("@mark", "@documentation(\"local\") @mark"), false; "reverse edge respects local only documentation")]
#[test_case(NO_REVERSE_DOC, OPEN_INPUT, false; "reverse path still needs a forward witness")]
#[test_case(NO_REVERSE_DOC, "structure Other with [Missing] {}\nstructure Input {}\n@documentation(\"local\") @mark operation S { input: Input }", false; "reverse edge cannot reach unrelated input")]
#[test_case("operation:test(-[trait]-> [id=smithy.api#documentation] <-[trait]- [id=example#Input])", DOC_OPERATION, true; "possible reverse edge cannot prove positive witness")]
#[test_case("operation:not(:root([id=smithy.api#documentation]) <-[trait]- [id=example#Input])", OPEN_INPUT, true; "reverse only predicate probes optional edges")]
#[test_case("operation:not(:root([id=smithy.api#documentation]) <-[trait]- [id=example#Missing])", OPEN_INPUT, true; "reverse edge reaches unresolved supplier")]
#[test_case("operation:not(:root([id=smithy.api#mixin]) <-[trait]- [id=example#Input])", OPEN_INPUT, false; "reverse marker edge respects settled absence")]
#[test_case(NO_INPUT_STRING, OPEN_INPUT, false; "prelude string is not an inheritable trait")]
#[test_case(NO_INPUT_REQUIRED, OPEN_INPUT, false; "required cannot target input structure")]
#[test_case("operation:not(-[input]-> [trait|smithy.api#required ?= true])", OPEN_INPUT, false; "required value cannot target structure")]
#[test_case("operation:not(-[input]-> [trait|(keys)=smithy.api#required])", OPEN_INPUT, false; "required key cannot project on structure")]
#[test_case("operation:not(-[input]-> -[trait]-> [id=smithy.api#required])", OPEN_INPUT, false; "required forward edge excludes structure")]
#[test_case("operation:not(:root([id=smithy.api#required]) <-[trait]- [id=example#Input])", OPEN_INPUT, false; "required reverse edge excludes structure")]
#[test_case("operation:not(-[input]-> -[mixin]-> [trait|required])", OPEN_INPUT, false; "required excludes missing structure mixin")]
#[test_case("structure:not(> [id='example#S$x'] [trait|required])", "@mark structure S with [Missing] { x: String }", true; "required can reach structure member")]
#[test_case("structure:not(:root([id=smithy.api#required]) <-[trait]- [id='example#S$x'])", "@mark structure S with [Missing] { x: String }", true; "required reverse edge reaches structure member")]
#[test_case("union:not(> [id='example#S$x'] [trait|required])", "@mark union S with [Missing] { x: String }", false; "required excludes union member")]
#[test_case("operation:not(-[input]-> [trait|smithy.api#String ?= true])", OPEN_INPUT, false; "qualified nontrait cannot supply named value")]
#[test_case("operation:not(-[input]-> [trait|example#Input])", OPEN_INPUT, false; "local nontrait cannot supply named key")]
#[test_case("operation:not(-[input]-> [trait|(keys)=smithy.api#String])", OPEN_INPUT, false; "nontrait key cannot project")]
#[test_case("operation:not(-[input]-> -[trait]-> [id=smithy.api#String])", OPEN_INPUT, false; "nontrait cannot receive forward edge")]
#[test_case("operation:not(:root([id=smithy.api#String]) <-[trait]- [id=example#Input])", OPEN_INPUT, false; "nontrait cannot supply reverse edge")]
#[test_case("operation:not(-[input]-> -[mixin]-> [trait|String])", OPEN_INPUT, false; "missing mixin cannot carry nontrait key")]
#[test_case("operation:not(-[input]-> -[mixin]-> [trait|(keys)=smithy.api#String])", OPEN_INPUT, false; "missing mixin cannot project nontrait key")]
#[test_case("operation:not(-[input]-> [trait|example#custom])", CUSTOM_OPERATION, true; "local trait remains a possible key")]
#[test_case("operation:not(-[input]-> [trait|(keys)=example#custom])", CUSTOM_OPERATION, true; "local trait remains a possible projection")]
#[test_case("operation:not(-[trait]-> [id=example#custom] <-[trait]- [id=example#Input])", CUSTOM_OPERATION, true; "local trait remains a possible reverse edge")]
#[test_case(NO_INPUT_DOC, INPUT_CHAIN, true; "ordinary input can inherit transitive documentation")]
#[test_case(NO_INPUT_DOC_EDGE, INPUT_CHAIN, true; "ordinary input can inherit transitive trait edge")]
#[test_case(NO_INPUT_DOC, HIDDEN_DOC, false; "local only documentation cannot reach ordinary input")]
#[test_case(NO_INPUT_DOC_EDGE, HIDDEN_DOC, false; "local only documentation edge cannot reach ordinary input")]
#[test_case(NO_NEW_MEMBER_DOC, "@mixin structure Earlier { @documentation(\"old\") x: String }\n@mixin structure Mid with [Earlier, Missing] {}\n@mark structure S with [Mid] {}", true; "existing slot passes provisional documentation through parent")]
#[test_case(NO_NEW_MEMBER_DOC, "@mixin structure Earlier { @documentation(\"old\") x: String }\n@mixin structure Mid with [Earlier, Missing] { @documentation(\"local\") x: String }\n@mark structure S with [Mid] {}", false; "existing slot passes settled documentation through parent")]
#[test_case("operation:test(-[input]-> [trait|documentation ?= true])", "@mixin @documentation(\"old\") structure Earlier {}\nstructure Input with [Earlier, Missing] {}\n@mark operation S { input: Input }", false; "nonnullable provisional trait retains named presence")]
#[test_case("operation:not(-[input]-> [trait|(keys)=smithy.api#documentation])", HIDDEN_DOC, false; "excluded documentation key stays absent")]
#[test_case("operation:not(-[input]-> [trait|(keys)=smithy.api#mixin])", OPEN_INPUT, false; "ordinary input never inherits marker key")]
#[test_case("operation:not(-[input]-> [trait|(keys)=smithy.api#MIXIN i])", OPEN_INPUT, false; "case insensitive marker key stays absent")]
#[test_case("operation:not(-[input]-> [trait|(keys)=smithy.api#mixin, smithy.api#documentation])", OPEN_INPUT, true; "another queried key may be inherited")]
#[test_case("operation:not(-[input]-> [trait|(keys)=smithy.api#documentation])", OPEN_INPUT, true; "documentation key remains possible")]
#[test_case("operation:not(-[input]-> [trait|(keys)|name=mixin])", OPEN_INPUT, false; "ordinary input cannot project absent marker name")]
#[test_case("operation:not(-[input]-> [trait|mixin])", OPEN_INPUT, false; "ordinary input never inherits marker")]
#[test_case("operation:not(-[input]-> -[trait]-> [id=smithy.api#mixin])", OPEN_INPUT, false; "ordinary input never inherits marker edge")]
#[test_case("operation:not(-[input]-> [trait|documentation=new])", "@documentation(\"old\") structure Input with [Missing] {}\n@mark operation S { input: Input }", false; "ordinary input local documentation wins")]
#[test_case("operation:not(-[input]-> -[mixin]-> [trait|documentation])", INPUT_CHAIN, true; "traversed input resolved incomplete parent")]
#[test_case("operation:not(-[input]-> -[mixin]-> [trait|documentation])", "structure Other with [Missing] {}\n@mixin structure Base {}\nstructure Input with [Base] {}\n@mark operation S { input: Input }", false; "unrelated missing parent cannot affect plain input")]
#[test_case("structure:not(-[mixin]-> -[trait]-> [id=smithy.api#String])", "@mark structure S with [Missing] {}", false; "consumer can negate impossible trait edge")]
#[test_case("structure:test(-[mixin]-> :not(-[trait]-> [id=smithy.api#String]))", "@mark structure S with [Missing] {}", false; "optional trait edge cannot target ordinary string")]
#[test_case("structure:test(-[mixin]-> :not(> [id=smithy.api#error]))", "@mark structure S with [Missing] {}", false; "optional trait edge excluded from ordinary neighbors")]
#[test_case("structure:not(-[mixin]-> [trait|smithy.api#mixin])", "@mark structure S with [Missing] {}", true; "missing direct mixin defeats negated marker")]
#[test_case("structure:test(-[mixin]-> -[trait]-> [id=smithy.api#mixin])", "@mark structure S with [Missing] {}", false; "missing direct mixin exposes marker edge")]
#[test_case("structure:not(-[mixin]-> -[trait]-> [id=smithy.api#mixin])", "@mark structure S with [Missing] {}", true; "missing direct mixin defeats negated marker edge")]
#[test_case("structure:test(-[mixin]-> [trait|error ?= false])", "@mark structure S with [Missing] {}", true; "required mixin marker does not prove error absent")]
#[test_case("structure:test(-[mixin]-> [trait|(length) >= 1])", "@mark structure S with [Missing] {}", false; "missing direct mixin has a trait minimum")]
#[test_case("structure:test(-[mixin]-> [trait|(length) = 1])", "@mark structure S with [Missing] {}", true; "missing direct mixin has no exact trait count")]
#[test_case("structure:test(-[mixin]-> [trait|mixin|localTraits])", "@mark structure S with [Missing] {}", true; "missing direct mixin need not configure local traits")]
#[test_case("structure:test(-[mixin]-> :not([trait|mixin|localTraits]))", "@mark structure S with [Missing] {}", true; "missing direct mixin may configure local traits")]
#[test_case("structure:test(-[mixin]-> [trait|mixin|(length) = 0])", "@mark structure S with [Missing] {}", true; "missing direct mixin has no exact configuration size")]
#[test_case("structure:test(-[mixin]-> :not([trait|mixin|(length) < 0]))", "@mark structure S with [Missing] {}", false; "missing mixin configuration length cannot be negative")]
#[test_case("structure:test(-[mixin]-> union)", "@mark structure S with [Missing] {}", true; "missing direct mixin cannot change kind")]
#[test_case("structure:test(-[mixin]-> [id|name=Other])", "@mark structure S with [Missing] {}", true; "missing direct mixin retains its name")]
#[test_case("structure:test(-[mixin]-> structure)[id|name=Other]", "@mark structure S with [Missing] {}", true; "missing direct mixin cannot repair a wrong suffix")]
#[test_case("structure:test(> member)", "@mark structure S with [Missing] {}", false; "failed mixin can supply a member")]
#[test_case("structure:test(> member[id|member=''])", "@mark structure S with [Missing] {}", true; "failed mixin cannot supply an empty member name")]
#[test_case("structure $fields(> member) [var|fields|id='']", "@mark structure S with [Missing] {}", true; "captured placeholder has no empty ID")]
#[test_case("structure $fields(> member) [var|fields='']", "@mark structure S with [Missing] {}", true; "anonymous member projection has no text")]
#[test_case("structure $fields(> member) [var|fields|(first)='']", "@mark structure S with [Missing] {}", true; "first anonymous member has no text")]
#[test_case("structure $fields(> member) [var|fields]", "@mark structure S with [Missing] {}", false; "anonymous member still satisfies capture presence")]
#[test_case("structure $f(> member) [@: @{var|f} {!=} @{var|f}]", "@mark structure S with [Missing] {}", true; "anonymous capture cannot prove self inequality")]
#[test_case("structure $s(*) :test(> member [var|s])", "@mark structure S with [Missing] {}", false; "anonymous member reads outer capture")]
#[test_case("structure $s(*) :test(> member [@var|s: @{id|name}=S])", "@mark structure S with [Missing] {}", false; "anonymous member scopes over captured owner")]
#[test_case("structure $s(*) :test(> member [@: S = @{var|s|id|name}])", "@mark structure S with [Missing] {}", false; "anonymous member reads scoped capture operand")]
#[test_case("structure $s(*) $fields(> member) [@var|fields: @{var|s|id|name}=S]", "@mark structure S with [Missing] {}", false; "captured anonymous member retains outer bindings")]
#[test_case("structure $s(*) :test(> member [@: @{var|s|id|name}=S && @{id}=''])", "@mark structure S with [Missing] {}", true; "scope with capture does not invent anonymous ID")]
#[test_case("structure $s(*) :test(> member [@: @{var|s|id|name}=S && @{id|member} ?= false])", "@mark structure S with [Missing] {}", true; "unavailable member name cannot prove absence alongside a capture")]
#[test_case("structure $fields(> member) [var|fields] [var|fields|id|member ?= false]", "@mark structure S with [Missing] {}", true; "unavailable projected member name cannot prove absence")]
#[test_case("structure $fields(> member) [@var|fields: @{id|member} ?= false]", "@mark structure S with [Missing] {}", true; "captured anonymous member cannot prove name absence")]
#[test_case("structure $s(*) :test(> member [@: @{var|s|id|member} ?= false])", "@mark structure S with [Missing] {}", false; "known owner can prove member name absence")]
#[test_case("structure $s(*) :test(> member [@: @{var|s|id} {!=} @{id|member}])", "@mark structure S with [Missing] {}", false; "unknown scalar member name cannot equal a captured ID projection")]
#[test_case("structure $s(*) :test(> member [@: @{var|s|id} {!=} @{service|version}])", "@mark structure S with [Missing] {}", true; "absent right operand cannot prove set inequality")]
#[test_case("structure:test(> member[id|member != '1x'])", "@mark structure S with [Missing] {}", false; "typed equality inherited member must be an identifier")]
#[test_case("structure:test(> member[id != 'example#Other$x'])", "@mark structure S with [Missing] {}", false; "typed equality inherited member requires consumer ID")]
#[test_case("structure:test(> member[id != 'EXAMPLE#s$x' i])", "@mark structure S with [Missing] {}", true; "typed equality inherited owner can match after folding")]
#[test_case("structure:test(> member[id ^= 'EXAMPLE#s$' i])", "@mark structure S with [Missing] {}", false; "ID fragment inherited prefix follows folded owner")]
#[test_case("structure:test(> member[id *= '#S$'])", "@mark structure S with [Missing] {}", false; "ID fragment inherited owner guarantees separator substring")]
#[test_case("structure:test(> member[id|member|(length) >= 1])", "@mark structure S with [Missing] {}", false; "inherited member name has positive length")]
#[test_case("structure:test(> member[id|(length) >= 11])", "@mark structure S with [Missing] {}", false; "projection bound includes owner dollar and member name")]
#[test_case("structure:test(> member[id|(length) != 13])", "@mark structure Long with [Missing] {}", false; "projection bound follows longer owner")]
#[test_case("structure:test(> member[id|(length) > 11])", "@mark structure S with [Missing] {}", true; "projection bound permits single letter member")]
#[test_case("structure:test(> member[id|(length)|(length) >= 2])", "@mark structure S with [Missing] {}", false; "projection bound retains digit count for inherited ID")]
#[test_case("structure:test(> member:not([id|namespace]))", "@mark structure S with [Missing] {}", true; "inherited member always has a namespace")]
#[test_case("structure:test(> member:not(:is([id|name=S], [id|member])))", "@mark structure S with [Missing] {}", true; "inherited member has the consumer name and a member name")]
#[test_case("structure:test(> member:not([id|namespace=other]))", "@mark structure S with [Missing] {}", false; "inherited member keeps the consumer namespace")]
#[test_case("structure:test(> member[@id: @{name} = S && @{member|(length)} ?= true])", "@mark structure S with [Missing] {}", false; "partial scoped id retains owner and member length existence")]
#[test_case("structure:test(> member[@id: @{member} != x])", "@mark structure S with [Missing] {}", true; "unknown member cannot prove inequality")]
#[test_case("structure:test(> member[id != ''])", "@mark structure S with [Missing] {}", false; "inherited member ID is never empty")]
#[test_case("structure:test(> member:not([id = 'EXAMPLE#S$x' i]))", "@mark structure S with [Missing] {}", true; "possible folded inherited id cannot prove negation")]
#[test_case("structure:test(> member:not([id|member=x]))", "@mark structure S with [Missing] {}", true; "unknown member name cannot prove plain negation")]
#[test_case("structure:test(> member:not([@id: @{member} = x]))", "@mark structure S with [Missing] {}", true; "unknown member name cannot prove id scoped negation")]
#[test_case("structure:test(> member:not([@: @{id|member} = x]))", "@mark structure S with [Missing] {}", true; "unknown member name cannot prove root scoped negation")]
#[test_case("structure:test(> member[id != 'other#S$x'])", "@mark structure S with [Missing] {}", false; "inherited member ID cannot change owners")]
#[test_case("structure:test(> member:not([@: @{id} *= 'example#S$']))", "@mark structure S with [Missing] {}", true; "inherited member always contains its owner and separator")]
#[test_case("structure:test(> member:not([@: @{id} *= 'EXAMPLE#s$' i]))", "@mark structure S with [Missing] {}", true; "folded owner substring is guaranteed")]
#[test_case("structure:test(> member:not([@: @{id} $= '$']))", "@mark structure S with [Missing] {}", false; "inherited member cannot end at the separator")]
#[test_case("structure:test(> member:not([@: @{id} *= '##']))", "@mark structure S with [Missing] {}", false; "inherited member cannot contain a second shape separator")]
#[test_case("structure:test(> member[@: @{id} ^= 'example#S$'])", "@mark structure S with [Missing] {}", false; "inherited member ID starts with its owner and separator")]
#[test_case("structure:test(> member[@: @{id} ^= 'EXAMPLE#s$' i])", "@mark structure S with [Missing] {}", false; "inherited owner prefix can be folded")]
#[test_case("structure:test(> member[@: @{id|(length)} > 9])", "@mark structure S with [Missing] {}", false; "inherited member ID length includes owner and suffix")]
#[test_case("structure:test(> member[@: @{id|(length)} <= 10])", "@mark structure S with [Missing] {}", true; "inherited member ID cannot omit its name")]
#[test_case("structure:test(> member:not([id ^= 'other#']))", "@mark structure S with [Missing] {}", false; "inherited member cannot start with another namespace")]
#[test_case("structure:test(> member:not([@: @{id} ^= 'EXAMPLE#s$6' i]))", "@mark structure S with [Missing] {}", false; "folded inherited member suffix cannot start with a digit")]
#[test_case("structure:test(> member:not([@: @{id} ^= 'example#S$x.']))", "@mark structure S with [Missing] {}", false; "inherited member name cannot continue through a dot")]
#[test_case("structure:test(> member > [@: @{id|name} ?= true && @{id|namespace} ?= true])", "@mark structure S with [Missing] {}", false; "anonymous target has name and namespace")]
#[test_case("structure:test(> member > [@id: @{name} {!=} x])", "@mark structure S with [Missing] {}", false; "unknown scalar name cannot equal a set")]
#[test_case("structure:test(> member[trait|sensitive ?= false])", "@mark structure S with [Missing] {}", true; "inherited traits are not known absent")]
#[test_case("operation:test(-[input]-> [@: @{trait|sensitive} ?= false])", "@mark operation S { input: Missing }", true; "known missing id does not establish trait absence")]
#[test_case("operation:test(-[input]-> [@: x {!=} @{trait|(keys)}])", MISSING_INPUT, false; "unknown right projection cannot equal a scalar")]
#[test_case("structure:test(> member) [id|name=Other]", "@mark structure S with [Missing] {}", true; "failed mixin cannot change consumer id")]
#[test_case("resource:test(-[put]->) [trait|sensitive]", "@mark resource S { put: Missing }", true; "missing put cannot supply an owner trait")]
#[test_case("resource:test(-[put]->)", "resource Other { put: Missing }\n@mark resource S {}", true; "missing put belongs to another resource")]
#[test_case("operation:test(:root([id=example#Missing]))", "resource R { put: Missing }\n@mark operation S {}", true; "unresolved endpoints are not root shapes")]
#[test_case("operation $s(*) :test(:root([id=example#Missing]))", "resource R { put: Missing }\n@mark operation S {}", true; "bound root excludes placeholders")]
#[test_case("operation $s(-[input]-> structure) [var|s|id|name=Missing]", "@mark operation S { input: Missing }", false; "captured input reaches recovery placeholder")]
#[test_case(":topdown(*) operation <-[operation]- service", "@mark service S { operations: [Missing] }", false; "recovery rebuilds shared subtree cache")]
#[test_case("structure:test(> member >)", "@mark structure S { x: Missing }", false; "missing member target still has an edge")]
#[test_case("structure:test(> member > dataType)", "@mark structure S { x: Missing }", false; "missing member target is data")]
#[test_case("structure:test(> member > simpleType)", "@mark structure S { x: Missing }", true; "missing member target has no known concrete category")]
#[test_case("structure:test(> member > :not(:is(simpleType, aggregateType)))", "@mark structure S { x: Missing }", true; "all legal member targets belong to a data category")]
#[test_case("structure:test(> member > :not(simpleType) :not(aggregateType))", "@mark structure S with [Missing] {}", true; "inherited data target cannot miss both categories")]
#[test_case("structure:test(> member > :not(simpleType))", "@mark structure S { x: Missing }", false; "missing target could be aggregate data")]
#[test_case("map:test(> [id|member=key] > string)", "@mark map S { key: Missing, value: String }", false; "missing map key is string like")]
#[test_case("map:test(> [id|member=key] > enum)", "@mark map S { key: Missing, value: String }", false; "missing map key could be an enum")]
#[test_case("structure:test(> member > :not([trait|error]))", "@mark structure S { x: Missing }", true; "optional error marker cannot prove absence")]
#[test_case("structure:test(> member > :not([trait|smithy.api#error=client]))", "@mark structure S { x: Missing }", true; "optional error value cannot prove absence")]
#[test_case("structure:test(> member > :not([trait|documentation]))", "@mark structure S { x: Missing }", true; "optional documentation cannot prove absence")]
#[test_case("structure:test(> member > :not([trait|(keys)|member]))", "@mark structure S { x: Missing }", false; "known absent key member still negates")]
#[test_case("operation:test(-[error]-> [trait|(keys)|name|missing ?= false])", MISSING_ERROR, false; "trait key name has no fields")]
#[test_case("operation:test(-[error]-> [trait|(keys)|member ?= false])", MISSING_ERROR, false; "trait keys have no member")]
#[test_case("operation:test(-[error]-> [trait|(keys)|member ?= true])", MISSING_ERROR, true; "trait keys cannot supply a member")]
#[test_case("operation:not(-[error]-> [trait|(keys)|member ?= false])", MISSING_ERROR, true; "cannot negate absent trait key member")]
#[test_case("operation:test(-[input]-> [trait|(keys)|name|missing ?= false])", MISSING_INPUT, false; "optional trait key name has no fields")]
#[test_case("operation:test(-[input]-> [trait|(keys)|member ?= false])", MISSING_INPUT, false; "optional trait keys have no member")]
#[test_case("operation:test(-[input]-> [trait|(keys)|name ?= false])", "@mark operation S { input: Missing }", true; "optional trait keys may have names")]
#[test_case("operation:test(-[error]-> [trait|(keys)|namespace|(values) ?= false])", MISSING_ERROR, false; "trait key namespace has no values")]
#[test_case("operation:test(-[error]-> [trait|(keys)|name|missing ?= true])", MISSING_ERROR, true; "trait key name cannot supply a field")]
#[test_case("map:test(> [id|member=key] > :not(string))", "@mark map S { key: Missing, value: String }", true; "missing map key cannot be nonstring")]
#[test_case("map:test(> [id|member=value] > :not(string))", "@mark map S { key: String, value: Missing }", false; "missing map value could be nonstring")]
#[test_case("service:test(-[operation]-> operation)", "@mark service S with [Missing] {}", false; "failed service mixin can supply an operation")]
#[test_case("service $ops(-[operation]-> operation) [var|ops='']", "@mark service S with [Missing] {}", true; "anonymous operation has no capture text")]
#[test_case("service $ops(-[operation]-> operation) [var|ops|id='']", "@mark service S with [Missing] {}", true; "anonymous operation has no capture ID")]
#[test_case("structure $targets(> member > dataType) [var|targets]", "@mark structure S { x: Missing }", false; "captured missing member target is present")]
#[test_case("structure $targets(> member > dataType) [var|targets|id|name=Missing]", "@mark structure S { x: Missing }", false; "captured missing target retains its name")]
#[test_case("structure $targets(> member > dataType) [var|targets|id|name=Other]", "@mark structure S { x: Missing }", true; "captured missing target cannot change its name")]
#[test_case("structure $targets(> member > dataType) [var|targets='example#Missing']", "@mark structure S { x: Missing }", false; "captured missing target retains its absolute ID")]
#[test_case("structure $targets(> member > dataType) [var|targets='']", "@mark structure S { x: Missing }", true; "captured missing target cannot have empty text")]
#[test_case("service:test(-[resource]-> resource)", "@mark service S with [Missing] {}", false; "failed service mixin can supply a resource")]
#[test_case("service:test(-[error]-> structure)", "@mark service S with [Missing] {}", false; "failed service mixin can supply an error")]
#[test_case("service:test(-[operation]-> resource)", "@mark service S with [Missing] {}", true; "failed service mixin cannot supply an incompatible operation")]
#[test_case("service:test(-[operation]-> operation)[trait|sensitive]", "@mark service S with [Missing] {}", true; "failed service mixin cannot supply a known owner attribute")]
#[test_case("operation:test(-[error]-> structure)", "@mark operation S with [Missing] {}", false; "failed operation mixin can supply an error")]
#[test_case("operation:test(-[error]-> [id|name=Missing][trait|error])", "@mixin operation Base { errors: [Missing] }\n@mixin operation Mid with [Base] {}\n@mark operation S with [Mid] {}", false; "transitive operation mixin retains missing error")]
#[test_case("operation:not(-[error]->)", "@mixin operation Base { errors: [Missing] }\n@mark operation S with [Base] {}", true; "inherited missing error defeats negation")]
#[test_case("operation:test(-[error]-> operation)", "@mark operation S with [Missing] {}", true; "failed operation mixin cannot supply an incompatible error")]
#[test_case("operation:test(-[input,output]->)", "@mark operation S with [Missing] {}", true; "failed operation mixin cannot supply io")]
#[test_case("structure:test(> member >)", "@mark structure S with [Missing] {}", false; "failed aggregate mixin can supply a member target")]
#[test_case("structure $s(*) :test(> member > dataType [var|s|id|name=S])", "@mark structure S with [Missing] {}", false; "anonymous inherited target can read captured owner")]
#[test_case("structure:test(> member > operation)", "@mark structure S with [Missing] {}", true; "failed aggregate mixin cannot supply an operation target")]
#[test_case("enum:test(> member >)", "@mark enum S with [Missing] { X }", true; "failed enum mixin cannot supply a member target")]
#[test_case("operation $s(*) :not(:not(${s}))", "@mark operation S {}\noperation Other { errors: [Missing] }", false; "unrelated missing error preserves double negation")]
#[test_case("operation $s(integer) :not(:not(${s}))", "@mark operation S {}\noperation Other { errors: [Missing] }", true; "empty binding fails double negation")]
#[test_case("operation :not($e(-[error]-> [trait|error=client]) ${e})", MISSING_ERROR, true; "capture inside negation also defeats absence")]
#[test_case("operation :not(:root(operation -[error]-> [trait|error=client]) $x(*))", MISSING_ERROR, true; "possible root seed reaches store")]
#[test_case(ROOT_CONTRADICTION, MISSING_ERROR, false; "root emission retains client through store")]
#[test_case(CAPTURED_ROOT, MISSING_ERROR, false; "conditional capture retains client through root")]
#[test_case("operation :not(:root(operation $e(-[error]-> [trait|error=client]) $f(${e}) ${f}) $x(*) [trait|error=server])", MISSING_ERROR, false; "copied conditional capture retains client through root")]
#[test_case("operation :not(:root(operation $e(-[error]-> [trait|error=client]) ${e}) $x(*) [trait|error=client])", MISSING_ERROR, true; "conditional root can still emit client")]
#[test_case("operation :not(:root(operation $e(-[error]->) ${e} [trait|error=client]) $x(*) [trait|error=server])", MISSING_ERROR, false; "isolated root retains filtered endpoint")]
#[test_case("operation :not(:root(operation -[error]-> [trait|error=client]) $x(*) [trait|error=client])", MISSING_ERROR, true; "compatible root emission reaches filter")]
#[test_case("operation :not(:root(operation $e(-[error]->) ${e} [trait|error=client]) $x(*))", MISSING_ERROR, true; "isolated root can read a possible seed")]
#[test_case("operation :not(:root(operation -[error]-> [trait|error=other]) $x(*))", MISSING_ERROR, false; "impossible root seed cannot reach store")]
#[test_case("operation:not(-[error]-> [@: @{trait|example#extra|(keys)|member} {=} @{trait|(keys)|member}])", MISSING_ERROR_WITH_EXTRA, false; "optional trait projection does not guarantee empty set equality")]
#[test_case("enum:test(-[mixin]-> -[member]->)", "@mark enum S with [Missing] { Y }", false; "missing enum mixin guarantees a member edge")]
#[test_case("enum:not(-[mixin]-> -[member]->)", "@mark enum S with [Missing] { Y }", true; "missing enum mixin defeats member edge negation")]
#[test_case("enum:test(-[mixin]-> -[member]-> [id|namespace=example][id|name=Missing] <-[member]- [id=example#Missing])", "@mark enum S with [Missing] { Y }", false; "missing enum member retains its owner in both directions")]
#[test_case("enum:test(-[mixin]-> -[member]-> [id|member=Y])", "@mark enum S with [Missing] { Y }", true; "missing enum member has no invented name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X])", "@mark enum S with [Missing] { Y }", true; "unknown enum member name defeats negation")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member='\u{212A}' i])", "@mark enum S with [Missing] { Y }", true; "folded Kelvin sign can name a missing enum member")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member='\u{212A}'])", "@mark enum S with [Missing] { Y }", false; "sensitive Kelvin sign cannot name an enum member")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member^='\u{212A}'])", "@mark enum S with [Missing] { Y }", false; "sensitive Kelvin prefix cannot match an enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member$='\u{212A}'])", "@mark enum S with [Missing] { Y }", false; "sensitive Kelvin suffix cannot match an enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member*='\u{212A}'])", "@mark enum S with [Missing] { Y }", false; "sensitive Kelvin substring cannot match an enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member^='\u{212A}' i])", "@mark enum S with [Missing] { Y }", true; "folded Kelvin prefix can match an enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member$='\u{212A}' i])", "@mark enum S with [Missing] { Y }", true; "folded Kelvin suffix can match an enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member*='\u{212A}' i])", "@mark enum S with [Missing] { Y }", true; "folded Kelvin substring can match an enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member^='1'])", "@mark enum S with [Missing] { Y }", false; "enum member name cannot start with a digit")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member$='1'])", "@mark enum S with [Missing] { Y }", true; "enum member name can end with a digit")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member^='_'])", "@mark enum S with [Missing] { Y }", true; "underscore prefix can be extended to an enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member*='İ' i])", "@mark enum S with [Missing] { Y }", false; "substring that folds outside ASCII cannot match an enum member name")]
#[test_case("enum:test(-[mixin]-> -[member]-> [id|member^=''])", "@mark enum S with [Missing] { Y }", false; "empty prefix matches every enum member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member^='\u{212A}', K])", "@mark enum S with [Missing] { Y }", true; "a viable ASCII prefix remains possible beside a Unicode alternative")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member='İ' i])", "@mark enum S with [Missing] { Y }", false; "folding to non ASCII still cannot name an enum member")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member='\u{212A}' i][id|member=K i])", "@mark enum S with [Missing] { Y }", true; "Kelvin equality can anchor correlated member filters")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=K i][id|member='\u{212A}' i])", "@mark enum S with [Missing] { Y }", true; "reversed Kelvin equality can match the same member")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$\u{212A}' i][id|member^=K])", "@mark enum S with [Missing] { Y }", true; "folded Kelvin full ID can match a sensitive member prefix")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member^=K][id='example#Missing$\u{212A}' i])", "@mark enum S with [Missing] { Y }", true; "reversed Kelvin full ID can match a sensitive member prefix")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$\u{212A}' i][id|member^=Y])", "@mark enum S with [Missing] { Y }", false; "folded Kelvin full ID rules out a conflicting member prefix")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X][trait|enumValue])", "@mark enum S with [Missing] { Y }", true; "required trait does not change unknown member identity")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X'])", "@mark enum S with [Missing] { Y }", true; "unknown full enum member ID defeats negation")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Other$X'])", "@mark enum S with [Missing] { Y }", false; "unknown member cannot have a different owner")]
#[test_case("enum:test(-[mixin]-> -[member]-> [id|(length)>=17])", "@mark enum S with [Missing] { Y }", false; "unknown member ID length includes its owner separator and name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|(length)<17])", "@mark enum S with [Missing] { Y }", false; "unknown member ID cannot be shorter than its owner and suffix")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id^='example#Other'])", "@mark enum S with [Missing] { Y }", false; "unknown member ID cannot start with another owner")]
#[test_case("enum:test(-[mixin]-> -[member]-> [id^='EXAMPLE#MISSING$' i])", "@mark enum S with [Missing] { Y }", false; "unknown member ID guarantees its folded owner prefix")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id$='Other$X'])", "@mark enum S with [Missing] { Y }", false; "unknown member suffix cannot cross a different owner")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X'][id|member=Y] -[trait]-> [id=smithy.api#enumValue])", "@mark enum S with [Missing] { Y }", false; "forward enum value path rejects incompatible member identity filters")]
#[test_case("enum:not(:root([id=smithy.api#enumValue]) <-[trait]- [id|member=Y][id='example#Missing$X'] <-[member]- [id=example#Missing])", "@mark enum S with [Missing] { Y }", false; "reverse enum value path rejects incompatible member identity filters")]
#[test_case("enum:not(:root([id=smithy.api#enumValue]) <-[trait]- [id|member=X][id='example#Missing$X'] <-[member]- [id=example#Missing])", "@mark enum S with [Missing] { Y }", true; "reverse enum value path retains a compatible member identity")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X', 'example#Missing$Y'][trait|enumValue][id|member=Y])", "@mark enum S with [Missing] { Y }", true; "member identity alternatives retain a compatible full ID through local filters")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$x' i][id|member=X])", "@mark enum S with [Missing] { Y }", true; "member identity honors case sensitivity for each filter")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X' i][id|member^=Y])", "@mark enum S with [Missing] { Y }", false; "folded member identity cannot start with a different letter")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X' i][id|member^=x])", "@mark enum S with [Missing] { Y }", true; "folded member identity may match a differently cased prefix")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X i][id|member^=X][id|member$=x])", "@mark enum S with [Missing] { Y }", false; "folded member prefix and suffix must agree on one spelling")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X i][id|member^=X][id$='Missing$x'])", "@mark enum S with [Missing] { Y }", false; "folded full ID and member fragments share the same casing")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=XY i][id|member^=X][id|member$=y])", "@mark enum S with [Missing] { Y }", true; "folded fragments can constrain different letters")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X i][id|member^=X,x][id|member$=x])", "@mark enum S with [Missing] { Y }", true; "folded fragment alternatives can share a spelling")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=XXX i][id|member*=xx][id|member^=X][id|member$=X])", "@mark enum S with [Missing] { Y }", false; "folded substring cannot escape the fixed endpoints")]
#[test_case(&format!("enum:not(-[mixin]-> -[member]-> [id|member={} i][id|member^=X][id|member$={}])", "X".repeat(64), "x".repeat(64)), "@mark enum S with [Missing] { Y }", false; "long folded name does not enumerate case variants")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X i][id|member^=X][id|member!=X])", "@mark enum S with [Missing] { Y }", false; "forced casing also constrains a sensitive inequality")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X i][id|member!=X][id|member!=x])", "@mark enum S with [Missing] { Y }", false; "sensitive inequalities can exclude every folded spelling")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=XX i][id|member^=XX,xx][id|member$=Xx,xX])", "@mark enum S with [Missing] { Y }", false; "folded fragment alternatives must share a complete spelling")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=XX i][id|member^=XX,xx][id|member$=xx,xX][id!='example#Missing$XX'])", "@mark enum S with [Missing] { Y }", true; "folded alternatives can share a spelling after a full ID exclusion")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=XX i][id|member^=XX,xx][id|member!=XX][id!='example#Missing$xx'])", "@mark enum S with [Missing] { Y }", false; "full ID and member exclusions constrain the same alternatives")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member=X i][id|member!=X,x])", "@mark enum S with [Missing] { Y }", true; "multiple values within a sensitive inequality remain alternatives")]
#[test_case(&format!("enum:not(-[mixin]-> -[member]-> [id|member={upper} i][id|member!={upper}][id|member!={lower}])", upper = "X".repeat(64), lower = "x".repeat(64)), "@mark enum S with [Missing] { Y }", true; "excluding two long spellings leaves mixed case possible")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X' i][id|member|(length)>1])", "@mark enum S with [Missing] { Y }", false; "folded member identity retains its exact name length")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X' i][id|member|(length)=1])", "@mark enum S with [Missing] { Y }", true; "folded member identity permits its exact name length")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X' i][id*='Missing$x'])", "@mark enum S with [Missing] { Y }", true; "sensitive substring may cross from the fixed owner into a folded member name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X' i][id$='missing$x'])", "@mark enum S with [Missing] { Y }", false; "folded member identity does not vary the owner case")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X' i][id|member!=X])", "@mark enum S with [Missing] { Y }", true; "sensitive inequality can match another spelling of the folded name")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$X'][id^='example#Missing$Y'])", "@mark enum S with [Missing] { Y }", false; "pinned member identity also constrains a name prefix")]
#[test_case("enum:test(-[mixin]-> -[member]-> [trait|enumValue])", "@mark enum S with [Missing] { Y }", false; "missing enum member guarantees enum value presence")]
#[test_case("enum:test(-[mixin]-> -[member]-> [trait|(keys)=smithy.api#enumValue][trait|(length)>=1])", "@mark enum S with [Missing] { Y }", false; "missing enum member projects the required enum value key")]
#[test_case("enum:test(-[mixin]-> -[member]-> [trait|smithy.api#enumValue|(length)>=1])", "@mark enum S with [Missing] { Y }", false; "missing string enum member has a nonempty wire")]
#[test_case("enum:not(-[mixin]-> -[member]-> [trait|enumValue=Y])", "@mark enum S with [Missing] { Y }", true; "missing enum member cannot rule out a possible wire")]
#[test_case("enum:test(-[mixin]-> -[member]-> -[trait]-> [id=smithy.api#enumValue] <-[trait]- [id|name=Missing] <-[member]- [id=example#Missing])", "@mark enum S with [Missing] { Y }", false; "missing enum member guarantees both enum value edge directions")]
#[test_case("enum:not(-[mixin]-> -[member]-> [trait|documentation])", "@mark enum S with [Missing] { Y }", true; "missing enum member may supply named documentation")]
#[test_case("enum:test(-[mixin]-> -[member]-> -[trait]-> [id=smithy.api#documentation])", "@mark enum S with [Missing] { Y }", true; "missing enum member does not guarantee a documentation edge")]
#[test_case("enum:not(-[mixin]-> -[member]-> [trait|(keys)=smithy.api#documentation])", "@mark enum S with [Missing] { Y }", true; "missing enum member may project the documentation key")]
#[test_case("enum:not(-[mixin]-> -[member]-> -[trait]-> [id=smithy.api#documentation])", "@mark enum S with [Missing] { Y }", true; "missing enum member may supply a forward documentation edge")]
#[test_case("enum:not(:root([id=smithy.api#documentation]) <-[trait]- [id|name=Missing] <-[member]- enum <-[mixin]- [id=example#S])", "@mark enum S with [Missing] { Y }", true; "missing enum member may supply a reverse documentation edge")]
#[test_case("enum:not(:root([id=smithy.api#documentation]) <-[trait]- [id|member=X] <-[member]- [id=example#Missing])", "@mark enum S with [Missing] { Y }", true; "optional reverse edge may reach an unknown member name")]
#[test_case("enum:not(:root([id=smithy.api#documentation]) <-[trait]- [id='example#Missing$X'] <-[member]- [id=example#Missing])", "@mark enum S with [Missing] { Y }", true; "optional reverse edge may reach an unknown full member ID")]
#[test_case("enum:not(-[mixin]-> -[member]-> [trait|required])", "@mark enum S with [Missing] { Y }", false; "required is ineligible on a missing enum member")]
#[test_case("enum:test(-[mixin]-> -[member]-> [trait|enumValue=Y])", "@mark enum S with [Missing] { Y }", true; "missing enum member has no invented wire value")]
#[test_case("enum:test(-[mixin]-> -[member]-> >)", "@mark enum S with [Missing] { Y }", true; "missing enum member has no target edge")]
#[test_case("enum:test(-[member]->)", "@mark enum S with [Missing] {}", false; "incomplete enum without known members guarantees a member")]
#[test_case("enum:not(-[member]->)", "@mark enum S with [Missing] {}", true; "incomplete enum cannot claim to have no members")]
#[test_case("intEnum:test(-[mixin]-> -[member]-> <-[member]- intEnum)", "@mark intEnum S with [Missing] { Y = 1\n}", false; "missing integer enum mixin guarantees a member and its reverse edge")]
#[test_case("intEnum:not(-[mixin]-> -[member]->)", "@mark intEnum S with [Missing] { Y = 1\n}", true; "missing integer enum mixin defeats member edge negation")]
#[test_case("intEnum:test(-[mixin]-> -[member]-> >)", "@mark intEnum S with [Missing] { Y = 1\n}", true; "missing integer enum member has no target edge")]
#[test_case("intEnum:test(-[mixin]-> -[member]-> [trait|enumValue ?= true] -[trait]-> [id=smithy.api#enumValue])", "@mark intEnum S with [Missing] { Y = 1\n}", false; "missing integer enum member guarantees enum value presence and edge")]
#[test_case("intEnum:test(-[mixin]-> -[member]-> [trait|enumValue=1])", "@mark intEnum S with [Missing] { Y = 1\n}", true; "missing integer enum member has no invented number")]
#[test_case("intEnum:test(-[mixin]-> -[member]-> [trait|enumValue|(length) ?= false])", "@mark intEnum S with [Missing] { Y = 1\n}", false; "missing integer enum wire does not have a string length")]
#[test_case("intEnum:not(-[mixin]-> -[member]-> -[trait]-> [id=smithy.api#documentation])", "@mark intEnum S with [Missing] { Y = 1\n}", true; "missing integer enum member may have a documentation edge")]
#[test_case("enum:test(-[mixin]-> [trait|enum])", "@mark enum S with [Missing] { Y }", false; "missing enum mixin has short alias")]
#[test_case("enum:test(-[mixin]-> [trait|smithy.api#enum ?= true])", "@mark enum S with [Missing] { Y }", false; "missing enum mixin has qualified alias")]
#[test_case("enum:not(-[mixin]-> [trait|enum])", "@mark enum S with [Missing] { Y }", true; "missing enum mixin defeats negated short alias")]
#[test_case("enum:not(-[mixin]-> [trait|smithy.api#enum])", "@mark enum S with [Missing] { Y }", true; "missing enum mixin defeats negated qualified alias")]
#[test_case("enum:test(-[mixin]-> [trait|mixin][trait|(keys)=smithy.synthetic#enum][trait|(length)>=2])", "@mark enum S with [Missing] { Y }", false; "missing enum mixin guarantees two distinct keys")]
#[test_case("enum:test(-[mixin]-> [trait|mixin][trait|enum=''][trait|enum|(values)=''])", "@mark enum S with [Missing] { Y }", false; "missing enum mixin containers compare as empty text")]
#[test_case("enum:test(-[mixin]-> [trait|enum|(values)|tags|(values) ?= false])", "@mark enum S with [Missing] { Y }", true; "missing enum mixin may project tag values")]
#[test_case("enum:test(-[mixin]-> [trait|enum|(values)|documentation|x ?= false])", "@mark enum S with [Missing] { Y }", false; "missing enum mixin documentation has no child field")]
#[test_case("enum:test(-[mixin]-> [trait|(values)|(length)>=1])", "@mark enum S with [Missing] { Y }", false; "projected enum array retains its own lower bound")]
#[test_case("enum:test(-[mixin]-> [trait|(values)|(values)|name|(length)>=1])", "@mark enum S with [Missing] { Y }", false; "projected enum entries retain required fields")]
#[test_case("enum:test(-[mixin]-> :not([trait|enum|(values)|missing]))", "@mark enum S with [Missing] { Y }", false; "unavailable enum entry cannot supply an arbitrary field")]
#[test_case("enum:not(-[mixin]-> -[trait]-> [id=smithy.synthetic#enum])", "@mark enum S with [Missing] { Y }", false; "synthetic key does not create a trait edge")]
#[test_case("enum:not([trait|enum|(length)>1])", "@mark enum S with [Missing] { Y }", true; "missing parent may extend enum array")]
#[test_case("enum [trait|smithy.api#enum|(length)>=2]", "@mark enum S with [Missing] { Y Z }", false; "known members raise partial array lower bound")]
#[test_case("enum [trait|enum|(values)|name=Y][trait|smithy.api#enum|(values)|value|(length)>=1]", "@mark enum S with [Missing] { Y }", false; "partial enum retains known member name and nonempty wire value")]
#[test_case("enum:test(-[member]-> [id|member=Y][trait|enumValue])", "@mark enum S with [Missing] { Y }", false; "known enum member guarantees a provisional enum value key")]
#[test_case("enum:test(-[member]-> [id|member=Y] -[trait]-> [id=smithy.api#enumValue] <-[trait]- [id='example#S$Y'])", "@mark enum S with [Missing] { Y }", false; "known enum member guarantees both provisional enum value edges")]
#[test_case("enum:test(-[member]-> [id|member=Y][trait|enumValue=Y])", "@mark enum S with [Missing] { Y }", true; "known enum member does not guarantee an inferred provisional wire")]
#[test_case("enum:not(-[member]-> [id|member=Y][trait|enumValue=Y])", "@mark enum S with [Missing] { Y }", true; "known enum member cannot rule out its inferred provisional wire")]
#[test_case("intEnum:test(-[member]-> [id|member=Y][trait|enumValue=1] -[trait]-> [id=smithy.api#enumValue])", "@mark intEnum S with [Missing] { Y = 1\n}", false; "known integer enum member preserves its settled wire and edge")]
#[test_case("enum [trait|enum|(values)|value=Y]", "@mark enum S with [Missing] { Y }", true; "implicit wire value may come from missing parent")]
#[test_case("enum [trait|smithy.api#enum|(values)|value=wire]", "@mark enum S with [Missing] { Y = \"wire\"\n}", false; "partial enum retains a settled wire value")]
#[test_case("enum:not([trait|enum|(values)|value=wire])", "@mark enum S with [Missing] { Y = \"wire\"\n}", true; "known wire value defeats negation")]
#[test_case("enum:not([trait|enum|(values)|value=Z])", "@mark enum S with [Missing] { Y }", true; "unknown member prevents ruling out another wire value")]
#[test_case("enum:not([trait|enum|(values)|value|(length)=0])", "@mark enum S with [Missing] { Y }", false; "all projected enum wire values are nonempty")]
#[test_case("enum [trait|enum|(values)|(length)>=3]", "@mark enum S with [Missing] { @deprecated Y }", false; "known entry lower bound proves a mixed projection match")]
#[test_case("enum:not([trait|enum|(values)|(length)=3])", "@mark enum S with [Missing] { Y }", true; "unknown entry length prevents a mixed projection miss")]
#[test_case("intEnum:not(-[mixin]-> [trait|enum])", "@mark intEnum S with [Missing] { Y = 1\n}", false; "missing integer enum mixin has no synthetic enum attribute")]
#[test_case("string:not(-[mixin]-> [trait|enum])", "@mark string S with [Missing]", true; "missing string mixin may supply the ordinary enum trait")]
#[test_case("enum:test([trait|enum|(values)|documentation=old])", "@mixin enum First { @documentation(\"old\") Y }\n@mark enum S with [First, Missing] {}", true; "later missing parent can replace synthetic documentation")]
#[test_case("enum:test(> member [trait|documentation=old])", "@mixin enum First { @documentation(\"old\") Y }\n@mark enum S with [First, Missing] {}", true; "member edge also treats inherited documentation as provisional")]
#[test_case("enum [trait|enum|(values)|documentation ?= true][trait|enum|(values)|(keys)=documentation]", "@mixin enum First { @documentation(\"old\") Y }\n@mark enum S with [First, Missing] {}", false; "provisional documentation retains field presence and key")]
#[test_case("enum [trait|enum|(values)|documentation=old]", "@mixin enum First { @documentation(\"old\") Y }\n@mark enum S with [Missing, First] {}", false; "later known parent settles synthetic documentation")]
#[test_case("enum:test([trait|enum|(values)|tags|(values)=old])", "@mixin enum First { @tags([\"old\"]) Y }\n@mark enum S with [First, Missing] {}", true; "later missing parent can replace synthetic tags")]
#[test_case("enum [trait|enum|(values)|tags|(values)=internal][trait|enum|(values)|deprecated=true]", "@mixin enum First { @tags([\"old\"]) @internal @deprecated Y }\n@mark enum S with [First, Missing] {}", false; "provisional tags preserve independent internal and deprecated markers")]
#[test_case("enum [trait|enum|(values)|tags|(values)=local]", "@mixin enum First { @internal Y }\n@mark enum S with [First, Missing] { @tags([\"local\"]) Y }", false; "local tag still proves an exact value with provisional internal")]
#[test_case("enum:not([trait|example#custom])", "@trait(selector: \"enum:not(-[member]->)\") structure custom {}\n@mark enum S with [Missing] {}", false; "empty string enum selector cannot supply a possible trait")]
#[test_case("enum:not(-[trait]-> [id=example#custom])", "@trait(selector: \"enum:not(-[member]->)\") structure custom {}\n@mark enum S with [Missing] {}", false; "empty enum selector cannot supply a possible trait edge")]
#[test_case("intEnum:not([trait|example#custom])", "@trait(selector: \"intEnum:not(-[member]->)\") structure custom {}\n@mark intEnum S with [Missing] {}", false; "empty integer enum selector cannot supply a possible trait")]
#[test_case("enum:not([trait|example#custom])", "@trait(selector: \"enum:test(-[member]->)\") structure custom {}\n@mark enum S with [Missing] {}", true; "nonempty enum selector can supply a possible trait")]
#[test_case("list:test(-[mixin]-> -[member]-> >)", "@mark list S with [Missing] {}", false; "missing list mixin guarantees a member and target")]
#[test_case("list:test(-[mixin]-> -[member]-> [id|member=member] [id='example#Missing$member'])", "@mark list S with [Missing] {}", false; "missing list mixin has its named member slot")]
#[test_case("map:test(-[mixin]-> -[member]-> <-[member]- [id=example#Missing])", "@mark map S with [Missing] {}", false; "missing map mixin guarantees a member and reverse owner edge")]
#[test_case("map:test(-[mixin]-> -[member]-> [id|member=key] > string):test(-[mixin]-> -[member]-> [id='example#Missing$value'] > dataType)", "@mark map S with [Missing] {}", false; "missing map mixin supplies both named slots and their target kinds")]
#[test_case("map:test(-[mixin]-> -[member]-> [id|member=key] > enum)", "@mark map S with [Missing] {}", false; "missing map mixin key may target a string enum")]
#[test_case("map:test(-[mixin]-> -[member]-> [id|member=key] > integer)", "@mark map S with [Missing] {}", true; "missing map mixin key cannot target an integer")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:test(> integer)\") structure custom {}\n@mark map S with [Missing] {}", false; "integer-target trait is ineligible on a missing map key")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key] -[trait]-> [id=example#custom])", "@trait(selector: \"member:test(> integer)\") structure custom {}\n@mark map S with [Missing] {}", false; "missing map key cannot supply an integer-target forward trait edge")]
#[test_case("map:not(:root([id=example#custom]) <-[trait]- [id='example#Missing$key'] <-[member]- [id=example#Missing])", "@trait(selector: \"member:test(> integer)\") structure custom {}\n@mark map S with [Missing] {}", false; "missing map key cannot supply an integer-target reverse trait edge")]
#[test_case("map:not(:root([id=example#custom]) <-[trait]- [id='example#Missing$value'] <-[member]- [id=example#Missing])", "@trait(selector: \"member:test(> integer)\") structure custom {}\n@mark map S with [Missing] {}", true; "missing map value can supply an integer-target reverse trait edge")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:test(> enum)\") structure custom {}\n@mark map S with [Missing] {}", true; "string enum target can make a missing map key trait eligible")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:not(> string)\") structure custom {}\n@mark map S with [Missing] {}", false; "missing map key guarantees a string-family target for named trait eligibility")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key] -[trait]-> [id=example#custom])", "@trait(selector: \"member:not(> string)\") structure custom {}\n@mark map S with [Missing] {}", false; "missing map key cannot supply a nonstring-target forward trait edge")]
#[test_case("map:not(:root([id=example#custom]) <-[trait]- [id='example#Missing$key'] <-[member]- [id=example#Missing])", "@trait(selector: \"member:not(> string)\") structure custom {}\n@mark map S with [Missing] {}", false; "missing map key cannot supply a nonstring-target reverse trait edge")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:not(> enum)\") structure custom {}\n@mark map S with [Missing] {}", true; "missing map key need not target a string enum")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:not(:in(> string <))\") structure custom {}\n@mark map S with [Missing] {}", false; "map key guarantees membership through its target and reverse edge")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key] -[trait]-> [id=example#custom])", "@trait(selector: \"member:not(:in(> string <))\") structure custom {}\n@mark map S with [Missing] {}", false; "map key round trip makes the forward trait edge ineligible")]
#[test_case("map:not(:root([id=example#custom]) <-[trait]- [id='example#Missing$key'] <-[member]- [id=example#Missing])", "@trait(selector: \"member:not(:in(> string <))\") structure custom {}\n@mark map S with [Missing] {}", false; "map key round trip makes the reverse trait edge ineligible")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:not(:in(> enum <))\") structure custom {}\n@mark map S with [Missing] {}", true; "map key round trip need not pass through an enum")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=value][trait|example#custom])", "@trait(selector: \"member:not(:in(> string <))\") structure custom {}\n@mark map S with [Missing] {}", true; "map value need not return through a string-family target")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:not(:in(<-[member]- -[member]-> > string <))\") structure custom {}\n@mark map S with [Missing] {}", false; "map owner round trip preserves the key for named trait eligibility")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key] -[trait]-> [id=example#custom])", "@trait(selector: \"member:not(:in(<-[member]- -[member]-> > string <))\") structure custom {}\n@mark map S with [Missing] {}", false; "map owner round trip makes the forward trait edge ineligible")]
#[test_case("map:not(:root([id=example#custom]) <-[trait]- [id='example#Missing$key'] <-[member]- [id=example#Missing])", "@trait(selector: \"member:not(:in(<-[member]- -[member]-> > string <))\") structure custom {}\n@mark map S with [Missing] {}", false; "map owner round trip makes the reverse trait edge ineligible")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=value][trait|example#custom])", "@trait(selector: \"member:not(:in(<-[member]- -[member]-> > string <))\") structure custom {}\n@mark map S with [Missing] {}", true; "map value does not necessarily return via its owner's string key")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=key][trait|example#custom])", "@trait(selector: \"member:not(> :is(enum, string:not(enum)))\") structure custom {}\n@mark map S with [Missing] {}", false; "either alternative still supplies a string-family target")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=value][trait|example#custom])", "@trait(selector: \"member:not(> string)\") structure custom {}\n@mark map S with [Missing] {}", true; "missing map value may target a nonstring")]
#[test_case("map:not(-[mixin]-> -[member]-> [id|member=value])", "@mark map S with [Missing] {}", true; "missing map mixin guarantees its value slot")]
#[test_case("map:test(-[member]-> [id='example#S$value'] > dataType):test(-[member]-> [id='example#S$key'] > [id=smithy.api#String])", "@mark map S with [Missing] { key: String }", false; "incomplete map adds the missing slot without replacing its key")]
#[test_case("union:not(-[mixin]-> -[member]->)", "@mark union S with [Missing] {}", true; "missing union mixin cannot be empty")]
#[test_case("structure:not(-[mixin]-> -[member]->)", "@mark structure S with [Missing] {}", false; "missing structure mixin may be empty")]
#[test_case("list:not([trait|example#custom])", "@trait(selector: \"list:not(-[member]->)\") structure custom {}\n@mark list S with [Missing] {}", false; "empty list selector cannot supply a possible trait")]
#[test_case("map:not([trait|example#custom])", "@trait(selector: \"map:not(-[member]->)\") structure custom {}\n@mark map S with [Missing] {}", false; "empty map selector cannot supply a possible trait")]
#[test_case("map:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"map:not(:in(-[member]-> > string < <-[member]-))\") structure custom {}\n@mark map S with [Missing] {}", false; "map returns to itself through its key for named trait eligibility")]
#[test_case("map:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"map:not(-[member]-> > string <)\") structure custom {}\n@mark map S with [Missing] {}", false; "map key witnesses the selector for named trait eligibility")]
#[test_case("map:not(-[mixin]-> -[trait]-> [id=example#custom])", "@trait(selector: \"map:not(-[member]-> > string <)\") structure custom {}\n@mark map S with [Missing] {}", false; "map key witness makes the forward trait edge ineligible")]
#[test_case("map:not(:root([id=example#custom]) <-[trait]- [id=example#Missing])", "@trait(selector: \"map:not(-[member]-> > string <)\") structure custom {}\n@mark map S with [Missing] {}", false; "map key witness makes the reverse trait edge ineligible")]
#[test_case("map:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"map:not(-[member]-> > enum <)\") structure custom {}\n@mark map S with [Missing] {}", true; "map key need not witness a path through an enum")]
#[test_case("map:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"map:not(:in(-[member]-> > string <))\") structure custom {}\n@mark map S with [Missing] {}", true; "a key witness does not imply membership of the map")]
#[test_case("string:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"string:not(< member <-[member]- map -[member]-> > string <)\") structure custom {}\n@mark string S with [Missing]", true; "a string mixin is not necessarily used by a map key")]
#[test_case("map:not(-[mixin]-> -[trait]-> [id=example#custom])", "@trait(selector: \"map:not(:in(-[member]-> > string < <-[member]-))\") structure custom {}\n@mark map S with [Missing] {}", false; "map origin round trip makes the forward trait edge ineligible")]
#[test_case("map:not(:root([id=example#custom]) <-[trait]- [id=example#Missing])", "@trait(selector: \"map:not(:in(-[member]-> > string < <-[member]-))\") structure custom {}\n@mark map S with [Missing] {}", false; "map origin round trip makes the reverse trait edge ineligible")]
#[test_case("map:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"map:not(:in(-[member]-> :is(> string <, blob) <-[member]-))\") structure custom {}\n@mark map S with [Missing] {}", false; "map key round trip composes inside a selector alternative")]
#[test_case("map:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"map:not(:in(-[member]-> > enum < <-[member]-))\") structure custom {}\n@mark map S with [Missing] {}", true; "map does not necessarily return through an enum")]
#[test_case("map:not(-[mixin]-> [trait|example#custom])", "@trait(selector: \"map:not(:in(-[member]-> [id|member=value] > string < <-[member]-))\") structure custom {}\n@mark map S with [Missing] {}", true; "map value does not guarantee the map origin round trip")]
#[test_case("union:not([trait|example#custom])", "@trait(selector: \"union:not(-[member]->)\") structure custom {}\n@mark union S with [Missing] {}", false; "empty union selector cannot supply a possible trait")]
#[test_case("structure:not([trait|example#custom])", "@trait(selector: \"structure:not(-[member]->)\") structure custom {}\n@mark structure S with [Missing] {}", true; "empty structure selector can supply a possible trait")]
#[test_case(ENUM_A, LATE_ENUM, false; "later inferred enum value wins")]
#[test_case("enum:not(> member [trait|enumValue=B])", LATE_ENUM, false; "later inferred enum excludes other values")]
#[test_case(ENUM_A, "@mixin enum Known { A = \"A\"\n}\n@mark enum S with [Missing, Known] {}", false; "later explicit enum value wins")]
#[test_case(ENUM_A, "@mixin enum Known { A }\n@mark enum S with [Known, Missing] {}", true; "earlier inferred enum remains provisional")]
#[test_case(ENUM_A, "@mixin enum Known { A }\n@mixin enum Mid with [Missing, Known] {}\n@mark enum S with [Mid] {}", false; "later inferred enum settles through intermediate mixin")]
#[test_case(ENUM_A, "@mixin enum Known { A }\n@mixin enum Mid with [Known, Missing] {}\n@mark enum S with [Mid] {}", true; "open intermediate mixin keeps inferred enum provisional")]
fn incomplete_relationship_preserves_independent_errors(
    selector: &str,
    body: &str,
    rejected: bool,
) {
    check_incomplete_relationship(selector, body, None, rejected);
}

const ROOT_CONTRADICTION: &str =
    "operation :not(:root(operation -[error]-> [trait|error=client]) $x(*) [trait|error=server])";
const CAPTURED_ROOT: &str = "operation :not(:root(operation $e(-[error]-> [trait|error=client]) ${e}) $x(*) [trait|error=server])";

#[test_case("client"; "unrelated resolved client")]
#[test_case("server"; "unrelated resolved server")]
fn captured_double_negation(error: &str) {
    check_marked_selector(
        "operation $s(*) :not(:not(${s}))",
        &format!(
            "@error(\"{error}\") structure Known {{}}\n@mark operation S {{}}\noperation Other {{ errors: [Known] }}"
        ),
        None,
    );
}

const PINNED_TOPDOWN: &str =
    "operation $e(-[error]-> [trait|error=client]) :topdown(*, [var|e] :not(${e}))";
const PINNED_NEGATION: &str =
    "operation $e(-[error]-> [trait|error=client]) :not([var|e] :not(${e}))";
const RETURNED_OPERATION: &str = "operation $e(-[error]-> [trait|error=client] < operation) :not(${e} -[error]-> [trait|error=server])";

#[test_case(PINNED_TOPDOWN, false; "pinned member prevents topdown disqualification")]
#[test_case(PINNED_NEGATION, false; "pinned member defeats inner negation")]
#[test_case("operation $e(-[error]-> [trait|error=client]) :not([var|e] :not(-[error]-> [trait|error=client]))", false; "pure traversal sees pinned client")]
#[test_case("operation $e(-[error]-> [trait|error=client]) :not([var|e] :not(:root(operation -[error]-> [trait|error=client])))", false; "isolated root sees pinned client")]
#[test_case("operation $e(-[error]-> [trait|error=client]) :not([var|e] :root(operation :not(-[error]-> [trait|error=client])))", false; "rooted exclusion contradicts client pin")]
#[test_case("operation $e(-[error]-> [trait|error=client]) :not([var|e] :root(operation :not(-[error]-> [trait|error=server])))", true; "rooted exclusion permits client pin")]
#[test_case("operation $e(-[error]-> [trait|error=client]) :not([var|e] :not(:root(operation [var|e] -[error]-> [trait|error=client])))", true; "root cannot see outer capture")]
#[test_case("operation $e(-[error]-> [trait|error=client]) :not([var|e] :not(-[error]-> [trait|error=server]))", true; "pure traversal misses opposite pin")]
#[test_case("operation :is(-[error]-> [trait|error=client] < operation, -[error]-> [trait|error=server] < operation) $x(*) [var|x]", false; "traversed arms converge before capture")]
#[test_case("operation :test(-[error]-> [trait|error=client] < operation, -[error]-> [trait|error=server] < operation) $x(*) [var|x]", false; "traversed predicates cover both values")]
#[test_case("operation :is(-[error]-> [trait|error=client], -[error]-> [trait|error=server] < operation) :is(< operation, operation) $x(*) [var|x]", false; "pure suffix converges before capture")]
#[test_case("operation :is(-[error]-> [trait|error=client], -[error]-> [trait|error=server] < operation) $x(*) [var|x]", true; "distinct outputs cannot guarantee capture")]
#[test_case("operation :test(-[error]-> [trait|error=client], -[error]-> [trait|error=server] < service) $x(*) [var|x]", true; "missing server witness prevents capture")]
#[test_case(RETURNED_OPERATION, false; "operation remembers originating client")]
#[test_case("operation $e(-[error]-> [trait|error=client, server] [trait|sensitive]) [var|e]", true; "unknown filter cannot prove captured presence")]
#[test_case("operation $e(-[error]-> [trait|error=client] [trait|sensitive]) :not(-[error]-> [trait|error=client] :not(${e}))", true; "pinning client cannot prove an unrelated filter")]
#[test_case("operation $e(:recursive(:is(-[error]-> [trait|error=client], structure < operation)) operation) :not(${e} -[error]-> [trait|error=server])", false; "queued recursive traversal remembers client")]
#[test_case("operation $e(-[error]-> [trait|error=client] < operation) :not([var|e] :not(:in(${e})))", false; "pinned operation satisfies membership")]
#[test_case("operation $e(-[error]-> [trait|error=client] < operation) :not([var|e] :not($f(${e}) ${f}))", false; "definite nested binding sees pinned member")]
#[test_case("operation $e(-[error]-> [trait|error=client] < operation) :not(${e} -[error]-> [trait|error=client])", true; "operation can revisit originating client")]
#[test_case("operation $e(-[error]-> [trait|error=client] < operation) $f(${e}) :not([var|f] -[error]-> [trait|error=server])", false; "copied operation projection retains client")]
#[test_case("operation :not($e(-[error]-> [trait|error=client] < operation) $f(${e}) ${f} -[error]-> [trait|error=server])", false; "replayed nested capture retains client")]
#[test_case("operation $a(-[error]->) :test([var|a|trait|error=client], $x(*)) [var|x]", true; "client skips fallback store")]
#[test_case("operation $a(-[error]->) :test([var|a|trait|error=client], $x(*)) [var|x ?= false]", true; "server executes fallback store")]
#[test_case("operation $a(-[error]->) :test([var|a|trait|error=client], $x(*)) :not([var|x] [var|a|trait|error=client])", false; "fallback store belongs only to server")]
#[test_case("operation $a(-[error]->) :test(${a} [trait|error=client], ${a} [trait|error=server])", false; "complementary read arms cover both values")]
#[test_case("operation $a(-[error]->) :test(${a} [trait|error=client], ${a} [trait|error=client])", true; "duplicate read arms miss server")]
#[test_case("operation $a(-[error]->) :test(${a} [trait|error=server], ${a} [trait|error=client], $x(*)) [var|x ?= false]", false; "complementary reads stop before write")]
#[test_case("operation $a(-[error]->) :test([var|a|trait|error=client] $x(*), $x(*)) [var|x]", false; "both arms store the operation")]
#[test_case("operation $a(-[error]->) :test([var|a|trait|error=client], $x(*) integer, [var|x]) :not([var|x] [var|a|trait|error=client])", false; "failed fallback writes only for remaining server")]
#[test_case("operation $a(-[error]->) :test([var|a|trait|error=client], $x(*) integer, [var|x]) [var|x]", true; "failed fallback cannot write for client")]
#[test_case("operation $x(*) $e(:is(-[error]-> [trait|error=client] $x(integer) integer, -[error]-> [trait|error=server] [var|x]) < operation) :not(${e})", true; "client clear preserves server witness")]
#[test_case("operation $x(*) $e(:is(-[error]-> [trait|error=server] [var|x], -[error]-> [trait|error=client] $x(integer) integer) < operation) :not(${e})", true; "server witness precedes client clear")]
#[test_case("operation $x(*) $e(:is(-[error]-> [trait|error=client] $x(integer) integer, -[error]-> [trait|error=client] [var|x]) < operation) :not(${e})", false; "client clear suppresses client witness")]
#[test_case("operation $x(*) $e(-[error]-> [trait|error=client] $x(integer)) [var|x]", true; "conditional overwrite leaves no definite outer binding")]
#[test_case("operation $a(-[error]->) :test(:is([var|a|trait|error=client], $x(*)), string) :not([var|x] [var|a|trait|error=client])", false; "inner union skips store for client")]
#[test_case("operation $a(-[error]->) :test(:is([var|a|trait|error=client], $x(*)), string) :not([var|x] [var|a|trait|error=server])", true; "inner union still stores for server")]
#[test_case("operation $a(-[error]->) :test(:is([var|a|trait|error=client], $x(*))) :not([var|x] [var|a|trait|error=client])", false; "single test arm stops on client")]
#[test_case("operation $a(-[error]->) :topdown(:is([var|a|trait|error=client], $x(*))) :not([var|x] [var|a|trait|error=client])", false; "topdown qualifier skips store for client")]
#[test_case("operation $a(-[error]->) :topdown(:is([var|a|trait|error=client], $x(*))) :not([var|x] [var|a|trait|error=server])", true; "topdown qualifier stores for server")]
#[test_case("operation $a(-[error]->) $c(:topdown(:is([var|a|trait|error=client], $x(*)))) :not([var|x] [var|a|trait|error=client])", false; "captured topdown qualifier stops on client")]
#[test_case("operation $a(-[error]->) $x(*) :not([var|a|trait|error=client] $x(integer) integer) :not([var|x] [var|a|trait|error=client])", false; "failed negated predicate clears client")]
#[test_case("operation $a(-[error]->) $x(*) :not([var|a|trait|error=client] $x(integer) integer) :not([var|x] [var|a|trait|error=server])", true; "failed negated predicate preserves server")]
#[test_case("operation $a(-[error]->) $x(*) :not([var|a|trait|error=client] $x(integer) integer) [var|x]", true; "failed negated overwrite loses definite membership")]
#[test_case("operation $a(-[error]->) $x(integer) :not([var|a|trait|error=client] $x(*) integer) :not([var|x] [var|a|trait|error=client])", true; "failed negated predicate overwrites empty binding for client")]
#[test_case("operation $a(-[error]->) $c(:recursive(:is(operation [var|a|trait|error=client], operation)) $x(:not([var|x]))) [var|x]", false; "recursive overlap toggles once per resolution")]
#[test_case("operation $a(-[error]->) $c(:recursive(:is(operation, operation [var|a|trait|error=client])) $x(:not([var|x]))) [var|x]", false; "recursive unconditional discovery subsumes client")]
#[test_case("operation $a(-[error]->) $c(:recursive(:is(operation [var|a|trait|error=client], operation [var|a|trait|error=client])) $x(:not([var|x]))) [var|x]", true; "recursive repeated client misses server")]
#[test_case("operation $a(-[error]->) $x(*) :test(:not([var|a|trait|error=client] $x(integer) integer)) [var|x]", true; "nested negation clears client binding")]
#[test_case("operation $a(-[error]->) $x(*) :test(:not([var|a|trait|error=client] $x(integer) integer)) :not([var|x] [var|a|trait|error=client])", false; "nested clear cannot leave a client witness")]
#[test_case("operation $a(-[error]->) $x(*) :test(:not([var|a|trait|error=client] $x(integer) integer)) :not([var|x] [var|a|trait|error=server])", true; "nested clear keeps server witness")]
#[test_case("operation $a(-[error]->) :test(:not([var|a|trait|error=client] $x(*)) $x(*) integer, [var|x])", false; "test sibling sees both guarded writes")]
#[test_case("operation $a(-[error]->) :is(:not([var|a|trait|error=client] $x(*)) $x(*) integer, [var|x])", false; "ordered union sibling sees both guarded writes")]
#[test_case("operation $a(-[error]->) :is(:not([var|a|trait|error=client] $x(*)) integer, [var|x])", true; "ordered union sibling cannot see a single guarded introduction")]
#[test_case("operation $a(-[error]->) :is([var|a|trait|error=client] $x(*) integer, [var|a|trait|error=server] $x(*) integer, [var|x])", false; "ordered union siblings combine separate guarded introductions")]
#[test_case("operation $a(-[error]->) :is(:not([var|a|trait|error=client] $x(*)), [var|x])", false; "unwrapped union sibling can read guarded introduction")]
#[test_case("operation $a(-[error]->) :is(:is(:not([var|a|trait|error=client] $x(*))), [var|x])", false; "enclosing union sibling can read guarded introduction")]
#[test_case("operation $a(-[error]->) :is(:is(:not([var|a|trait|error=client] $x(*) integer)) [var|x ?= false], [var|unset])", false; "enclosing arm cannot expose nested speculative store")]
#[test_case("operation $a(-[error]->) :is(:is(:not([var|a|trait|error=client] $x(*) integer)) :not([var|x]), [var|unset])", false; "later negation cannot project private capture")]
#[test_case("operation $a(-[error]->) :is(:is(:not([var|a|trait|error=client] $x(*) integer)) :not(${x}), [var|unset])", false; "later negation cannot replay private capture")]
#[test_case("operation $a(-[error]->) :is(:is(:not([var|a|trait|error=client] $x(*) ${x})), [var|unset])", true; "originating negation can replay its own write")]
#[test_case("operation $a(-[error]->) :is(:is(:not([var|a|trait|error=client] $x(*) :test(${x}))), [var|unset])", true; "nested predicate inherits originating probe visibility")]
#[test_case("operation $a(-[error]->) :is(:not([var|a|trait|error=client] $x(*) integer) :not([var|a|trait|error=client] $x(*) ${x}), [var|unset])", true; "rewriting private capture grants replay to the new negation")]
#[test_case("operation $a(-[error]->) :is(:not([var|a|trait|error=client] $x(*) integer) :not([var|a|trait|error=client] $x(*) [var|x]), [var|unset])", true; "rewriting private capture grants projection to the new negation")]
#[test_case("operation $a(-[error]->) :is(:not([var|a|trait|error=client] $x(*) integer) :not([var|a|trait|error=client] $x(*) integer) :not(${x}), [var|unset])", false; "rewritten private capture is hidden after the new negation")]
#[test_case("operation $a(-[error]->) :is(:not([var|a|trait|error=client] $x(*) :not($x(*) integer) ${x}), [var|unset])", true; "nested rewrite preserves the ancestor probe grant")]
#[test_case("operation $a(-[error]->) [@: @{var|a|trait|(keys)|(first)} = @{var|a|trait|(keys)}]", false; "first required captured error key belongs to its projection")]
#[test_case("operation $a(-[error]->) :not([var|a|trait|error=client] [@: @{var|a|trait|(keys)} = @{var|a|trait|(keys)|(first)}] $x(*) [var|x])", true; "first membership inside a guarded capture preserves its witness")]
#[test_case("operation $a(-[error]->) :is(:not([var|a|trait|error=client] $x(integer) integer) [var|a|trait|error=client] $x(*) [var|x], [var|a|trait|error=server])", false; "positive overwrite grants projection under its guard")]
#[test_case("operation $a(-[error]->) :is(:not([var|a|trait|error=client] $x(integer) integer) [var|a|trait|error=client] $x(*) ${x}, [var|a|trait|error=server])", false; "positive overwrite grants replay under its guard")]
#[test_case("operation $a(-[error]->) :is(:not([var|a|trait|error=client] $x(integer) integer) [var|a|trait|error=client] $x(*) :test(${x}), [var|a|trait|error=server])", false; "positive overwrite grants nested replay under its guard")]
#[test_case("operation $a(-[error]->) :is(:not([var|a|trait|error=server] $x(*) integer) :test([var|a|trait|error=client] $x(*), [var|a|trait|error=server]) [var|x], [var|a|trait|error=client])", true; "positive overwrite does not expose a private value outside its guard")]
#[test_case("operation $a(-[error]->) :is(:not([var|a|trait|error=server] $x(${a}) integer) :test([var|a|trait|error=client] $x(*), [var|a|trait|error=server]) [var|x|id|name=Missing], [var|a|trait|error=client])", true; "guarded projection cannot select an older private shape")]
#[test_case("operation $a(-[error]->) :is(:not([var|a|trait|error=server] $x(*) integer) :test([var|a|trait|error=client] $x(*), [var|a|trait|error=server]) :test(${x}), [var|a|trait|error=client])", true; "guarded replay does not expose a private value outside its guard")]
#[test_case("operation $a(-[error]->) :is(:not([var|a|trait|error=server] $x(*) integer) :test([var|a|trait|error=client] $x(*), [var|a|trait|error=server]) :not([var|a|trait|error=server] $x(*) ${x}), [var|a|trait|error=client])", true; "negated overwrite can read its own write outside the positive grant")]
#[test_case("operation $a(-[error]->) $x(:is(*, ${a})) :is(:not([var|a|trait|error=client] $private(*) integer) ${x} $s(*) ${x} $s(*) integer, [var|s|id|name=Missing])", false; "cached private arm leaves the last overwrite for its sibling")]
#[test_case("operation $a(-[error]->) :test(:not([var|a|trait|error=server] $x(*)) $x(*) integer, ${x}) [var|x]", false; "nested sibling replay establishes reversed stores")]
#[test_case("operation $a(-[error]->) :test(:not([var|a|trait|error=client] $x(*)), [var|x])", false; "nested sibling sees excluded client store")]
#[test_case("operation $a(-[error]->) :test(:not([var|a|trait|error=client] $x(*)), [var|x]) [var|x ?= false]", false; "nested sibling leaves speculative introduction private")]
#[test_case("operation $a(-[error]->) :test(:not([var|a|trait|error=client] $x(*)) integer, [var|x])", true; "nested sibling cannot read client store on server")]
#[test_case("operation $a(-[error]->) :test(:not([var|a|trait|error=client] $x(*)) $x(integer) integer, [var|x])", true; "nested sibling empty server assignment misses")]
#[test_case("operation $a(-[error]->) :test(:test(:not([var|a|trait|error=client] $x(*))) $x(*) integer, [var|x])", false; "nested sibling retains write across inner test")]
#[test_case("operation $a(-[error]->) $x(integer) :test(:not([var|a|trait|error=client] $x(*)), [var|x]) :not([var|x] [var|a|trait|error=client])", true; "nested sibling preserves existing client overwrite")]
#[test_case("operation $a(-[error]->) :test(:not([var|a|trait|error=client] $x(*)))", true; "nested negation excludes successful client")]
#[test_case("operation $a(-[error]->) :in(:is([var|a|trait|error=client], $x(*))) :not([var|x] [var|a|trait|error=client])", false; "membership stops before client store")]
#[test_case("operation $a(-[error]->) :in(:is([var|a|trait|error=client], $x(*))) :not([var|x] [var|a|trait|error=server])", true; "membership reaches server store")]
#[test_case("operation $a(-[error]->) :in(:is(${a} [trait|error=client], $x(*))) [var|x]", false; "other vertex cannot stop membership")]
#[test_case("operation $a(-[error]->) :test(:in(:is([var|a|trait|error=client], $x(*)))) :not([var|x] [var|a|trait|error=client])", false; "nested membership stops before client store")]
#[test_case("operation $a(-[error]->) :in(:is([var|a|trait|error=client], ${a}))", true; "server needs a witness at the original vertex")]
#[test_case(":root(operation -[error]-> :is([trait|error=client], [trait|error=server] < operation)) :is(< operation, operation) $x(*) [var|x]", false; "coverage pure root converges before presence")]
#[test_case(":root(operation -[error]-> :is([trait|error=client], [trait|error=server] < operation)) :is(< operation, operation) $x(*) ${x}", false; "coverage pure root converges before replay")]
#[test_case(":root(operation -[error]-> :is([trait|error=client], [trait|error=server] < operation)) operation $x(*) [var|x]", true; "coverage pure root server alone misses client")]
#[test_case("operation $a(-[error]->) :not(:is(${a} [trait|error=client] $x(< operation), [var|a|trait|error=server] $x(*), ${a} [trait|error=client] $x(*)) integer) [var|x ?= false]", true; "established output survives conditional replacement")]
#[test_case("operation $a(-[error]->) :not(:is(${a} [trait|error=client] $x(< operation), [var|a|trait|error=server] $x(*), ${a} [trait|error=client] $x(*)) integer) :not(${x} operation [var|a|trait|error=client]) :not(${x} structure [trait|error=server])", false; "established output keeps replacement guards")]
#[test_case("operation $a(-[error]->) :not(:is(${a} [trait|error=client] $x(< operation), [var|a|trait|error=server] $x(*), ${a} [trait|error=client] $x(integer)) integer) :not(${x} operation)", true; "established output survives guarded empty assignment")]
#[test_case("operation $a(-[error]->) $x(*) :not(:is([var|a|trait|error=client] ${a} structure $x(*), [var|a|trait|error=server] ${a} member $x(*)) integer) :not(${x} operation)", true; "filtered read preserves unmodified server assignment")]
#[test_case("operation $a(-[error]->) :not(:is(${a} [trait|error=client] $x(< operation), [var|a|trait|error=server] $x(*)) integer) [var|x]", false; "shared output establishes capture across inputs")]
#[test_case("operation $a(-[error]->) :not(:is(${a} [trait|error=client] $x(< operation), [var|a|trait|error=server] $x(*)) integer) [var|x ?= false]", true; "shared output disproves absence across inputs")]
#[test_case("operation $a(-[error]->) :not(:is([var|a|trait|error=server] $x(*), ${a} [trait|error=client] $x(< operation)) integer) ${x}", false; "shared output replays after reversed stores")]
#[test_case("operation $a(-[error]->) :not(:is(${a} [trait|error=client] $x(*), [var|a|trait|error=server] $x(*)) integer) [var|x ?= false]", false; "shared output requires same captured shape")]
#[test_case("operation $a(-[error]->) :not(:is(${a} [trait|error=client] $x(< operation), [var|a|trait|error=server] $x(*)) integer) [var|x] :is(*, [var|unset])", false; "shared output survives guarded suffix")]
#[test_case("operation $x(*) :not(:test(:not(-[error]-> [trait|error=client])) $x(integer) :in(:not(-[error]-> [trait|error=server]))) [var|x]", true; "wrapped exclusions stop before overwrite")]
#[test_case("operation $a(-[error]->) :not(:in(:not(-[error]-> [trait|error=client])) [var|a|trait|smithy.api#error=server] $x(*) :test(:not(-[error]-> [trait|error=server]))) [var|x ?= false]", false; "wrapped exclusions preserve speculative store isolation")]
#[test_case("operation $a(-[error]->) :test(:not([var|a|trait|smithy.api#error=client] $x(*)) $x(*) integer, [var|x])", false; "qualified guarded write survives wrapped negation")]
#[test_case("operation :test(:not(-[error]-> [trait|error=client]), operation) $x(:not([var|x])) [var|x]", false; "wrapped alternatives emit once before toggle")]
#[test_case("operation :in(:is(operation, operation) :not(-[error]-> [trait|error=other])) $x(:not([var|x])) [var|x]", false; "wrapped membership keeps duplicate emissions private")]
#[test_case("operation :recursive(:is(operation, operation)) $x(:not([var|x])) [var|x]", false; "filter closure still deduplicates before toggle")]
#[test_case("operation $x(*) :not(:not(-[error]-> [trait|error=client]) $x(integer) :not(-[error]-> [trait|error=server])) [var|x]", true; "exclusion group stops before overwrite")]
#[test_case("operation $x(*) :not(:not(-[error]-> [trait|error=client]) [var|x] $x(integer) :not(-[error]-> [trait|error=server])) [var|x]", true; "exclusion group stops before read")]
#[test_case("operation $a(-[error]->) :not(:is([var|a|trait|error=client] $x(*) integer, [var|a|trait|error=server] $x(*) integer)) [var|x ?= false]", true; "coverage complementary stores disprove absence")]
#[test_case("operation $a(-[error]->) :not(:is([var|a|trait|error=server] $x(*) integer, [var|a|trait|error=client] $x(*) integer)) [var|x]", false; "coverage reversed complementary stores establish name")]
#[test_case("operation $a(-[error]->) :not(:is([var|a|trait|error=client] $x(*) integer, [var|a|trait|error=server] $x(integer) integer)) [var|x ?= false]", true; "coverage empty store establishes name without a value")]
#[test_case("operation $a(-[error]->) :not(:is([var|a|trait|error=client] $x(*) integer, [var|a|trait|error=client] $x(*) integer)) [var|x ?= false]", false; "coverage repeated client store remains speculative")]
#[test_case("operation :not(-[error]-> :is([trait|error=client] $x(*) integer, [trait|error=server] $x(*) integer)) [var|x]", false; "coverage complementary stores without prior names")]
#[test_case("operation $a(-[error]->) :not(:recursive(:is(operation [var|a|trait|error=client], operation)) $x(*) integer) [var|x]", false; "coverage recursive discoveries establish name")]
#[test_case("operation $a(-[error]->) :not(:recursive(:is(operation [var|a|trait|error=client], operation)) $x(*) integer) [var|x] :is(*, [var|unset])", false; "coverage recursive discoveries survive union suffix")]
#[test_case("operation $a(-[error]->) :not(:recursive(operation [var|a|trait|error=client]) $x(*) integer) [var|x ?= false] :is(*, [var|unset])", false; "coverage single recursive discovery stays private")]
#[test_case("operation $a(-[error]->) $x(*) :recursive(:is([var|a|trait|error=client] $x(integer) integer, [var|a|trait|error=server] $x(integer) integer, [var|x]))", true; "producer recursive clears prevent stale discovery")]
#[test_case("operation $a(-[error]->) $x(*) :recursive(:is([var|a|trait|error=client] $x(integer) integer, ${x}))", true; "producer recursive single clear leaves only server")]
#[test_case("operation $a(-[error]->) $x(*) :recursive(:is([var|a|trait|error=client] $x(integer) integer, [var|x], [var|a|trait|error=client]))", false; "producer recursive complementary discoveries cover input")]
#[test_case("operation :root(operation $a(-[error]->) :is([var|a|trait|error=client] ${a}, [var|a|trait|error=server])) :is(< operation, operation)", false; "producer root converges after read only suffix")]
#[test_case("operation :root(operation $a(-[error]->) :is([var|a|trait|error=client] ${a}, [var|a|trait|error=server])) operation", true; "producer root server alone misses client")]
#[test_case("operation :root(operation $a(-[error]->) :is([var|a|trait|error=client] ${a}, [var|a|trait|error=server])) :is(< operation, operation) [var|a ?= false]", false; "producer root convergence keeps bindings private")]
#[test_case("operation $e(-[error]-> [trait|error=client]) :not(${e} $x(*) integer) [var|x ?= false] :is(*, [var|unset])", false; "producer suffix cannot expose speculative store")]
#[test_case("operation $e(-[error]-> [trait|error=client]) :is(:not(${e} $x(*) integer) [var|x ?= false], [var|unset])", false; "producer arm cannot expose speculative store")]
#[test_case("operation $e(-[error]-> [trait|error=client]) :not($x(integer) ${e} $x(*) integer) [var|x ?= false] :is(*, [var|unset])", true; "producer suffix keeps overwrite of established empty binding")]
#[test_case("operation $e(-[error]-> [trait|error=client]) :not($x(*) ${e} $x(integer) integer) [var|x] :is(*, [var|unset])", true; "producer suffix keeps conditional clear of established binding")]
#[test_case("operation $a(-[error]->) $x(*) :is([var|a|trait|error=client] $x(integer) integer, [var|a|trait|error=server] $x(integer) integer, [var|x])", true; "direct union clears both resolutions")]
#[test_case("operation $a(-[error]->) $x(*) :test(:is([var|a|trait|error=client] $x(integer) integer, [var|a|trait|error=server] $x(integer) integer, [var|x]))", true; "wrapped union clears both resolutions")]
#[test_case("operation $a(-[error]->) $x(*) :is([var|a|trait|error=server] $x(integer) integer, [var|a|trait|error=client] $x(integer) integer, ${x})", true; "direct union reversed clears prevent replay")]
#[test_case("operation $a(-[error]->) $x(*) :is([var|a|trait|error=client] $x(integer) integer, [var|x])", true; "direct union server alone cannot guarantee output")]
#[test_case("operation $a(-[error]->) $x(*) :is([var|a|trait|error=client] $x(integer) integer, [var|x], [var|a|trait|error=client] ${a}) :is(< operation, operation)", false; "direct union complementary paths converge in suffix")]
#[test_case("operation $a(-[error]->) $x(*) :is([var|a|trait|error=client] $x(integer) integer, [var|x], [var|a|trait|error=client])", false; "direct union complementary emissions cover operation")]
#[test_case("operation $a(-[error]->) $x(*) :is([var|x], [var|a|trait|error=client] $x(integer) integer)", false; "direct union later clear preserves earlier emission")]
#[test_case("operation $a(-[error]->) $x(*) :is([var|a|trait|error=client] $x(integer) integer, operation) [var|x]", true; "direct union suffix reads guarded overwrite")]
#[test_case("operation :not(:root(operation $e(-[error]-> [trait|error=client]) ${e}) [trait|error=client])", true; "conditional root defeats matching negation")]
#[test_case("operation :not(:root(operation $e(-[error]-> [trait|error=client]) ${e}) [trait|error=server])", false; "conditional root excludes opposite suffix")]
#[test_case("operation :not(:root(operation $e(-[error]-> [trait|error=client]) ${e}) < operation -[error]-> [trait|error=server])", false; "conditional root keeps pin on return")]
#[test_case("operation :not(:root(operation $e(-[error]-> [trait|error=client]) ${e}))", true; "conditional root alone can defeat negation")]
#[test_case("operation :not(:root(operation $e(-[error]-> [trait|error=client]) ${e}) [trait|error=server]) [var|e ?= false]", false; "conditional root keeps stores private")]
#[test_case("operation $a(-[error]->) $x(integer) $y($x(*) :is([var|a|trait|error=client] $x(integer) integer, [var|a|trait|error=server] $x(integer) integer, [var|x])) [var|y]", true; "net zero clears cannot populate capture")]
#[test_case("operation $a(-[error]->) $x(integer) $y($x(*) :is([var|a|trait|error=client] $x(integer) integer, [var|a|trait|error=server] $x(integer) integer, [var|x])) [var|y ?= false] [var|x ?= false]", false; "net zero clears leave both bindings empty")]
#[test_case("operation $a(-[error]->) $x(integer) $y($x(*) :is([var|a|trait|error=server] $x(integer) integer, [var|a|trait|error=client] $x(integer) integer, ${x})) :not(${y})", false; "net zero clears reverse replay is empty")]
#[test_case("operation $a(-[error]->) $x(integer) $y($x(*) :is([var|a|trait|error=client] $x(integer) integer, [var|x])) :not([var|y] [var|a|trait|error=server])", true; "net zero control single clear retains server")]
#[test_case("operation $a(-[error]->) $x(integer) $y($x(*) :is([var|a|trait|error=client] $x(integer) integer, [var|a|trait|error=server] $x(integer) integer, operation)) [var|y] [var|x ?= false]", false; "net zero clears retain independent output")]
#[test_case("operation $a(-[error]->) :not($x(*) :is([var|a|trait|error=client] $x(integer) integer, [var|a|trait|error=server] $x(integer) integer, [var|x]))", false; "guarded clears defeat stale ordinary witness")]
#[test_case("operation $a(-[error]->) :not($x(*) :is([var|a|trait|error=server] $x(integer) integer, [var|a|trait|error=client] $x(integer) integer, ${x})) [var|x ?= false]", false; "guarded clears persist after reversed replay")]
#[test_case("operation $a(-[error]->) :not($x(*) :is([var|a|trait|error=client] $x(integer) integer, [var|x]))", true; "guarded clear leaves server witness")]
#[test_case("operation $a(-[error]->) :not($x(*) :is([var|a|trait|error=server] $x(integer) integer, [var|x]))", true; "guarded clear leaves client witness")]
#[test_case("operation $a(-[error]->) :not($x(*) [var|a|trait|error=client] $x(integer) integer) [var|x]", true; "failed negation clears newly created binding for client")]
#[test_case("operation $a(-[error]->) :not($x(*) [var|a|trait|error=client] $x(integer) integer) :not([var|x] [var|a|trait|error=client])", false; "new binding loses client witness")]
#[test_case("operation $a(-[error]->) :not($x(*) [var|a|trait|error=client] $x(integer) integer) :not([var|x] [var|a|trait|error=server])", true; "new binding retains server witness")]
#[test_case("operation $a(-[error]->) :not($x(integer) [var|a|trait|error=server] $x(*) integer) [var|x ?= false]", true; "failed negation fills newly created empty binding for server")]
#[test_case("operation $a(-[error]->) :not($x(*) [var|a|trait|error=other] $x(integer) integer) [var|x]", false; "impossible overwrite keeps new binding")]
#[test_case("operation $a(-[error]->) :not($x(*) $y(*) [var|a|trait|error=client] $x(integer) integer) [var|y]", false; "conditional clear preserves sibling binding")]
fn conditional_endpoint(selector: &str, rejected: bool) {
    check_incomplete_relationship(selector, MISSING_ERROR, None, rejected);
}

#[test_case("service $e(:topdown(:test(service -[error]-> [trait|error=client])) operation) :not(${e} -[error]-> [trait|error=server])", false; "child inherits client qualifier")]
#[test_case("service $e(:topdown(:test(service -[error]-> [trait|error=client])) operation) :not(${e} -[error]-> [trait|error=client])", true; "child can use inherited client")]
#[test_case("service $e(:topdown(:test(-[error]-> [trait|error=client], operation)) operation) :not(${e} -[error]-> [trait|error=server])", true; "child can qualify independently for server")]
#[test_case("service $e(:topdown(service, :test(operation -[error]-> [trait|error=server])) operation) :not(${e} -[error]-> [trait|error=server])", false; "child exclusion removes server from inherited qualification")]
fn conditional_topdown(selector: &str, rejected: bool) {
    check_missing_references(
        selector,
        "@mark service S { operations: [Run], errors: [Missing] }\noperation Run { errors: [Missing] }",
        2,
        None,
        rejected,
    );
}

#[test_case(":not(${e})", true; "possible member defeats negation")]
#[test_case(":topdown(*, ${e})", true; "possible member disqualifies topdown")]
#[test_case(":topdown($s(*), -[error]-> [trait|error=client])", true; "possible error disqualifies streaming topdown")]
#[test_case(":topdown(*, ${e} [trait|error=server])", false; "incompatible member cannot disqualify topdown")]
#[test_case("[var|e ?= false]", true; "possible member prevents absence")]
#[test_case("[var|e]", true; "possible member cannot prove presence")]
#[test_case(":test(${e})", true; "possible member cannot prove existence")]
#[test_case(":not(:test(${e}))", true; "possible member reaches nested test")]
#[test_case(":not([var|e|trait|error=server])", false; "projected client cannot be server")]
#[test_case(":not(${e} $x(*) integer) [var|x ?= false]", false; "possible member cannot write to caller")]
#[test_case(":not(${e} [trait|error=server])", false; "possible client cannot be server")]
#[test_case(":not(${e} [trait|error=client])", true; "possible client remains readable")]
#[test_case("$e(integer) [var|e ?= false]", false; "overwrite clears possible membership")]
#[test_case("$f(${e}) :not(${f})", true; "copy retains possible membership")]
fn conditional_capture(assertion: &str, rejected: bool) {
    check_incomplete_relationship(
        &format!("operation $e(-[error]-> [trait|error=client]) {assertion}"),
        MISSING_ERROR,
        None,
        rejected,
    );
}

#[test_case("enum [trait|enum ?= true]", false; "enum probe guarantees synthetic presence")]
#[test_case("enum [trait|smithy.api#enum]", false; "enum probe supports qualified alias")]
#[test_case("enum [trait|smithy.synthetic#enum]", false; "enum probe supports synthetic lookup")]
#[test_case("enum [trait|(keys)=smithy.synthetic#enum]", false; "enum probe guarantees synthetic key")]
#[test_case("enum [trait|(keys)=smithy.api#enum]", true; "enum probe does not add an alias key")]
#[test_case("enum [trait|(length) >= 1]", false; "enum probe guarantees minimum trait count")]
#[test_case("enum [trait|(length) = 1]", true; "enum probe permits additional traits")]
#[test_case("enum [trait|(values) ?= true]", false; "enum probe supplies a projected value")]
#[test_case("enum :not([trait|enum])", true; "enum probe cannot lack synthetic trait")]
#[test_case("enum [trait|enum|(length) >= 1]", false; "enum probe has at least one entry")]
#[test_case("enum [trait|enum|(values) ?= true]", false; "enum entry is present")]
#[test_case("enum [trait|enum|(values)|name ?= true]", false; "enum entry requires a name")]
#[test_case("enum [trait|enum|(values)|value ?= true]", false; "enum entry requires a wire value")]
#[test_case("enum [trait|enum|(values)|value != '']", false; "enum entry wire value cannot be empty")]
#[test_case("enum [trait|enum|(values)|value ^= '']", false; "enum wire value starts with empty text")]
#[test_case("enum [trait|enum|(values)|value $= '']", false; "enum wire value ends with empty text")]
#[test_case("enum [trait|enum|(values)|value *= '']", false; "enum wire value contains empty text")]
#[test_case("enum [trait|enum|(values)|value *= 'wire']", true; "enum wire value may lack a nonempty fragment")]
#[test_case("enum [trait|enum|(values)|name|x ?= false]", false; "enum name has no child field")]
#[test_case("enum [trait|enum|(values)|value = '']", true; "enum entry cannot match empty wire value")]
#[test_case("enum [trait|enum|(values)|documentation ?= false]", true; "enum entry may have documentation")]
#[test_case("enum [trait|enum|(values)|deprecated ?= false]", true; "enum entry may be deprecated")]
#[test_case("enum [trait|enum|(values)|tags|(values) ?= false]", true; "enum entry may have tag values")]
#[test_case("enum [trait|enum|(values)|documentation|x ?= false]", false; "optional documentation cannot have a child field")]
#[test_case("enum :not([trait|enum|(values)|value ?= false])", false; "enum entry wire value cannot be absent")]
#[test_case("enum [trait|enum|(values)|(length) >= 2]", false; "enum entry requires two fields")]
#[test_case("enum [trait|enum|(values)|(length) = 2]", true; "enum entry may have extra fields")]
#[test_case("enum [trait|enum|(values)|(keys)=name][trait|enum|(values)|(keys)=value]", false; "enum entry projects both keys")]
#[test_case("enum [trait|enum|(values)|(values) ?= true]", false; "enum entry projects field values")]
#[test_case("enum [trait|smithy.api#enum|(values)|name|(length) >= 1]", false; "enum entry name is nonempty")]
#[test_case("enum [trait|smithy.synthetic#enum|(values)|value|(length) >= 1]", false; "enum entry wire value is nonempty")]
#[test_case("enum [trait|enum|(values)|value|(length) = 1]", true; "enum entry wire length is unknown")]
#[test_case("enum :not([trait|enum|(values)|name|(length) = 0])", false; "enum entry name cannot have zero length")]
#[test_case("enum [trait|enum|(values)|value|(length)|(length) >= 1]", false; "enum entry wire length has a digit")]
#[test_case("enum [trait|(values)|(values)|name ?= true]", false; "enum entry survives trait value projection")]
#[test_case("enum [trait|enum|(values)|(values)=X]", true; "enum entry projection invents no field text")]
#[test_case("enum [trait|enum|(values)|name=X]", true; "enum entry name is unknown")]
#[test_case("enum :not([trait|enum|(values)|value=wire])", true; "enum entry cannot exclude a wire value")]
#[test_case("enum [trait|enum|(values)|documentation ?= true]", true; "enum entry documentation is optional")]
#[test_case("enum :not([trait|enum|(values)|tags])", true; "enum entry cannot exclude tags")]
#[test_case("string :not(enum) [trait|enum|(values)|name]", true; "plain string has no required enum entry")]
#[test_case("enum [trait|enum|(values)|value=X]", true; "enum probe invents no wire value")]
#[test_case("enum :not([trait|enum|(values)|name=X])", true; "enum probe cannot exclude a member name")]
#[test_case("enum [trait|enum = ''][trait|enum|(values) = '']", false; "enum list and entry compare as empty text")]
#[test_case("enum [trait|enum != '']", true; "enum list is not unequal to empty text")]
#[test_case("enum [trait|enum|(values) != '']", true; "enum entry is not unequal to empty text")]
#[test_case("enum [trait|error]", true; "enum probe supplies no error marker")]
#[test_case("string :not(enum) [trait|enum ?= true]", true; "plain string probe has no guaranteed enum trait")]
#[test_case("string :not(enum) [trait|(length) >= 1]", true; "plain string probe permits zero traits")]
#[test_case("string :not(enum)", false; "plain string probe remains available")]
#[test_case("enum :is([trait|error ?= false], [trait|(keys)=smithy.api#error][trait|(keys)=smithy.synthetic#enum])", false; "enum probe projects both guaranteed keys when error is present")]
#[test_case("enum :is([trait|error ?= false], [trait|(length) >= 2])", false; "enum probe counts independent error and enum entries")]
#[test_case("enum :is([trait|error ?= false], [trait|(values)=client,server])", false; "enum probe projects the chosen error value")]
#[test_case("enum :is([trait|error ?= false], [trait|(length) >= 3])", true; "enum probe does not count synthetic aliases twice")]
#[test_case("enum :is([@trait: @{error} ?= false && @{smithy.api#enum} ?= true], :test([@: @{trait|smithy.synthetic#enum} ?= true && @{trait|smithy.api#error} = client,server]))", false; "scoped enum aliases cover every optional error choice")]
#[test_case("enum :is([@trait: @{enum} ?= true && @{error} ?= false], :in([@trait: client = @{smithy.api#error} && @{smithy.synthetic#enum} ?= true]))", true; "scoped enum aliases with error only on the right still leave server uncovered")]
#[test_case("enum :not([@trait: @{smithy.api#enum} ?= true && client = @{error}] :in([@: server = @{trait|smithy.api#error} && @{trait|smithy.synthetic#enum} ?= true]))", false; "scoped enum presence cannot reconcile conflicting error aliases")]
#[test_case("enum :is([@trait: @{error} ?= false], [@trait: @{(length)} >= 2 && @{(keys)} = smithy.synthetic#enum && @{enum|(values)|name} ?= true])", false; "scoped enum projections survive addition of an optional error")]
#[test_case("enum :is([@trait: @{error} ?= false], [@trait: @{(length)} >= 3 && @{enum} ?= true && @{smithy.api#enum} ?= true && @{smithy.synthetic#enum} ?= true])", true; "scoped enum aliases contribute just one trait")]
#[test_case("enum [trait|enum|(values)|name|(length)|(first) >= 1]", false; "first enum name length stays positive")]
#[test_case("enum [trait|smithy.api#enum|(values)|name|(first) ?= true]", false; "first qualified enum name exists")]
#[test_case("enum [trait|smithy.synthetic#enum|(values)|value|(first) != '']", false; "first synthetic enum wire is nonempty")]
#[test_case("enum :not([trait|enum|(values)|(first)|deprecated=false])", false; "first enum entry cannot have false deprecation")]
#[test_case("enum [trait|enum|(values)|(first)|documentation|x ?= false]", false; "first enum entry documentation is scalar")]
#[test_case("enum :not([trait|enum|(values)|tags|(values)])", true; "enum entry tags may contain text")]
#[test_case("enum :not([trait|enum|(values)|(first)|deprecated|(length)])", false; "enum entry deprecation is not a string")]
#[test_case("enum :not([trait|enum|(values)|(values)|(values)|(first)=marker])", true; "enum field values may project tags")]
#[test_case("enum :not([trait|enum|(values)|(values)|(first)|(values)=marker])", true; "first enum field may be tags")]
#[test_case("enum [@trait: @{enum} = '' && @{enum|(values)} = '']", false; "scoped enum containers use empty text")]
#[test_case("enum [@trait: @{enum} != '']", true; "scoped enum list cannot differ from empty text")]
#[test_case("enum :not([@trait: @{enum|(values)} != ''])", false; "scoped enum entry cannot differ from empty text")]
#[test_case("enum [@trait: @{enum|(values)|name} {=} @{smithy.synthetic#enum|(values)|name}]", false; "scoped enum aliases have the same projected name set")]
#[test_case("enum :not([@: @{trait|smithy.synthetic#enum|(values)|name} {<<} @{trait|smithy.api#enum|(values)|name}])", false; "root scoped enum aliases cannot be proper subsets")]
#[test_case("enum :not([@trait: false = @{enum|(values)|deprecated}])", false; "optional deprecated on the right cannot equal false")]
#[test_case("enum :not([@trait: true != @{enum|(values)|deprecated}])", false; "optional deprecated on the right cannot differ from true")]
#[test_case("enum :not([@trait: true = @{enum|(values)|deprecated}])", true; "optional deprecated on the right might equal true")]
#[test_case("enum [@trait: true = @{enum|(values)|deprecated}]", true; "optional deprecated on the right need not be present")]
#[test_case("enum :not([@trait: @{enum|(values)|deprecated|(length)} ?= true])", false; "optional deprecated has no string length")]
#[test_case("enum :not([@trait: @{enum|(values)|unknown} ?= true])", false; "unknown enum entry field is absent")]
#[test_case("enum :not([@trait: @{enum|(values)|tags|(length)} = 0])", false; "optional enum tags cannot be empty")]
#[test_case("enum :not([@trait: @{enum|(values)|(values)|(values)} ?= true])", true; "generic enum entry values may project tag items")]
#[test_case("enum [@trait: @{enum|(values)|(values)|(values)} ?= true]", true; "generic enum entry values need not project tag items")]
#[test_case("enum [@trait: @{enum|(values)|documentation|(first)} = '']", true; "first optional enum documentation need not exist")]
#[test_case("enum [@trait: @{enum|(values)|name|(first)|(length)} >= 1]", false; "first required enum name retains its length bound")]
#[test_case("enum :not([@trait: @{enum|(values)|(keys)} = bogus])", false; "enum entry cannot project an unknown key")]
#[test_case("enum :not([@trait: bogus = @{enum|(values)|(keys)|(first)}])", false; "first enum entry key cannot be unknown")]
#[test_case("enum :not([@trait: @{enum|(values)|(keys)|(length)} < 4])", false; "all enum entry keys have at least four characters")]
#[test_case("enum [@trait: @{enum|(values)|(keys)|(first)|(length)} >= 4]", false; "first enum entry key has at least four characters")]
#[test_case("enum :not([@trait: @{enum|(values)|(keys)} = documentation])", true; "documentation is a possible enum entry key")]
#[test_case("enum :not([@trait: @{enum|(values)|(keys)} = deprecated])", true; "deprecated is a possible enum entry key")]
#[test_case("enum :not([@trait: @{enum|(values)|(keys)} = TAGS i])", true; "tags is a possible folded enum entry key")]
#[test_case("enum :not([@trait: @{enum|(values)|(keys)|(first)} = name])", true; "required name can be the first enum entry key")]
#[test_case("enum :not([@trait: 'doc' ^= @{enum|(values)|(keys)|(first)}])", false; "a complete enum entry key cannot fit in a short prefix")]
#[test_case("enum :not([@trait: @{enum|(values)|(keys)} ^= dep])", true; "a prefix can match the optional deprecated key")]
#[test_case("enum :not([@trait: @{enum|(values)|name} {<} @{smithy.synthetic#enum|(values)}])", false; "enum names cannot be a subset of empty container text")]
#[test_case("enum :not([@trait: @{smithy.synthetic#enum|(values)} {<} @{enum|(values)|name}])", false; "empty container text cannot be a subset of enum names")]
#[test_case("enum :not([@trait: @{enum|(values)|name} {<} @{enum|(values)|value}])", true; "enum names and wire values may overlap")]
#[test_case("enum :not([@trait: @{enum|(values)|(keys)|(first)|(length)} = 6])", false; "first enum key cannot have length six")]
#[test_case("enum :not([@trait: 6 = @{enum|(values)|(keys)|(length)}])", false; "projected enum key lengths exclude six on the right")]
#[test_case("enum :not([@trait: @{enum|(values)|(keys)|(length)} {<} @{enum|(values)|(keys)|(length)|(length)}])", false; "enum key lengths cannot be a subset of their digit counts")]
#[test_case("enum [@trait: @{enum|(values)|(keys)|(first)|(length)} = 4, 5, 10, 13]", false; "exact enum key lengths cover the first key")]
#[test_case("enum :not([@trait: @{enum|(values)|(keys)|(first)|(length)|(length)} = 3])", false; "enum key length cannot have three digits")]
#[test_case("enum [@trait: @{enum|(values)|(keys)|(length)|(length)|(first)} = 1, 2]", false; "enum key lengths have one or two digits")]
#[test_case("enum [@trait: @{enum|(values)|(keys)|(first)|(length)|(length)|(length)} = 1]", false; "enum key digit counts have one digit")]
#[test_case("enum [@trait: @{enum|(values)|(keys)|(first)|(length)} <= 13]", false; "first enum key length has an upper bound")]
#[test_case("enum [@trait: @{enum|(values)|(keys)|(first)} = name, value, documentation, deprecated, tags]", false; "all enum key alternatives cover the first key")]
#[test_case("enum [@trait: @{enum|(values)|(keys)|(first)} = NAME, VALUE, DOCUMENTATION, DEPRECATED, TAGS i]", false; "folded enum key alternatives cover the first key")]
#[test_case("enum [@trait: @{enum|(values)|(keys)|(first)} = NAME, VALUE, DOCUMENTATION, DEPRECATED, TAGS]", true; "unfolded enum key alternatives do not match the first key")]
#[test_case("enum [@trait: @{enum|(values)|(keys)|(first)} = name, value, documentation, deprecated]", true; "an incomplete list does not cover the first enum key")]
#[test_case("enum [@trait: @{enum|(values)|(keys)|(first)} = name, value, documentation, deprecated, @{enum|(values)|tags|(values)}]", true; "an optional right operand cannot complete first key coverage")]
#[test_case("enum [@trait: @{enum|(values)|(keys)|(first)} ^= n, v, d, t]", false; "prefix alternatives cover every first enum key")]
#[test_case("enum [@trait: @{enum|(values)|(keys)|(first)} $= E, N, D, S i]", false; "folded suffix alternatives cover every first enum key")]
#[test_case("enum [@trait: @{enum|(values)|(keys)|(first)} *= nam, val, doc, dep, tag]", false; "substring alternatives cover every first enum key")]
#[test_case("enum [@trait: 'namevaluedocumentationdeprecatedtags' *= @{enum|(values)|(keys)|(first)}]", false; "substring covers every possible right hand key")]
#[test_case("enum [@trait: 'namevaluedocumentationdeprecated' *= @{enum|(values)|(keys)|(first)}]", true; "substring misses a possible right hand key")]
#[test_case("enum [@trait: @{enum|(values)|(keys)|(first)} ^= n, v, d, @{enum|(values)|tags|(values)}]", true; "optional right hand prefix cannot complete key coverage")]
#[test_case("enum [@trait: '' != @{enum|(values)|(keys)|(first)}]", false; "empty text differs from every possible right hand key")]
#[test_case("enum [@trait: @{enum|(values)|(length)|(first)} >= 2 && @{enum|(values)|(length)|(first)} <= 5]", false; "entry length is bounded on both sides")]
#[test_case("enum [@trait: 1 < @{enum|(values)|(length)|(first)} && 6 > @{enum|(values)|(length)|(first)}]", false; "right hand entry length is bounded")]
#[test_case("enum :not([@trait: 6 = @{enum|(values)|(length)}])", false; "optional fields cannot make an entry six keys long")]
#[test_case("enum [@trait: @{enum|(values)|(length)|(first)} = 2, 3, 4, 5]", false; "entry length equality alternatives are exhaustive")]
#[test_case("enum [@trait: @{enum|(values)|(length)|(length)|(first)} = 1]", false; "entry length has exactly one digit")]
#[test_case("enum [@trait: @{enum|(values)|(length)|(length)|(length)} = 1]", false; "repeated entry lengths remain exact")]
#[test_case("enum :not([@trait: @{enum|(values)|(length)} {<} @{enum|(values)|(length)|(length)}])", false; "entry lengths cannot be a subset of their digit counts")]
#[test_case("enum :not([@trait: @{enum|(values)|(length)|(length)} {<} @{enum|(values)|(length)}])", false; "digit counts cannot be a subset of entry lengths")]
#[test_case("enum [@trait: @{enum|(values)|(length)|(length)} {=} @{enum|(values)|(keys)|(length)|(length)|(length)}]", false; "entry length digits and repeated key lengths are the same set")]
#[test_case("enum [@trait: @{enum|(values)|(values)|(first)} ^= '']", false; "first enum field always matches the empty prefix")]
#[test_case("enum [@trait: @{enum|(values)|(values)|(first)} $= '']", false; "first enum field always matches the empty suffix")]
#[test_case("enum [@trait: @{enum|(values)|(values)|(first)} *= '']", false; "first enum field always matches the empty substring")]
#[test_case("enum [trait|enum|(values)|(values)|(first) != a,b]", false; "first enum field differs from at least one distinct alternative")]
#[test_case("enum [@trait: @{enum|(values)|(keys)} != @{enum|(values)|(values)|(first)}]", false; "one required enum key differs from the first field")]
#[test_case("enum [@trait: @{enum|(values)|(values)|(first)} != a,A i]", true; "folded duplicate alternatives do not prove inequality")]
#[test_case("enum [@trait: @{enum|(values)|documentation|(first)} *= '']", true; "optional first documentation cannot prove an empty substring match")]
#[test_case("enum [trait|enum|(values)|documentation|(first) != a,b]", true; "optional first documentation cannot prove inequality")]
#[test_case("enum [@trait: @{enum|(values)|(keys)} != @{enum|(values)|documentation|(first)}]", true; "optional right documentation cannot witness inequality")]
#[test_case("enum [@trait: @{(values)|(first)} *= '']", true; "possibly null first trait value cannot prove an empty substring match")]
#[test_case("enum [@trait: @{(values)|(first)} != a, b]", true; "possibly null first trait value cannot prove inequality")]
#[test_case("enum [@trait: @{enum|(values)|(length)} >= @{enum|(values)|(length)}]", false; "projected entry length is greater than or equal to itself")]
#[test_case("enum [@trait: @{enum|(values)|(length)} <= @{smithy.synthetic#enum|(values)|(length)}]", false; "aliased projected entry length is less than or equal to itself")]
#[test_case("enum [@trait: @{enum|(values)|value} ^= @{enum|(values)|value}]", false; "projected enum wire is its own prefix")]
#[test_case("enum [@trait: @{enum|(values)|value} $= @{enum|(values)|value} i]", false; "folded projected enum wire is its own suffix")]
#[test_case("enum [@trait: @{enum|(values)|value} *= @{enum|(values)|value}]", false; "projected enum wire contains itself")]
#[test_case("enum :not([@trait: @{enum|(values)|name} >= @{enum|(values)|name}])", false; "projected enum name cannot prove numeric reflexivity")]
#[test_case("enum [@trait: @{enum|(values)|tags|(values)} *= @{enum|(values)|tags|(values)}]", true; "optional enum tags cannot prove substring reflexivity")]
#[test_case("enum :not([@trait: '' ^= @{enum|(values)|value}])", false; "empty text has no nonempty wire prefix")]
#[test_case("enum :not([@trait: '' $= @{enum|(values)|value}])", false; "empty text has no nonempty wire suffix")]
#[test_case("enum :not([@trait: '' *= @{enum|(values)|value}])", false; "empty text has no nonempty wire substring")]
#[test_case("enum [@trait: @{(values)|(values)|name|(first)} ?= true]", false; "first projected enum name is guaranteed after filtering nulls")]
#[test_case("enum :not([@trait: @{(values)|(values)|name|(first)} ?= false])", false; "cannot prove absence of the first filtered enum name")]
#[test_case("enum :not([@trait: @{(values)|(values)|name|(first)} ?= true])", true; "negation rejects guaranteed first enum name")]
#[test_case("enum [@trait: @{(values)|(values)|(first)} ?= true]", true; "unfiltered optional values can introduce a leading null")]
#[test_case("enum [@trait: @{(values)|(values)|unknown|(first)} ?= true]", true; "filtering nulls alone does not guarantee a field")]
fn missing_map_key_probe(filter: &str, rejected: bool) {
    check_incomplete_relationship(
        &format!("map:test(> [id|member=key] > {filter})"),
        "@mark map S { key: Missing, value: String }",
        None,
        rejected,
    );
}

#[test]
fn folded_kelvin_sign_can_match_the_missing_owner() {
    let text = marked_selector_source(
        "enum:not(-[mixin]-> -[member]-> [id='example#\u{212A}nown$K' i])",
        "@mark enum S with [Known] { Y }",
    );
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    assert!(
        matches!(&report.diagnostics[..], [missing, target]
            if matches!(&missing.kind, DiagnosticKind::UnknownTarget(id) if id == "example#Known")
                && matches!(&target.kind, DiagnosticKind::InvalidTraitTarget { target, .. }
                    if target == "example#S")),
        "{report:?}"
    );
}

#[test_case(":is(operation, string)", false; "union excludes structure")]
#[test_case("string", false; "string excludes structure")]
#[test_case("string :is(*)", false; "identity union preserves string prefix")]
#[test_case(":test(:is(*) string)", false; "test checks string after identity union")]
#[test_case(":not(:is(*) structure)", false; "negation checks structure after identity union")]
#[test_case(":in(:is(*) string)", false; "membership checks string after identity union")]
#[test_case(":test(-[member]-> structure)", false; "member traversal cannot end on structure")]
#[test_case(":test(-[unknown]->)", false; "unknown traversal has no existential output")]
#[test_case(":test(-[input]->)", false; "input requires operation start even for existence")]
#[test_case(":in(-[input]->)", false; "input cannot return to a structure start")]
#[test_case("string -[input]->", false; "string cannot declare input")]
#[test_case("string <-[input]- -[output]->", false; "reverse input requires a structure start")]
#[test_case("operation -[input]-> -[input]->", false; "second input cannot restart at operation")]
#[test_case("operation -[input]-> <-[output]- -[input]->", true; "compatible chained io endpoints")]
#[test_case(":test(-[member, input]-> structure)", false; "mixed labels cannot combine unrelated endpoints")]
#[test_case(":test(-[member, input]-> member)", true; "compatible member survives mixed labels")]
#[test_case(":test(-[unknown, member]-> member)", true; "known alternative rescues unknown edge")]
#[test_case(":test(-[member]-> > string)", true; "member target can be string")]
#[test_case(":test(-[member]-> -[input]->)", false; "member cannot declare operation input")]
#[test_case(":test(-[member]-> <-[member]- union)", false; "member cannot return through a different owner")]
#[test_case(":test(-[member]-> <-[member]- structure)", true; "member returns to original container kind")]
#[test_case(":test(<-[input]- operation)", true; "reverse input can find operation")]
#[test_case(":test(<-[member]-)", false; "reverse member requires member start")]
#[test_case(":test(-[member]-> :test(-[input]->))", false; "nested test starts at reached member")]
#[test_case(":test(:is(-[unknown]->, -[member]->) structure)", false; "union suffix tests only reached kinds")]
#[test_case(":in(:is(-[member]->, <-[input]-) -[input]->)", true; "union can return through operation")]
#[test_case(":in(:root(operation) -[input]->)", true; "root resets membership to operation")]
#[test_case(":test(-[unknown]-> :root(operation))", false; "empty prefix cannot invoke root")]
#[test_case(":test(:root(string) -[input]->)", false; "root output must satisfy next edge source")]
#[test_case(":test(:is(-[unknown]->, :root(operation)) -[input]->)", true; "root alternative supplies compatible source")]
#[test_case(":test(:recursive(-[member]->) structure)", false; "recursive member steps cannot return structure")]
#[test_case(&format!(":test({}-[input]->)", ":is(*, -[member]->, <-[member]-) ".repeat(48)), false; "branching paths stay within member and owner kinds")]
#[test_case(":in(:recursive(:is(-[member]->, <-[member]-)))", true; "recursive alternatives return through owner")]
#[test_case(":not(:test(-[unknown]->))", true; "negation admits impossible test")]
#[test_case(":not(:not(-[unknown]->))", false; "double negation preserves impossible traversal")]
#[test_case(":in(-[member, operation]->)", false; "membership cannot return structure via member or operation")]
#[test_case(":in(:is(-[member, operation]->, string))", false; "membership needs a compatible union output")]
#[test_case(":in(:is(:is(-[member]->, operation), string))", false; "nested membership rejects incompatible outputs")]
#[test_case(":in(:is(-[member]->, *))", true; "membership retains identity alternative")]
#[test_case(":in(-[member]-> <-[member]-)", true; "membership can return through member owner")]
#[test_case(":in(:is(string, <-[input]- -[input]->))", true; "membership can return through operation")]
#[test_case(":in(structure > member)", false; "membership checks final kind after traversal")]
#[test_case(":in(string > structure)", false; "membership still requires compatible starting kind")]
#[test_case(":in(:root(operation))", false; "membership rejects incompatible root output")]
#[test_case(":not(:root(structure))", false; "root includes the starting structure")]
#[test_case(":not(:in(:root(structure)))", false; "root guarantees structure membership")]
#[test_case(":not(:in(:root(:is(string, aggregateType)) structure))", false; "root union guarantees compatible suffix")]
#[test_case(":not(:in(:root(structure[trait|documentation])))", true; "conditional root may miss the starting structure")]
#[test_case(":not(:root(structure) string)", true; "root guarantee does not survive incompatible filter")]
#[test_case(":not(:in(:root(operation) -[input]->))", true; "possible root traversal does not guarantee identity")]
#[test_case(":not(-[member]->)", true; "structure may be empty")]
#[test_case(":not(:in(-[member]->))", true; "negation keeps impossible membership")]
#[test_case(":test(-[member, operation]->)", true; "existence can end on a member")]
#[test_case(":test(:is(-[member, operation]->, string))", true; "existence keeps nonlocal union result")]
#[test_case(":test(<-[input, output]-)", true; "existence can end on an operation")]
#[test_case(":test(:is(:each(*, string), :test(> member)) string)", false; "nested local predicate union preserves input")]
#[test_case(":not(:is(operation, *) :is(structure, service) aggregateType)", false; "chained local unions keep definite predicate match")]
#[test_case(":test(:is(*, [trait|documentation]) structure)", true; "local union permits compatible suffix")]
#[test_case(":not(:is([trait|documentation], string) structure)", true; "unknown local arm cannot guarantee match")]
#[test_case(":test(:is(*, >) member)", true; "traversing arm can change predicate suffix kind")]
#[test_case(":test(:is(:is(*, :root(string)), blob) string)", true; "nested root arm need not preserve input")]
#[test_case("string :is(:is(*, structure), :test(*))", false; "nested filters preserve string prefix")]
#[test_case("string :is(*) :is(*, [trait|documentation])", false; "chained unions preserve string prefix")]
#[test_case("structure :is(:is(string, *))", true; "nested identity keeps compatible prefix")]
#[test_case("operation :is(*, -[input]-> structure)", true; "mixed union traversal can reach structure")]
#[test_case("operation :is(:is(*, -[input]->), string)", true; "nested traversal can leave original kind")]
#[test_case("operation :is(*, -[input]-> string)", false; "incompatible traversal does not rescue identity arm")]
#[test_case("operation :is(*, :test(-[input]-> structure))", false; "predicate traversal retains operation input")]
#[test_case("structure -[member]->", false; "member edge cannot output structure")]
#[test_case("structure -[member, member]->", false; "repeated member label still requires member")]
#[test_case("structure -[member, operation]->", false; "member and operation cannot emit structure")]
#[test_case("structure -[member, unknown]->", false; "unknown label cannot broaden member destinations")]
#[test_case("service -[operation, resource]->", false; "entity relationships exclude structure")]
#[test_case("resource -[identifier, read, collectionOperation, instanceOperation, bound]->", false; "resource bindings and identifiers exclude structure")]
#[test_case("operation -[unknown, output]->", true; "unknown label cannot hide output structure")]
#[test_case("operation -[operation, error]->", true; "mixed error label permits structure")]
#[test_case("resource -[identifier, property]->", true; "property permits structure data target")]
#[test_case("structure -[member, mixin]->", true; "mixed mixin label keeps structure kind")]
#[test_case("string -[member, trait]->", true; "trait link may reach structure definition")]
#[test_case("operation :is(*, -[member]->)", false; "member edge does not rescue incompatible union prefix")]
#[test_case("operation -[member, input]->", true; "mixed labels can output structure")]
#[test_case("member <-[member]-", true; "reverse member traversal can reach a container")]
#[test_case("structure <-[input, output]-", false; "reverse io returns operations not structures")]
#[test_case("structure <-[input, unknown]-", false; "unknown reverse label cannot add structure")]
#[test_case("structure <-[error, operation, resource]-", false; "reverse service edges exclude structure")]
#[test_case("member <-[input, member]-", true; "reverse member alternative permits structure")]
#[test_case("structure <-[input, mixin]-", true; "reverse mixin alternative preserves structure")]
#[test_case("structure <-[input, trait]-", true; "reverse trait alternative permits structure")]
#[test_case("structure <-[input]- -[output]->", true; "forward output can follow reverse input")]
#[test_case("string :is(:root(structure), *)", true; "root arm can reset incompatible prefix")]
#[test_case("operation :is(-[input]->, *) string", false; "suffix still filters mixed union outputs")]
#[test_case(":not(aggregateType)", false; "negated category excludes structure")]
#[test_case(":test(string, member > string)", false; "predicate excludes incompatible starts")]
#[test_case("operation -[input]-> structure", true; "traversal constrains output not starting kind")]
#[test_case("structure:test(> member)", true; "predicate traversal can reach another kind")]
#[test_case("structure[trait|example#custom]", true; "self dependent trait remains possible without recursive evaluation")]
#[test_case("structure:not([trait|documentation])", true; "negated unknown attribute remains possible")]
fn optional_trait_target_kinds(rule: &str, rejected: bool) {
    let body = format!("@trait(selector: \"{rule}\") structure custom {{}}\n{OPEN_INPUT}");
    check_incomplete_relationship(
        "operation:not(-[input]-> [trait|example#custom])",
        &body,
        None,
        rejected,
    );
}

#[test_case("error", MISSING_ERROR, ":not([@: 1 > @{trait|(length)}])", false; "count on the right cannot fall below one")]
#[test_case("error", MISSING_ERROR, ":not([@: 0 = @{trait|(length)}])", false; "count on the right cannot equal zero")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(length)} = @{id|member}, 0])", false; "absent alternative does not hide impossible count equality")]
#[test_case("error", MISSING_ERROR, ":not([@: 1 >= @{trait|(length)}])", true; "count on the right may equal one")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)|name} != @{trait|(length)}]", false; "projected error trait name differs from the count")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(values)} != @{trait|(length)}]", false; "projected error trait value differs from the count")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(values)|(length)} != @{trait|(length)}]", true; "projected error trait length might equal the count")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)|(first)|name|(length)} >= 1]", false; "first error trait name is nonempty")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)|(first)|namespace|(length)} >= 1]", false; "first error trait namespace is nonempty")]
#[test_case("input", MISSING_INPUT, "[@: @{trait|(keys)|(first)|name|(length)} >= 1]", true; "nonempty first input trait name may be absent")]
#[test_case("input", MISSING_INPUT, ":not([@: @{trait|(keys)|(first)|namespace|(length)} = 0])", false; "optional input trait namespace cannot be empty")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)|(first)} {!=} x]", false; "unknown first trait key cannot equal a set")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|(first)} {=} x])", false; "unknown first trait key is not a projection")]
#[test_case("error", MISSING_ERROR_WITH_EXTRA, "[@: @{trait|example#extra|(keys)|member} {=} @{trait|(keys)|member}]", true; "optional trait projection does not guarantee presence")]
#[test_case("error", MISSING_ERROR_WITH_EXTRA, ":not([@: @{trait|example#extra|(keys)|member} {=} @{trait|(keys)|member}])", true; "optional empty projection can equal a guaranteed empty projection")]
#[test_case("error", MISSING_ERROR_WITH_EXTRA, "[@: @{trait|example#extra|(keys)|member} ?= false]", false; "optional empty projection never has an element")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)} {!=} @{trait|(keys)|member}]", false; "required error key witnesses set inequality")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} {<} @{trait|(keys)|member}])", false; "required error key cannot be in the empty set")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)|member} {<<} @{trait|(keys)}]", false; "empty set is a proper subset of required error keys")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)} {!=} @{trait|(values)|(length)}]", false; "required error key differs from every length")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} {<} @{trait|(values)|(length)}])", false; "required error key cannot be a length")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(values)|(length)} {<} @{trait|(keys)}])", false; "required error value length cannot be a trait key")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(values)|(length)} {<} @{trait|(keys)} i])", false; "folded required length cannot be a trait key")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(values)|(length)} {!=} @{trait|(keys)}]", false; "reversed sets differ for unknown error traits")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} {<} @{trait|(values)|(length)} i])", false; "folded required trait key cannot be a length")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} = 6])", false; "optional trait key cannot equal a decimal")]
#[test_case("error", MISSING_ERROR, ":not([@: 6 = @{trait|(keys)} i])", false; "folded optional trait key cannot equal a decimal")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)|(first)} != 6]", false; "required unknown trait key differs from a decimal")]
#[test_case("error", MISSING_ERROR, "[@: 6 != @{trait|(keys)|(first)} i]", false; "required folded trait key on the right differs from a decimal")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} > 0])", false; "optional trait key is not numeric")]
#[test_case("error", MISSING_ERROR, ":not([@: 0 < @{trait|(keys)}])", false; "optional right trait key is not numeric")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} = example#Extra])", true; "valid absolute trait key may match")]
#[test_case("error", MISSING_ERROR, ":not([@: 'EXAMPLE#\u{212a}' = @{trait|(keys)} i])", true; "valid folded absolute trait key may match")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)|(first)} != example#Extra]", true; "required first key could be a valid absolute ID")]
#[test_case("error", MISSING_ERROR, ":not([@: 0 < @{trait|(values)|(length)}])", true; "projected lengths still participate in numeric comparison")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)|(first)} != @{trait|(length)}]", false; "unknown first key and count must differ")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(length)} = @{trait|(length)}]", false; "same required unknown count equals itself")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(length)} >= @{trait|(length)}]", false; "same required count satisfies greater or equal")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(length)} <= @{trait|(length)}]", false; "same required count satisfies less or equal")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(length)} < @{trait|(length)}])", false; "same count cannot be strictly less than itself")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(length)} > @{trait|(length)}])", false; "same count cannot be strictly greater than itself")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(length)} < @{trait|(length)}, 2])", true; "a different numeric alternative can still match")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(length)} ^= @{trait|(length)} && @{trait|(length)} $= @{trait|(length)} && @{trait|(length)} *= @{trait|(length)}]", false; "required scalar matches its own string fragments")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|documentation|(length)} >= @{trait|documentation|(length)}]", true; "optional count is not guaranteed reflexive")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|documentation} *= @{trait|documentation}]", true; "optional text is not guaranteed reflexive")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|(first)} >= @{trait|(keys)|(first)}])", false; "required ID is never numeric even when identical")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(values)|(length)} >= @{trait|(values)|(length)} && @{trait|(values)|(length)} <= @{trait|(values)|(length)}]", false; "known projected length supplies a numeric witness")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(values)|(length)} < @{trait|(values)|(length)}])", true; "different projected lengths can satisfy strict self comparison")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)|(first)|(length)} >= 3]", false; "first absolute trait key requires three characters")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|(first)|(length)} = 2])", false; "first absolute trait key cannot have length two")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)|(first)|(length)} >= 4]", true; "first absolute trait key may need only three characters")]
#[test_case("error", MISSING_ERROR, ":not([@: '' ^= @{trait|(length)}])", false; "empty prefix source cannot match a rendered count")]
#[test_case("error", MISSING_ERROR, ":not([@: 'abc' *= @{trait|(length)}])", false; "alphabetic source cannot contain a rendered count")]
#[test_case("error", MISSING_ERROR, ":not([@: 'abc' $= @{trait|(length)} i])", false; "alphabetic suffix cannot match a rendered count")]
#[test_case("error", MISSING_ERROR, ":not([@: '0abc6' ^= @{trait|(length)}])", false; "zero prefix cannot match a positive count")]
#[test_case("error", MISSING_ERROR, ":not([@: '0abc' ^= @{trait|(values)|(length)|(first)}])", true; "zero prefix can match a nonnegative length")]
#[test_case("error", MISSING_ERROR, ":not([@: '06abc' *= @{trait|(length)}])", true; "digit run can contain a positive count after zero")]
#[test_case("error", MISSING_ERROR, ":not([@: 'abc06' $= @{trait|(length)}])", true; "digit suffix can match a positive count after zero")]
#[test_case("error", MISSING_ERROR, ":not([@: '6abc' ^= @{trait|(length)}])", true; "decimal prefix can match a positive count")]
#[test_case("error", MISSING_ERROR, ":not([@: '1' *= @{trait|(keys)|(first)|(length)}])", false; "source cannot contain a decimal below the key length bound")]
#[test_case("error", MISSING_ERROR, ":not([@: 'x03y' *= @{trait|(keys)|(first)|(length)}])", true; "digit run can contain the minimum key length")]
#[test_case("error", MISSING_ERROR, ":not([@: 'abc' *= @{trait|(keys)}])", false; "source without a separator cannot contain a trait ID")]
#[test_case("error", MISSING_ERROR, ":not([@: 'example#' ^= @{trait|(keys)}])", false; "source prefix needs a name to match a trait ID")]
#[test_case("error", MISSING_ERROR, ":not([@: 'EXAMPLE#\u{212a}' $= @{trait|(keys)}])", false; "nonascii suffix cannot match a trait ID without folding")]
#[test_case("error", MISSING_ERROR, ":not([@: 'EXAMPLE#\u{212a}' $= @{trait|(keys)} i])", true; "folded suffix can match an optional trait ID")]
#[test_case("error", MISSING_ERROR, ":not([@: '1.example#Extra!' *= @{trait|(keys)}])", true; "valid trait ID can be embedded in a larger source")]
#[test_case("error", MISSING_ERROR, ":not([@: '6.' $= @{trait|(keys)|namespace}])", false; "trailing dot cannot end a namespace match")]
#[test_case("error", MISSING_ERROR, ":not([@: '6A' $= @{trait|(keys)|name}])", true; "identifier suffix may start after a digit")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|(first)|name} ^= @{trait|(length)}])", false; "unknown identifier cannot start with an unknown decimal")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|(first)|name} $= @{trait|(length)}])", true; "unknown identifier can end with an unknown decimal")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} ^= 6])", false; "absolute key cannot start with a digit")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)|(first)} *= '#']", false; "required first key contains its shape separator")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)|(first)} *= '##']", true; "required first key cannot contain two shape separators")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} *= '$'])", false; "absolute root key cannot contain a member separator")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} $= '#'])", false; "absolute key cannot end without a name")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} *= '##'])", false; "absolute key cannot contain two shape separators")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} ^= '#item'])", false; "absolute key cannot start without a namespace")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} *= '#6'])", false; "absolute key name cannot start with a digit")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} *= '.#item'])", false; "absolute key namespace cannot end with a dot")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} $= 'item.ext'])", false; "absolute key name cannot contain a dot")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} ^= 'example.extra.#item'])", false; "absolute key prefix cannot skip a namespace component")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} ^= 'example.extra#'])", true; "absolute key prefix can end at the separator")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} $= '6#item'])", true; "absolute key suffix can start mid namespace")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} *= '.extra#_'])", true; "absolute key substring can cross the separator with incomplete ends")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} $= 6])", true; "absolute key suffix can be a digit within its name")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} ^= 'example.'])", true; "absolute key prefix can end at a namespace separator")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} ^= '\u{212a}.extra#_'])", false; "absolute key prefix is invalid before case folding")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} ^= '\u{212a}.extra#_' i])", true; "folded absolute key prefix can be completed")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(length)} != @{trait|(length)}])", false; "same unknown scalar cannot differ from itself")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|documentation} != @{trait|smithy.api#documentation}])", false; "relative and qualified optional trait are identical")]
#[test_case("error", MISSING_ERROR, ":not([@trait: @{smithy.api#documentation} != @{documentation}])", false; "trait aliases are identical within trait scope")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|documentation} = @{trait|smithy.api#documentation}]", true; "identical trait aliases do not guarantee presence")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|documentation} != @{trait|example#documentation}])", true; "same trait name in another namespace can differ")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|documentation} != @{trait|Smithy.api#documentation} i])", true; "folding does not alias a different trait namespace")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} {!=} @{trait|(keys)}])", false; "same nonnull key projection equals itself")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} {<<} @{trait|(keys)}])", false; "same key projection cannot be a proper subset")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(values)} {<<} @{trait|(values)}])", false; "same nullable projection cannot be a proper subset")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(values)} {<<} @{trait|(values)} i])", false; "same folded nullable projection cannot be a proper subset")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|documentation|(length)} = @{trait|documentation|(length)}]", true; "same optional scalar may be absent")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(values)} {=} @{trait|(values)}]", true; "same potentially nullable projection is not guaranteed equal")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|name} *= '.'])", false; "projected identifiers cannot contain dots")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|name} ^= 6])", false; "projected identifiers cannot start with a digit")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|name} $= '.'])", false; "projected identifiers cannot end with a dot")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|name} $= 6])", true; "projected identifiers can end with a digit")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|namespace} *= '.extra'])", true; "projected namespaces can contain a dotted suffix")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|namespace} *= '.6' i])", false; "namespace component cannot start with a digit after a dot")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|name} ^= '\u{212a}' i])", true; "folded prefix can be a valid identifier fragment")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(length)} != @{trait|(keys)|(first)} i]", false; "unknown count and folded first key must differ")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)} != @{trait|(length)}]", false; "projected error key and count must differ")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)} = @{trait|(length)}])", false; "projected keys cannot equal an unknown count")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(length)} = @{trait|(keys)} i])", false; "unknown count cannot equal a folded key")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|name} > 0])", false; "projected trait names cannot be numeric")]
#[test_case("error", MISSING_ERROR, ":not([@: 0 < @{trait|(keys)|name} i])", false; "folded trait names on the right cannot be numeric")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|namespace} = 6])", false; "projected trait namespaces cannot equal decimals")]
#[test_case("error", MISSING_ERROR, ":not([@: 6 = @{trait|(keys)|namespace} i])", false; "folded trait namespaces on the right cannot equal decimals")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|name} = '\u{212a}' i])", true; "optional trait name can match after folding")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|namespace} = 'example.extra'])", true; "optional trait namespace can match a dotted namespace")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|name} = 'example.extra'])", false; "optional trait name cannot match a dotted namespace")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(keys)|(first)|name} != @{trait|(keys)|(first)|namespace}]", true; "identifier and namespace can overlap")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(length)} != @{trait|(values)|(length)|(first)}]", true; "unknown count and first value length can overlap")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(length)} ^= '' && @{trait|(length)} $= '' && @{trait|(length)} *= '']", false; "unknown count renders text for empty string operators")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(values)|(length)|(first)} ^= '' && @{trait|(values)|(length)|(first)} $= '' && @{trait|(values)|(length)|(first)} *= '']", false; "unknown first length renders text even when zero")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|(length)} ^= 6]", true; "unknown count does not guarantee a nonempty prefix")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(values)|(length)|(length)} {<} @{trait|(values)|(length)}])", true; "optional one character value could supply the required length")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|(keys)|namespace} {<} @{trait|(values)}])", true; "optional arbitrary text could supply the required namespace")]
#[test_case("error", MISSING_ERROR, ":not([@: @{id} ?= @{trait|(length)}])", false; "unknown positive count cannot render a boolean")]
#[test_case("input", MISSING_INPUT, ":not([@: @{id} ?= @{trait|(length)}])", false; "unknown nonnegative count cannot render a boolean")]
#[test_case("error", MISSING_ERROR, ":not([@: @{id} ?= @{trait|documentation}])", true; "optional text could render a boolean")]
#[test_case("error", MISSING_ERROR, "[@: @{id} ?= @{trait|(length)}, TRUE i]", false; "known boolean alternative still matches")]
#[test_case("error", MISSING_ERROR, "[@: @{trait|extra} != @{id|member}]", true; "absent member cannot witness inequality")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|extra} != @{id|member}])", false; "absent member makes inequality a definite miss")]
#[test_case("error", MISSING_ERROR, ":not([@: @{id|member} != @{trait|extra}])", false; "absent left member also makes inequality a definite miss")]
#[test_case("error", MISSING_ERROR, ":not([@: @{trait|documentation} != @{id|member}, x])", true; "absent alternative does not hide a possible inequality")]
#[test_case("input", MISSING_INPUT, "[trait]", false; "unresolved input has a trait map")]
#[test_case("input", MISSING_INPUT, "[@trait: x = x]", false; "unresolved input has a trait map scope")]
#[test_case("input", MISSING_INPUT, "[@: @{trait} = '']", false; "unresolved trait map has empty text")]
#[test_case("input", MISSING_INPUT, ":not([@: @{trait} = x])", false; "unresolved trait map cannot have nonempty text")]
#[test_case("input", MISSING_INPUT, "[@trait: @{(length)} >= 0]", false; "unresolved input has a nonnegative trait count")]
#[test_case("input", MISSING_INPUT, "[@trait: @{(length)} > 0]", true; "unresolved input trait map can be empty")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(values)|(length)|(first)} ?= true]", false; "first projected length is guaranteed")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(values)|(length)|(first)} = 6]", true; "first projected length can belong to another trait")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(values)|(first)} ?= false]", true; "a leading null is possible but not guaranteed")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|(first)} = @{(keys)}]", false; "first required error key belongs to its projection")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)} = @{(keys)|(first)}]", false; "required error keys contain their first key on the right")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|(first)} = @{(keys)} i]", false; "folding preserves first error key membership")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)} = @{(keys)|(first)} i]", false; "folding preserves first error key membership on the right")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|(first)} ^= @{(keys)}]", false; "first key witnesses prefix comparison with its projection")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)} ^= @{(keys)|(first)}]", false; "projection witnesses its first key as a prefix")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|(first)} $= @{(keys)}]", false; "first key witnesses suffix comparison with its projection")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)} $= @{(keys)|(first)} i]", false; "folded projection witnesses its first key as a suffix")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|(first)} *= @{(keys)} i]", false; "folded first key witnesses substring comparison with its projection")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)} *= @{(keys)|(first)}]", false; "projection contains its first key")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|(length)|(first)} >= @{(keys)|(length)}]", false; "first projected key length compares greater or equal to itself")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|(length)} <= @{(keys)|(length)|(first)}]", false; "projected key lengths contain one less or equal to their first length")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|(first)} >= @{(keys)}]", true; "first key membership cannot witness numeric comparison")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|(length)|(first)} > @{(keys)|(length)}]", true; "first length membership cannot witness strict ordering")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|(first)|name} = @{(keys)|name}]", false; "first key name belongs to the projected names")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|name} = @{(keys)|(first)|name} i]", false; "folded projected names contain the first key name on the right")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|(first)|namespace} *= @{(keys)|namespace}]", false; "first key namespace witnesses substring comparison after lookup")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|(first)|(length)} = @{(length)}]", true; "first key length is unrelated to trait map cardinality")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(values)|(first)} ^= @{(values)}]", true; "nullable first value cannot witness a projected prefix")]
#[test_case("input", MISSING_INPUT, "[@trait: @{(keys)|(first)|name} = @{(keys)|name}]", true; "optional input keys cannot prove first name membership")]
#[test_case("input", MISSING_INPUT, "[@trait: @{(keys)|(first)} = @{(keys)}]", true; "optional input keys cannot prove first membership")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(values)} = @{(values)|(first)}]", true; "possibly null first trait value cannot prove membership")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|member|(first)} = @{(keys)|member}]", true; "empty projection cannot prove first membership")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(keys)|(first)|name} = @{(keys)}]", true; "property after first is not the selected key")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(values)|(first)|(first)} ?= false]", false; "first consumes the projection")]
#[test_case("error", MISSING_ERROR, "[@trait: @{(values)|(first)|(values)|(first)} ?= false]", true; "another projection can follow first")]
#[test_case("input", MISSING_INPUT, "[@: @{trait|(keys)|(first)|name|missing} ?= false]", false; "optional key name cannot have fields")]
#[test_case("input", MISSING_INPUT, "[@: @{trait|(keys)|(first)|name} ?= false]", true; "optional key name is not known absent")]
#[test_case("input", MISSING_INPUT, "[@: @{trait|(keys)|(first)|name} ?= true, false]", false; "both presence alternatives cover optional key name")]
#[test_case("input", MISSING_INPUT, "[@trait|(keys)|(first): @{member} ?= false]", true; "an optional key cannot guarantee a scoped witness")]
#[test_case("error", MISSING_ERROR, "[@trait|(keys)|(first): @{member} ?= false && @{name} ?= true]", false; "every possible first key satisfies the conjunction")]
#[test_case("error", MISSING_ERROR, ":not([@trait|(keys): @{name} ?= true && @{member} ?= true])", false; "no possible key satisfies the conjunction")]
#[test_case("error", MISSING_ERROR, ":not([@trait: x = @{documentation} && @{error|missing} ?= false])", true; "optional right operand leaves the conjunction possible")]
fn scoped_incomplete_traits(edge: &str, body: &str, filter: &str, rejected: bool) {
    check_incomplete_relationship(
        &format!("operation:test(-[{edge}]-> {filter})"),
        body,
        None,
        rejected,
    );
}

#[test_case("service -[member, operation]->", "operation S with [Missing] {}", true; "operation survives mixed member labels")]
#[test_case("resource -[unknown, read]->", "operation S with [Missing] {}", true; "lifecycle survives unknown label")]
#[test_case("resource -[member, instanceOperation]->", "operation S with [Missing] {}", true; "instance operation alias retains operation")]
#[test_case("resource -[member, collectionOperation]->", "operation S with [Missing] {}", true; "collection operation retains operation")]
#[test_case("structure -[member, unknown]->", "operation S with [Missing] {}", false; "unknown label cannot invent an operation")]
#[test_case("resource -[member, identifier]->", "enum S with [Missing] { A }", true; "identifier permits string enum destination")]
#[test_case("structure <-[input, output]-", "operation S with [Missing] {}", true; "reverse io reaches operation")]
#[test_case("structure <-[error]-", "operation S with [Missing] {}", true; "reverse error reaches operation")]
#[test_case("operation <-[read, collectionOperation]-", "operation S with [Missing] {}", false; "reverse bindings cannot reach operation")]
#[test_case("operation <-[read, collectionOperation]-", "resource S with [Missing] {}", true; "reverse bindings reach resource")]
#[test_case("member <-[member]-", "enum S with [Missing] { A }", true; "reverse member reaches enum")]
#[test_case("member <-[member]-", "operation S with [Missing] {}", false; "reverse member excludes operation")]
#[test_case("string <-[input]-", "operation S with [Missing] {}", false; "reverse input cannot originate at string")]
#[test_case("operation -[read]->", "operation S with [Missing] {}", false; "operation cannot declare resource read")]
#[test_case("resource -[read]->", "operation S with [Missing] {}", true; "resource can declare read")]
#[test_case(":test(-[input]-> structure)", "operation S with [Missing] {}", true; "operation input existential positive")]
#[test_case(":in(-[input]-> <-[input]-)", "operation S with [Missing] {}", true; "operation input round trip")]
#[test_case(":test(-[member]-> >)", "enum S with [Missing] { A }", false; "enum members have no target edge")]
#[test_case(":topdown(string)", "operation S with [Missing] {}", false; "topdown needs a service family seed")]
#[test_case(":topdown(*, serviceType)", "operation S with [Missing] {}", false; "topdown excludes every service kind")]
#[test_case(":topdown(service, operation)", "operation S with [Missing] {}", false; "topdown excludes inherited operation")]
#[test_case(":topdown(service, service)", "operation S with [Missing] {}", false; "excluded seed cannot pass down a match")]
#[test_case("operation :topdown(service)", "operation S with [Missing] {}", false; "topdown cannot climb from operation")]
#[test_case("service :topdown(service)", "operation S with [Missing] {}", true; "operation inherits service match")]
#[test_case("service :topdown(operation, service)", "operation S with [Missing] {}", true; "child can qualify after parent exclusion")]
#[test_case(":topdown(*, [trait|documentation])", "operation S with [Missing] {}", true; "possible exclusion allows operation")]
#[test_case(":not(:in(:topdown(operation)))", "operation S with [Missing] {}", false; "topdown guarantees local operation")]
#[test_case(":topdown(-[input]-> structure)", "operation S with [Missing] {}", true; "topdown seed uses existential traversal")]
fn optional_trait_mixed_destinations(rule: &str, target: &str, rejected: bool) {
    let body = format!("@trait(selector: \"{rule}\") structure custom {{}}\n@mark {target}");
    check_incomplete_relationship(":not([trait|example#custom])", &body, None, rejected);
}

#[test_case("structure -[member]->", true; "member label reaches structure member")]
#[test_case("structure <-[input, output]-", false; "reverse io excludes members")]
#[test_case("structure <-[trait]-", true; "reverse trait can reach members")]
#[test_case(":in(<-[member]- -[member]->)", true; "member can return through its owner")]
#[test_case(":test(<-[member]- union)", false; "member predicate retains structure owner")]
#[test_case(":in(<-[member]- structure -[member]->)", true; "member returns through matching owner filter")]
#[test_case(":test(<-[member]- structure)", true; "member existence can end at owner")]
#[test_case("operation -[member]->", false; "operation cannot emit structure member")]
#[test_case("structure -[operation, member]->", true; "operation label does not exclude members")]
#[test_case("structure -[unknown, member]->", true; "unknown label does not exclude members")]
#[test_case("structure :is(:is(-[member]->), string)", true; "nested member arm keeps compatible owner")]
#[test_case("union :is(:is(-[member]->), string)", false; "nested member arm checks preceding owner")]
#[test_case("union :is(*, structure) -[member]->", false; "identity cannot change member owner")]
#[test_case(":not(<-[member]- structure)", false; "member always has structure owner")]
#[test_case(":not(:in(<-[member]- -[member]->))", false; "owner always returns original member")]
#[test_case(":not(:in(< :is(union, structure) > member))", false; "owner guarantee survives union and wildcard edges")]
#[test_case(":not(:in(<-[member]-))", true; "guaranteed owner is not the member")]
#[test_case(":not(<-[member]- union)", true; "wrong owner kind does not disprove negation")]
#[test_case(":not(:in(<-[member]- [trait|documentation] -[member]->))", true; "conditional owner may not return member")]
#[test_case(":not(:in(:root(structure) -[member]->))", false; "root owner includes original member")]
#[test_case(":not(:in(:recursive(:is(<-[member]-, -[member]->))))", false; "recursive owner round trip is guaranteed")]
fn optional_trait_member_kinds(rule: &str, rejected: bool) {
    let body = format!(
        "@trait(selector: \"{rule}\") structure custom {{}}\n@mark structure S with [Missing] {{ x: String }}"
    );
    check_incomplete_relationship(
        "structure:not(> [id='example#S$x'] [trait|example#custom])",
        &body,
        None,
        rejected,
    );
}

#[test_case(PINNED_TOPDOWN, None, None; "resolved membership agrees with topdown")]
#[test_case(PINNED_NEGATION, None, None; "resolved membership agrees with negation")]
#[test_case(RETURNED_OPERATION, None, None; "resolved operation revisits same error")]
#[test_case(ROOT_CONTRADICTION, None, None; "resolved root cannot change error value")]
#[test_case(CAPTURED_ROOT, None, None; "resolved conditional root cannot change error value")]
#[test_case("operation $e(-[error]-> [trait|error=client]) :topdown(*, ${e})", Some("example#S"), None; "resolved topdown disqualifier")]
#[test_case("operation :not($e(-[error]-> [trait|error=client]) ${e})", Some("example#S"), None; "resolved capture inside negation")]
#[test_case("operation $e(-[error]-> [trait|error=client]) :not(${e})", Some("example#S"), None; "resolved capture negation")]
#[test_case("operation $e(-[error]-> [trait|error=client]) [var|e ?= false]", Some("example#S"), None; "resolved capture absence")]
fn resolved_conditional_capture(selector: &str, client: Option<&str>, server: Option<&str>) {
    check_marked_selector(
        selector,
        "@error(\"client\") structure Missing {}\n@mark operation S { errors: [Missing] }",
        client,
    );
    check_marked_selector(
        selector,
        "@error(\"server\") structure Missing {}\n@mark operation S { errors: [Missing] }",
        server,
    );
}

#[test_case("[var|t|trait|sensitive]", false; "known trait survives unavailable traits")]
#[test_case("[@var|t|trait: @{sensitive} ?= true]", false; "known trait scope survives unavailable traits")]
#[test_case("[var|t|trait|documentation ?= false]", true; "unavailable traits cannot establish absence")]
#[test_case("[@: @{var|t|trait|(keys)} {!=} @{var|unset}]", false; "known sensitive key disproves equality with empty projection")]
#[test_case("[@: @{var|t|trait|(keys)} {=} @{var|unset}]", true; "optional keys cannot hide known sensitive key")]
fn mixed_target_projection(assertion: &str, rejected: bool) {
    check_incomplete_relationship(
        &format!("structure $t(> member >) [var|t|id|name=Missing] {assertion}"),
        "@sensitive string Known\n@mark structure S { a: Known, b: Missing }",
        None,
        rejected,
    );
}

#[test_case("B", true; "distinct errors allow mixed choices")]
#[test_case("A", false; "aliases cannot disagree")]
fn streaming_error_choices(second: &str, rejected: bool) {
    let selector = format!(
        "operation $a(-[error]-> [id|name=A]) $b(-[error]-> [id|name={second}]) :not([var|a|trait|error=client] [var|b|trait|error=server] $x(*))"
    );
    conditional_error_pair(&selector, rejected);
}

#[test_case("operation $e(:is(-[error]-> [id|name=A] [trait|error=client], -[error]-> [id|name=B] [trait|error=server]) < operation) :not(${e} :test(-[error]-> [id|name=A] [trait|error=server]) :test(-[error]-> [id|name=B] [trait|error=client]))", false; "neither captured alternative survives")]
#[test_case("operation $e(:is(-[error]-> [id|name=A] [trait|error=client], -[error]-> [id|name=B] [trait|error=server]) < operation) :not(${e} :test(-[error]-> [id|name=A] [trait|error=server]) :test(-[error]-> [id|name=B] [trait|error=server]))", true; "second captured alternative survives")]
#[test_case("operation $a(-[error]-> [id|name=A]) $b(-[error]-> [id|name=B]) :not([@: @{var|a|trait|error}=client && @{var|b|trait|error}=server] [var|b|trait|error=client])", false; "second scoped pin contradicts projection")]
#[test_case("operation $a(-[error]-> [id|name=A]) $b(-[error]-> [id|name=B]) :not([@: @{var|a|trait|error}=client && @{var|b|trait|error}=server] [var|b|trait|error=server])", true; "second scoped pin agrees with projection")]
#[test_case("operation $e(-[error]->) :not([var|e|trait|(length)=0])", false; "all projected counts are positive")]
#[test_case("operation $e(-[error]->) :not([@: 0 = @{var|e|trait|(length)}])", false; "reversed equality respects projected counts")]
#[test_case("operation $e(-[error]->) :not([@: 1 > @{var|e|trait|(length)}])", false; "reversed ordering respects projected counts")]
#[test_case("operation $e(-[error]->) :not([var|e|trait|(length)=0, 1])", true; "one possible count defeats negation")]
#[test_case("operation :test(-[error]-> [id|name=A] [trait|error=client], -[error]-> [id|name=B] [trait|error=server]) $x(*) [var|x]", true; "different endpoints cannot cover a test")]
#[test_case("operation $a(-[error]-> [id|name=A]) $b(-[error]-> [id|name=B]) :test([var|a|trait|error=client], [var|b|trait|error=client], [var|b|trait|error=server])", false; "later endpoint completes local test")]
#[test_case("operation $a(-[error]-> [id|name=A]) $b(-[error]-> [id|name=B]) :is([var|a|trait|error=client], [var|b|trait|error=client], [var|b|trait|error=server])", false; "later endpoint completes local union")]
#[test_case("operation $a(-[error]-> [id|name=A]) $b(-[error]-> [id|name=B]) :test([var|b|trait|error=server], [var|b|trait|error=client], [var|a|trait|error=client])", false; "first endpoint completes local test")]
#[test_case("operation $a(-[error]-> [id|name=A]) $b(-[error]-> [id|name=B]) :is([var|b|trait|error=server], [var|a|trait|error=client], [var|b|trait|error=client])", false; "interleaved arms complete local union")]
#[test_case("operation $a(-[error]-> [id|name=A]) $b(-[error]-> [id|name=B]) :test([var|a|trait|error=client], [var|b|trait|error=client], [var|b|trait|error=server], $late(*)) [var|late ?= false]", false; "later endpoint stops test before write")]
#[test_case("operation $a(-[error]-> [id|name=A]) $b(-[error]-> [id|name=B]) :is([var|a|trait|error=client], [var|b|trait|error=server])", true; "opposite pins on different endpoints miss local union")]
#[test_case("operation $a(-[error]-> [id|name=A]) $b(-[error]-> [id|name=B]) :test([var|a|trait|error=client], [var|b|trait|error=client], [var|b|trait|error=client])", true; "repeated client misses local test")]
#[test_case("operation $e(:recursive(:is(-[error]-> [id|name=A] [trait|error=client] < operation, -[error]-> [id|name=B] [trait|error=client] < operation))) :not(${e} :test(-[error]-> [id|name=A] [trait|error=server]) :test(-[error]-> [id|name=B] [trait|error=client]))", true; "second recursive path admits B client")]
#[test_case("operation $e(:recursive(:is(-[error]-> [id|name=B] [trait|error=client] < operation, -[error]-> [id|name=A] [trait|error=client] < operation))) :not(${e} :test(-[error]-> [id|name=A] [trait|error=server]) :test(-[error]-> [id|name=B] [trait|error=client]))", true; "first recursive path admits B client")]
#[test_case("operation $e(:recursive(:is(-[error]-> [id|name=A] [trait|error=client] < operation, -[error]-> [id|name=B] [trait|error=client] < operation))) :not(${e} :test(-[error]-> [id|name=A] [trait|error=server]) :test(-[error]-> [id|name=B] [trait|error=server]))", false; "neither recursive path permits two servers")]
#[test_case("operation $e(-[error]-> [id|name=A] :recursive(:is(structure < operation -[error]-> [id|name=A] [trait|error=client] < operation, structure < operation -[error]-> [id|name=B] [trait|error=client] < operation, operation -[error]-> [id|name=B])) [id|name=B]) :not(${e} [trait|error=client] < operation -[error]-> [id|name=A] [trait|error=server])", true; "recursive revisit propagates second path to child")]
#[test_case("operation :not(:recursive(:is(*, *)) $x(:not([var|x])) integer) [var|x]", false; "ordinary recursive duplicate emits only once")]
#[test_case("operation:test(-[error]-> :is([id|name=A][trait|error=client], [id|name=B][trait|error=server]))", true; "local arms")]
#[test_case("operation:test(:is(-[error]-> [id|name=A][trait|error=client], -[error]-> [id|name=B][trait|error=server]))", true; "parallel traversals need same error")]
#[test_case("operation:test(-[error]-> :is([id|name=A][trait|error=client] < operation, [id|name=B][trait|error=server] < operation))", true; "distinct prefixes reach same operation")]
#[test_case("operation:in(-[error]-> :is([id|name=A][trait|error=client], [id|name=B][trait|error=server] < operation) :is(< operation, operation))", true; "membership suffix cannot combine independent errors")]
#[test_case("operation:test(-[error]-> [id|name=A][trait|error=client], -[error]-> [id|name=B][trait|error=server])", true; "variadic test needs same error")]
#[test_case("operation:in(:is(:recursive(-[error]-> [id|name=A][trait|error=client]) < operation, -[error]-> [id|name=B][trait|error=server] < operation))", true; "recursive membership needs same error")]
#[test_case("operation:test(:is(:root(operation -[error]-> [id|name=A][trait|error=client]), :root(operation -[error]-> [id|name=B][trait|error=server])))", true; "root alternatives need same error")]
#[test_case("operation:test(:test(-[error]-> [id|name=A][trait|error=client]), :test(-[error]-> [id|name=B][trait|error=server]))", true; "nested tests need same error")]
#[test_case("operation:test(-[error]-> [id|name=A] :is([trait|error=client] :root(operation -[error]-> [id|name=B][trait|error=client]), [trait|error=server]))", true; "client pin cannot discharge different root endpoint")]
fn conditional_error_pair(selector: &str, rejected: bool) {
    check_error_choices(selector, &["A", "B"], rejected);
}

#[test_case("operation $all(-[error]->) $c(-[error]-> [trait|error=client]) [@: @{var|c|id} {<} @{var|all|id}]", false; "optional client IDs are covered by all IDs")]
#[test_case("operation $all(-[error]->) $c(-[error]-> [trait|error=client]) [@: @{var|c|id|name} {<} @{var|all|id|name} i]", false; "folded names cover optional clients")]
#[test_case("operation $all(-[error]->) $c(-[error]-> [trait|error=client]) [@: @{var|c|id} {<<} @{var|all|id}]", true; "all clients prevent proper subset")]
#[test_case("operation $all(-[error]->) $c(-[error]-> [trait|error=client]) [@: @{var|all|id} {<} @{var|c|id}]", true; "optional right IDs cannot prove coverage")]
#[test_case("operation $all(-[error]-> [id|name=A,B]) $c(-[error]-> [trait|error=client]) [@: @{var|c|id} {<} @{var|all|id}]", true; "optional C can fall outside known IDs")]
#[test_case("operation $c(-[error]-> [trait|error=client]) :not([var|c|id|namespace != example])", false; "optional namespaces all match")]
#[test_case("operation $c(-[error]-> [trait|error=client]) :not([var|c|id|namespace != EXAMPLE i])", false; "optional namespaces all match folded")]
#[test_case("operation $c(-[error]-> [trait|error=client]) :not([var|c|id|namespace != other])", true; "optional namespaces can differ")]
#[test_case("operation $c(-[error]-> [trait|error=client]) :not([@: example != @{var|c|id|namespace}])", false; "optional namespaces on right all match")]
#[test_case("operation $c(-[error]-> [trait|error=client]) :not([var|c|id|name != A])", true; "optional names include a differing value")]
fn conditional_subset(selector: &str, rejected: bool) {
    check_error_choices(selector, &["A", "B", "C"], rejected);
}

fn check_error_choices(selector: &str, names: &[&str], rejected: bool) {
    let body = format!("@mark operation S {{ errors: [{}] }}", names.join(", "));
    let text = marked_selector_source(selector, &body);
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let (targets, rest) = report.diagnostics.split_at(names.len());
    for (target, name) in targets.iter().zip(names) {
        assert!(
            matches!(&target.kind, DiagnosticKind::UnknownTarget(id) if id.strip_prefix("example#") == Some(*name))
        );
    }
    assert_eq!(rest.len(), usize::from(rejected), "{report:?}");
    if let Some(error) = rest.first() {
        assert!(matches!(
            &error.kind,
            DiagnosticKind::InvalidTraitTarget { target, .. } if target == "example#S"
        ));
        assert_eq!(&text[error.primary.span.clone()], "@mark");
    }
}

#[test_case(":not(:not(${e} [trait|documentation=foo]) $x(*))", true; "inner possible hit cannot prove outer negation")]
#[test_case(":not(:not(:not(${e} [trait|documentation=foo]) $y(*)) $x(*))", true; "successive negations alternate evidence")]
#[test_case(":not(:not(${e} [trait|error]) $x(*))", false; "inner definite hit proves outer negation")]
#[test_case(":not([@: S = @{var|e|trait|documentation}])", true; "unavailable right operand defeats negation")]
#[test_case(":not([@: S = @{var|e|trait|(values)}])", true; "incomplete right projection defeats negation")]
#[test_case("[@: S = @{var|e|trait|documentation}, S]", false; "known right witness survives unavailable alternative")]
#[test_case(":not([@: S = @{var|unset|trait|documentation}])", false; "absent right operand permits negation")]
#[test_case(":not(${e} [trait|error=client])", true; "possible captured client defeats negation")]
#[test_case(":not(${e} [trait|error=client] $x(*))", true; "possible witness survives a store")]
#[test_case(":not(${e} [trait|error=client] ${e})", true; "possible witness survives a read")]
#[test_case(":not(:test(${e} [trait|error=client]))", true; "possible witness survives a nested test")]
#[test_case(":not(${e} [trait|error=client] $x(*) ${x})", true; "possible path can read its own write")]
#[test_case(":not(${e} [trait|error=client] $x(*) integer) [var|x ?= false]", false; "speculative writes do not escape")]
#[test_case(":not(${e} [trait|error=client] $x(*) [trait|error=server])", false; "store preserves the error choice")]
#[test_case(":not($x(${e} [trait|error=client]) ${x} [trait|error=server])", false; "filtered speculative capture retains its choice")]
#[test_case(":not(:not(${e} [trait|error=client]) [var|e|trait|error=client] $x(*))", false; "inner negation and outer alias agree")]
#[test_case(":not(:test(${e} [trait|error=other]))", false; "nested impossible witness permits negation")]
#[test_case(":not([var|e|trait|error=client])", true; "possible projected client defeats negation")]
#[test_case(":not(${e} [trait|error=server] < operation)", true; "possible captured server reaches operation")]
#[test_case(":not(${e} [trait|error=server] [trait|error=client])", false; "captured error cannot switch values")]
#[test_case(":not(${e} [trait|error=other])", false; "impossible captured error permits negation")]
fn negated_error_capture(assertion: &str, rejected: bool) {
    check_incomplete_relationship(
        &format!("operation $e(-[error]->) {assertion}"),
        MISSING_ERROR,
        None,
        rejected,
    );
}

#[test_case("[var|e|trait|(length) != 0]", false; "projected count retains its lower bound")]
#[test_case("[var|e|trait|error|(length) = 6]", false; "projected required error has known length")]
#[test_case("[var|e|trait|error = client, server]", false; "capture covers both legal errors")]
#[test_case("[var|e|trait|error = client]", true; "capture need not be client")]
#[test_case(":not([var|e|trait|error = client, server])", true; "capture cannot negate exhaustive alternatives")]
#[test_case("[@var|e: @{trait|error} ^= cl, se && @{trait|error} != other]", false; "scoped capture covers both error prefixes")]
#[test_case("[@var|e: @{trait|error} ^= cl, se && @{trait|error} != server]", true; "scoped capture must also satisfy server assertion")]
#[test_case("[@: @{var|e|trait|error} = CLIENT, SERVER i]", false; "scoped operand folds both captured error values")]
#[test_case("[@: @{var|e|trait|(values)} {=} @{var|e|trait|error}]", true; "extra trait values prevent complete set equality")]
#[test_case("[var|e|trait|(keys)|(first)]", false; "required trait supplies a first captured key")]
#[test_case("[var|e|trait|(keys)|(first) = smithy.api#error]", true; "first captured key need not be error")]
#[test_case("[@var|e: @{trait|(keys)|(first)|name|missing} ?= false]", false; "possible captured trait key name has no fields")]
#[test_case("[@var|e|trait|(keys)|(first): @{member} ?= false && @{name} ?= true]", false; "first captured key has a name and no member")]
#[test_case("[@var|e: @{trait|(values)|(first)|(first)} ?= false]", false; "first consumes captured trait values")]
#[test_case("[var|e|trait|(values)|(length) = 6]", false; "projected trait values include the required error")]
#[test_case("[var|e|trait|(values)|(first)|(length) = 6]", true; "an unknown trait may precede the error")]
#[test_case("[var|e|trait|error != client, server]", false; "projected error differs from one alternative")]
#[test_case("[var|e|trait|error != client, CLIENT i]", true; "projected folded alternatives may coincide")]
#[test_case("[var|e|trait|(length) > 0]", false; "projected ordering uses its lower bound")]
#[test_case("[var|e|trait|(length)|(length) >= 1]", false; "projected count has decimal digits")]
#[test_case(":is([var|e|trait|error=client], [var|e|trait|error=server])", false; "captured alternatives retain the operation")]
#[test_case("[@var|e: @{trait|(length)} != 0]", false; "scoped count retains its lower bound")]
#[test_case("[@: 0 != @{var|e|trait|(length)}]", false; "right projected count retains its lower bound")]
#[test_case("[@: @{var|input|trait|(length)} != @{var|e|trait|(length)}]", false; "two projections retain the right lower bound")]
fn projected_missing_error_count(assertion: &str, rejected: bool) {
    check_incomplete_relationship(
        &format!(
            "operation $e(-[input,error]->) $input(-[input]->) [var|e|id|name=Missing] {assertion}"
        ),
        "structure Input {}\n@mark operation S { input: Input, errors: [Missing] }",
        None,
        rejected,
    );
}

#[test_case(":is([trait|error=client], [trait|error=server]) $seen(*)", false; "union retains endpoint for downstream capture")]
#[test_case(":is([trait|error=client], [trait|error=server] < operation) :is(< operation, operation) $seen(operation)", false; "converged suffix writes the declaring operation")]
#[test_case("< operation :is(-[error]-> :is([trait|error=client], [trait|error=server] < operation), blob) :is(< operation, operation) $seen(operation)", false; "nested streamed arms converge beyond the outer union")]
#[test_case("< operation :is(-[error]-> :is([trait|error=client], [trait|error=server] < operation), blob) :is(structure, operation) $seen(*)", true; "distinct nested results cannot supply a write")]
#[test_case(":is(:is([trait|error=client], [trait|error=server] < operation), blob) * :is(< operation, operation) * $seen(operation)", false; "nested error arms share a wildcard continuation")]
#[test_case(":is([trait|error=client] :root(operation), [trait|error=server] < operation) $seen(operation)", false; "streamed root and traversal agree")]
#[test_case(":is(:root(*) operation, blob) $seen(operation)", false; "shared raw root retains the streaming filter")]
#[test_case(":is([trait|error=client], [trait|error=server] < operation, -[trait]->) :is(< operation, operation, [id=smithy.api#error]) $seen(operation)", true; "later traversal overwrites a converged emission")]
#[test_case(":is([trait|error=client], [trait|error=server] < operation) :is([trait|error=server] < operation, operation) $seen(*)", true; "streamed suffix cannot switch error values")]
#[test_case(":test([trait|error=client] < operation, [trait|error=server] -[trait]->) $seen(*)", false; "streamed existence permits different witnesses")]
#[test_case(":not(:not(< operation)) $seen(*)", false; "streamed double negation finds operation")]
#[test_case(":is(*, [trait|error=client], [trait|error=server] < operation) :is(< operation, operation) $seen(:not([var|seen]))", true; "each resolution toggles newly created binding twice")]
#[test_case(":is(*, [trait|error=other] < operation) :is(< operation, operation) $seen(:not([var|seen]))", false; "impossible traversal cannot repeat guaranteed write")]
#[test_case(":is([trait|error=client], [var|e|trait|error=server]) $seen(*)", false; "local alternatives share a captured alias")]
#[test_case(":test([trait|error=client], [var|e|trait|error=server]) $seen(*)", false; "test alternatives share a captured alias")]
#[test_case(":not([trait|error=client]) $seen(*)", true; "streaming negation needs a definite miss")]
#[test_case(":not([trait|(length)=0]) $seen(*)", false; "streaming negation recognizes impossible counts")]
#[test_case(":is([trait|error=client], [trait|error=server], < operation $seen(*)) integer", false; "mixed union still runs traversal writes")]
#[test_case(":is(*, *) $seen(:not([var|seen]))", true; "repeated local emissions both run downstream writes")]
#[test_case(":is([trait|error=client], [trait|smithy.api#error=client], [trait|error=server], [trait|smithy.api#error=server]) $seen(:not([var|seen]))", true; "correlated error arms preserve duplicate writes")]
#[test_case(":is(:is(*, *), integer) $seen(:not([var|seen]))", true; "nested local emissions both run downstream writes")]
#[test_case(":is(:is([trait|error=client], integer), [trait|error=server]) $seen(*)", false; "nested arms complete local coverage")]
#[test_case(":test([trait|error=client], [trait|error=server], $seen(*))", true; "complete test coverage stops before later writes")]
#[test_case(":not(:is([trait|error=client], < operation $seen(*) integer))", true; "client short circuits before traversal write")]
#[test_case(":not(:is([trait|error=other], < operation $seen(*) integer))", false; "both resolutions reach traversal write after impossible arm")]
fn streamed_error_effects(steps: &str, rejected: bool) {
    check_incomplete_relationship(
        &format!("operation $e(-[error]->) :not(${{e}} {steps} integer) [var|seen]"),
        "@mark operation S { errors: [Missing] }",
        None,
        rejected,
    );
}

#[test_case("A", false; "aliases of a missing error share its value")]
#[test_case("B", true; "distinct missing errors can differ")]
fn captured_error_identity(other: &str, rejected: bool) {
    conditional_error_pair(
        &format!(
            "operation $a(-[error]-> [id|name=A]) $b(-[error]-> [id|name={other}]) [@: @{{var|a|trait|error}} = @{{var|b|trait|error}}]"
        ),
        rejected,
    );
}

#[test_case("1", true; "lower bound cannot distinguish a possible count")]
#[test_case("1, 2", false; "distinct alternatives cover every positive count")]
#[test_case("1, 0", false; "later alternative is outside the lower bound")]
fn projected_required_trait_count_inequality(alternatives: &str, rejected: bool) {
    check_incomplete_relationship(
        &format!("operation $e(-[error]->) [var|e|trait|(length) != {alternatives}]"),
        "@mark operation S { errors: [Missing] }",
        None,
        rejected,
    );
}

const ERROR_KEY_SCOPE: &str = "operation $e(-[error]->) $known(:root([id=example#OnlyError]))";
const ERROR_KEY_COMPARISON: &str = "[@: @{var|e|trait|(keys)} {=} @{var|known|trait|(keys)}]";

#[test_case("[var|e|trait|(keys) = smithy.api#error]", false; "required key witnesses scalar equality")]
#[test_case("[var|e|trait|(keys)|name = error]", false; "required key retains ID properties")]
#[test_case("[var|e|trait|(keys)|(first) = smithy.api#error]", true; "required key need not be first")]
#[test_case(ERROR_KEY_COMPARISON, true; "unknown additional trait keys prevent exact set equality")]
fn missing_error_trait_keys(assertion: &str, rejected: bool) {
    check_incomplete_relationship(
        &format!("{ERROR_KEY_SCOPE} {assertion}"),
        "@error(\"client\") structure OnlyError {}\n@mark operation S { errors: [Missing] }",
        None,
        rejected,
    );
}

#[test_case("", None; "resolved singleton keys match")]
#[test_case("@sensitive", Some("example#S"); "resolved extra key breaks equality")]
fn resolved_error_trait_key_sets(extra: &str, rejected: Option<&str>) {
    check_marked_selector(
        &format!("{ERROR_KEY_SCOPE} {ERROR_KEY_COMPARISON}"),
        &format!(
            "@error(\"client\") structure OnlyError {{}}\n\
             @error(\"client\") {extra} structure Failure {{}}\n\
             @mark operation S {{ errors: [Failure] }}"
        ),
        rejected,
    );
}

const OPEN_STRUCTURE: &str = "structure S with [Missing] {}";
const OPEN_OPERATION: &str = "operation S with [Missing] {}";
const OPEN_MEMBER: &str = "structure S with [Missing] { x: String }";
const OPEN_CYCLE: &str = "structure S with [Missing] { next: S }";
const NO_CUSTOM: &str = ":not([trait|example#custom])";
const NO_CUSTOM_EDGE: &str = ":not(-[trait]-> [id=example#custom])";
const NO_CUSTOM_REVERSE: &str = ":not(:root([id=example#custom]) <-[trait]- [id=example#S])";
const NO_MEMBER_EDGE: &str = ":not(> member -[trait]-> [id=example#custom])";
const NO_MEMBER_REVERSE: &str = ":not(:root([id=example#custom]) <-[trait]- [id='example#S$x'])";

#[test_case(":not(:root(string))", OPEN_CYCLE, NO_CUSTOM, false; "prelude guarantees string existence")]
#[test_case(":not(:in(:root(string) :root(structure)))", OPEN_CYCLE, NO_CUSTOM, false; "prelude unlocks root return")]
#[test_case(":not(:in(:root(string)))", OPEN_CYCLE, NO_CUSTOM, true; "prelude witness is not the input")]
#[test_case(":not(:root(string) structure)", OPEN_CYCLE, NO_CUSTOM, true; "incompatible filter removes prelude witness")]
#[test_case(":not(:root(string[trait|example#custom]))", OPEN_CYCLE, NO_CUSTOM, true; "conditional prelude selection can fail")]
#[test_case(":not(:root(operation))", OPEN_CYCLE, NO_CUSTOM, true; "nonprelude kind need not exist")]
#[test_case(":not(:root(number) :is(integer, string))", OPEN_CYCLE, NO_CUSTOM, false; "prelude witnesses survive compatible union")]
#[test_case(":not(:in(:is(:root(blob), operation) :root(aggregateType)))", OPEN_CYCLE, NO_CUSTOM, false; "union prelude seed permits guaranteed return")]
#[test_case(":not(:in(:root(string) string :root(structure)))", OPEN_CYCLE, NO_CUSTOM, false; "prelude filter retains guaranteed return")]
#[test_case(":not(:in(:root(string) operation :root(structure)))", OPEN_CYCLE, NO_CUSTOM, true; "empty root prefix prevents guaranteed return")]
#[test_case(":in(~>)", OPEN_CYCLE, NO_CUSTOM, false; "closure excludes cycle origin")]
#[test_case(":in(~> structure)", OPEN_CYCLE, NO_CUSTOM, false; "closure filter cannot restore origin")]
#[test_case(":in(:is(~>, string))", OPEN_CYCLE, NO_CUSTOM, false; "closure union lacks returning alternative")]
#[test_case(":in(:is(~>, *))", OPEN_CYCLE, NO_CUSTOM, true; "identity alternative restores origin")]
#[test_case(":in(:recursive(>))", OPEN_CYCLE, NO_CUSTOM, true; "recursive traversal can return cycle origin")]
#[test_case(":in(~> <-[member]-)", OPEN_CYCLE, NO_CUSTOM, true; "closure member can reach origin again")]
#[test_case(":test(~> structure)", OPEN_CYCLE, NO_CUSTOM, true; "closure may reach another structure")]
#[test_case(":not(-[member]->)", OPEN_CYCLE, NO_CUSTOM, false; "known structure member guarantees traversal")]
#[test_case(":not(:in(-[member]-> <-[member]-))", OPEN_CYCLE, NO_CUSTOM, false; "known member guarantees owner round trip")]
#[test_case(":not(-[member]->)", OPEN_STRUCTURE, NO_CUSTOM, true; "empty structure may lack members")]
#[test_case(":not(:in(-[member]-> <-[member]-))", OPEN_STRUCTURE, NO_CUSTOM, true; "empty structure need not return through owner")]
#[test_case(":not(-[member]->)", "structure S with [Mid] { next: S }\n@mixin structure Mid with [Missing] {}", NO_CUSTOM, false; "open empty parent cannot erase known member")]
#[test_case(":not(:root(string))", OPEN_CYCLE, NO_CUSTOM_EDGE, false; "prelude blocks forward edge")]
#[test_case(":not(:in(:root(string) :root(structure)))", OPEN_CYCLE, NO_CUSTOM_REVERSE, false; "prelude gated root blocks reverse edge")]
#[test_case(":in(~>)", OPEN_CYCLE, NO_CUSTOM_EDGE, false; "closure blocks forward edge")]
#[test_case(":in(~>)", OPEN_CYCLE, NO_CUSTOM_REVERSE, false; "closure blocks reverse edge")]
#[test_case(":not(-[member]->)", OPEN_CYCLE, NO_CUSTOM_EDGE, false; "known member blocks forward edge")]
#[test_case(":not(:in(-[member]-> <-[member]-))", OPEN_CYCLE, NO_CUSTOM_REVERSE, false; "known member blocks reverse edge")]
#[test_case(":not(:root(structure))", OPEN_STRUCTURE, NO_CUSTOM, false; "root exclusion blocks named trait")]
#[test_case(":not(:root(structure))", OPEN_STRUCTURE, NO_CUSTOM_EDGE, false; "root blocks forward edge")]
#[test_case(":not(:root(structure))", OPEN_STRUCTURE, NO_CUSTOM_REVERSE, false; "root blocks reverse edge")]
#[test_case(":not(:in(:root(structure)))", OPEN_STRUCTURE, NO_CUSTOM_EDGE, false; "root membership blocks forward edge")]
#[test_case(":not(:in(:root(structure)))", OPEN_STRUCTURE, NO_CUSTOM_REVERSE, false; "root membership blocks reverse edge")]
#[test_case(":topdown(string)", OPEN_OPERATION, NO_CUSTOM_EDGE, false; "impossible seed blocks forward edge")]
#[test_case(":topdown(string)", OPEN_OPERATION, NO_CUSTOM_REVERSE, false; "impossible seed blocks reverse edge")]
#[test_case(":topdown(*, serviceType)", OPEN_OPERATION, NO_CUSTOM_EDGE, false; "exclusion blocks forward edge")]
#[test_case(":topdown(*, serviceType)", OPEN_OPERATION, NO_CUSTOM_REVERSE, false; "exclusion blocks reverse edge")]
#[test_case(":topdown(service)", OPEN_OPERATION, NO_CUSTOM_EDGE, true; "inherited operation keeps forward edge")]
#[test_case(":topdown(service)", OPEN_OPERATION, NO_CUSTOM_REVERSE, true; "inherited operation keeps reverse edge")]
#[test_case(":not(<-[member]- structure)", OPEN_MEMBER, NO_MEMBER_EDGE, false; "owner blocks forward edge")]
#[test_case(":not(<-[member]- structure)", OPEN_MEMBER, NO_MEMBER_REVERSE, false; "owner blocks reverse edge")]
#[test_case(":not(:in(<-[member]- -[member]->))", OPEN_MEMBER, NO_MEMBER_EDGE, false; "owner return blocks forward edge")]
#[test_case(":not(:in(<-[member]- -[member]->))", OPEN_MEMBER, NO_MEMBER_REVERSE, false; "owner return blocks reverse edge")]
#[test_case(":not(<-[member]- union)", OPEN_MEMBER, NO_MEMBER_EDGE, true; "unrelated owner keeps forward edge")]
#[test_case(":not(<-[member]- union)", OPEN_MEMBER, NO_MEMBER_REVERSE, true; "unrelated owner keeps reverse edge")]
fn optional_trait_guaranteed_paths(rule: &str, target: &str, selector: &str, rejected: bool) {
    let body = format!("@trait(selector: \"{rule}\") structure custom {{}}\n@mark {target}");
    check_incomplete_relationship(selector, &body, None, rejected);
}

#[test_case("-[error]->", "server", false; "unfiltered recursive error")]
#[test_case("-[error]-> structure", "server", false; "structure keeps recursive error pin")]
#[test_case("-[error]-> [trait|error]", "server", false; "required trait keeps recursive error pin")]
#[test_case("-[error]-> :test(structure)", "server", false; "predicate keeps recursive error pin")]
#[test_case("-[error]-> :is(structure, blob)", "server", false; "union keeps recursive error pin")]
#[test_case("-[error]-> structure", "client", true; "matching recursive error remains possible")]
fn recursive_error_suffix(body: &str, value: &str, rejected: bool) {
    let selector = format!(
        "operation:test(-[error]-> :is([trait|error=client] :not(< operation :recursive({body}) [trait|error={value}]), [trait|error=server]))"
    );
    check_incomplete_relationship(&selector, MISSING_ERROR, None, rejected);
}

#[test_case("operation:not(-[error]-> [trait|error=client]):not(-[error]-> [id|name=B][trait|error=server])"; "one overlapping endpoint defeats exclusions")]
#[test_case("operation:in(:not(-[error]-> [trait|error=client])) :test(:not(-[error]-> [id|name=B][trait|error=server]))"; "wrapped exclusions overlap on one endpoint")]
#[test_case("operation:test(:not(-[error]-> [trait|error=client]), service) :not(-[error]-> [id|name=B][trait|error=server])"; "local alternative preserves each excluded endpoint")]
#[test_case(GATED_EXCLUSION; "gated alternative preserves each excluded endpoint")]
#[test_case("operation:not(:not(:not(-[error]-> [trait|error=client]))) :not(-[error]-> [id|name=B][trait|error=server])"; "triple negation retains both endpoint pins")]
#[test_case("operation:not(-[error]-> [id|name=A][trait|error=client]) :not(:not(:not(-[error]-> [trait|error=server])))"; "reversed triple negation retains first pin")]
#[test_case("operation:not(:not(operation :not(-[error]-> [trait|error=client]))) :not(-[error]-> [id|name=B][trait|error=server])"; "gated triple negation retains endpoint pins")]
#[test_case("operation:not(:test(:not(:in(:not(-[error]-> [trait|error=client]))))) :not(-[error]-> [id|name=B][trait|error=server])"; "wrapped triple negation retains endpoint pins")]
#[test_case(&format!("operation{}-[error]-> [trait|error=client]{} :not(-[error]-> [id|name=B][trait|error=server])", ":not(".repeat(61), ")".repeat(61)); "deep odd negation retains endpoint pins")]
#[test_case("operation:in(:is(service, :not(-[error]-> [trait|error=client]) [id|name=S])) :not(-[error]-> [id|name=A][trait|error=server])"; "trailing gate preserves excluded endpoints")]
#[test_case("operation:test(:test(operation) :not(-[error]-> [trait|error=server]) :in(operation), blob) :not(-[error]-> [id|name=B][trait|error=client])"; "predicate gates preserve excluded endpoints")]
#[test_case("operation:each(:is(operation, service) :not(-[error]-> [trait|error=client]), service) :not(-[error]-> [id|name=B][trait|error=server])"; "union gate preserves excluded endpoints")]
#[test_case("operation:test(operation :is(:not(-[error]-> [trait|error=client]), service), service) :not(-[error]-> [id|name=B][trait|error=server])"; "nested gated alternatives preserve excluded endpoints")]
#[test_case("operation:test(service :not(-[error]-> [trait|error=client]), blob) :not(-[error]-> [id|name=B][trait|error=client])"; "failed gate still defeats the arm")]
#[test_case("operation:test(-[error]-> :is([id|name=A][trait|error=client], [id|name=B][trait|error=server]))"; "local arms")]
#[test_case("operation:test(:is(-[error]-> [id|name=A][trait|error=client], -[error]-> [id|name=B][trait|error=server]))"; "parallel traversals need same error")]
#[test_case("operation:test(-[error]-> [id|name=A][trait|error=client], -[error]-> [id|name=B][trait|error=server])"; "variadic test needs same error")]
#[test_case("operation:test(:test(-[error]-> [id|name=A][trait|error=client]), :test(-[error]-> [id|name=B][trait|error=server]))"; "nested tests need same error")]
#[test_case("operation:test(-[error]-> [id|name=A] :is([trait|error=client] :not(:root(operation -[error]-> [id|name=B][trait|error=server])), [trait|error=server]))"; "client cannot rule out independent possible server")]
#[test_case("operation:test(-[error]-> [id|name=A] :is([trait|error=client] :not(< operation :recursive(-[error]-> [id|name=B][trait|error=server]) structure), [trait|error=server]))"; "client cannot rule out independent recursive server")]
#[test_case("operation:test(-[error]-> [id|name=A] :is([trait|error=client] :not(< operation :recursive(-[error]-> structure) [id|name=B][trait|error=server]), [trait|error=server]))"; "recursive suffix cannot rule out independent server")]
#[test_case("operation:test(-[error]-> [id|name=A] :not(< operation -[error]-> [id|name=B][trait|error=client] < operation -[error]-> [id|name=A][trait|error=server]))"; "independent client and server remain possible together")]
#[test_case("operation:test(:not(:not(-[error]-> [id|name=A][trait|error=client])), -[error]-> [id|name=B][trait|error=server])"; "double negation needs same error")]
#[test_case("operation:test(:topdown(-[error]-> [id|name=A][trait|error=client]), -[error]-> [id|name=B][trait|error=server])"; "topdown needs same error")]
#[test_case("operation:test(-[error]-> [id|name=A] :is([trait|error=client] :root(operation -[error]-> [id|name=B][trait|error=client]), [trait|error=server]))"; "client pin cannot discharge different root endpoint")]
#[test_case("operation:in(:is(:recursive(-[error]-> [id|name=A][trait|error=client]) < operation, -[error]-> [id|name=B][trait|error=server] < operation))"; "recursive membership needs same error")]
#[test_case("operation:test(:is(:root(operation -[error]-> [id|name=A][trait|error=client]), :root(operation -[error]-> [id|name=B][trait|error=server])))"; "root alternatives need same error")]
#[test_case("operation:test(-[error]-> :is([id|name=A][trait|error=client] < operation, [id|name=B][trait|error=server] < operation))"; "distinct prefixes reach same operation")]
#[test_case("operation:in(-[error]-> :is([id|name=A][trait|error=client], [id|name=B][trait|error=server] < operation) :is(< operation, operation))"; "membership suffix cannot combine independent errors")]
#[test_case(RETURNED_OPERATION; "either error can lead back to operation")]
#[test_case("operation $s(*) $e(-[error]-> [trait|error=client] ${s}) :not(${e} -[error]-> [id|name=A] [trait|error=server])"; "second client can replay the same operation read")]
#[test_case("operation $e(:is(-[error]-> [id|name=A] [trait|error=client], -[error]-> [id|name=B] [trait|error=server]) < operation) [var|e]"; "independent conditions cannot prove captured presence")]
#[test_case("operation $e(-[error]-> [id|name=A] [trait|error=client] < operation) :not(${e} -[error]-> [id|name=B] [trait|error=server])"; "originating client does not constrain another error")]
#[test_case(INDEPENDENT_GATE; "independent pins can satisfy a gated suffix")]
fn separate_errors_cannot_complete_each_others_union(selector: &str) {
    conditional_error_pair(selector, true);
}

#[test_case("operation:test(operation :not(-[error]-> [trait|error=client]), operation) :not(-[error]-> [id|name=B][trait|error=server])"; "alternative bypasses gated exclusion")]
#[test_case("operation:test(operation :not(-[error]-> [id|name=A][trait|error=client]), service) :not(-[error]-> [id|name=B][trait|error=server])"; "gated exclusions on distinct errors remain possible")]
#[test_case("operation:test(operation :not(-[error]-> [trait|error=client]), service) :not(-[error]-> [id|name=B][trait|error=client])"; "repeated gated exclusion permits both servers")]
#[test_case("operation:not(:not(:not(-[error]-> [trait|error=client]))) :not(-[error]-> [id|name=B][trait|error=client])"; "triple negation admits repeated exclusion")]
#[test_case("operation:not(:not(:not(-[error]-> [id|name=A][trait|error=client]))) :not(-[error]-> [id|name=B][trait|error=server])"; "triple negation preserves independent endpoints")]
#[test_case("operation:test(:not(:not(-[error]-> [trait|error=client])), -[error]-> [id|name=B][trait|error=server])"; "even negation retains both pins in a positive union")]
#[test_case("operation:not(:not(-[error]-> :not(-[error]-> [trait|error=client]))) :not(-[error]-> [id|name=B][trait|error=server])"; "nested negation keeps traversal boundary")]
#[test_case(CONFLICTING_GATE; "all nonclient pins rule out every client suffix")]
#[test_case(REVERSED_GATE; "reversed gate rules out every client prefix")]
#[test_case("operation:test(:topdown(:not(-[error]-> [id|name=A][trait|error=client]), -[error]-> [id|name=B][trait|error=server]), -[error]-> [id|name=A][trait|error=client], -[error]-> [id|name=B][trait|error=server])"; "independent topdown guards retain the surviving conjunction")]
fn possible_gated_exclusions(selector: &str) {
    check_unknown_targets(selector, "@mark operation S { errors: [A, B] }", 2);
}

#[test_case(TOPDOWN_EXCLUSION, MISSING_ERROR, true; "the same missing endpoint cannot survive exclusion")]
#[test_case("operation:topdown(:not(-[error]-> [trait|error=server]), -[error]-> [trait|error=client])", MISSING_ERROR, true; "reversed values cannot survive exclusion")]
#[test_case("operation:topdown(*, -[error]-> [trait|error=server])", MISSING_ERROR, true; "a conditional result is not a definite target")]
#[test_case(INHERITED_EXCLUSION, "@mark service S { operations: [O], errors: [Missing] }\noperation O {}", true; "inherited inclusion shares the excluded endpoint")]
#[test_case(TOPDOWN_EXCLUSION, "@mixin operation Base { errors: [Missing] }\n@mark operation S with [Base] {}", true; "mixin error cannot survive topdown exclusion")]
#[test_case("operation:test(:topdown(*, -[error]-> [trait|error=server]), -[error]-> [trait|error=server])", "@mixin operation Base { errors: [Missing] }\n@mark operation S with [Base] {}", false; "mixin error retains complementary topdown witness")]
#[test_case("service:test(:topdown(:test(-[error]-> [trait|error=client], operation :root(service -[error]-> [trait|error=server]))) operation)", "@mark service S { operations: [O], errors: [Missing] }\noperation O {}", false; "local admission complements inherited inclusion")]
fn incomplete_conditional_filters(selector: &str, body: &str, rejected: bool) {
    check_incomplete_relationship(selector, body, None, rejected);
}

#[test_case(CONTRADICTORY_FILTER_ARMS, "@mark operation S { errors: [Missing] }", 1, Some("example#S"); "contradictory arms cannot qualify the operation")]
#[test_case("operation:is(:test(service, -[error]-> [trait|error=client]):not(-[error]-> [trait|error=client]), :test(service, -[error]-> [trait|error=server]):not(-[error]-> [trait|error=server]))", MISSING_ERROR, 1, Some("example#S"); "multi-argument tests retain contradictory guards")]
#[test_case("operation:is(:not(-[error]-> [trait|error=client]):test(-[error]-> [trait|error=client]), :not(-[error]-> [trait|error=server]):test(-[error]-> [trait|error=server]))", MISSING_ERROR, 1, Some("example#S"); "reversed contradictory arms cannot qualify the operation")]
#[test_case("operation:is(:in(-[error]-> [trait|error=client] <-[error]-):test(:not(-[error]-> [trait|error=client])), :in(-[error]-> [trait|error=server] <-[error]-):test(:not(-[error]-> [trait|error=server])))", MISSING_ERROR, 1, Some("example#S"); "wrapped negation conflicts with the membership guard")]
#[test_case("operation:is(:is(:test(-[error]-> [trait|error=client]), service):not(-[error]-> [trait|error=client]), :is(:test(-[error]-> [trait|error=server]), service):not(-[error]-> [trait|error=server]))", MISSING_ERROR, 1, Some("example#S"); "input preserving alternatives retain their neighboring exclusions")]
#[test_case(COMPLEMENTARY_FILTER_ARMS, MISSING_ERROR, 1, None; "compatible arms cover both choices")]
#[test_case("operation:is(:test(service, -[error]-> [trait|error=client]):not(-[error]-> [trait|error=server]), :test(service, -[error]-> [trait|error=server]):not(-[error]-> [trait|error=client]))", MISSING_ERROR, 1, None; "multi-argument tests retain complementary guards")]
#[test_case("operation:is(:test(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=client][trait|documentation]), :test(-[error]-> [trait|error=server]))", MISSING_ERROR, 1, Some("example#S"); "possible documentation prevents a definite client witness")]
#[test_case("operation:is(:test(-[error]-> [trait|error=client]):not(-[error]-> [trait|error=server][trait|documentation]), :test(-[error]-> [trait|error=server]))", MISSING_ERROR, 1, None; "opposite endpoint value rules out possible documentation")]
#[test_case(INDEPENDENT_FILTER_ARMS, "@mark operation S { errors: [A, B] }", 2, Some("example#S"); "independent exclusion leaves the both clients gap")]
#[test_case(&format!("operation:is({INDEPENDENT_FILTER_ARMS}, :test(-[error]-> [id|name=B][trait|error=client]))"), "@mark operation S { errors: [A, B] }", 2, None; "an independent arm covers the remaining gap")]
fn negation_in_guarded_filter_arms(
    selector: &str,
    body: &str,
    unresolved: usize,
    rejected: Option<&str>,
) {
    check_guarded_selection(selector, body, unresolved, rejected);
}

#[test_case(CONTRADICTORY_FILTER_ARMS, "client", Some("example#S"); "client does not satisfy conflicting gates")]
#[test_case(CONTRADICTORY_FILTER_ARMS, "server", Some("example#S"); "server does not satisfy conflicting gates")]
#[test_case(COMPLEMENTARY_FILTER_ARMS, "client", None; "client satisfies its compatible arm")]
#[test_case(COMPLEMENTARY_FILTER_ARMS, "server", None; "server satisfies its compatible arm")]
fn resolved_negation_in_guarded_filter_arms(selector: &str, value: &str, rejected: Option<&str>) {
    check_marked_selector(
        selector,
        &format!("@mark operation S {{ errors: [E] }}\n@error(\"{value}\") structure E {{}}"),
        rejected,
    );
}

#[test_case(" :root([id|name=Z])", "operation A { errors: [E] }\noperation B { errors: [E] }\n@mark string Z", None; "split topdown starts converge on the same output")]
#[test_case("", "@mark operation A { errors: [E] }\noperation B { errors: [E] }", Some("example#A"); "split topdown starts emit distinct outputs")]
#[test_case(" :root([id|name=Z])", "operation A { errors: [E] }\noperation B { errors: [F] }\n@mark string Z", Some("example#Z"); "independent topdown starts can both miss the shared output")]
fn split_topdown_outputs(suffix: &str, body: &str, rejected: Option<&str>) {
    check_guarded_selection(&format!("{SPLIT_TOPDOWN}{suffix}"), body, 2, rejected);
}

#[test_case("B", Some("example#S"); "sibling can have an independent error choice")]
#[test_case("Unreachable", None; "unreachable sibling supplies no choice")]
fn topdown_sibling_choices(name: &str, rejected: Option<&str>) {
    check_guarded_selection(
        &format!(
            "service:test(-[operation]-> [id|name=A] :not([trait|error=client] \
             :test(< service :topdown([id|name={name}][trait|error=server]) [trait|error=server])))"
        ),
        "@mark service S { operations: [A, B] }",
        2,
        rejected,
    );
}

#[test_case(&format!("{SPLIT_TEST}{SPLIT_ROOT}"), SHARED_ERROR, None; "test guards converge at a shared root")]
#[test_case(&format!("[trait|error ?= false]{SPLIT_TEST}[trait|error ?= false]{SPLIT_ROOT}"), SHARED_ERROR, None; "grouped test guards converge at a shared root")]
#[test_case(&format!("operation:not(-[error]-> [trait|error=client]){SPLIT_ROOT}"), SHARED_ERROR, None; "ordinary negation can reach a shared root")]
#[test_case(&format!("[trait|error ?= false]operation:not(-[error]-> [trait|error=client])[trait|error ?= false]{SPLIT_ROOT}"), SHARED_ERROR, None; "grouped ordinary negation can reach a shared root")]
#[test_case(&format!("{SPLIT_IN}{SPLIT_ROOT}"), SHARED_ERROR, None; "membership guards converge at a shared root")]
#[test_case(&format!(":is({SPLIT_TEST}, blob){SPLIT_ROOT}"), SHARED_ERROR, None; "union arm retains test guards through its suffix")]
#[test_case(&format!("string:not(:root({SPLIT_TEST}{SPLIT_ROOT}))"), SHARED_ERROR, Some("example#Z"); "negation sees the guaranteed shared root")]
#[test_case(SPLIT_TEST, "@mark operation A { errors: [E] }\noperation B { errors: [E] }", Some("example#A"); "test guards do not qualify distinct outputs")]
#[test_case(&format!("{SPLIT_TEST}{SPLIT_ROOT}"), "operation A { errors: [E] }\noperation B { errors: [F] }\n@mark string Z", Some("example#Z"); "independent test guards can both miss the shared root")]
fn split_predicate_outputs(selector: &str, body: &str, rejected: Option<&str>) {
    check_guarded_selection(selector, body, 2, rejected);
}

#[test_case(&format!("{SPLIT_TEST}{SPLIT_NOT}{SPLIT_ROOT}"), Some("example#Z"); "direct contradictory guards cannot reach the root")]
#[test_case(&format!("[trait|error ?= false]{SPLIT_TEST}[trait|error ?= false]{SPLIT_NOT}{SPLIT_ROOT}"), Some("example#Z"); "grouped contradictory guards cannot reach the root")]
#[test_case(&format!("[trait|error ?= false]{SPLIT_TEST}[trait|error ?= false]:not(:is([id|name=A] -[error]-> [trait|error=server], [id|name=B] -[error]-> [trait|error=client])){SPLIT_ROOT}"), None; "grouped compatible guards converge at the root")]
#[test_case(&format!(":is({SPLIT_TEST}{SPLIT_NOT}){SPLIT_ROOT}"), Some("example#Z"); "singleton union preserves contradictory guards")]
#[test_case(&format!("operation{SPLIT_NOT}{}{SPLIT_ROOT}", SPLIT_TEST.strip_prefix("operation").unwrap()), Some("example#Z"); "reversed contradictory guards cannot reach the root")]
#[test_case(&format!("{SPLIT_TEST}:not(:is([id|name=A] -[error]-> [trait|error=server], [id|name=B] -[error]-> [trait|error=client])){SPLIT_ROOT}"), None; "compatible guards still converge at the root")]
#[test_case(&format!("operation:not(:is([id|name=A] -[error]-> [trait|error=server], [id|name=B] -[error]-> [trait|error=client])){}{SPLIT_ROOT}", SPLIT_TEST.strip_prefix("operation").unwrap()), None; "reversed compatible guards still converge at the root")]
#[test_case(&format!("{SPLIT_TEST} :root(operation){SPLIT_NOT}{SPLIT_ROOT}"), None; "root can continue through the other operation")]
fn guarded_root_exclusions(selector: &str, rejected: Option<&str>) {
    check_guarded_selection(selector, SHARED_ERROR, 2, rejected);
}

#[test_case("", "", "", Some("example#S"); "ungrouped direct exclusion rejects an unresolved error")]
#[test_case("", "[trait|(length)>=0]", "", Some("example#S"); "grouped direct exclusion rejects an unresolved error")]
#[test_case(" :root(string)", "", "", Some("example#Z"); "ungrouped shared root exclusion rejects an unresolved error")]
#[test_case(" :root(string)", "[trait|(length)>=0]", "", Some("example#Z"); "grouped shared root exclusion rejects an unresolved error")]
#[test_case("", "[trait|(length)>=0]", "client", None; "grouped direct exclusion accepts a resolved client error")]
#[test_case("", "[trait|(length)>=0]", "server", Some("example#S"); "grouped direct exclusion rejects a resolved server error")]
#[test_case(" :root(string)", "[trait|(length)>=0]", "client", None; "grouped shared root exclusion accepts a resolved client error")]
#[test_case(" :root(string)", "[trait|(length)>=0]", "server", Some("example#Z"); "grouped shared root exclusion rejects a resolved server error")]
fn grouped_nested_exclusion(suffix: &str, filter: &str, error: &str, rejected: Option<&str>) {
    let mut body = if suffix.is_empty() {
        "@mark operation S { errors: [E] }".to_owned()
    } else {
        "operation S { errors: [E] }\n@mark string Z".to_owned()
    };
    if !error.is_empty() {
        use std::fmt::Write as _;
        write!(body, "\n@error(\"{error}\") structure E {{}}").unwrap();
    }
    check_guarded_selection(
        &format!(
            "operation:not([trait|error ?= false]{filter}:not(-[error]-> [trait|error=client])){suffix}"
        ),
        &body,
        usize::from(error.is_empty()),
        rejected,
    );
}

#[test_case("", None; "ordinary exclusion after an optional split can reach the root")]
#[test_case(":test(-[error]-> [trait|error=client])", Some("example#Z"); "optional split keeps the exclusion for an earlier positive guard")]
fn optional_choice_preserves_exclusions(prefix: &str, rejected: Option<&str>) {
    check_guarded_selection(
        &format!(
            "operation{prefix} -[input]-> > member > :is([trait|error ?= false], [trait|error], < service) \
             < member < structure <-[input]- :not(-[error]-> [trait|error=client]){SPLIT_ROOT}"
        ),
        "operation S { input: Holder, errors: [E] }\nstructure Holder { x: Other }\n@mark string Z",
        2,
        rejected,
    );
}

#[test_case("@mark ", "", Some("example#S"); "optional split cannot reconcile conflicting guards on the same root exit")]
#[test_case("", "@mark ", None; "optional split preserves an independent guarded root exit")]
fn optional_choice_preserves_distinct_root_exits(
    mark_start: &str,
    mark_other: &str,
    rejected: Option<&str>,
) {
    check_guarded_selection(
        "operation[id|name=S] -[input]-> > member > :is([trait|error ?= false], [trait|error], < service) \
         < member < structure <-[input]- :not(-[error]-> [trait|error=client]) \
         :root(operation) :not(-[error]-> [trait|error=server])",
        &format!(
            "{mark_start}operation S {{ input: Holder, errors: [A] }}\n\
             {mark_other}operation T {{ errors: [B] }}\nstructure Holder {{ x: Other }}"
        ),
        3,
        rejected,
    );
}

#[test_case("server", Some("example#Z"); "opposite exclusions across a root cannot both hold")]
#[test_case("client", None; "repeated exclusions across a root remain satisfiable")]
fn exclusions_join_across_roots(value: &str, rejected: Option<&str>) {
    check_guarded_selection(
        &format!(
            "operation:not(-[error]-> [trait|error=client]) :root(operation) :not(-[error]-> [trait|error={value}]) :root(string)"
        ),
        "operation S { errors: [E] }\n@mark string Z",
        1,
        rejected,
    );
}

#[test_case(":test", "server", Some("example#S"); "nested existence keeps an incompatible exclusion")]
#[test_case(":in", "server", Some("example#S"); "nested membership keeps an incompatible exclusion")]
#[test_case(":test", "client", None; "nested existence permits a repeated exclusion")]
#[test_case(":in", "client", None; "nested membership permits a repeated exclusion")]
fn nested_root_exclusion(predicate: &str, excluded: &str, rejected: Option<&str>) {
    check_guarded_selection(
        &format!(
            "operation{predicate}(:root(operation:not(-[error]-> [trait|error=client]))):not(-[error]-> [trait|error={excluded}])"
        ),
        MISSING_ERROR,
        1,
        rejected,
    );
}

#[test_case(":test", "client", None; "existence retains ordinary evidence through an identity union")]
#[test_case(":in", "client", None; "membership retains ordinary evidence through an identity union")]
#[test_case(":test", "server", Some("example#S"); "identity union cannot hide incompatible existence guards")]
#[test_case(":in", "server", Some("example#S"); "identity union cannot hide incompatible membership guards")]
fn preserving_union_after_nested_exclusion(
    predicate: &str,
    excluded: &str,
    rejected: Option<&str>,
) {
    check_guarded_selection(
        &format!(
            "operation{predicate}(:root(operation:not(-[error]-> [trait|error=client])):is(operation)):not(-[error]-> [trait|error={excluded}])"
        ),
        MISSING_ERROR,
        1,
        rejected,
    );
}

#[test_case("", "B", None; "recursive roots reuse one factored guard")]
#[test_case(":test(:root(operation:not(-[error]-> [trait|error=server])))", "B", None; "recursive roots retain two different satisfiable factors")]
#[test_case(":test(:root(operation:not(-[error]-> [trait|error=server])))", "A", Some("example#S"); "recursive roots retain conflicting factors on one error")]
fn recursive_guard_factors_converge(second: &str, other_error: &str, rejected: Option<&str>) {
    check_guarded_selection(
        &format!(
            "[id|name=S] :recursive(:test(:root(operation:not(-[error]-> [trait|error=client]))){second} :root(operation))"
        ),
        &format!("@mark operation S {{ errors: [A] }}\noperation T {{ errors: [{other_error}] }}"),
        2,
        rejected,
    );
}

#[test_case("B", None; "alternating recursive branches retain distinct factors")]
#[test_case("A", None; "either recursive branch can provide a satisfiable exclusion")]
fn recursive_guard_alternatives_converge(other_error: &str, rejected: Option<&str>) {
    check_guarded_selection(
        "[id|name=S] :recursive(:is(:test(:root(operation:not(-[error]-> [trait|error=client]))) :root(operation), :test(:root(operation:not(-[error]-> [trait|error=server]))) :root(operation)))",
        &format!("@mark operation S {{ errors: [A] }}\noperation T {{ errors: [{other_error}] }}"),
        2,
        rejected,
    );
}

const RECURSIVE_ROOT_EXCLUSION: &str =
    "[id|name=S] :recursive(:root(operation:not(-[error]-> [trait|error=client])))";

#[test_case("[id|name=S]", "@mark operation S { errors: [A] }\noperation T { errors: [B] }"; "distinct missing errors converge with a local suffix")]
#[test_case(":root(string)", "operation S { errors: [A] }\noperation T { errors: [B] }\n@mark string Z"; "distinct missing errors converge with a rooted suffix")]
#[test_case("[id|name=S]", "@mark operation S { errors: [A] }\noperation T { errors: [A] }"; "an error shared by both roots still qualifies")]
#[test_case(":root(string)", "operation S { errors: [A] }\noperation T { errors: [A] }\n@mark string Z"; "a shared error still qualifies a rooted suffix")]
fn recursive_root_exclusions_converge(suffix: &str, body: &str) {
    check_guarded_selection(
        &format!("{RECURSIVE_ROOT_EXCLUSION} {suffix}"),
        body,
        2,
        None,
    );
}

#[test]
fn nested_recursive_root_exclusions_converge() {
    check_guarded_selection(
        "[id|name=S] :recursive(:recursive(:root(operation:not(-[error]-> [trait|error=client])))) :root(string)",
        "operation S { errors: [A] }\noperation T { errors: [B] }\n@mark string Z",
        2,
        None,
    );
}

#[test_case("client", "server", "[id|name=S]", Some("example#S"); "resolved client cannot be a local exit")]
#[test_case("server", "client", "[id|name=S]", None; "resolved server qualifies the local exit")]
#[test_case("client", "server", ":root([id|name=S])", None; "resolved server qualifies the shared root")]
#[test_case("client", "client", ":root([id|name=S])", Some("example#S"); "resolved clients cannot reach the shared root")]
fn resolved_recursive_root_exclusions(a: &str, b: &str, suffix: &str, rejected: Option<&str>) {
    check_marked_selector(
        &format!("{RECURSIVE_ROOT_EXCLUSION} {suffix}"),
        &format!(
            "@mark operation S {{ errors: [A] }}\noperation T {{ errors: [B] }}\n@error(\"{a}\") structure A {{}}\n@error(\"{b}\") structure B {{}}"
        ),
        rejected,
    );
}

#[test]
fn recursive_overlapping_root_exclusions_retain_a_shared_exit() {
    check_guarded_selection(
        "[id|name=S] :recursive(:is(:root(operation[id|name=S,T]:not(-[error]-> [trait|error=client])), :root(operation[id|name=T,U]:not(-[error]-> [trait|error=server])))) :root(string)",
        "operation S { errors: [A] }\noperation T { errors: [B] }\noperation U { errors: [C] }\n@mark string Z",
        3,
        None,
    );
}

#[test_case(256; "256 independent recursive root exits")]
#[test_case(512; "512 independent recursive root exits")]
#[test_case(1024; "1024 independent recursive root exits")]
fn recursive_root_exclusion_scaling(count: usize) {
    let mut body = String::from("@mark operation S0 { errors: [E0] }\n");
    for i in 1..count {
        writeln!(body, "operation S{i} {{ errors: [E{i}] }}").unwrap();
    }
    check_guarded_selection(
        "[id|name=S0] :recursive(:root(operation:not(-[error]-> [trait|error=client]))) [id|name=S0]",
        &body,
        count,
        None,
    );
}

#[test_case("client", "", Some("example#S"); "an isolated positive arm remains conditional")]
#[test_case("client", ":not(-[error]-> [trait|error=server])", Some("example#S"); "duplicate exclusion cannot discharge a positive arm")]
#[test_case("client", ":not(-[error]-> [trait|error=client])", Some("example#S"); "opposite exclusion cannot discharge a positive arm")]
#[test_case("client,server", "", None; "an exhaustive positive arm permits uncertain exclusion")]
#[test_case("client,server", ":not(-[error]-> [trait|error=server])", None; "duplicate exclusion preserves an exhaustive positive arm")]
fn exclusions_preserve_positive_union_arms(values: &str, suffix: &str, rejected: Option<&str>) {
    check_guarded_selection(
        &format!(
            "operation:is(:test(-[error]-> [trait|error={values}]):not(-[error]-> [trait|error=server])){suffix}"
        ),
        MISSING_ERROR,
        1,
        rejected,
    );
}

#[test_case(1, Some("example#Z"); "a shared endpoint cannot satisfy opposite exclusions")]
#[test_case(256, None; "256 independent guarded root inputs")]
#[test_case(512, None; "512 independent guarded root inputs")]
#[test_case(1024, None; "1024 independent guarded root inputs")]
fn shared_root_exclusions_stay_factored(count: usize, rejected: Option<&str>) {
    let mut body = String::from("@mark string Z\n");
    for id in 0..count {
        writeln!(body, "operation S{id} {{ errors: [E{id}] }}").unwrap();
    }
    check_guarded_selection(
        "operation:not(-[error]-> [trait|error=client]) :root(operation):not(-[error]-> [trait|error=server]) :root(string)",
        &body,
        count,
        rejected,
    );
}

#[test_case(1, Some("example#S0"); "one output has conflicting exclusions")]
#[test_case(256, None; "256 independent guarded root exits")]
#[test_case(512, None; "512 independent guarded root exits")]
#[test_case(1024, None; "1024 independent guarded root exits")]
fn distinct_root_exclusions_stay_factored(count: usize, rejected: Option<&str>) {
    let mut body = String::from("@mark ");
    for id in 0..count {
        writeln!(body, "operation S{id} {{ errors: [E{id}] }}").unwrap();
    }
    check_guarded_selection(
        "operation:not(-[error]-> [trait|error=client]) :root(operation):not(-[error]-> [trait|error=server])",
        &body,
        count,
        rejected,
    );
}

#[test_case("operation:not(-[error]-> [trait|error=client]):is(:test(-[error]-> [trait|error=client]), :test(-[error]-> [trait|error=server])) :root(string)"; "preceding exclusion reaches the individual positive arms")]
#[test_case("operation:is(:test(-[error]-> [trait|error=client]), :test(-[error]-> [trait|error=server])):not(-[error]-> [trait|error=client]) :root(string)"; "following exclusion reaches the individual positive arms")]
fn exclusion_keeps_positive_alternatives_separate(selector: &str) {
    check_guarded_selection(
        selector,
        "operation S { errors: [E] }\n@mark string Z",
        1,
        Some("example#Z"),
    );
}

#[test_case(512, false; "512 incompatible root guard pairs")]
#[test_case(2048, false; "2048 incompatible root guard pairs")]
#[test_case(2048, true; "2048 compatible root guard pairs")]
fn shared_root_exclusion_scaling(pairs: usize, compatible: bool) {
    let positive = ":is([id|name ^= A] -[error]-> [trait|error=client], [id|name ^= B] -[error]-> [trait|error=server])";
    let excluded = if compatible {
        ":is([id|name ^= A] -[error]-> [trait|error=server], [id|name ^= B] -[error]-> [trait|error=client])"
    } else {
        positive
    };
    let mut body = String::from("@mark string Z\n");
    for i in 0..pairs {
        writeln!(body, "operation A{i} {{ errors: [E{i}] }}").unwrap();
        writeln!(body, "operation B{i} {{ errors: [E{i}] }}").unwrap();
    }
    check_guarded_selection(
        &format!("operation:test({positive}):not({excluded}) :root(string)"),
        &body,
        2 * pairs,
        (!compatible).then_some("example#Z"),
    );
}

#[test_case(ROOT_NEGATED_TEST; "exhaustive positive leaves ordinary negation uncertain")]
#[test_case("operation:test(-[error]-> [trait|error=client,server]):is(operation):not(-[error]-> [trait|error=client])"; "identity union does not constrain ordinary negation")]
#[test_case("operation:not(-[error]-> [trait|error=client]):is(operation):test(-[error]-> [trait|error=client,server])"; "identity union preserves reversed ordinary negation")]
#[test_case(&format!(":is({ROOT_NEGATED_TEST})"); "wrapped exhaustive positive leaves negation uncertain")]
fn unconditional_positive_with_exclusion(selector: &str) {
    check_incomplete_relationship(selector, MISSING_ERROR, None, false);
}

#[test_case(6, None; "matching pairs cover all three error choices")]
#[test_case(5, Some("example#S"); "omitting BC servers leaves a gap")]
fn mixed_error_coverage(arms: usize, rejected: Option<&str>) {
    let arms = [("A", "B"), ("A", "C"), ("B", "C")]
        .into_iter()
        .flat_map(|(first, second)| {
            ["client", "server"].map(|value| {
                format!(
                    ":test(-[error]-> [id|name={first}][trait|error={value}]) \
                     :test(-[error]-> [id|name={second}][trait|error={value}])"
                )
            })
        })
        .take(arms)
        .collect::<Vec<_>>()
        .join(", ");
    check_guarded_selection(
        &format!("operation:is({arms})"),
        "@mark operation S { errors: [A, B, C] }",
        3,
        rejected,
    );
}

#[test_case(true, None; "narrower copies do not exhaust the mixed budget")]
#[test_case(false, Some("example#S"); "narrower copies cannot fill the absent pair")]
fn subsumed_error_guards(include_last_pair: bool, rejected: Option<&str>) {
    let test = |name, value| format!(":test(-[error]-> [id|name={name}][trait|error={value}])");
    let pairs = [("D", "E"), ("D", "F"), ("E", "F")];
    let mut arms: Vec<_> = pairs
        .into_iter()
        .flat_map(|(first, second)| {
            ["client", "server"]
                .map(|value| format!("{} {}", test(first, value), test(second, value)))
        })
        .collect();
    arms.extend(
        (0..3)
            .map(|i| format!("{} {}", test("A", "client"), arms[i]))
            .collect::<Vec<_>>(),
    );
    if !include_last_pair {
        drop(arms.remove(5));
    }
    check_guarded_selection(
        &format!("operation:is({})", arms.join(", ")),
        "@mark operation S { errors: [A, D, E, F] }",
        4,
        rejected,
    );
}

#[test_case(1024; "1024 distinct guarded operations")]
#[test_case(4096; "4096 distinct guarded operations")]
fn distinct_mixed_topdown_outputs(count: usize) {
    let mut body = String::from("@mark ");
    for index in 0..count {
        writeln!(
            body,
            "operation S{index} {{ errors: [A{index}, B{index}] }}"
        )
        .unwrap();
    }
    check_guarded_selection(
        "operation:topdown(:not(-[error]-> [trait|error=client]))",
        &body,
        2 * count,
        Some("example#S0"),
    );
}

fn check_guarded_selection(selector: &str, body: &str, unresolved: usize, rejected: Option<&str>) {
    let text = marked_selector_source(selector, body);
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let Some((unknown, rest)) = report.diagnostics.split_at_checked(unresolved) else {
        panic!("{report:?}");
    };
    assert!(
        unknown
            .iter()
            .all(|d| matches!(d.kind, DiagnosticKind::UnknownTarget(_))),
        "{report:?}"
    );
    if let Some(expected) = rejected {
        let [error] = rest else { panic!("{report:?}") };
        assert!(
            matches!(&error.kind, DiagnosticKind::InvalidTraitTarget { target, trait_id, .. }
                if target == expected && trait_id == "example#mark"),
            "{report:?}"
        );
        assert_eq!(&text[error.primary.span.clone()], "@mark");
    } else {
        assert!(rest.is_empty(), "{report:?}");
    }
}

#[test_case(GATED_EXCLUSION, "client", "client", Some("example#S"); "gated exclusion rejects two clients")]
#[test_case(GATED_EXCLUSION, "client", "server", Some("example#S"); "gated exclusion rejects client and server")]
#[test_case(GATED_EXCLUSION, "server", "client", Some("example#S"); "gated exclusion rejects server and client")]
#[test_case(GATED_EXCLUSION, "server", "server", Some("example#S"); "gated exclusion rejects two servers")]
#[test_case(CONFLICTING_GATE, "client", "client", None; "conflicting gate accepts two clients")]
#[test_case(CONFLICTING_GATE, "client", "server", None; "conflicting gate accepts client and server")]
#[test_case(CONFLICTING_GATE, "server", "client", None; "conflicting gate accepts server and client")]
#[test_case(CONFLICTING_GATE, "server", "server", None; "conflicting gate accepts two servers")]
#[test_case(REVERSED_GATE, "server", "client", None; "reversed conflicting gate accepts server and client")]
#[test_case(INDEPENDENT_GATE, "server", "client", Some("example#S"); "independent gate rejects server and client")]
fn resolved_error_gates(selector: &str, a: &str, b: &str, rejected: Option<&str>) {
    check_marked_selector(
        selector,
        &format!(
            "@mark operation S {{ errors: [A, B] }}\n@error(\"{a}\") structure A {{}}\n@error(\"{b}\") structure B {{}}"
        ),
        rejected,
    );
}

#[test_case("structure -[mixin]-> structure < member", "structure S with [example#Missing] {}", false; "missing direct mixin shares a compatible member target")]
#[test_case("service -[mixin]-> service < member", "service S with [Missing] {}", true; "missing direct mixin cannot share an incompatible member target")]
#[test_case("operation -[input]-> structure < member", "operation Go { input: Missing }", false; "compatible input and member share the missing structure")]
#[test_case("operation -[error]-> [trait|error] < member", "operation Go { errors: [Missing] }", false; "compatible member shares the required error vertex")]
#[test_case(":root(member > :is([trait|error=client], [trait|error=server] < member)) :is(< member, member)", "operation Go { errors: [Missing] }", false; "shared member root converges")]
#[test_case(":root(member > :is([trait|error=client], [trait|error=server] < member)) member", "operation Go { errors: [Missing] }", true; "shared member root misses client")]
#[test_case("operation -[error]-> :is([trait|error=client], [trait|error=server]) < member", "operation Go { errors: [Missing] }", false; "error union retains shared endpoint for reverse traversal")]
#[test_case("operation -[input]-> structure < member", "operation Go { input: Other }", true; "different missing IDs are disconnected")]
#[test_case("member:test(> :not([trait|error=client] :root(member > [id|name=Other][trait|error=server])))", "structure Second { y: Other }", true; "local error choice does not constrain another endpoint")]
#[test_case("operation -[input]-> structure < member", "operation Go { input: example#Missing }", false; "absolute and relative references share the missing ID")]
#[test_case("service -[operation]-> operation < member", "service Api { operations: [Missing] }", true; "incompatible roles cannot share a missing vertex")]
fn shared_missing_target(selector: &str, relationship: &str, rejected: bool) {
    let text = marked_selector_source(
        selector,
        &format!("{relationship}\nstructure Holder {{ @mark x: Missing }}"),
    );
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let (missing, selectors) = report.diagnostics.split_at(2);
    assert!(
        missing.iter().all(|error| matches!(
            &error.kind, DiagnosticKind::UnknownTarget(id)
                if id == "example#Missing" || id == "example#Other"
        )),
        "{report:?}"
    );
    assert_eq!(selectors.len(), usize::from(rejected), "{report:?}");
    if let [error] = selectors {
        assert!(
            matches!(&error.kind, DiagnosticKind::InvalidTraitTarget {target, ..} if target == "example#Holder$x"),
            "{report:?}"
        );
        assert_eq!(&text[error.primary.span.clone()], "@mark");
    }
}

#[test_case(":is(< resource, resource)", false; "property root converges")]
#[test_case("resource", true; "property root misses client")]
fn shared_error_property(suffix: &str, rejected: bool) {
    let selector = format!(
        ":root(resource -[property]-> :is([trait|error=client], [trait|error=server] < resource)) {suffix}"
    );
    let body =
        "operation Go { errors: [Missing] }\n@mark resource S { properties: { x: Missing } }";
    let text = marked_selector_source(&selector, body);
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let (missing, rest) = report.diagnostics.split_at(3);
    assert_eq!(
        missing
            .iter()
            .filter(
                |d| matches!(&d.kind, DiagnosticKind::UnknownTarget(id) if id == "example#Missing")
            )
            .count(),
        2
    );
    assert!(
        missing
            .iter()
            .any(|d| matches!(&d.kind, DiagnosticKind::InvalidResourceField(name) if name == "x"))
    );
    assert_eq!(rest.len(), usize::from(rejected), "{report:?}");
    if let [error] = rest {
        assert!(
            matches!(&error.kind, DiagnosticKind::InvalidTraitTarget {target, ..} if target == "example#S")
        );
        assert_eq!(&text[error.primary.span.clone()], "@mark");
    }
}

#[test_case("dataType", false; "missing property target is data")]
#[test_case("operation", true; "missing property cannot target an operation")]
fn incomplete_property_target_preserves_independent_errors(kind: &str, rejected: bool) {
    check_incomplete_relationship(
        &format!("resource:test(-[property]-> {kind})"),
        "@mark resource S { properties: { x: Missing } }",
        Some("x"),
        rejected,
    );
}

fn check_incomplete_relationship(
    selector: &str,
    body: &str,
    property: Option<&str>,
    rejected: bool,
) {
    check_missing_references(selector, body, 1, property, rejected);
}

fn check_missing_references(
    selector: &str,
    body: &str,
    count: usize,
    property: Option<&str>,
    rejected: bool,
) {
    let text = marked_selector_source(selector, body);
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let (targets, rest) = report.diagnostics.split_at(count);
    for target in targets {
        assert!(
            matches!(&target.kind, DiagnosticKind::UnknownTarget(id) if id == "example#Missing"),
            "{report:?}"
        );
        assert_eq!(&text[target.primary.span.clone()], "Missing");
    }
    let rest = if let Some(property) = property {
        let (field, rest) = rest.split_first().unwrap();
        assert!(
            matches!(&field.kind, DiagnosticKind::InvalidResourceField(name) if name == property)
        );
        assert_eq!(field.primary, targets[0].primary);
        rest
    } else {
        rest
    };
    if rejected {
        let [error] = rest else { panic!("{report:?}") };
        assert!(
            matches!(&error.kind, DiagnosticKind::InvalidTraitTarget { target, trait_id, .. }
                if target == "example#S" && trait_id == "example#mark"),
            "{report:?}"
        );
        assert_eq!(&text[error.primary.span.clone()], "@mark");
    } else {
        assert!(rest.is_empty(), "{report:?}");
    }
}

#[test]
fn inherited_trait_definition_constrains_applications() {
    let text = "$version: \"2.0\"\nnamespace example\n@trait(selector: \"string\") @mixin structure Base {}\nstructure mark with [Base] {}\n@mark integer Count";
    let document = parse_document(text).unwrap();
    let error = assemble(&[("test", &document)]).unwrap_err();
    assert_eq!(&text[error.span], "@mark");
    assert!(error.message.contains("example#Count"));
}

#[test]
fn directed_input_matches_only_the_selected_member() {
    let document = parse_document(VALID).unwrap();
    let model = assemble(&[("valid", &document)]).unwrap();
    assert_eq!(
        to_json_ast(&model).unwrap(),
        include_str!("../../fixtures/selectors/model.json")
    );
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    let document = parse_document(INVALID).unwrap();
    let report = assemble_with_diagnostics(&[("invalid", &document)]);
    assert_eq!(report.diagnostics.len(), 1);
    let error = &report.diagnostics[0];
    assert_eq!(&INVALID[error.primary.span.clone()], "@key");
    assert!(
        matches!(&error.kind, DiagnosticKind::InvalidTraitTarget { target, trait_id, .. }
        if target == "example.selectors#Reply$name" && trait_id == "example.selectors#key")
    );
}

#[test]
fn interchange_rechecks_mutated_selectors() {
    let document = parse_document(VALID).unwrap();
    let mut model = assemble(&[("valid", &document)]).unwrap();
    let json = to_json_ast(&model)
        .unwrap()
        .replace("-[input]", "-[output]");
    assert!(from_json_ast(&json).unwrap_err().contains("Request$name"));
    drop(
        model
            .traits
            .get_mut("example.selectors#Request$name")
            .unwrap()
            .remove("smithy.api#required"),
    );
    assert!(to_json_ast(&model).is_err());
    assert!(to_idl(&model).is_err());
}

#[test_case("@required string S"; "required outside structure")]
#[test_case("structure S { @length(min: 1) a: Integer }"; "wrong member target")]
#[test_case("@retryable structure S {}"; "missing error trait")]
#[test_case("@uniqueItems list L { member: S }\nstructure S { x: Double }"; "recursive neighbor")]
#[test_case("@noReplace resource R {}"; "missing lifecycle edge")]
#[test_case("structure S { @httpLabel a: String }"; "missing required")]
fn rejects_prelude_target(body: &str) {
    let text = format!("$version: \"2.0\"\nnamespace example\n{body}");
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    assert!(
        matches!(report.diagnostics.as_slice(), [error] if matches!(error.kind, DiagnosticKind::InvalidTraitTarget { .. })),
        "{report:?}"
    );
}

#[test_case("structure > member > string"; "yield target")]
#[test_case("* * :in(* *) *"; "wildcard only sequences preserve input")]
#[test_case("string:test(< member < structure)"; "reverse predicate")]
#[test_case("string:in(:root(structure ~> string))"; "root membership")]
#[test_case("[id|namespace=example][id|name^=s i]"; "id comparison")]
#[test_case("[trait|length|min >= 2]"; "nested attribute")]
#[test_case("[trait|length|min > 1.9999999999999999999999]"; "exact decimal comparison")]
#[test_case("[trait|example#mark]"; "custom trait")]
#[test_case("[id=example#mark] <-[trait]-"; "explicit trait edge")]
#[test_case("[trait|(keys)|namespace=example]"; "trait keys projection")]
#[test_case("[@: @{id} = example#S]"; "current shape scope")]
#[test_case("[@id: 'S' = @{name} && @{namespace} = other, EXAMPLE i]"; "literal lhs and alternatives")]
#[test_case("[@trait|length: @{min} > 1.9999999999999999999999 && @{max} ?= false]"; "numeric and absent relative fields")]
#[test_case("[@: @{id|name} = z, @{id|name}]"; "relative rhs alternative")]
#[test_case("string:test(:root([id=smithy.api#required][trait|documentation *= 'as required']))"; "prelude root documentation")]
#[test_case("string:test(:root([id=smithy.api#http] > member[id|member=method][trait|documentation = 'The HTTP method of the operation.']))"; "prelude member documentation")]
#[test_case("string:test(:root([id=smithy.api#required] -[trait]-> [id=smithy.api#documentation]))"; "prelude documentation edge")]
#[test_case("[id=example#T] :recursive(>) string"; "recursive result")]
#[test_case(&format!("{}string{}", ":test(".repeat(99), ")".repeat(99)); "predicate at nesting limit")]
fn custom_selector_matches_root(selector: &str) {
    check_marked_selector(selector, MARKED_STRING, None);
}

#[test_case(""; "empty")]
#[test_case(":in( )"; "empty membership argument")]
#[test_case("unknown"; "unknown type")]
#[test_case(":not(string, blob)"; "incorrect arity")]
#[test_case("structure > member["; "truncated")]
#[test_case("[trait|foo =]"; "missing value")]
#[test_case("[trait|(fir st)]"; "split property identifier")]
#[test_case("[id|(first)]"; "first is not an id property")]
#[test_case("[trait|'(first)']"; "quoted function is not a trait id")]
#[test_case("[trait|(first) ?= false]"; "first is not a trait map property")]
#[test_case("[id|name = _]"; "underscore only identifier")]
#[test_case("[id = example#1]"; "qualified id starts with digit")]
#[test_case("[trait|range|min > 01]"; "leading zero in number")]
#[test_case("$x()"; "empty capture")]
#[test_case("$x(*) ${x"; "unterminated variable reference")]
#[test_case("${}"; "missing variable name")]
#[test_case("$x(*, string)"; "capture with multiple arguments")]
#[test_case("[trait|range|min > 1e+]"; "incomplete signed exponent")]
#[test_case("[trait|range|min > 1.]"; "missing fractional digits")]
#[test_case("[trait|'not an id' ?= false]"; "invalid quoted trait id")]
#[test_case("[trait|'example#info$']"; "empty quoted member suffix")]
#[test_case("[trait|'example#info$1']"; "invalid quoted member identifier")]
#[test_case("[trait|'example#info$foo$bar']"; "multiple quoted member suffixes")]
#[test_case("[trait|example#info$foo]"; "unquoted member suffix")]
#[test_case("[id|name|( length name )=1]"; "attribute function expects one identifier")]
#[test_case("[service|version|(missing) ?= false]"; "unknown version function")]
#[test_case("[@id @{name} = S]"; "missing scope colon")]
#[test_case("[@:]"; "empty assertion")]
#[test_case("[@: @{} = x]"; "empty relative path")]
#[test_case("[@id: @{bogus} ?= false]"; "unknown relative id property")]
#[test_case("[var|s|id|bogus ?= false]"; "unknown captured id property")]
#[test_case("[var|s|bogus ?= false]"; "unknown captured shape property")]
#[test_case("[var|s|service|bogus ?= false]"; "unknown captured service property")]
#[test_case("[@var|s|trait|(keys): @{bogus} ?= false]"; "unknown captured trait id property")]
#[test_case("[var|s|(first)|id|bogus ?= false]"; "unknown id property after first shape")]
#[test_case("[var|s|id|(first)|bogus ?= false]"; "unknown property after first id")]
#[test_case("[@var|s: @{id|bogus} ?= false]"; "unknown scoped captured property")]
#[test_case("[@var|s|id: @{name} = @{bogus}]"; "unknown scoped captured rhs")]
#[test_case("[@var|s|id: @{(first)|name}=A]"; "scoped id already consumes projection")]
#[test_case("[@: @{var|s|var|t|id|bogus} ?= false]"; "nested captured id property")]
#[test_case("[@: @{id = x]"; "unclosed relative path")]
#[test_case("[@: @{id|} = x]"; "trailing relative separator")]
#[test_case("[@: @{id}]"; "missing assertion operator")]
#[test_case("[@: @{id} = ]"; "missing assertion rhs")]
#[test_case("[@: a = b,]"; "trailing assertion comma")]
#[test_case("[@: a = a & b = b]"; "single ampersand")]
#[test_case("[@: a = a &&]"; "dangling conjunction")]
#[test_case("[@: a {>} b]"; "invalid set operator")]
#[test_case("operation -[]->"; "empty relationship")]
#[test_case("operation -[error,]->"; "missing relationship after comma")]
#[test_case("operation <-[not-valid]-"; "malformed relationship identifier")]
#[test_case(&format!("{}*{}", ":test(".repeat(100), ")".repeat(100)); "depth limit")]
fn malformed_definition_is_reported_once(selector: &str) {
    let _ = check_malformed_selector(selector, "@mark string A\n@mark string B");
}

#[test]
fn unused_definition_with_invalid_trait_key() {
    assert_eq!(
        check_malformed_selector("[trait|'not an id' ?= false]", "string S"),
        7
    );
}

#[test_case("[trait|1]", 7; "numeric trait key")]
#[test_case("[trait|'bad..ns#info']", 7; "invalid quoted trait namespace")]
#[test_case("[@trait: @{'bad..ns#info'} = x]", 11; "invalid scoped trait namespace")]
#[test_case("[@trait: @{1} = x]", 11; "numeric scoped trait key")]
#[test_case("[@: x = @{trait|  1}]", 18; "relative trait path with whitespace")]
#[test_case("[@var|s|trait: @{'example#Foo$bar$baz'} = x]", 17; "invalid member ID in captured trait scope")]
#[test_case("[@var|s|trait: @{'Foo$1'} = x]", 17; "invalid relative member ID in captured trait scope")]
#[test_case("[id = @{id}]", 6; "relative operand outside scope")]
fn invalid_attribute_offset(selector: &str, expected: usize) {
    assert_eq!(check_malformed_selector(selector, "string S"), expected);
}

fn check_malformed_selector(selector: &str, body: &str) -> usize {
    let text = marked_selector_source(selector, body);
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    match report.diagnostics.as_slice() {
        [error] if let DiagnosticKind::InvalidTraitSelector { offset, .. } = error.kind => offset,
        _ => panic!("{report:?}"),
    }
}

#[test_case("structure > member:test(> string)"; "predicate keeps member")]
#[test_case(":unknown(*)"; "unknown function yields nothing")]
#[test_case("string[trait|example#missing]"; "missing attribute")]
#[test_case("[@trait|example#missing: @{a} ?= false]"; "absent scope cannot match absence")]
#[test_case("[@: @{id|name} = s i && @{id|name} = s]"; "case flag limited to assertion")]
#[test_case("[@: @{id|member} != x]"; "missing operand fails inequality")]
#[test_case("string >"; "empty traversal")]
fn custom_selector_excludes_root(selector: &str) {
    check_marked_selector(selector, MARKED_STRING, Some("example#S"));
}

#[test]
fn cross_file_applications_share_a_selector() {
    let definitions = parse_document("$version: \"2.0\"\nnamespace example\n@trait(selector: \"structure > member[trait|required]\") structure a {}\n@trait(selector: \"structure > member[trait|required]\") structure b {}\nstructure S { x: String y: String }").unwrap();
    let applications = parse_document("$version: \"2.0\"\nnamespace example\napply S$x { @a @b }\napply S$x @required\napply S$y { @a @b }").unwrap();
    let report =
        assemble_with_diagnostics(&[("applied", &applications), ("defined", &definitions)]);
    assert_eq!(report.diagnostics.len(), 2);
    assert!(report.diagnostics.iter().all(|error| error.primary.source == "applied" &&
        matches!(&error.kind, DiagnosticKind::InvalidTraitTarget {target, ..} if target == "example#S$y")));
}

#[test_case("member:test(> string)", "", false; "missing target could be a string")]
#[test_case("member $m(*) :test(> string [var|m|id|member=x])", "", false; "typed recovery reads captured member")]
#[test_case("member $m(*) :test(> string [var|m|id|member=y])", "", true; "typed recovery preserves captured name mismatch")]
#[test_case("member $target(> operation) [var|target]", "", true; "typed recovery cannot capture an operation target")]
#[test_case("member:test(> enum [trait|enum])", "", false; "generic member enum probe supplies synthetic trait")]
#[test_case("member:test(> intEnum [trait|enum])", "", true; "integer enum probe has no synthetic trait")]
#[test_case("member:test(> :not([trait|error]))", "", true; "generic member cannot assume optional error absence")]
#[test_case("member:not(>)", "", true; "declared member has an edge")]
#[test_case("member:not(> dataType)", "", true; "declared member target is data")]
#[test_case("member:not(> string)", "", false; "declared member target might not be string")]
#[test_case("member:test(> string)", "@length(min: 2) ", false; "dependent prelude length selector is also deferred")]
#[test_case("member[id|member=y]", "", true; "member name mismatch is independent")]
#[test_case("member:test(> string)[id|member=y]", "", true; "missing target cannot change the member name")]
#[test_case("member:test(> operation)", "", true; "member target cannot be an operation")]
fn unresolved_member_preserves_independent_errors(
    selector: &str,
    annotations: &str,
    rejected: bool,
) {
    check_unresolved_member(
        selector,
        &format!("structure S {{ {annotations}@mark x: Missing }}"),
        DiagnosticKind::UnknownTarget,
        rejected,
    );
}

const IDENTIFIER_MEMBER: &str = "resource -[identifier]-> string < member";
const BOUND_MISSING: &str = "resource R {identifiers: {x: Missing}}\nstructure S for R {@mark $x}";
// A rejected local override drops its annotations. Apply to the inherited member.
const MIXED_MISSING: &str = "resource R {identifiers: {x: Missing}}\n@mixin structure Base {x: Integer}\nstructure S for R with [Base] {$x}\napply S$x @mark";

#[test_case(IDENTIFIER_MEMBER, BOUND_MISSING, false; "identifier and elision share a reverse edge")]
#[test_case("member:test(> integer)", BOUND_MISSING, true; "missing identifier retains string restriction")]
#[test_case("member:test(> [id=example#Missing])", BOUND_MISSING, false; "elision retains provider id")]
#[test_case("member:test(> [id=example#Other])", BOUND_MISSING, true; "elision cannot match another id")]
#[test_case(IDENTIFIER_MEMBER, "resource R {identifiers: {x: Missing}}\n@mixin structure Base for R {$x}\nstructure S with [Base] {@mark $x}", false; "mixin transmits unresolved resource identifier")]
#[test_case("member:test(> integer)", "resource R {identifiers: {x: Missing}}\n@mixin structure Base for R {$x}\nstructure S with [Base] {}\napply S$x @mark", true; "inherited identifier excludes integer")]
#[test_case(IDENTIFIER_MEMBER, MIXED_MISSING, true; "missing resource cannot replace resolved mixin edge")]
#[test_case("member:test(> integer)", MIXED_MISSING, false; "resolved mixin keeps its integer target")]
fn missing_identifier_elision(selector: &str, body: &str, rejected: bool) {
    check_unresolved_member(selector, body, DiagnosticKind::UnknownTarget, rejected);
}

#[test_case(IDENTIFIER_MEMBER, false; "explicit member shares missing identifier")]
#[test_case("member:test(> integer)", true; "explicit member respects identifier restriction")]
fn explicit_missing_identifier(selector: &str, rejected: bool) {
    let text = marked_selector_source(selector, &BOUND_MISSING.replace("$x", "x: Missing"));
    let doc = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &doc)]);
    let [member, resource, rest @ ..] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        member.kind,
        DiagnosticKind::UnknownTarget("example#Missing".into())
    );
    assert_eq!(resource.kind, member.kind);
    assert_ne!(resource.primary, member.primary);
    check_member_selector(&text, rest, rejected);
}

#[test_case("resource -[property]-> dataType < member", false; "property shares unresolved endpoint")]
#[test_case("member:test(> integer)", false; "property is not restricted to strings")]
#[test_case("member:test(> [id=example#Other])", true; "property retains its own identity")]
fn missing_property_elision(selector: &str, rejected: bool) {
    let text = marked_selector_source(
        selector,
        "resource R {properties: {x: Missing}}\nstructure S for R {@mark $x}",
    );
    let doc = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &doc)]);
    let [unknown, unused, rest @ ..] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        unknown.kind,
        DiagnosticKind::UnknownTarget("example#Missing".into())
    );
    assert_eq!(
        unused.kind,
        DiagnosticKind::InvalidResourceField("x".into())
    );
    assert_eq!(unknown.primary, unused.primary);
    check_member_selector(&text, rest, rejected);
}

#[test_case("identifiers: {x: Missing} properties: {x: Other}", "example#Missing"; "distinct unresolved fields cannot choose identifier")]
#[test_case("identifiers: {x: Missing} properties: {x: Other}", "example#Other"; "distinct unresolved fields cannot choose property")]
#[test_case("identifiers: {x: Integer}", "smithy.api#Integer"; "invalid prelude identifier supplies no identity")]
#[test_case("identifiers: {x: data#Secret}", "data#Secret"; "private identifier supplies no identity")]
#[test_case("identifiers: {x: data#Number}", "data#Number"; "invalid declared identifier supplies no identity")]
fn rejected_elision_has_no_provider_id(fields: &str, id: &str) {
    let text = marked_selector_source(
        &format!("member:test(> [id={id}])"),
        &format!("resource R {{{fields}}}\nstructure S for R {{@mark $x}}"),
    );
    let doc = parse_document(&text).unwrap();
    let data =
        parse_document("$version: \"2.0\"\nnamespace data\n@private string Secret\ninteger Number")
            .unwrap();
    let report = assemble_with_diagnostics(&[("test", &doc), ("data", &data)]);
    let (selector, providers) = report.diagnostics.split_last().unwrap();
    assert!(!providers.is_empty(), "{report:?}");
    check_member_selector(&text, std::slice::from_ref(selector), true);
}

#[test_case("Missing", "Other", false; "candidate cannot replace unresolved canonical identifier")]
#[test_case("Other", "Missing", true; "candidate cannot supply unresolved canonical identifier")]
#[test_case("Integer", "Missing", true; "candidate cannot name a rejected canonical identifier")]
fn elided_provider_isolation(first: &str, other: &str, rejected: bool) {
    let text = marked_selector_source(
        "member:test(> [id=example#Missing])",
        &format!("resource R {{identifiers: {{x: {first}}}}}\nstructure S for R {{@mark $x}}"),
    );
    let doc = parse_document(&text).unwrap();
    let candidate = parse_document(&format!("$version: \"2.0\"\nnamespace example\nresource T {{identifiers: {{x: {other}}}}}\nstructure S for T {{$x}}")).unwrap();
    let report = assemble_with_diagnostics(&[("test", &doc), ("candidate", &candidate)]);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|d| matches!(d.kind, DiagnosticKind::UnknownTarget(_)))
            .count(),
        if first == "Integer" { 1 } else { 2 },
        "{report:?}"
    );
    let selectors: Vec<_> = report
        .diagnostics
        .into_iter()
        .filter(|d| matches!(d.kind, DiagnosticKind::InvalidTraitTarget { .. }))
        .collect();
    check_member_selector(&text, &selectors, rejected);
}

#[test_case("structure S with [Base] { @mark $x }", "Missing", false; "elided member retains missing supplier id")]
#[test_case("structure S with [Base] {}\napply S$x @mark", "Missing", false; "apply retains missing supplier id")]
#[test_case("@mixin structure Mid with [Base] { $x }\nstructure S with [Mid] { @mark $x }", "Missing", false; "transitive elision retains missing supplier id")]
#[test_case("structure S with [Base] { @mark $x }", "Other", true; "missing supplier cannot match another id")]
fn inherited_missing_target(body: &str, name: &str, rejected: bool) {
    check_unresolved_member(
        &format!("member:test(> [id=example#{name}])"),
        &format!("@mixin structure Base {{ x: Missing }}\n{body}"),
        DiagnosticKind::UnknownTarget,
        rejected,
    );
}

#[test_case("member:not(>)", true; "rejected spelling still declares a target")]
#[test_case("member:test(> [id=example#Missing])", true; "rejected spelling does not supply an id")]
#[test_case("member:not(> operation)", false; "rejected spelling does not supply an operation")]
fn rejected_member_target(selector: &str, rejected: bool) {
    check_unresolved_member(
        selector,
        "operation Missing {}\nstructure S { @mark x: Missing }",
        DiagnosticKind::InvalidMemberTarget,
        rejected,
    );
}

fn check_unresolved_member(
    selector: &str,
    body: &str,
    expected: fn(String) -> DiagnosticKind,
    rejected: bool,
) {
    let text = marked_selector_source(selector, body);
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let (missing, rest) = report.diagnostics.split_first().unwrap();
    assert_eq!(
        missing.kind,
        expected("example#Missing".into()),
        "{report:?}"
    );
    assert_eq!(&text[missing.primary.span.clone()], "Missing");
    check_member_selector(&text, rest, rejected);
}

fn check_member_selector(
    text: &str,
    rest: &[rusty_smithy_interpreter::Diagnostic],
    rejected: bool,
) {
    if rejected {
        let [error] = rest else { panic!("{rest:?}") };
        assert!(
            matches!(&error.kind, DiagnosticKind::InvalidTraitTarget { target, trait_id, .. }
                if target == "example#S$x" && trait_id == "example#mark"),
            "{rest:?}"
        );
        assert_eq!(&text[error.primary.span.clone()], "@mark");
    } else {
        assert!(rest.is_empty(), "{rest:?}");
    }
}

#[test_case("service[service|version='1'] -[resource]-> resource -[read]-> operation"; "service and lifecycle")]
#[test_case("operation :not(-[input,output]->)"; "omitted io excludes unit")]
#[test_case("operation :not(> [trait|trait])"; "unlabeled traversal excludes traits")]
fn service_graph_selects_operation(selector: &str) {
    let text = format!(
        "$version: \"2.0\"\nnamespace example\n@trait(selector: \"{selector}\") structure mark {{}}\nservice Api {{ version: \"1\" resources: [R] }}\nresource R {{ read: Get }}\n@readonly @mark operation Get {{}}"
    );
    let document = parse_document(&text).unwrap();
    assert!(
        assemble(&[("test", &document)])
            .unwrap()
            .traits
            .contains_key("example#Get")
    );
}

#[test_case("service :topdown([id|name=Api]) operation", "Get", true; "ordinary operation inherits qualification")]
#[test_case("service :topdown(*) operation", "Read", false; "lifecycle operation excluded from topdown")]
#[test_case("service :topdown(*) operation", "Query", false; "collection operation excluded from topdown")]
#[test_case("resource -[collectionOperation]-> operation", "Query", true; "direct collection operation edge")]
#[test_case("resource -[operation]-> operation", "Query", false; "collection edge is not ordinary operation edge")]
#[test_case("resource -[future]->", "Get", false; "unknown relationship emits nothing")]
#[test_case("resource -[future,read]->", "Read", true; "unknown label does not suppress known label")]
#[test_case("operation <-[future,read]-", "R", true; "reverse unknown and known labels")]
#[test_case("resource -[bound]->", "Api", true; "deprecated resource owner")]
#[test_case("service:in(-[resource]-> -[bound]->)", "Api", true; "membership follows resource back to owner")]
#[test_case("operation:in(<-[operation]- -[instanceOperation]->)", "Get", true; "membership follows synthesized instance binding")]
#[test_case("resource:in(-[operation]-> <-[instanceOperation]-)", "R", false; "membership cannot synthesize reverse instance bindings")]
#[test_case("resource <-[bound]-", "Api", true; "deprecated bound ignores direction")]
#[test_case("operation -[bound]->", "R", false; "operations do not emit bound")]
#[test_case("resource -[instanceOperation]->", "Read", true; "instance lifecycle binding")]
#[test_case("resource -[instanceOperation]->", "Get", true; "ordinary instance binding")]
#[test_case("resource -[instanceOperation]->", "Query", false; "collection is not an instance binding")]
#[test_case("operation <-[instanceOperation]-", "R", false; "instance binding starts at resource only")]
#[test_case("resource -[bound,instanceOperation,collectionOperation]->", "Query", true; "synthetic and regular labels coexist")]
#[test_case("resource >", "Api", false; "unlabeled edge excludes synthetic bound")]
fn service_containment_selector(selector: &str, marked: &str, accepted: bool) {
    let body = format!(
        "service Api {{ resources: [R] }}\nresource R {{ identifiers: {{ id: String }} operations: [Get] read: Read collectionOperations: [Query] }}\n\
         operation Get {{ input := {{ @required id: String }} }}\n\
         @readonly operation Read {{ input := {{ @required id: String }} }}\n\
         operation Query {{ input := {{}} }}\napply {marked} @mark",
    );
    let target = format!("example#{marked}");
    check_marked_selector(selector, &body, (!accepted).then_some(target.as_str()));
}

const NULL_DOCUMENT_TRAIT: &str = "@trait document info\n@info(null) @mark string S";
const SELF_CYCLE: &str = "@mark structure A { a: A }\nstructure B { a: A }";
const FUNCTION_NAMED_KEYS: &str = "@trait document info\n@info({\"(length)\": \"yes\", \"(keys)\": \"key\", \"(values)\": \"value\"}) @mark string S";
const MIXED_UNION: &str = ":is(:root(string[id|name^=S]), string[trait|sensitive])";
const RECURSIVE_MIXED_UNION: &str =
    ":recursive(:is(:root(string[id|name^=S]), string[trait|sensitive]))";

#[test_case(&format!("string:in({MIXED_UNION})"), "@mark string S", None; "membership matches cached arm")]
#[test_case(&format!("string:in({MIXED_UNION})"), "@sensitive @mark string X", None; "membership matches local arm")]
#[test_case(&format!("string:in({MIXED_UNION})"), "string S\n@mark string X", Some("example#X"); "a nonempty union can miss membership")]
#[test_case(&format!("string:test({MIXED_UNION})"), "string S\n@mark string X", None; "existence matches a different shape")]
#[test_case("string:not(:each(:root(blob[id|name=Missing]), integer))", MARKED_STRING, None; "negated existence when both arms miss")]
#[test_case(&format!("string:in(blob {MIXED_UNION})"), MARKED_STRING, Some("example#S"); "an empty prefix never reaches the union")]
#[test_case(&format!("string:in({MIXED_UNION} [trait|sensitive])"), "@mark string S", Some("example#S"); "a later step filters the union result")]
#[test_case(&format!("string:in({RECURSIVE_MIXED_UNION})"), "@sensitive @mark string X", None; "recursive membership matches local arm")]
#[test_case(&format!("string:in({RECURSIVE_MIXED_UNION})"), "string S\n@mark string X", Some("example#X"); "recursive result can miss membership")]
#[test_case(&format!("string:in(blob {RECURSIVE_MIXED_UNION})"), MARKED_STRING, Some("example#S"); "empty prefix never reaches recursion")]
#[test_case(&format!("string:test({RECURSIVE_MIXED_UNION})"), "string S\n@mark string X", None; "recursive existence can match a different shape")]
#[test_case("string:in(:recursive(:is(:root([id|name=Start]), >)))", "@mark string X\nstructure Start { next: Middle }\nstructure Middle { next: X }", None; "fixed seed expands through the varying arm")]
#[test_case("string:in(:recursive(:each(:is(:root([id|name=Start]), >)) [id|namespace=example]))", "@mark string X\nstructure Start { next: Middle }\nstructure Middle { next: X }", None; "fixed closure composes with wrappers and a suffix")]
#[test_case("string:in(:recursive(:recursive(:each(:root([id|name=Start]), >))))", "@mark string X\nstructure Start { next: X }", None; "nested recursion shares fixed output")]
#[test_case(&format!("string:in(string {MIXED_UNION} string)"), "@mark string S", None; "nonempty prefix reaches the cached arm")]
#[test_case(&format!("string:in(string {MIXED_UNION} string)"), "@mark @sensitive string X", None; "nonempty prefix reaches the local arm")]
#[test_case(&format!("string:in(blob {MIXED_UNION} string)"), "@mark string S", Some("example#S"); "empty prefix gates the cached arm with a suffix")]
#[test_case(&format!("string:in(:each(string {MIXED_UNION}, blob) [trait|sensitive])"), "@sensitive @mark string X", None; "nested local arm passes the outer suffix")]
#[test_case(&format!("string:in(:each(blob {MIXED_UNION}, blob) string)"), "@mark string S", Some("example#S"); "empty prefix gates a nested rooted arm")]
#[test_case(&format!("string:in(:each(string {MIXED_UNION}, blob) string)"), "string S\n@mark string X", Some("example#X"); "nested cached arm must contain the original input")]
#[test_case(&format!("string:in(:each(string {MIXED_UNION}, blob) [trait|sensitive])"), "@mark string S", Some("example#S"); "outer suffix filters the nested cached arm")]
#[test_case(&format!(":each([id|name=Other] {MIXED_UNION}, blob) string"), "string Other\n@mark string S", None; "set consumer retains the nested rooted result")]
#[test_case("structure:in(> :is(:root([id|name=S]), member) *)", "@mark structure S { x: String }", None; "membership still tests the input before traversal")]
#[test_case("structure:in(> :is(:root([id|name=S]), member) *)", "@mark structure T { x: String }\nstructure S {}", Some("example#T"); "membership can miss after the prefix changes shapes")]
#[test_case("structure:in(> :is(:root(string), member) member :root([id|name=S]))", "@mark structure S { x: String }", None; "varying prefix gates a fixed suffix for the original input")]
#[test_case("structure:in(> :is(:root(string), member) member :root([id|name=S]))", "@mark structure S {}", Some("example#S"); "empty prefix cannot reach a fixed suffix")]
#[test_case("structure:in(> :is(:root(string), member) member :root([id|name=T]))", "@mark structure S { x: String }\nstructure T {}", Some("example#S"); "a nonempty fixed suffix can miss the original input")]
#[test_case("string:in(:recursive(:each(:root(blob[id|name=Missing]), :is(blob, string[trait|sensitive]) string :root([id|name=S]))))", "@sensitive @mark string S", None; "recursion reaches the gated suffix through the varying arm")]
#[test_case("string:in(:recursive(:each(:root(blob[id|name=Missing]), :is(blob, string[trait|sensitive]) string :root([id|name=S]))))", "@mark string S", Some("example#S"); "recursion cannot treat a gated suffix as an unconditional result")]
#[test_case("string:in(:is(:root(blob[id|name=Missing]), blob) :is(:root(string), string[trait|sensitive]) string)", MARKED_STRING, Some("example#S"); "empty mixed stage gates the second root")]
#[test_case("string:in(:recursive(:is(blob :is(:root(string), string[trait|sensitive]) string, blob)))", MARKED_STRING, Some("example#S"); "recursive frontier misses gate")]
#[test_case(&format!("string:in(:recursive(:is(string {MIXED_UNION} string, blob)))"), "string S\n@mark string X", Some("example#X"); "recursive gated root misses original input")]
#[test_case(&format!("[id|name=X] :recursive(:is(string {MIXED_UNION} string, blob))"), "@mark string S\n@sensitive @mark string X", None; "recursive set retains gated root and local output")]
#[test_case("string:in(:recursive(:is(string :root([id|name=A]), >)))", "@mark string X\nstructure A { x: X }", None; "gated seed reaches input through local edges")]
#[test_case("string:in(:recursive(:is(string :root([id|name=A]), structure :root([id|name=X]))))", "@mark string X\nstructure A {}", None; "fixed closure reaches another gated seed")]
fn mixed_union_predicate(selector: &str, body: &str, rejected: Option<&str>) {
    check_marked_selector(selector, body, rejected);
}

#[test_case("1e3", "1000.0"; "exponent spelling retained first")]
#[test_case("1000.0", "1e3"; "plain spelling retained first")]
fn merged_numbers_have_stable_selector_text(first: &str, second: &str) {
    let body = format!("@range(min: {first}) @mark bigDecimal S\napply S @range(min: {second})");
    let text = marked_selector_source("[trait|range|min = 1000.0]", &body);
    let document = parse_document(&text).unwrap();
    let model = assemble(&[("test", &document)]).unwrap();
    let json = to_json_ast(&model).unwrap();
    assert!(json.contains(&format!("\"min\":{first}")));
    assert_eq!(from_json_ast(&json).unwrap(), model);
}

#[test_case("[trait|range|min ^= '9.007199254740993125']", "9007199254740993.12500", None; "prefix uses exact digits")]
#[test_case("[trait|range|min $= '.125']", "1234.12500", None; "suffix omits redundant zeroes")]
#[test_case("[trait|range|min *= 'e+401' i]", "10.00e400", None; "scientific text is normalized")]
#[test_case("[trait|range|min = '1E+3']", "1e3", Some("example#S"); "string comparison keeps operand spelling")]
#[test_case("[trait|range|min = 0.0]", "-0e10", None; "decimal negative zero is stable")]
#[test_case("$s(*) [var|s|trait|range|min = 1000.0]", "1e3", None; "captured trait number uses canonical text")]
#[test_case("[trait|range|min = 0]", "-0", None; "integer negative zero is stable")]
#[test_case("[trait|range|min = -1E-1000000000000000000000000000000000000000]", "-0.10e-999999999999999999999999999999999999999", None; "unbounded negative exponent borrows")]
#[test_case("[trait|range|min = 1E+1000000000000000000000000000000000000000]", "10e999999999999999999999999999999999999999", None; "unbounded positive exponent carries")]
#[test_case("[trait|range|min > 9007199254740993.125000000000000000001]", "9007199254740993.125000000000000000002", None; "ordering does not round")]
fn number_node_comparisons(selector: &str, number: &str, rejected: Option<&str>) {
    check_marked_selector(
        selector,
        &format!("@range(min: {number}) @mark bigDecimal S"),
        rejected,
    );
}

#[test_case("enum > member :not(>)", "enum E { @mark X }", None; "enum member has no outgoing target")]
#[test_case("[trait|enum]", "@mark enum E { X }", None; "enum exposes synthetic trait")]
#[test_case("enum $e(*) [var|e|trait|enum] [@var|e: @{trait|smithy.api#enum|(values)|value}=X]", "@mark enum E { X }", None; "captured enum supports both aliases")]
#[test_case("enum [trait|enum = ''][trait|enum|(values) = '']", "@mark enum E { X }", None; "resolved enum list and entry compare as empty text")]
#[test_case("enum [trait|enum != '']", "@mark enum E { X }", Some("example#E"); "resolved enum list fails unequal empty text")]
#[test_case("enum [trait|enum|(values) != '']", "@mark enum E { X }", Some("example#E"); "resolved enum entry fails unequal empty text")]
#[test_case("[trait|enum|(values)|name=X][trait|enum|(values)|value=X][trait|enum|(values)|(length)=2]", "@mark enum E { X }", None; "implicit enum entry has two required fields")]
#[test_case("[trait|enum|(values)|name=LONG][trait|enum|(values)|value=wire][trait|enum|(values)|(length)>2]", "@mark enum E { @deprecated LONG = \"wire\"\n}", None; "explicit enum entry has distinct wire and optional field")]
#[test_case("[trait|smithy.api#enum|(values)|value=x]", "@mark enum E { X = \"x\"\n}", None; "qualified enum projects explicit value")]
#[test_case(ENUM_A, "@mixin enum Missing { A = \"Z\"\n}\n@mixin enum Known { A }\n@mark enum S with [Missing, Known] {}", None; "resolved inferred enum overrides explicit value")]
#[test_case(ENUM_A, "@mixin enum Missing { A = \"Z\"\n}\n@mixin enum Known { A }\n@mark enum S with [Known, Missing] {}", Some("example#S"); "resolved explicit enum overrides inferred value")]
#[test_case(NO_INPUT_REQUIRED, "@mixin structure Base { @required x: String }\nstructure Input with [Base] {}\n@mark operation S { input: Input }", None; "required on inherited member does not apply to input")]
#[test_case("[trait|(length)=1]", "@mark enum E { X }", Some("example#E"); "synthetic trait contributes to count")]
#[test_case("[trait|(keys)=smithy.synthetic#enum][trait|(length)=2]", "@mark enum E { X }", None; "synthetic key counted once")]
#[test_case("[trait|enum]", "@mark intEnum E { X = 1\n}", Some("example#E"); "integer enum has no synthetic trait")]
#[test_case("enum:not([trait|enum|(length)>1])[trait|smithy.api#enum|(length)=1]", "@mark enum E { Y }", None; "complete enum has exact array length")]
#[test_case("enum:test(-[mixin]-> [trait|enum][trait|mixin][trait|(length)=2])", "@mixin enum Base { X }\n@mark enum E with [Base] { Y }", None; "complete enum mixin exposes both keys")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member='\u{212A}' i])", "@mixin enum Missing { K }\n@mark enum S with [Missing] { Y }", Some("example#S"); "folded Kelvin name matches a resolved K")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id='example#Missing$\u{212A}' i])", "@mixin enum Missing { K }\n@mark enum S with [Missing] { Y }", Some("example#S"); "folded Kelvin ID matches a resolved K")]
#[test_case("enum:not(-[mixin]-> -[member]-> [id|member='\u{212A}'])", "@mixin enum Missing { K }\n@mark enum S with [Missing] { Y }", None; "sensitive Kelvin name does not match a resolved K")]
#[test_case("enum:test([trait|enum|(values)|documentation=old])", "@mixin enum First { @documentation(\"old\") Y }\n@mixin enum Later { @documentation(\"new\") Y }\n@mark enum E with [First, Later] {}", Some("example#E"); "resolved later parent replaces synthetic documentation")]
#[test_case("[trait|enum|(values)|value=legacy][trait|smithy.api#enum|(values)|value=legacy]:not([trait|(keys)=smithy.synthetic#enum])", "@enum([{value: \"legacy\"}]) @mark string E", None; "ordinary enum alias falls back to legacy trait")]
#[test_case("[id|name|(length)|(length)=1]", "@mark string S", None; "repeated name length")]
#[test_case("[id|name|(length)|(length)=1]", "@mark string LongShapeName", Some("example#LongShapeName"); "two digit name length")]
#[test_case("[service|version|(length)|(length)=1]", "@mark service S { version: \"v1\" }", None; "repeated version length")]
#[test_case("enum > member :test(> [id=smithy.api#Unit])", "enum E { @mark X }", Some("example#E$X"); "enum unit edge absent and application checked")]
#[test_case("intEnum > member :not(>)", "intEnum E { @mark X = 1\n}", None; "intEnum member has no outgoing target")]
#[test_case("[id=smithy.api#Unit] < member", "intEnum E { @mark X = 1\n}", Some("example#E$X"); "intEnum unit reverse edge absent")]
#[test_case("union > member :test(> [id=smithy.api#Unit])", "union U { @mark x: Unit }", None; "ordinary unit edge retained")]
#[test_case("[trait|range|min > 1]", "@mark @range(min: 1e401) bigDecimal N", None; "large number attribute")]
#[test_case("[trait|range|min > 1e400]", "@mark @range(min: 1e401) bigDecimal N", None; "large number literal")]
#[test_case("[trait|range|min < ' 2 ']", "@mark @range(min: 1) bigDecimal N", Some("example#N"); "space padded comparison operand")]
#[test_case("[id|name = _1]", "@mark string _1", None; "underscore followed by digit")]
#[test_case("[id = example#__9_]", "@mark string __9_", None; "qualified underscore digit identifier")]
#[test_case("[service|id|name|(length) = 3]", "@mark service Api {}", None; "service name length")]
#[test_case("[service|id|namespace|(length) = 7]", "@mark service Api {}", None; "service namespace length")]
#[test_case("[service|version = '']", "@mark service Api {}", None; "omitted service version is empty")]
#[test_case("[@service: @{id|name} = Api && @{version} = 1]", "@mark service Api { version: \"1\" }", None; "service scope preserves version and id")]
#[test_case("[service|version ?= false]", "@mark string S", None; "nonservice has no version")]
#[test_case("[id|name|(first) ?= false]", "@mark string S", None; "first on id name is absent")]
#[test_case("[id|(length)|(first) ?= false]", "@mark string S", None; "first on numeric length is absent")]
#[test_case("[service|version|(first) ?= false]", r#"@mark service Api { version: "1" }"#, None; "first on service version is absent")]
#[test_case("[service|id|namespace|(first)|(length)]", "@mark service Api {}", Some("example#Api"); "empty scalar result stays absent")]
#[test_case("[service|version|missing ?= false]", "@mark service S { version: \"v1\" }", None; "missing version property is absent")]
#[test_case("[id|name|missing ?= false]", MARKED_STRING, None; "missing name property is absent")]
#[test_case("[id|(length)|missing ?= false]", MARKED_STRING, None; "missing length property is absent")]
#[test_case("[service|id|namespace|(keys) ?= false]", "@mark service S {}", None; "namespace has no keys")]
#[test_case("[service|version|missing]", "@mark service S {}", Some("example#S"); "missing version property does not exist")]
#[test_case(FRONTIER_TEST, "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "recursive frontier client witness")]
#[test_case(FRONTIER_TEST, "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "recursive frontier server witness")]
#[test_case(FRONTIER_IN, "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "recursive frontier client membership")]
#[test_case(FRONTIER_IN, "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "recursive frontier server membership")]
#[test_case("[trait|example#info|x ?= false]", "@trait structure info { x: Document }\n@info(x: null) @mark string S", None; "null field is absent")]
#[test_case("[trait|example#info|x = '']", "@trait structure info { x: Document }\n@info(x: null) @mark string S", Some("example#S"); "null field is not empty text")]
#[test_case("[trait|example#info|x|(values)]", "@trait structure info { x: Document }\n@info(x: [null]) @mark string S", None; "null element keeps projection present")]
#[test_case("[trait|example#info|x|(values) = '']", "@trait structure info { x: Document }\n@info(x: [null]) @mark string S", Some("example#S"); "null element is not empty text")]
#[test_case("[trait|example#info|x|(values) = 'yes']", "@trait structure info { x: Document }\n@info(x: [null, \"yes\"]) @mark string S", None; "nonnull projected value still matches")]
#[test_case("[trait|'length']", MARKED_STRING, None; "quoted relative trait id")]
#[test_case("[trait|(keys)|(first)|namespace = example]", "@mark string S", None; "first projected trait id retains namespace")]
#[test_case("[trait|'example#info$foo' ?= false]", MARKED_STRING, None; "quoted member shape id")]
#[test_case("[trait|'info$foo' ?= false]", MARKED_STRING, None; "quoted relative member shape id")]
#[test_case("$s(*) [@var|s|trait: @{'info$foo'} ?= false]", MARKED_STRING, None; "relative member ID in captured trait scope")]
#[test_case("$s(*) [@var|s|trait: @{'example#info$foo'} ?= false]", MARKED_STRING, None; "absolute member ID in captured trait scope")]
#[test_case("[id|name|( length )=1]", MARKED_STRING, None; "space around attribute function name")]
#[test_case("string : test(*)", MARKED_STRING, None; "space after selector function prefix")]
#[test_case("string :\t test( : each( *) )", MARKED_STRING, None; "whitespace in nested selector functions")]
#[test_case("[trait|example#info|'( length )'=yes]", "@trait document info\n@info({\"( length )\": \"yes\"}) @mark string S", None; "quoted key keeps internal spaces")]
#[test_case("structure:test(> member >)", "@mark structure S {}", Some("example#S"); "missing member edge was never declared")]
#[test_case("member:not(>)", "structure S { @mark x: String }", Some("example#S$x"); "resolved member has an edge")]
#[test_case("member:not(>)", "enum S { @mark X }", None; "enum member has no edge")]
#[test_case("resource:not(-[put]-> operation)", "@mark resource S { put: Put }\n@idempotent operation Put {}", Some("example#S"); "resolved put is operation")]
#[test_case(RECURSIVE_WITNESS, "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "resolved recursive client witness")]
#[test_case(RECURSIVE_WITNESS, "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "resolved recursive server witness")]
#[test_case("operation:test(-[error]-> [trait|error=client, server])", "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "resolved client matches alternatives")]
#[test_case("operation:test(-[error]-> [trait|error=client, server])", "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "resolved server matches alternatives")]
#[test_case("resource:test(-[property]-> dataType)", "@mark resource S {}", Some("example#S"); "missing property edge was never declared")]
#[test_case("service:test(-[operation]-> operation)", "@mark service S {}", Some("example#S"); "service has no operation or failed mixin")]
#[test_case("service:test(-[operation]-> operation)", "@mixin service Base { operations: [Go] }\noperation Go {}\n@mark service S with [Base] {}", None; "valid service mixin supplies operation")]
#[test_case("operation:test(-[input]-> [id|name=Request]):test(-[output]-> [id|name=Response]):test(-[error]-> [id|name=Failure])", "service Api { operations: [Go] rename: {\"example#Failure\": \"Problem\"} }\n@mark operation Go { input: Request output: Response errors: [Failure] }\nstructure Request {}\nstructure Response {}\n@error(\"client\") structure Failure {}", None; "selector and service closure traverse effective operation edges")]
#[test_case("operation:not(-[input,output]->)", "@mark operation Go { input: Unit output: Unit }", None; "explicit Unit also omits IO edges")]
#[test_case("resource:not(-[put]->)", "@mark resource S { put: Put }\n@idempotent operation Put {}", Some("example#S"); "resolved put defeats negation")]
#[test_case("operation:test(-[error]-> [trait|error|(length)=6] [trait|(values)|(length)=6])", "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "client error lengths")]
#[test_case("operation:test(-[error]-> [trait|error|(length)=6] [trait|(values)|(length)=6])", "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "server error lengths")]
#[test_case("map:test(> [id|member=key] > string)", "@mark map S { key: Key, value: String }\nenum Key { K }", None; "resolved string enum map key matches string")]
#[test_case("map:test(> [id|member=key] > enum [trait|enum|(values)|value != ''])", "@mark map S { key: Key, value: String }\nenum Key { K }", None; "resolved enum map key has nonempty wire value")]
#[test_case("map:test(> [id|member=key] > enum [trait|enum|(values)|value ^= ''][trait|enum|(values)|value $= ''][trait|enum|(values)|value *= ''])", "@mark map S { key: Key, value: String }\nenum Key { K }", None; "resolved enum map key matches empty fragments")]
#[test_case("map:test(> [id|member=key] > enum [trait|enum|(values)|name|x ?= false])", "@mark map S { key: Key, value: String }\nenum Key { K }", None; "resolved enum map key name has no child field")]
#[test_case(TOPDOWN_EXCLUSION, "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", Some("example#S"); "resolved client fails topdown inclusion")]
#[test_case(TOPDOWN_EXCLUSION, "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", Some("example#S"); "resolved server triggers topdown exclusion")]
#[test_case(INHERITED_EXCLUSION, "@mark service S { version: \"v1\", operations: [O], errors: [E] }\noperation O {}\n@error(\"client\") structure E {}", Some("example#S"); "resolved inherited client triggers exclusion")]
#[test_case(INHERITED_EXCLUSION, "@mark service S { version: \"v1\", operations: [O], errors: [E] }\noperation O {}\n@error(\"server\") structure E {}", None; "resolved inherited server admits alternative")]
#[test_case("map:test(> [id|member=key] > :not(string))", "@mark map S { key: Key, value: String }\nstring Key", Some("example#S"); "resolved map key rejects negated string")]
#[test_case("operation:test(-[error]-> structure)", "@mixin operation Base { errors: [Failure] }\n@error(\"client\") structure Failure {}\n@mark operation S with [Base] {}", None; "valid operation mixin supplies an error edge")]
#[test_case("operation:test(-[error]-> [trait|error])", "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "resolved error has required trait")]
#[test_case("operation:test(-[error]-> [trait|error|(length)|(length)=1])", "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "resolved error length has one digit")]
#[test_case("operation:test(-[error]-> [trait|error|(length)|(length)=6])", "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", Some("example#S"); "length of length differs from original length")]
#[test_case("[trait|documentation|(length)|(length)=2]", "@mark @documentation(\"0123456789\") string S", None; "two digit documentation length")]
#[test_case("[trait|documentation|(length)|(length)=2]", "@mark @documentation(\"😀😀😀😀😀\") string S", None; "five supplementary characters have two digit UTF16 length")]
#[test_case("string $s(*) [var|s|trait|documentation|(length)=2]", "@mark @documentation(\"😀\") string S", None; "captured documentation counts UTF16 units")]
#[test_case("[trait|documentation|(length)=5]", "@mark @documentation(\"😀😀😀😀😀\") string S", Some("example#S"); "selector length does not count Unicode scalars")]
#[test_case("member:in(:recursive(>))", "structure S { @mark next: S }", None; "recursive membership expands a nonmatching frontier")]
#[test_case("member:in(> <-[trait]-)", "structure S { @mark next: String }", Some("example#S$next"); "reverse membership respects relationship labels")]
#[test_case("member:in(< -[member]->)", "structure S { @mark next: String }", None; "forward membership respects relationship labels")]
#[test_case("operation:test(-[error]-> :is([trait|error=client], [trait|error=server])[trait|error|foo ?= false])", "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "resolved server matches error union and lacks fields")]
#[test_case("operation:test(-[error]-> [trait|error=server])", "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", Some("example#S"); "resolved client cannot match server")]
#[test_case("operation:test(-[error]-> :not([trait|error]))", "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", Some("example#S"); "resolved error fails negated presence")]
#[test_case("structure:test(> member > dataType)", "@mixin structure Base { x: String }\n@mark structure S with [Base] {}", None; "valid aggregate mixin supplies a member target")]
#[test_case("[trait|'example#info']", NULL_DOCUMENT_TRAIT, None; "applied null document trait exists")]
#[test_case("[trait|example#info ?= false]", NULL_DOCUMENT_TRAIT, None; "null document value is absent")]
#[test_case("[trait|example#info = '']", NULL_DOCUMENT_TRAIT, Some("example#S"); "null document trait is not empty text")]
#[test_case("[trait|example#info|x ?= false]", NULL_DOCUMENT_TRAIT, None; "null document trait has no fields")]
#[test_case("[trait|example#info='']", "@trait string info\n@info(\"\") @mark string S", None; "Java empty selector literal")]
#[test_case(r"[trait|example#info='\\']", "@trait string info\n@info(\"\\\\\") @mark string S", None; "Java selector literal backslash")]
#[test_case(r"[trait|example#info='\n']", "@trait string info\n@info(\"\\n\") @mark string S", None; "Java selector literal decoded newline")]
#[test_case("[trait|example#info|'not an id' = present]", "@trait document info\n@info({\"not an id\": \"present\"}) @mark string S", None; "quoted node key is not a trait id")]
#[test_case("[trait|example#info|'(length)' = yes]", FUNCTION_NAMED_KEYS, None; "quoted length is an object key")]
#[test_case("[trait|example#info|'(length)' = 1]", "@trait document info\n@info({x: \"yes\"}) @mark string S", Some("example#S"); "quoted absent length is not the object size")]
#[test_case("[trait|example#info|'(keys)' = key]", FUNCTION_NAMED_KEYS, None; "quoted keys is an object key")]
#[test_case("[trait|example#info|'(values)' = value]", FUNCTION_NAMED_KEYS, None; "quoted values is an object key")]
#[test_case("[trait|example#info|(length) = 3][trait|example#info|(keys) = '(keys)'][trait|example#info|(values) = value]", FUNCTION_NAMED_KEYS, None; "unquoted length keys and values are functions")]
#[test_case("[trait|range|min > -2.5e-1i]", "@mark @range(min: -0.2) bigDecimal N", None; "number prefix leaves adjacent insensitive flag")]
#[test_case("integer:in(:root(string))", "@mark integer N\nstring S", Some("example#N"); "root existence differs from membership")]
#[test_case("integer:test(:root(string))", "@mark integer N\nstring S", None; "root existence ignores input membership")]
#[test_case("integer:not(blob :root(string))", "@mark integer N\nstring S", None; "empty prefix does not restart at root")]
#[test_case("integer:in(:root(number) integer)", "@mark integer N", None; "steps can filter cached root")]
#[test_case("integer:in(:root(number) blob :root(integer))", "@mark integer N", Some("example#N"); "empty suffix prevents a second root")]
#[test_case("integer:in(:root(number) integer :root(number) integer)", "@mark integer N", None; "nonempty suffix reaches a second root")]
#[test_case("integer:in(:recursive(:is(:root(number), :root(string)) integer))", "@mark integer N", None; "recursive union of fixed arms includes member")]
#[test_case("integer:in(:recursive(:is(:root(number), :root(string)) string))", "@mark integer N", Some("example#N"); "recursive union still filters by membership")]
#[test_case("integer:not(:recursive(:is(blob :root(number), :root(number) blob)))", "@mark integer N", None; "empty inputs cannot restart nested roots")]
#[test_case("[id=example#T] :recursive(:is(>)) string", MARKED_STRING, None; "input dependent recursion still takes multiple steps")]
#[test_case("[id=example#S] :recursive(:recursive(>))", "@mark structure S { next: S }", None; "nested cycle emits its start")]
#[test_case("[id=example#S] :recursive(:recursive(>))", "@mark structure S { next: String }", Some("example#S"); "nested closure excludes unreached start")]
#[test_case("string:in(:is(:root(blob), string))", MARKED_STRING, None; "mixed union still evaluates input dependent arm")]
#[test_case("[id=example#A] ~> [id=example#A]", SELF_CYCLE, Some("example#A"); "closure excludes its own start on a cycle")]
#[test_case("structure ~> [id=example#A]", SELF_CYCLE, None; "closure includes a start reached from another start")]
#[test_case("[id=example#S] ~> [id=example#mark]", MARKED_STRING, Some("example#S"); "closure skips trait edges")]
#[test_case("service :test(:topdown(*, $s(*) integer)) [var|s|id|name=Api]", "@mark service Api { operations: [Get] }\noperation Get {}", None; "topdown stops before child writes")]
#[test_case("service :not(:topdown(*, $s(*) integer) :root([id=example#Missing])) [var|s|id|name=Api]", "@mark service Api { operations: [Get] }\noperation Get {}", None; "empty root stops before topdown child writes")]
#[test_case("structure :test(~> :is([id|member=b], string) $s(*)) [var|s|id|member=b]", "@mark structure A { a: String, b: String }", None; "closure visits siblings before descendants")]
#[test_case("structure $x(> member) :test(${x} $s(*) ${x} [var|s|id|member=b])", "@mark structure A { a: String, b: String }", None; "write invalidates read continuation")]
#[test_case("structure $x(> member) :test(${x} :test($s(*)) ${x} [var|s|id|member=b])", "@mark structure A { a: String, b: String }", None; "nested write invalidates read continuation")]
#[test_case("structure $x(> member) :test(${x} ${x} :is([var|s] [id|member=a], $s(*) integer))", "@mark structure A { a: String, b: String }", None; "failed suffix writes require replay")]
#[test_case("structure $x(> member) :not(${x} ${x} $s(*) integer) [var|s|id|member=b]", "@mark structure A { a: String, b: String }", None; "failed reads leave the last member bound")]
#[test_case("structure $x(> member) :not(> member $s(*) ${x} [id|member=a] [id|member=b] $s(*) integer) [var|s|id|member=b]", "@mark structure A { a: String, b: String }", None; "filtered prefix needs one common survivor")]
#[test_case("structure $x(> member) :not(> member $s(*) ${x} [id|member!=a] [var|s|id|member=b] $s(integer) integer) [var|s ?= false]", "@mark structure A { a: String, b: String }", None; "filtered prefix retains later binding dependency")]
#[test_case("structure $x(*) :not(> member $s(*) ${x} member $s(*) integer) [var|s|id|member=b]", "@mark structure A { a: String, b: String }", None; "read cache keeps writes when type filter fails")]
#[test_case("structure $x(integer) :not(> member $s(*) ${x} member $s(*) integer) [var|s|id|member=b]", "@mark structure A { a: String, b: String }", None; "read cache keeps writes on empty filtered read")]
#[test_case("structure $x(*) :not(> member $s(*) ${x} structure [var|s|id|member=a] $s(*) integer) [var|s|id|member=b]", "@mark structure A { a: String, b: String }", None; "read cache stops at observable variable filter")]
#[test_case("structure $x(*) :not(:is(*, *) ${x} $s(:not(${s})) integer) [var|s ?= false]", "@mark structure A {}", None; "read cache keeps nested self read before overwrite")]
#[test_case("structure $x(*) :not(:is(*, *) ${x} $s(:not([var|s])) integer) [var|s ?= false]", "@mark structure A {}", None; "read cache keeps projection before overwrite")]
#[test_case("structure $x(*) :not(:is(*, *) ${x} $s(${y}) $y(*) integer) [var|s]", "@mark structure A {}", None; "read cache keeps earlier use of later store")]
#[test_case("structure $x(*) :not(:is(*, *) ${x} $x(integer) $s(:not(${s})) integer) [var|s]", "@mark structure A {}", None; "read cache keeps overwritten source and skips empty read")]
#[test_case("structure $x(> member) :not(${x} $s(integer) ${x} $s(*) integer) [var|s|id|member=b]", "@mark structure A { a: String, b: String }", None; "replayed read restores the final binding after reset")]
#[test_case("structure $x(> member) :test(${x} [id|member=a] ${x} :is([var|s] [id|member=a], $s(*) integer))", "@mark structure A { a: String, b: String }", Some("example#A"); "filter prevents retry after failed suffix writes")]
#[test_case("structure $x(> member) :test(${x} ${x} $s(*) member) [var|s|id|member=a]", "@mark structure A { a: String, b: String }", None; "successful reads stop at the first write")]
#[test_case("structure $x(> member) :test(${x} $s(*) > string :test([var|s|id|member=b]))", "@mark structure A { a: String, b: String }", None; "shared predicate input sees next binding generation")]
#[test_case("structure $x(> member) :test(${x} > string :test(:is([var|s], $s(*) integer)))", "@mark structure A { a: String, b: String }", None; "failed predicate writes are visible on retry")]
#[test_case("service :test(:topdown(*, $s(*) integer) operation) [var|s|id|name=Api]", "@mark service Api { operations: [Get] }\noperation Get {}", Some("example#Api"); "topdown resumes after rejected parent")]
#[test_case("structure $s(*) :root(string) :test([var|s|id|name=B]) ${s}", "structure A { a: String }\n@mark structure B { b: String }", None; "failed predicate on A cannot hide B")]
#[test_case("structure $s(*) :test(:recursive(:is(:root([id=example#B]), integer)) [@: @{id} = @{var|s|id}]) ${s}", "structure A {}\n@mark structure B {}", None; "recursive seed rejected for A still matches B")]
#[test_case("structure $s(*) > member > string:test(${s} [id|name=B]) ${s}", "structure A { a: String }\n@mark structure B { b: String }", None; "shared string predicate retries for B")]
#[test_case("structure :not(:recursive(:recursive(> member) :is(*, *)) $s(:not([var|s])) integer) [var|s]", "@mark structure A { a: String }", None; "outer closure deduplicates union emissions before capture")]
#[test_case("structure :not(:is(*, *) $s(integer) :test($s(*)) integer) [var|s]", "@mark structure A {}", None; "successful predicate restores capture after reset")]
#[test_case("structure :not(:is(*, *) $s(integer) :test($s(*) integer)) [var|s]", "@mark structure A {}", None; "failed predicate restores capture after reset")]
#[test_case(NESTED_SET, "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "nested set resolved client")]
#[test_case(&format!("{ERROR_ROOT} :is(< operation, operation)"), "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "error root resolved client")]
#[test_case(&format!("{ERROR_ROOT} :is(< operation, operation)"), "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "error root resolved server")]
#[test_case(NESTED_SET, "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "nested set resolved server")]
#[test_case(NESTED_MEMBERSHIP, "@mark operation S { errors: [E] }\n@error(\"client\") structure E {}", None; "nested membership resolved client")]
#[test_case(NESTED_MEMBERSHIP, "@mark operation S { errors: [E] }\n@error(\"server\") structure E {}", None; "nested membership resolved server")]
fn selector_review_boundaries(selector: &str, body: &str, rejected: Option<&str>) {
    check_marked_selector(selector, body, rejected);
}

#[test_case("resource", ""; "simple qualification")]
#[test_case("$s(*) resource", ""; "qualification with capture")]
#[test_case("resource", "service Other { resources: [R] }"; "second start reaches shared operation through qualified resource")]
fn topdown_first_visit_fixes_qualification(qualifier: &str, other: &str) {
    let text = format!(
        "$version: \"2.0\"\nnamespace example\n@trait(selector: \"service :topdown({qualifier}) operation\") structure mark {{}}\n\
         service Api {{ operations: [Get] resources: [R] }}\n{other}\nresource R {{ operations: [Get] }}\n@mark operation Get {{}}"
    );
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let [binding, rest @ ..] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(matches!(&binding.kind, DiagnosticKind::MultipleBindings(id) if id == "example#Get"));
    if !other.is_empty() {
        assert!(rest.is_empty(), "{report:?}");
        return;
    }
    let [selector] = rest else {
        panic!("{report:?}");
    };
    assert!(
        matches!(&selector.kind, DiagnosticKind::InvalidTraitTarget { target, .. } if target == "example#Get")
    );
    assert_eq!(&text[selector.primary.span.clone()], "@mark");
}

#[test_case("$x(*)", true; "capture preserves input")]
#[test_case("[@: @{var|x} = x]", false; "unset scoped variable does not match text")]
#[test_case("structure $s(*) > member ${s}", true; "return to starting shape")]
#[test_case("structure $s(*) > member[id|member=b] ${s}", false; "no cross shape leakage")]
#[test_case("structure $s(*) > member > string:test(${s} [id|name=A]) ${s}", true; "nested predicate reads capture")]
#[test_case("structure $s(*) > member > string:test(${s} [id|name=B]) ${s}", false; "shared vertex has distinct capture contexts")]
#[test_case("structure $s(*) :root(${s})", false; "root does not import captures")]
#[test_case("structure :test($s(*)) ${s}", true; "capture from predicate")]
#[test_case("structure $fields(> member) [var|fields|id|member=a]", true; "variable projection")]
#[test_case("structure $s(*) [@: @{var|s|id} = @{id}]", true; "scoped variable projection")]
#[test_case("structure $s(*) [var|s|id|(first)|name=A]", true; "first projected id retains properties")]
#[test_case("structure $s(*) [@var|s|(first): @{id|name}=A]", true; "first shape establishes scope")]
#[test_case("structure $s(*) [var|s|id|name|(first)|(length)=1]", true; "first projected text retains length")]
#[test_case("structure $s(*) [var|s|id|name|(first)|bogus ?= false]", true; "missing property on first projected text is absent")]
#[test_case("structure $s(*) [var|s|trait|(length)|bogus ?= false]", true; "missing property on captured trait length is absent")]
#[test_case("structure $s(*) [var|s|(first)|id|name|(first) ?= false]", true; "second first acts on scalar")]
#[test_case("structure :is($s(*) > member, ${s})", true; "shared union context")]
#[test_case("structure ${unknown}", false; "undefined capture yields no shapes")]
#[test_case("structure $s(*) $s(> member) ${s}", false; "overwrite capture")]
#[test_case("structure $s(> integer) [var|s ?= false]", true; "empty projection is absent")]
#[test_case("structure > member $owner(< structure) > string ${owner}", true; "capture after traversal")]
#[test_case("structure :test($s(*) integer, ${s}) [var|s]", true; "failed alternative keeps its write")]
#[test_case("structure :test(:is($s(*), $s(integer))) [var|s]", true; "stop on first predicate emission")]
#[test_case("structure :not(:recursive(:recursive($s(:not([var|s])) > member)) integer) [var|s]", true; "nested closure repeats member capture writes")]
#[test_case("structure :not(:recursive(:recursive($s(:not([var|s])) > member) member) integer) [var|s]", true; "filtered nested closure repeats member capture writes")]
#[test_case("structure :test(:recursive(:is($s(*), $s(integer)))) [var|s]", true; "recursive stops before sibling writes")]
#[test_case("structure :test(:recursive(:is($s(integer), $s(*)))) [var|s]", false; "recursive keeps first empty capture")]
#[test_case("structure :not(:recursive(:is($s(*) integer, structure > member, structure :root([id=example#B]))) integer) [var|s|id|member=b]", true; "recursive expands discoveries FIFO")]
#[test_case("structure $s(:is(*, > member)) :test(${s} $s(integer) member)", true; "active read survives replacement")]
#[test_case("member $owner(< structure) ${owner}", true; "unmarked member selects its owner")]
#[test_case(":is(integer, :is(string, member $owner(< structure) ${owner}))", true; "nested union can change targets")]
#[test_case("structure $s(*) :in(:root(integer))", false; "bound root membership requires same shape")]
#[test_case("structure $s(*) :test(:root(string $s(*))) :in(${s})", true; "root cannot overwrite outer capture")]
#[test_case("structure :test(:root([id=example#B]) structure $s(*)) [var|s|id|name=B]", true; "root suffix writes to outer capture")]
#[test_case("structure $s(*) :root([id=example#B]) [@: @{var|s|id|name}=A] ${s}", true; "scoped root suffix reads outer capture")]
#[test_case("structure :test(:root([id=example#A]) :is(> member, *) $s(*)) [var|s|id|member=a]", true; "root suffix preserves first discovery before write")]
#[test_case("structure $s(*) :test(:root([id=example#A]) [@: @{id} = @{var|s|id}])", true; "root predicate reads scoped right operand")]
#[test_case("structure :test(:is($s(*), $s(integer)) :root(structure)) [var|s]", true; "fixed suffix stops before later writes")]
#[test_case("structure :not(:is($s(*), $s(integer)) :root([id=example#Missing])) [var|s]", true; "empty root stops after first union emission")]
#[test_case("structure :not(:recursive(:is($s(*), $s(integer))) :root([id=example#Missing])) [var|s]", true; "empty root stops after first recursive emission")]
#[test_case("structure :not(:recursive(:is($s(integer), $s(*))) :root([id=example#Missing])) [var|s]", false; "empty root preserves first empty recursive capture")]
#[test_case("structure :not(:is($s(*), $s(integer)) integer) [var|s]", false; "input dependent suffix resumes later writes")]
#[test_case("structure $s(*) :in(:recursive(:is(:root(${s}), :root(integer))))", false; "fixed recursive union isolates root captures")]
#[test_case("structure $s(*) :in(:recursive(:is(:root(integer), ${s})))", true; "recursive union reads outer capture")]
#[test_case("structure $s(*) :in(:recursive(:is(:root([id=example#B]), ${s} [id|name=B])))", false; "recursive seed cannot bypass a capture filter")]
#[test_case("structure :test(:recursive(:is(:root([id=example#B]), $s(*)))) [var|s]", false; "recursive seed stops before a later capture")]
#[test_case("structure $s(*) :in(:recursive(:is(:root([id=example#B]), structure)) [var|s] [id|name=A])", true; "filtered seed still checks the local frontier")]
#[test_case("structure $s(*) :test(:recursive(:is(:root([id=example#B]), structure)) [@: @{id} = @{var|s|id}] [id|name=B])", false; "recursive seed rechecks the current binding")]
#[test_case("structure :test(:recursive(:is(structure, :root([id=example#B]))) $s(*)) [var|s|id|name=A]", true; "recursive local arm precedes seed before a write")]
#[test_case("structure :test(:is(:recursive(:is(structure, :root([id=example#B])))) $s(*)) [var|s|id|name=A]", true; "union receiver preserves discovery order before a write")]
#[test_case("structure $s(*) [@var|s: @{id|name}=A && @{var|s|id|name}=A]", true; "captured shapes retain variables")]
#[test_case("structure [@: @{var|missing} {=} @{var|unset}]", true; "unset variables are empty projections")]
#[test_case("structure [@: @{var|missing|(first)} {=} @{var|unset}]", false; "first consumes an empty capture")]
#[test_case("structure [@: @{var|missing|id|(first)} {=} @{var|unset}]", false; "first consumes an empty projected property")]
#[test_case("structure $s(*) [@: @{var|s|id|member|(first)} {=} @{var|unset}]", false; "first after all projected properties disappear")]
#[test_case("structure $ s ( * ) $ { s }", true; "variable whitespace")]
#[test_case("structure $s(*) :root(string) :test([var|s|id|name=B]) ${s}", false; "root output cannot reuse predicate result across bindings")]
fn variable_selectors(selector: &str, accepted: bool) {
    check_marked_selector(
        selector,
        "@mark structure A { a: String }\nstructure B { b: String }",
        (!accepted).then_some("example#A"),
    );
}

fn marked_selector_source(selector: &str, body: &str) -> String {
    format!(
        "$version: \"2.0\"\nnamespace example\n@trait(selector: \"{selector}\") structure mark {{}}\n{body}"
    )
}

#[test]
fn inherited_enum_projection_stays_out_of_model() {
    let text = marked_selector_source(
        "[trait|enum|(values)|name=X][trait|enum|(values)|tags|(values)=internal]",
        "@mixin enum Base { @internal X }\n@mark enum E with [Base] {}",
    );
    let document = parse_document(&text).unwrap();
    let model = assemble(&[("test", &document)]).unwrap();
    assert_eq!(model.traits["example#E"].len(), 1);
    assert!(model.traits["example#E"].contains_key("example#mark"));
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
}

fn check_marked_selector(selector: &str, body: &str, rejected: Option<&str>) {
    let text = marked_selector_source(selector, body);
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    if let Some(expected) = rejected {
        let [error] = report.diagnostics.as_slice() else {
            panic!("{report:?}");
        };
        assert!(
            matches!(&error.kind, DiagnosticKind::InvalidTraitTarget { target, trait_id, .. }
                if target == expected && trait_id == "example#mark"),
            "{error:?}",
        );
        assert_eq!(&text[error.primary.span.clone()], "@mark");
    } else {
        assert!(report.diagnostics.is_empty(), "{report:?}");
        let model = report.model.unwrap();
        assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    }
}

#[test_case(r#"["z","a"]"#, "(values)|(first) = z", true; "array order")]
#[test_case(r#"["z","a"]"#, "(values)|(first) = a", false; "not any element")]
#[test_case("[]", "(values)|(first) ?= false", true; "empty projection")]
#[test_case(r#"[null,"z"]"#, "(values)|(first) ?= false", true; "leading null is absent")]
#[test_case(r#"[[],["z","a"]]"#, "(values)|(values)|(first) = z", true; "flatten nested projections")]
#[test_case(r#"[{}, {name:"z"}]"#, "(values)|name|(first) = z", true; "drop missing fields before selecting")]
#[test_case(r#"[{}, {name:"z"}]"#, "(values)|(first)|name = z", false; "select before field lookup")]
#[test_case(r#"["z"]"#, "(values)|(first)|(first) ?= false", true; "selection consumes projection")]
#[test_case(r#"["z"]"#, "(first) ?= false", true; "array is not a projection")]
#[test_case("{k: 1}", "(keys)|(first) = k", true; "object keys")]
#[test_case(r#"["z"]"#, r"( values )|( \nfirst\t) = z", true; "whitespace around property identifiers")]
#[test_case(r#"[{"(first)":"z"}]"#, "(values)|'(first)' = z", true; "quoted first on projection")]
#[test_case(r#"{"(first)":"z"}"#, "(first) = z", false; "first cannot fall back to a field")]
#[test_case(r#"{"(keys)":"z"}"#, "'(keys)' = z", true; "quoted keys")]
#[test_case(r#"{"(values)":"z",other:"a"}"#, "'(values)' = a", false; "quoted values excludes other fields")]
#[test_case(r#"{"(length)":"z"}"#, r#"\"(length)\" = z"#, true; "double quoted length")]
fn selects_document_path(value: &str, path: &str, accepted: bool) {
    check_document_selector(value, &format!("[trait|example#info|x|{path}]"), accepted);
}

#[test]
fn quoted_scope_and_relative_keys() {
    check_document_selector(
        r#"{"(values)":[{"(first)":"z","(keys)":"z","(length)":"y"}]}"#,
        "[@trait|example#info|x|'(values)'|(values): @{'(first)'} = @{'(keys)'} && @{'(length)'} = y]",
        true,
    );
}

#[test_case(r#"[{}, {a:"yes",b:"yes"}]"#, true; "one element satisfies both")]
#[test_case(r#"[{a:"yes"},{b:"yes"}]"#, false; "cannot combine separate elements")]
#[test_case("[]", false; "empty projected scope")]
#[test_case(r#"[{a:"yes",b:"no"}]"#, false; "second assertion fails")]
fn scoped_conjunction(value: &str, accepted: bool) {
    check_document_selector(
        value,
        "[@trait|example#info|x|(values): @{a} = yes && @{b} = yes]",
        accepted,
    );
}

#[test_case("@{a} ?= @{yes|(values)}", true; "projected true")]
#[test_case("@{a} ?= TRUE i", true; "case insensitive existence")]
#[test_case("@{a} ?= TRUE", false; "case sensitive existence")]
#[test_case("@{missing} ?= FALSE i", true; "case insensitive absence")]
#[test_case("@{a} ?= @{no|(values)}", false; "projected false with present field")]
#[test_case("@{missing} ?= @{no|(values)}", true; "projected false with missing field")]
#[test_case("@{a} ?= @{both|(values)}", true; "later projected boolean")]
#[test_case("@{missing} ?= @{empty|(values)}", false; "empty rhs has no booleans")]
fn projected_existence_operands(assertion: &str, accepted: bool) {
    check_document_selector(
        r#"{a:"x",yes:[true],no:[false],both:[false,true],empty:[]}"#,
        &format!("[@trait|example#info|x: {assertion}]"),
        accepted,
    );
}

#[test_case("@{a|(values)} {=} @{c|(values)} i", true; "set equality ignores duplicates")]
#[test_case("@{a|(values)} {=} @{b|(values)}, @{c|(values)} i", true; "set membership reuses lhs across alternatives")]
#[test_case("@{b|(values)} {=} @{d|(values)}", true; "set equality ignores order")]
#[test_case("@{c|(values)} {!=} @{a|(values)} i", false; "equal projections fail inequality")]
#[test_case("a {!=} a", true; "scalar operands are not equal sets")]
#[test_case("@{d|(values)} {<} @{a|(values)}", false; "missing subset element")]
#[test_case("@{empty|(values)} {<} @{a|(values)}", true; "empty projection is a subset")]
#[test_case("@{missing|(values)} {<} @{a|(values)}", false; "missing field is not a projection")]
#[test_case("@{a|(values)} {!=} @{b|(values)}", true; "different projections")]
#[test_case("@{a|(values)} {<} @{b|(values)}", true; "subset")]
#[test_case("@{a|(values)} {<<} @{b|(values)}", true; "proper subset")]
#[test_case("@{a|(values)} {<<} @{c|(values)} i", false; "equal sets not proper subset")]
#[test_case("@{a|(values)|(first)} {=} @{a|(values)}", false; "first consumes projection")]
#[test_case("@{empty|(values)|(first)} {=} @{empty|(values)}", false; "first consumes empty projection")]
#[test_case("@{empty|(values)|name|(first)} {=} @{empty|(values)}", false; "first after empty projected lookup")]
#[test_case("@{a|(values)} = @{b|(values)}", true; "scalar comparison crosses projections")]
#[test_case("@{b|(values)} != @{b|(values)}", true; "existential inequality")]
#[test_case("@{a|(length)} = 1, @{b|(length)}", true; "computed rhs alternative")]
#[test_case("@{a|(values)|(first)} *= 'other', @{b|(values)}, 'X' i", true; "substring combines literal and projected alternatives")]
#[test_case("@{a|(values)|(first)} *= @{empty|(values)}, @{empty| (values)}, @{b|(values)}", true; "duplicate empty rhs paths keep a distinct match")]
#[test_case("@{a|(values)|(first)} *= @{B|(values)}, @{b|(values)} i", true; "case folding does not merge distinct property paths")]
fn scoped_operands(assertion: &str, accepted: bool) {
    check_document_selector(
        r#"{a:["x","x"],b:["y","x"],c:["X"],d:["x","y"],empty:[]}"#,
        &format!("[@trait|example#info|x: {assertion}]"),
        accepted,
    );
}

#[test_case("@{b|(values)} {=} @{b|(values)} i", false; "null never equals null")]
#[test_case("@{b|(values)} = @{onlyNull|(values)}", false; "scalar equality skips projected nulls")]
#[test_case("@{b|(values)} != @{a|(values)} i", false; "left null cannot prove inequality")]
#[test_case("@{onlyNull|(values)} != @{a|(values)}", false; "no comparable left value")]
#[test_case("@{a|(values)} != @{onlyNull|(values)}", false; "right null cannot prove inequality")]
#[test_case("@{b|(values)} {<} @{a|(values)} i", false; "null prevents subset")]
#[test_case("@{a|(values)} {<<} @{b|(values)} i", true; "extra null prevents reverse subset")]
#[test_case("@{b|(values)} {!=} @{b|(values)}", true; "null prevents case sensitive equality")]
#[test_case("@{b|(values)|(first)} ?= false", true; "first observes leading null as absent")]
#[test_case("@{b|(values)|(length)|(first)} = 1", true; "projected lengths filter null before first")]
#[test_case("@{onlyNull|(values)} >= @{onlyNull|(values)}", false; "null projection has no reflexive numeric witness")]
#[test_case("@{onlyNull|(values)} *= @{onlyNull|(values)}", false; "null projection has no reflexive string witness")]
fn scoped_null_membership(assertion: &str, accepted: bool) {
    check_document_selector(
        r#"{a:["x"],b:[null,"X"],onlyNull:[null]}"#,
        &format!("[@trait|example#info|x: {assertion}]"),
        accepted,
    );
}

#[test_case("{=}", "item", true; "set equality")]
#[test_case("=", "other", false; "disjoint scalar equality")]
#[test_case("=", "item", true; "overlapping scalar equality")]
fn large_case_insensitive_projection_equality(operator: &str, prefix: &str, accepted: bool) {
    let mut left = String::new();
    let mut right = String::new();
    for index in 0..8000 {
        write!(left, "\"Item{index}\",").unwrap();
        write!(right, "\"{prefix}{}\",", 7999 - index).unwrap();
    }
    check_document_selector(
        &format!("{{a:[{left}],b:[{right}]}}"),
        &format!("[@trait|example#info|x: @{{a|(values)}} {operator} @{{b|(values)}} i]"),
        accepted,
    );
}

#[test_case("item", false; "equal after case folding")]
#[test_case("other", true; "last value differs")]
fn large_duplicate_projection_inequality(last: &str, accepted: bool) {
    let left = "\"Item\",".repeat(8000);
    let right = "\"item\",".repeat(7999);
    check_document_selector(
        &format!(r#"{{a:[{left}],b:[{right}"{last}"]}}"#),
        "[@trait|example#info|x: @{a|(values)} != @{b|(values)} i]",
        accepted,
    );
}

#[test_case(500, "^="; "disjoint prefix 500")]
#[test_case(1000, "^="; "disjoint prefix 1000")]
#[test_case(2000, "^="; "disjoint prefix 2000")]
#[test_case(2000, "$="; "disjoint suffix 2000")]
#[test_case(2000, "*="; "disjoint substring 2000")]
#[test_case(2000, "<"; "disjoint ordering 2000")]
#[test_case(2000, "="; "repeated nonmatching equality operands")]
#[test_case(2000, "{=}"; "repeated nonmatching set equality operands")]
fn large_disjoint_projection_comparison(size: usize, operator: &str) {
    let mut left = String::new();
    let mut right = String::new();
    for index in 0..size {
        if operator == "<" {
            write!(left, "{},", size + index).unwrap();
            write!(right, "{index},").unwrap();
        } else {
            write!(left, "\"LEFT{index}\",").unwrap();
            write!(right, "\"right{index}\",").unwrap();
        }
    }
    let rhs = if matches!(operator, "=" | "{=}") {
        format!("{}@{{b|(values)}}", "@{b|(values)},".repeat(size - 1))
    } else {
        "@{b|(values)}".to_owned()
    };
    check_document_selector(
        &format!("{{a:[{left}],b:[{right}]}}"),
        &format!("[@trait|example#info|x: @{{a|(values)}} {operator} {rhs} i]"),
        false,
    );
}

#[test_case("^=", r#"["ABZ","zzz"]"#, r#"["a","abq"]"#, true; "prefix search finds a matching left value")]
#[test_case("$=", r#"["zBÄ🙂","zzz"]"#, r#"["ä🙂","qBÄ🙂"]"#, true; "suffix search folds Unicode before reversing")]
#[test_case("*=", r#"["zABZ","zzz"]"#, r#"["a","abq"]"#, true; "substring search keeps the shorter covering needle")]
#[test_case("*=", r#"["longpathab"]"#, r#"["longpathabx","ab"]"#, true; "substring search finds a suffix before a longer needle completes")]
#[test_case("*=", r#"["zABZ","zzz"]"#, r#"["abq","abc"]"#, false; "substring search does not match a lexicographic predecessor")]
#[test_case("*=", r#"[null,""]"#, r#"["unmatched",""]"#, true; "empty needle can match empty text")]
#[test_case("*=", "[null]", r#"["unmatched",""]"#, false; "empty needle cannot match null")]
#[test_case("*=", r#"[""]"#, r#"["OTHER","","other",""]"#, true; "folded duplicates preserve empty needle")]
#[test_case("*=", "[null]", r#"["",""]"#, false; "duplicate empty needles cannot match null")]
#[test_case("*=", r#"["ab","cd"]"#, r#"["bc","other"]"#, false; "substring cannot cross projected values")]
#[test_case("*=", r#"["A\u212aÄ"]"#, r#"["other","kä"]"#, true; "singleton substring keeps unicode folding")]
#[test_case(">=", r#"[null,"2",1e9999]"#, "[2e9999,1e9999]", true; "ordering uses an exact extreme")]
#[test_case(">", r#"[null,"2",1e9999]"#, "[2e9999,1e9999]", false; "strict ordering rejects equal extrema")]
#[test_case("!=", "[null,null]", r#"["a","b"]"#, false; "null left projection cannot differ from required alternatives")]
#[test_case("!=", r#"["a","b"]"#, "[null,null]", false; "null right projection cannot witness inequality")]
fn indexed_projection_comparison(operator: &str, left: &str, right: &str, accepted: bool) {
    check_document_selector(
        &format!("{{a:{left},b:{right}}}"),
        &format!("[@trait|example#info|x: @{{a|(values)}} {operator} @{{b|(values)}} i]"),
        accepted,
    );
}

#[test_case(">=", "[null,2]", true; "a numeric element witnesses projected reflexivity")]
#[test_case(">=", "[null,true]", false; "a boolean cannot witness numeric reflexivity")]
#[test_case("^=", "[null]", false; "null cannot witness projected prefix reflexivity")]
#[test_case("$=", "[null]", false; "null cannot witness projected suffix reflexivity")]
#[test_case("*=", "[null]", false; "null cannot witness projected substring reflexivity")]
#[test_case("*=", r#"[null,""]"#, true; "an empty string can witness projected substring reflexivity")]
fn comparable_projection_reflexivity(operator: &str, values: &str, accepted: bool) {
    check_document_selector(
        &format!("{{a:{values}}}"),
        &format!("[@trait|example#info|x: @{{a|(values)}} {operator} @{{a|(values)}}]"),
        accepted,
    );
}

#[test_case(r#"{"a":[{"first":"value"}]}"#, "@{a|(values)|first} = @{a|(values)}", false; "object field first is not the projection function")]
#[test_case(r#"{"a":[null,"value"]}"#, "@{a|(values)|(first)} = @{a|(values)}", false; "null first element is not a text member")]
#[test_case(r#"{"a":["value",null]}"#, "@{a|(values)|(first)} = @{a|(values)}", true; "known first text matches despite a later null")]
#[test_case(r#"{"a":[]}"#, "@{a|(values)} = @{a|(values)|(first)}", false; "empty array has no first member")]
#[test_case(r#"{"a":[null,{"name":null},{"name":"later"}]}"#, "@{a|(values)|name|(first)} = later", true; "property lookup skips null elements and fields")]
#[test_case(r#"{"a":[{"name":null},{}]}"#, "@{a|(values)|name|(first)} ?= false", true; "filtered properties can leave an empty projection")]
#[test_case(r#"{"a":[{"name":[null,"later"]}]}"#, "@{a|(values)|name|(values)|(first)} ?= false", true; "nested values can reintroduce a leading null after filtering")]
fn first_projection_comparison(value: &str, assertion: &str, accepted: bool) {
    check_document_selector(
        value,
        &format!("[@trait|example#info|x: {assertion}]"),
        accepted,
    );
}

#[test_case(512, false; "singleton folded equality with 512 distinct alternatives")]
#[test_case(2_048, false; "singleton folded equality with 2048 distinct alternatives")]
#[test_case(512, true; "singleton folded equality finds the final alternative")]
fn folded_scalar_equality_with_many_alternatives(count: usize, accepted: bool) {
    let left = "Ä".repeat(count * 16);
    let mut alternatives = String::new();
    for index in 0..count {
        write!(alternatives, "'other{index}', ").unwrap();
    }
    if accepted {
        write!(alternatives, "'{}'", "ä".repeat(count * 16)).unwrap();
    } else {
        alternatives.push_str("'no match'");
    }
    check_document_selector(
        &format!(r#"{{a:"{left}"}}"#),
        &format!("[@trait|example#info|x: @{{a}} = {alternatives} i]"),
        accepted,
    );
}

#[test_case(32_768; "repeated prefix 32 kib")]
#[test_case(65_536; "repeated prefix 64 kib")]
#[test_case(131_072; "repeated prefix 128 kib")]
fn disjoint_substrings_with_repeated_prefixes(size: usize) {
    let prefix = "a".repeat(size);
    check_document_selector(
        &format!(r#"{{a:["{prefix}{prefix}","z"],b:["{prefix}b","{prefix}c"]}}"#),
        "[@trait|example#info|x: @{a|(values)} *= @{b|(values)} i]",
        false,
    );
}

#[test_case(4_096; "singleton 4k patterns")]
#[test_case(8_192; "singleton 8k patterns")]
#[test_case(16_384; "singleton 16k patterns")]
fn disjoint_substrings_with_singleton_source(size: usize) {
    let left = "a".repeat(size * 32);
    let mut right = String::new();
    for index in 0..size {
        write!(right, "\"a{index:06}a\",").unwrap();
    }
    check_document_selector(
        &format!(r#"{{a:"{left}",b:[{right}]}}"#),
        "[@trait|example#info|x: @{a} *= @{b|(values)} i]",
        false,
    );
}

#[test_case(4_096, "haystack", false; "duplicate needles 4k")]
#[test_case(8_192, "haystack", false; "duplicate needles 8k")]
#[test_case(16_384, "haystack", false; "duplicate needles 16k")]
#[test_case(4_096, "has a NEEDLE", true; "duplicate needles still match")]
fn duplicate_substring_needles(size: usize, left: &str, accepted: bool) {
    let right = r#""NEEDLE","needle","#.repeat(size / 2);
    check_document_selector(
        &format!(r#"{{a:"{left}",b:[{right}]}}"#),
        "[@trait|example#info|x: @{a} *= @{b|(values)} i]",
        accepted,
    );
}

#[test_case(32; "repeated projection 32 times")]
#[test_case(64; "repeated projection 64 times")]
#[test_case(128; "repeated projection 128 times")]
#[test_case(512; "repeated projection 512 times")]
fn duplicate_substring_projection_operands(repetitions: usize) {
    let mut right = String::new();
    for index in 0..512 {
        write!(right, "\"NEEDLE{index}\",").unwrap();
    }
    let alternatives = "@{b|(values)}, @{b| (values)}, ".repeat(repetitions / 2);
    check_document_selector(
        &format!(r#"{{a:"haystack",b:[{right}]}}"#),
        &format!("[@trait|example#info|x: @{{a}} *= {alternatives}'not a match' i]"),
        false,
    );
}

#[test_case("'documentation'", "'smithy.api#documentation'", true; "object fields with trait-like names remain distinct")]
#[test_case("'documentation'", "'smithy.api#nullField'", false; "trait-like null field still cannot witness inequality")]
#[test_case("'enum'", "'smithy.synthetic#enum'", true; "synthetic alias spellings remain distinct object fields")]
fn scoped_trait_aliases_leave_object_keys_literal(left: &str, right: &str, accepted: bool) {
    check_document_selector(
        r#"{documentation:"plain","smithy.api#documentation":"qualified","smithy.api#nullField":null,enum:"plain","smithy.synthetic#enum":"qualified"}"#,
        &format!("[@trait|example#info|x: @{{{left}}} != @{{{right}}}]"),
        accepted,
    );
}

#[test_case(32_768, "b", false; "disjoint 32 kib")]
#[test_case(8_192, "a", false; "nested suffixes 8 kib")]
#[test_case(16_384, "a", false; "nested suffixes 16 kib")]
#[test_case(32_768, "a", false; "nested suffixes 32 kib")]
#[test_case(32_768, "a", true; "nested suffixes after a distinct prefix 32 kib")]
fn overlapping_substring_needles(size: usize, fill: &str, distinct_prefix: bool) {
    let mut right = String::new();
    for length in 1..=256 {
        write!(right, "\"{}\",", "a".repeat(length)).unwrap();
    }
    let prefix = if distinct_prefix { "z" } else { "" };
    write!(right, "\"{prefix}{}\"", fill.repeat(size)).unwrap();
    check_document_selector(
        &format!(r#"{{a:"xyz",b:[{right}]}}"#),
        "[@trait|example#info|x: @{a} *= @{b|(values)}]",
        false,
    );
}

#[test_case("@{a|(values)} != '1.0'", false; "inequality compares normalized number to string")]
#[test_case("@{a|(values)} {=} @{b|(values)}", true; "set equality normalizes number text")]
#[test_case("@{a|(values)} = @{b|(values)}", true; "scalar equality normalizes number text")]
#[test_case("@{a|(values)} = 1e0", false; "literal operand keeps exponent spelling")]
#[test_case("@{a|(values)} = 1.0 && @{b|(values)} = 1.0", true; "both nodes render as decimal")]
#[test_case("@{a|(values)} >= @{b|(values)} && @{a|(values)} <= @{b|(values)}", true; "numeric ordering ignores spelling")]
fn scoped_number_lexemes(assertion: &str, accepted: bool) {
    check_document_selector(
        "{a:[1e0],b:[1.0]}",
        &format!("[@trait|example#info|x: {assertion}]"),
        accepted,
    );
}

fn check_document_selector(value: &str, selector: &str, accepted: bool) {
    check_marked_selector(
        selector,
        &format!("@trait structure info {{ x: Document }}\n@info(x: {value}) @mark string S"),
        (!accepted).then_some("example#S"),
    );
}

#[test_case(":is(integer, :is(blob, string $s(*))) :in(:root(string))"; "nested filter union with bound root membership")]
#[test_case("string $x(:root(string)) :in(${x})"; "captured root membership")]
#[test_case("string:in(:root(string))"; "terminal root")]
#[test_case("string:in(:root(string) string)"; "root with suffix")]
#[test_case("string $x(:root(string) string) :in(${x})"; "captured root with suffix")]
#[test_case("string $x(:recursive(:is(:root(string), :root(number))) string) :in(${x})"; "captured fixed recursive suffix")]
#[test_case("string $s(*) :in(:recursive(:is(:root(number), :root(string))) string)"; "bound fixed recursive suffix")]
#[test_case("string :in($s(*) :recursive(:is(:root(number), :root(string))) string) [var|s]"; "predicate write before fixed recursive suffix")]
#[test_case("string $x($s(*) :recursive(:root(string))) :in(${x}) [var|s]"; "nested capture before fixed recursive suffix")]
#[test_case("string:in(:is(:root(string)))"; "single root union")]
#[test_case("string:in(:recursive(:root(string)))"; "recursive root")]
#[test_case("string:in(:recursive(string :root(string)))"; "recursive root behind a filter")]
#[test_case("string:in(:each(:recursive(:is(:root(number), :root(string))) string))"; "nested recursive root union with suffix")]
#[test_case(&format!("string:in({MIXED_UNION})"); "mixed cached and local union")]
#[test_case(&format!("string:in({RECURSIVE_MIXED_UNION})"); "recursive mixed cached and local union")]
#[test_case(&format!("string $s(*) :in({RECURSIVE_MIXED_UNION}) [var|s]"); "independent recursive seed in a bound predicate")]
#[test_case("string $s(*) :not(:recursive(:is(:root(string), string)) [var|s] integer)"; "failed bound suffix shares recursive seed")]
#[test_case(&format!("string $s({RECURSIVE_MIXED_UNION}) :in(${{s}})"); "independent recursive seed in a capture")]
#[test_case("string:in(:recursive(:each(:recursive(:is(:root(string[id|name^=S]), string[trait|sensitive])) string)))"; "nested recursive mixed union")]
#[test_case("string:in(string :is(:root(string), string[trait|sensitive]) string)"; "mixed union after a prefix with a suffix")]
#[test_case("string $s(*) :in(string :is(:root(string), string[trait|sensitive]) string) [var|s]"; "bound selector reuses independent mixed predicate after prefix")]
#[test_case("string:in(:is(string :is(:root(string), string[trait|sensitive]) string, blob) string)"; "nested prefixed union arm with a shared suffix")]
#[test_case("string:in(:each(string :recursive(:is(:root(string), string[trait|sensitive])), blob) string)"; "nested prefixed recursive arm with a shared suffix")]
#[test_case("string:in(string :recursive(:each(:root(string), string[trait|sensitive])) string)"; "mixed recursion after a prefix with a suffix")]
#[test_case("string:in(:is(:root(string), string[trait|sensitive]) string :root(string))"; "mixed prefix gates a fixed suffix")]
#[test_case("string:in(:is(:root(blob[id|name=Missing]), string) :is(:root(string), string[trait|sensitive]) string)"; "consecutive mixed stages reach the second root")]
#[test_case("string:in(:recursive(:is(string :is(:root(string), string[trait|sensitive]) string, blob)))"; "recursive frontier reaches gated root")]
fn cached_root_membership_across_many_applications(selector: &str) {
    let mut body = String::new();
    for index in 0..2048 {
        writeln!(body, "@mark string S{index}").unwrap();
    }
    check_marked_selector(selector, &body, None);
}

#[test_case(512, ":is(:is(:root(string), blob), integer)"; "error root unrelated 512")]
#[test_case(2048, ":is(:is(:root(string), blob), integer)"; "error root unrelated 2048")]
#[test_case(2048, &format!("{ERROR_ROOT} :is(< operation, operation) :root(string)"); "error root shared continuation")]
#[test_case(512, ":is(:root(operation -[error]-> [trait|error=client] :root(string)), :root(operation -[error]-> [trait|error=server] :root(string)))"; "replayed roots retain conditional membership")]
#[test_case(512, ":root(:is(string, :root(blob)) :recursive(:is(string, operation -[error]-> [trait|error=client])) string)"; "cached rooted union retains first emissions")]
fn membership_with_missing_error(count: usize, selector: &str) {
    let mut body = String::from("operation O { errors: [Missing] }\n");
    for index in 0..count {
        writeln!(body, "@mark string S{index}").unwrap();
    }
    check_unknown_targets(&format!("string:in({selector})"), &body, 1);
}

#[test_case(1024, ":is([trait|error=client] :root(operation), [trait|error=server] :root(operation))"; "equivalent roots 1024")]
#[test_case(1024, ":is([trait|error=client] :root(operation), [trait|error=server] :root(serviceType))"; "overlapping roots 1024")]
#[test_case(2048, ":is([trait|error=client] :root(operation:not([id|name=S0])), [trait|error=client] :root(operation:not([id|name=S1])), [trait|error=client] :root(operation:not([id|name=S2])), [trait|error=server] :root(operation:not([id|name=S3])), [trait|error=server] :root(operation:not([id|name=S4])), [trait|error=server] :root(operation:not([id|name=S5])))"; "nine overlapping root pairs share one intersection")]
#[test_case(256, ":is(:root(operation), blob)"; "union 256")]
#[test_case(512, ":is(:root(operation), blob)"; "union 512")]
#[test_case(512, ":is(:root(operation), structure)"; "mixed root 512")]
#[test_case(512, ":is(:root(operation), structure) operation"; "mixed root suffix 512")]
#[test_case(256, ":root(operation)"; "direct 256")]
#[test_case(512, ":root(operation)"; "direct 512")]
#[test_case(512, ":recursive(:is(-[trait]->, <-[trait]-)) < operation"; "recursive trait hub 512")]
#[test_case(1024, ":recursive(:is([trait|error] -[trait]->, <-[trait]-)) < operation"; "filtered recursive trait hub 1024")]
fn distinct_missing_errors_share_root(count: usize, suffix: &str) {
    check_distinct_errors(count, &format!("operation -[error]-> {suffix}"));
}

#[test_case(":root(operation)"; "direct root")]
#[test_case(":test(:root(operation))"; "nested root")]
#[test_case(":test(:recursive(:root(operation)))"; "nested recursive root")]
#[test_case(":test(:recursive(:root(operation)) [id|name=S0])"; "nested recursive root continuation")]
#[test_case(":test(:root(operation) [id|name=S0])"; "nested root continuation")]
#[test_case(":root(operation -[error]-> :recursive(:is(-[trait]->, <-[trait]-)) < operation)"; "root shares recursive trait hub")]
fn missing_error_predicates_share_root(predicate: &str) {
    check_distinct_errors(1024, &format!("operation:test(-[error]-> {predicate})"));
}

#[test_case(256, ""; "projected roots 256")]
#[test_case(1024, ""; "projected roots 1024")]
#[test_case(256, "operation "; "gated projections 256")]
#[test_case(512, "operation "; "gated projections 512")]
#[test_case(1024, "operation "; "gated projections 1024")]
#[test_case(1024, "operation [id|namespace=example] "; "multiple projection gates")]
#[test_case(256, ":is(operation, service) "; "union projections 256")]
#[test_case(512, ":is(operation, service) "; "union projections 512")]
#[test_case(1024, ":is(operation, service) "; "union projections 1024")]
#[test_case(1024, ":each(:is(operation, service) [id|namespace=example], blob) "; "nested union projections")]
fn shared_projected_witnesses(count: usize, gate: &str) {
    check_distinct_errors(
        count,
        &format!(
            "operation:test({gate}:test(:root(operation -[error]-> [trait|error=client])), :test(:root(operation -[error]-> [trait|error=server])))"
        ),
    );
}

#[test_case(2, "", ""; "independent endpoints admit opposite exclusions")]
#[test_case(128, "", ""; "many independent exclusions avoid assignment enumeration")]
#[test_case(2, ":test(operation :in(", ")) [id|name=S]"; "independent wrapped endpoints admit opposite exclusions")]
#[test_case(128, ":test(operation :in(", ")) [id|name=S]"; "many wrapped exclusions avoid assignment enumeration")]
#[test_case(128, ":test(operation ", ", service)"; "many gated alternatives avoid assignment enumeration")]
#[test_case(128, ":not(:not(", "))"; "many nested exclusions avoid assignment enumeration")]
fn independent_error_exclusions(count: usize, prefix: &str, suffix: &str) {
    let mut selector = String::from("operation");
    for i in 1..=count {
        let value = if i % 2 == 0 { "client" } else { "server" };
        write!(
            selector,
            "{prefix}:not(-[error]-> [id|name=E{i}][trait|error={value}]){suffix}"
        )
        .unwrap();
    }
    check_error_pins(&selector, count);
}

#[test_case(128, 60; "deep even negation preserves last of 128 pins")]
#[test_case(512, 4; "even negation preserves last of 512 pins")]
fn nested_error_pins(count: usize, depth: usize) {
    let selector = format!(
        "operation:test({}-[error]-> [trait|error=client]{}, -[error]-> [id|name=E{count}][trait|error=server])",
        ":not(".repeat(depth),
        ")".repeat(depth),
    );
    check_error_pins(&selector, count);
}

#[test_case(128, CONFLICTING_GATE; "128 required pins")]
#[test_case(512, CONFLICTING_GATE; "512 required pins")]
#[test_case(512, "operation:not(:topdown(:not(-[error]-> [trait|error=client]), -[error]-> [trait|error=server]))"; "512 topdown exclusion pins")]
fn wide_conflicting_guards(count: usize, selector: &str) {
    check_error_pins(selector, count);
}

fn check_error_pins(selector: &str, count: usize) {
    let mut body = String::from("@mark operation S { errors: [");
    for i in 1..=count {
        write!(body, " E{i}").unwrap();
    }
    body.push_str("] }");
    check_unknown_targets(selector, &body, count);
}

#[test_case(256; "synthetic enum keys 256")]
#[test_case(1024; "synthetic enum keys 1024")]
fn missing_enum_key_probes(count: usize) {
    let mut body = String::new();
    for i in 0..count {
        writeln!(body, "@mark map S{i} {{ key: Missing{i}, value: String }}").unwrap();
    }
    check_unknown_targets(
        "map:test(> [id|member=key] > enum [trait|enum ?= true][trait|(keys)=smithy.synthetic#enum][trait|(length) >= 1][trait|enum|(values)|name ?= true][trait|enum|(values)|value|(length) >= 1])",
        &body,
        count,
    );
}

fn check_distinct_errors(count: usize, selector: &str) {
    let mut body = String::new();
    for index in 0..count {
        writeln!(
            body,
            "@mark operation S{index} {{ errors: [Missing{index}] }}"
        )
        .unwrap();
    }
    check_unknown_targets(selector, &body, count);
}

#[test_case(DATA_PRESENT, "Earlier, Missing", "", true; "later document may be null")]
#[test_case(DATA_PRESENT, "Missing, Earlier", "", false; "later nonnull document wins")]
#[test_case(DATA_PRESENT, "Earlier, Missing", "@data(\"local\")", false; "local nonnull document wins")]
#[test_case("operation:test(-[input]-> [trait|example#data ?= false])", "Earlier, Missing", "@data(null)", false; "local null document wins")]
#[test_case("operation:test(-[input]-> [trait|example#data])", "Earlier, Missing", "", false; "provisional document key still exists")]
#[test_case("operation:test(-[input]-> [trait|(keys)=example#data])", "Earlier, Missing", "", false; "provisional document key projects")]
#[test_case("operation:not(-[input]-> [trait|example#data ?= false])", "Earlier, Missing", "", true; "cannot negate possible null")]
fn provisional_document_presence(selector: &str, parents: &str, local: &str, rejected: bool) {
    let body = format!(
        "@trait document data\n@mixin @data(\"old\") structure Earlier {{}}\n{local} structure Input with [{parents}] {{}}\n@mark operation S {{ input: Input }}"
    );
    check_incomplete_relationship(selector, &body, None, rejected);
}

#[test_case("Earlier, Missing", "", true; "later missing member may replace documentation")]
#[test_case("Missing, Earlier", "", false; "later known member settles documentation")]
#[test_case("Earlier, Missing", "@documentation(\"local\") x: String", false; "local member settles documentation")]
#[test_case("Earlier, Missing", "x: String", true; "bare restatement does not settle documentation")]
#[test_case("Earlier, Mid", "", true; "later open parent may supply member")]
#[test_case("Mid, Earlier", "", false; "earlier open parent cannot override member")]
fn provisional_member_documentation(parents: &str, local: &str, rejected: bool) {
    let mid = if parents.contains("Mid") {
        "@mixin structure Mid with [Missing] {}"
    } else {
        ""
    };
    let body = format!(
        "@mixin structure Earlier {{ @documentation(\"old\") x: String }}\n{mid}\n@mark structure S with [{parents}] {{ {local} }}"
    );
    check_incomplete_relationship(NO_NEW_MEMBER_DOC, &body, None, rejected);
}

#[test_case(DATA_PRESENT, "Earlier, Later", true; "later null removes named value")]
#[test_case(DATA_PRESENT, "Later, Earlier", false; "later nonnull restores named value")]
#[test_case("operation:test(-[input]-> [trait|(keys)=example#data])", "Earlier, Later", false; "later null retains projected key")]
#[test_case(NO_NEW_MEMBER_DOC, "Earlier, Later", true; "later documented slot wins")]
#[test_case(NO_NEW_MEMBER_DOC, "Later, Earlier", false; "reversed documented slot wins")]
fn resolved_trait_order(selector: &str, parents: &str, rejected: bool) {
    let target = if selector == NO_NEW_MEMBER_DOC {
        format!("@mark structure S with [{parents}] {{}}")
    } else {
        format!("structure Input with [{parents}] {{}}\n@mark operation S {{ input: Input }}")
    };
    let body = format!(
        "@trait document data\n@mixin @data(\"old\") structure Earlier {{ @documentation(\"old\") x: String }}\n@mixin @data(null) structure Later {{ @documentation(\"new\") x: String }}\n{target}"
    );
    check_marked_selector(selector, &body, rejected.then_some("example#S"));
}

#[test_case(NO_INPUT_DOC, "smithy.api#String"; "absolute prelude cannot supply trait")]
#[test_case(NO_INPUT_DOC_EDGE, "String"; "relative prelude cannot supply edge")]
fn prelude_parent_cannot_export_traits(selector: &str, parent: &str) {
    let text = marked_selector_source(selector, &OPEN_INPUT.replace("Missing", parent));
    let document = parse_document(&text).unwrap();
    let report = assemble_with_diagnostics(&[("test", &document)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::UnknownTarget("smithy.api#String".into())
    );
    assert_eq!(&text[error.primary.span.clone()], parent);
}

#[test_case(NO_NEW_PARENT_DOC, "Earlier, Missing", "", true; "later missing mixin may override earlier value")]
#[test_case(NO_NEW_PARENT_DOC, "Missing, Earlier", "", false; "later known mixin settles earlier uncertainty")]
#[test_case(NO_NEW_PARENT_DOC, "Earlier, Missing", "@documentation(\"local\")", false; "local value settles later uncertainty")]
#[test_case("operation:test(-[input]-> -[mixin]-> [trait|documentation=old])", "Earlier, Missing", "", true; "provisional value cannot prove equality")]
#[test_case("operation:test(-[input]-> -[mixin]-> [trait|documentation])", "Earlier, Missing", "", false; "provisional value still proves presence")]
#[test_case("operation:test(-[input]-> -[mixin]-> [trait|(values)=old])", "Earlier, Missing", "", true; "projection cannot prove provisional value")]
#[test_case("operation:test(-[input]-> -[mixin]-> [trait|(values)=old])", "Missing, Earlier", "", false; "projection retains settled value")]
#[test_case("operation:not(-[input]-> [trait|documentation=new])", "Earlier, Missing", "", true; "ordinary consumer inherits provisional value")]
#[test_case("operation:not(-[input]-> [trait|documentation=new])", "Missing, Earlier", "", false; "ordinary consumer inherits settled value")]
fn provisional_documentation(selector: &str, parents: &str, local: &str, rejected: bool) {
    let body = format!(
        "@mixin @documentation(\"old\") structure Earlier {{}}\n{local} @mixin structure Mid with [{parents}] {{}}\nstructure Input with [Mid] {{}}\n@mark operation S {{ input: Input }}"
    );
    check_incomplete_relationship(selector, &body, None, rejected);
}

#[test_case(NO_INPUT_DOC, OPEN_INPUT, "", false; "plain ordinary input attribute")]
#[test_case(NO_INPUT_DOC, OPEN_INPUT, "@documentation(\"doc\")", true; "documented ordinary input attribute")]
#[test_case(NO_INPUT_DOC_EDGE, OPEN_INPUT, "", false; "plain ordinary input edge")]
#[test_case(NO_INPUT_DOC_EDGE, OPEN_INPUT, "@documentation(\"doc\")", true; "documented ordinary input edge")]
#[test_case(NO_REVERSE_DOC, DOC_OPERATION, "", false; "plain input has no reverse documentation edge")]
#[test_case(NO_REVERSE_DOC, DOC_OPERATION, "@documentation(\"doc\")", true; "documented input has reverse documentation edge")]
#[test_case(NO_INPUT_STRING, OPEN_INPUT, "", false; "plain input cannot inherit prelude string")]
#[test_case(NO_INPUT_REQUIRED, OPEN_INPUT, "", false; "plain structure has no required trait")]
#[test_case(NO_PARENT_DOC, MID, "", false; "plain parent attribute")]
#[test_case(NO_PARENT_DOC, MID, "@documentation(\"doc\")", true; "documented parent attribute")]
#[test_case(NO_PARENT_DOC_EDGE, MID, "", false; "plain parent edge")]
#[test_case(NO_PARENT_DOC_EDGE, MID, "@documentation(\"doc\")", true; "documented parent edge")]
#[test_case(NO_INPUT_ANCESTOR_DOC, INPUT_CHAIN, "", false; "plain input ancestor")]
#[test_case(NO_INPUT_ANCESTOR_DOC, INPUT_CHAIN, "@documentation(\"doc\")", true; "documented input ancestor")]
fn resolved_ancestor_documentation(
    selector: &str,
    consumer: &str,
    annotation: &str,
    rejected: bool,
) {
    check_marked_selector(
        selector,
        &format!("{annotation} @mixin structure Missing {{}}\n{consumer}"),
        rejected.then_some("example#S"),
    );
}

#[test_case("client"; "missing parent does not pin independent client error")]
#[test_case("server"; "missing parent does not pin independent server error")]
fn unrelated_parent_preserves_error_alternatives(value: &str) {
    check_unknown_targets(
        &format!("operation:not(-[error]-> [trait|error={value}])"),
        "@mark operation S with [Missing] {errors:[Other]}",
        2,
    );
}

#[test_case("client"; "unreachable mixin arm preserves client alternative")]
#[test_case("server"; "unreachable mixin arm preserves server alternative")]
fn unrelated_mixin_branch_preserves_error_alternatives(value: &str) {
    check_unknown_targets(
        &format!("operation:not(:is(-[input]-> -[mixin]->, -[error]-> [trait|error={value}]))"),
        "structure Other with [Missing] {}\n@mark operation S {errors:[Unknown]}",
        2,
    );
}

#[test_case("Other", Some("example#S"); "independent target can be server")]
#[test_case("Unreachable", None; "unreachable target cannot supply server")]
fn nested_traversal_can_reach_an_independent_error_choice(name: &str, rejected: Option<&str>) {
    check_guarded_selection(
        &format!(
            "structure:test(> member > [id|name=Missing] :not([trait|error=client] :test(< member < structure > member > [id|name={name}] [trait|error=server])))"
        ),
        "@mark structure S { x: Missing, y: Other }",
        2,
        rejected,
    );
}

#[test_case("structure $d(> member >) :not([var|d|trait|error=other])", "@mark structure S { x: A, y: B }", 2; "multiple optional errors exclude illegal classes")]
#[test_case("structure $d(> member >) :not([var|d|trait|error|(length) != 6])", "@mark structure S { x: A, y: B }", 2; "multiple optional errors retain class length")]
#[test_case("structure $d(> member >) :not(${d} [trait|error=client] $x(*) [trait|error=server])", "@mark structure S { x: Missing }", 1; "optional error contradiction without unrelated error")]
#[test_case("structure $d(> member >) :not(${d} [trait|error=client] $x(*) [trait|error=server])", "@mark structure S { x: Missing }\noperation Other { errors: [UnresolvedError] }", 2; "optional error contradiction with unrelated error")]
#[test_case("structure $d(> member >) :not(${d} [trait|error=client] $x(*) [@trait: server = @{smithy.api#error}])", "@mark structure S { x: Missing }\noperation Other { errors: [UnresolvedError] }", 2; "scoped alias cannot change a captured optional error class")]
fn check_unknown_targets(selector: &str, body: &str, count: usize) {
    check_guarded_selection(selector, body, count, None);
}

#[test_case("test", false, true; "test covers optional error without unrelated error")]
#[test_case("is", false, true; "union covers optional error without unrelated error")]
#[test_case("test", true, true; "test covers optional error with unrelated error")]
#[test_case("is", true, true; "union covers optional error with unrelated error")]
#[test_case("test", false, false; "test misses optional server")]
#[test_case("is", true, false; "union misses optional server")]
fn captured_optional_error_coverage(function: &str, unrelated: bool, exhaustive: bool) {
    let presence = if exhaustive { "" } else { "=client" };
    let selector = format!(
        "structure $d(> member >) :{function}([var|d|trait|error{presence}], [var|d|trait|error ?= false])"
    );
    let mut body = "@mark structure S { x: Missing }".to_owned();
    if unrelated {
        body.push_str("\noperation Other { errors: [UnresolvedError] }");
    }
    check_guarded_selection(
        &selector,
        &body,
        1 + usize::from(unrelated),
        (!exhaustive).then_some("example#S"),
    );
}

#[test_case("=client", None, true, true; "unrelated error does not change client overwrite")]
#[test_case("=client", Some("client"), false, true; "resolved client clears the capture")]
#[test_case("=client", Some("server"), false, false; "resolved server retains the capture")]
#[test_case("=client", Some(""), false, false; "resolved absence retains the capture")]
#[test_case("?=false", None, false, true; "missing optional endpoint can clear on absence")]
#[test_case("?=false", None, true, true; "unrelated error does not change absence overwrite")]
#[test_case("?=false", Some(""), false, true; "resolved absence clears the capture")]
#[test_case("?=false", Some("client"), false, false; "resolved presence retains the capture")]
#[test_case("?=false", Some("server"), false, false; "resolved server retains the capture for absence guard")]
fn guarded_optional_overwrite(guard: &str, class: Option<&str>, unrelated: bool, rejected: bool) {
    let selector = format!(
        "structure $d(> member >) $x(*) :is([var|d|trait|error{guard}] $x(integer) integer, [var|x])"
    );
    let mut body = String::from("@mark structure S { x: Missing }");
    if let Some(class) = class {
        if !class.is_empty() {
            write!(body, "\n@error(\"{class}\")").unwrap();
        }
        body.push_str("\nstructure Missing {}");
    }
    if unrelated {
        body.push_str("\noperation Other { errors: [UnresolvedError] }");
    }
    check_guarded_selection(
        &selector,
        &body,
        usize::from(class.is_none()) + usize::from(unrelated),
        rejected.then_some("example#S"),
    );
}

#[test_case("[@var|d|trait: client = @{smithy.api#error}]"; "relative scoped alias")]
#[test_case("[@var: @{d|trait|error} = client]"; "capture scoped error path")]
fn scoped_optional_overwrite_enters_guarded_stream(guard: &str) {
    check_guarded_selection(
        &format!("structure $d(> member >) $x(*) :is({guard} $x(integer) integer, [var|x])"),
        "@mark structure S { x: Missing }",
        1,
        Some("example#S"),
    );
}

#[test_case("[var|d|trait|error ?= false] $x(*) integer, [var|d|trait|error] $x(*) integer, [var|x]", false; "absence and presence writes establish the capture")]
#[test_case("[var|d|trait|error ?= false] $x(*) integer, [var|x]", true; "absence alone cannot establish the capture")]
#[test_case("[var|d|trait|error] $x(*) integer, [var|x]", true; "presence alone cannot establish the capture")]
fn guarded_optional_introduction(arms: &str, rejected: bool) {
    check_guarded_selection(
        &format!("structure $d(> member >) $x(integer) :is({arms})"),
        "@mark structure S { x: Missing }",
        1,
        rejected.then_some("example#S"),
    );
}

#[test]
fn local_test_keeps_later_endpoint_coverage() {
    let names = (0..12).map(|i| format!("E{i}")).collect::<Vec<_>>();
    let mut selector = String::from("operation ");
    for name in &names {
        write!(selector, "${name}(-[error]-> [id|name={name}]) ").unwrap();
    }
    selector.push_str(":test(");
    for name in &names {
        write!(selector, "[var|{name}|trait|error=client], ").unwrap();
    }
    selector.push_str("[var|E11|trait|error=server])");
    let body = format!("@mark operation S {{ errors: [{}] }}", names.join(", "));
    check_unknown_targets(&selector, &body, names.len());
}

#[test_case(1024, "member:in(> < *)"; "wildcard 1024")]
#[test_case(2048, "member:in(> < *)"; "wildcard 2048")]
#[test_case(1024, "member:test(> <)"; "existence 1024")]
#[test_case(4096, "member:test(> <)"; "existence 4096")]
#[test_case(1024, "member:in(> <)"; "reverse membership 1024")]
#[test_case(4096, "member:in(> <)"; "reverse membership 4096")]
#[test_case(1024, "member:in(< >)"; "forward membership 1024")]
#[test_case(4096, "member:in(< >)"; "forward membership 4096")]
fn terminal_neighbor(count: usize, selector: &str) {
    let mut body = String::from("structure S {\n");
    for index in 0..count {
        writeln!(body, "@mark m{index}: String").unwrap();
    }
    body.push('}');
    check_marked_selector(selector, &body, None);
}

fn nested_selector(depth: usize, prefix: &str, step: &str) -> String {
    nested_steps(depth, &format!(":recursive({prefix}"), step)
}

fn nested_steps(depth: usize, prefix: &str, step: &str) -> String {
    format!("{}{step}{}", prefix.repeat(depth), ")".repeat(depth))
}

#[test_case(16, ""; "depth sixteen")]
#[test_case(18, ""; "depth eighteen")]
#[test_case(20, ""; "depth twenty")]
#[test_case(30, "string "; "filtered closures do not reexpand starts")]
fn nested_recursive_filter(depth: usize, prefix: &str) {
    let selector = format!(
        "[id=example#S] {}",
        nested_selector(depth, prefix, "string")
    );
    check_marked_selector(&selector, "@mark string S", None);
}

#[test_case(14, "* "; "wildcard depth fourteen")]
#[test_case(18, "* "; "wildcard depth eighteen")]
#[test_case(30, "[id|namespace=example] "; "namespace filter depth thirty")]
#[test_case(30, ":is(member, structure) "; "branching prefix depth thirty")]
#[test_case(30, "> "; "neighbor prefix depth thirty")]
fn nested_recursive_cycle(depth: usize, prefix: &str) {
    let selector = format!("[id=example#S] {}", nested_selector(depth, prefix, ">"));
    check_marked_selector(&selector, "@mark structure S { @mark next: S }", None);
}

#[test]
fn recursive_membership_misses_fixed_and_local_results() {
    let mut body = String::new();
    for index in 0..2048 {
        writeln!(
            body,
            "string S{index}\n@mark structure T{index} {{ x: String }}"
        )
        .unwrap();
    }
    check_marked_selector(
        "structure:not(:in(:recursive(:is(:root(string[id|name^=S]), >))))",
        &body,
        None,
    );
}

const CHAIN: &str = "structure :recursive(> :not([trait|error=client]))";
const ROOTED_SUFFIX: &str = ":recursive(> :not([trait|error=client])) structure";

#[test_case(128, "structure :recursive(> :not(blob))"; "unrelated error 128")]
#[test_case(256, "structure :recursive(> :not(blob))"; "unrelated error 256")]
#[test_case(512, "structure :recursive(> :not(blob))"; "unrelated error 512")]
#[test_case(512, "structure :recursive(> :test(:in(:not(blob))))"; "nested independent predicates")]
#[test_case(512, CHAIN; "choice never reached")]
#[test_case(512, &format!(":root({CHAIN})"); "root chain")]
#[test_case(512, &format!(":is({CHAIN}, blob)"); "union chain")]
#[test_case(512, &format!(":is(:root({CHAIN}), blob) structure"); "fixed chain with suffix")]
#[test_case(512, &format!(":is({CHAIN}, :root(blob)) structure"); "local chain with suffix")]
#[test_case(512, &format!(":root(:is(structure, :root(blob)) {ROOTED_SUFFIX})"); "rooted union before closure 512")]
#[test_case(1024, &format!(":root(:is(structure, :root(blob)) {ROOTED_SUFFIX})"); "rooted union before closure 1024")]
#[test_case(1024, &format!(":root(:is(structure, blob) {ROOTED_SUFFIX})"); "local union before closure 1024")]
#[test_case(512, &format!(":root(:is(structure, operation) {ROOTED_SUFFIX})"); "disconnected reachable choice 512")]
#[test_case(1024, &format!(":root(:is(structure, operation) {ROOTED_SUFFIX})"); "disconnected reachable choice 1024")]
#[test_case(512, &format!(":root(:is(structure, operation -[error]->) {ROOTED_SUFFIX})"); "split before recursion 512")]
#[test_case(1024, &format!(":root(:is(structure, operation -[error]->) {ROOTED_SUFFIX})"); "split before recursion 1024")]
#[test_case(1024, &format!(":root(:is(structure, operation -[error]->) :is({ROOTED_SUFFIX}, blob))"); "split before wrapped recursion")]
#[test_case(1024, &format!(":root(:is(structure, operation -[error]->) :is({ROOTED_SUFFIX}))"); "split before single arm recursion")]
#[test_case(1024, &format!(":root(:is(structure, operation -[error]-> [trait|error=client]) {ROOTED_SUFFIX})"); "split inside union before shared recursion")]
#[test_case(1024, &format!(":root({} {ROOTED_SUFFIX})", ":is(structure, operation, operation -[error]->, < operation) ".repeat(24)); "repeated mixed frontiers before recursion")]
#[test_case(512, &format!(":root(:is(structure, operation -[error]->) :is(structure, [trait|error]) {ROOTED_SUFFIX})"); "split before filtered union and recursion")]
#[test_case(1024, &format!(":root(:each(blob, :is(:root(structure), string)) {ROOTED_SUFFIX})"); "nested fixed starts before closure")]
#[test_case(1024, &format!(":is(:is(structure, :root(blob)) {ROOTED_SUFFIX}, integer)"); "one shot union before closure")]
fn recursive_chain_with_missing_error(count: usize, selector: &str) {
    let mut body = String::from("operation Bad { errors: [Missing] }\n@mark structure S0 {}\n");
    for index in 1..count {
        writeln!(body, "structure S{index} {{ tail: S{} }}", index - 1).unwrap();
    }
    check_unknown_targets(selector, &body, 1);
}

#[test_case("structure ~> [id=example#End]"; "all structure starts")]
#[test_case(&format!("[id=example#S2047] {} [id=example#End]", nested_selector(30, "[id|namespace=example] ", ">")); "nested filtered closures on a long path")]
fn overlapping_closures_across_many_starts(selector: &str) {
    let mut body = String::from("@mark structure End {}\n");
    for index in 1..2048 {
        writeln!(body, "structure S{index} {{ tail: S{} }}", index - 1).unwrap();
    }
    body.push_str("structure S0 { tail: End }");
    check_marked_selector(selector, &body, None);
}

#[test_case(40, false; "resolved depth 40")]
#[test_case(14, true; "missing depth 14")]
#[test_case(18, true; "missing depth 18")]
#[test_case(40, true; "missing depth 40")]
fn nested_predicates_share_failed_reads(depth: usize, missing: bool) {
    let nested = nested_steps(depth, ":test(${x} ", "integer");
    check_nested_reads(&nested, missing, true);
}

#[test_case(14, false; "depth fourteen")]
#[test_case(20, false; "depth twenty")]
#[test_case(32, false; "depth thirty two")]
#[test_case(32, true; "missing error preserves last write")]
fn nested_failed_predicates_restore_last_member(depth: usize, missing: bool) {
    let nested = nested_steps(depth, ":test(${x} $s(*) ", "integer");
    check_nested_reads(
        &format!(":not({nested}) [var|s|id|member=b]"),
        missing,
        false,
    );
}

fn check_nested_reads(tail: &str, missing: bool, rejected: bool) {
    let selector = format!("structure $x(> member) {tail}");
    let body = "@mark structure S { a: String, b: String }";
    if missing {
        let body = format!("{body}\noperation Other {{ errors: [Missing] }}");
        check_incomplete_relationship(&selector, &body, None, rejected);
    } else {
        check_marked_selector(&selector, body, rejected.then_some("example#S"));
    }
}

#[test_case(2, "", false; "two large overwrites")]
#[test_case(3, "", false; "three large overwrites")]
#[test_case(2, "", true; "two probed overwrites")]
#[test_case(3, "", true; "three probed overwrites")]
#[test_case(2, "member", false; "two filtered overwrites")]
#[test_case(3, "member", false; "three filtered overwrites")]
#[test_case(2, "[id|member!=m000]", false; "two skip first")]
#[test_case(3, "[id|member!=m000]", false; "three skip first")]
#[test_case(3, "[id|member!=m046]", false; "three skip late")]
#[test_case(3, "member [id|member!=m000] [id|member!=m001]", true; "three skip prefix probe")]
#[test_case(3, "member", true; "three combined overwrites")]
fn repeated_capture_fanout(depth: usize, filter: &str, missing: bool) {
    check_capture_fanout(48, depth, filter, missing);
}

#[test_case(64, false; "resolved 64")]
#[test_case(128, false; "resolved 128")]
#[test_case(256, false; "resolved 256")]
#[test_case(64, true; "unrelated error 64")]
#[test_case(128, true; "unrelated error 128")]
#[test_case(256, true; "unrelated error 256")]
fn combined_overwrite_fanout(members: usize, missing: bool) {
    let start = std::time::Instant::now();
    check_capture_fanout(members, 3, "member", missing);
    let elapsed = start.elapsed();
    eprintln!("{members} members, unrelated error={missing}: {elapsed:?}");
    assert!(elapsed < std::time::Duration::from_secs(10), "{elapsed:?}");
}

const PRIVATE_WRITE: &str = ":not([var|a|trait|error=client] $private(*) integer) ";
const PRIVATE_READ: &str = ":not(${private}) ";

#[test_case(16, "", ""; "sixteen without guarded write")]
#[test_case(18, "", ""; "eighteen without guarded write")]
#[test_case(20, "", ""; "twenty without guarded write")]
#[test_case(16, PRIVATE_WRITE, ""; "sixteen with private guarded write")]
#[test_case(18, PRIVATE_WRITE, ""; "eighteen with private guarded write")]
#[test_case(20, PRIVATE_WRITE, ""; "twenty with private guarded write")]
#[test_case(16, PRIVATE_WRITE, PRIVATE_READ; "sixteen with a later negated private read")]
#[test_case(18, PRIVATE_WRITE, PRIVATE_READ; "eighteen with a later negated private read")]
#[test_case(20, PRIVATE_WRITE, PRIVATE_READ; "twenty with a later negated private read")]
fn pending_capture_read_fanout(reads: usize, write: &str, read: &str) {
    let reads_sequence = "${x} $s(*) ".repeat(reads);
    let selector = format!(
        "operation $a(-[error]->) $x(:is(*, ${{a}})) :is({write}{read}{reads_sequence}integer, operation)"
    );
    let start = std::time::Instant::now();
    check_unknown_targets(&selector, MISSING_ERROR, 1);
    let elapsed = start.elapsed();
    eprintln!("{reads} reads, write={write:?}, later probe={read:?}: {elapsed:?}");
    assert!(elapsed < std::time::Duration::from_secs(3), "{elapsed:?}");
}

#[test_case(0, ":is(*, *, *)", true; "three emissions leave a present capture")]
#[test_case(0, ":is(*, *)", false; "two emissions leave an empty capture")]
#[test_case(8, "", false; "eight duplicate unions")]
#[test_case(16, "", false; "sixteen duplicate unions")]
#[test_case(24, "", false; "twenty four duplicate unions")]
#[test_case(30, "", false; "thirty duplicate unions")]
fn duplicate_union_write_fanout(depth: usize, leading: &str, rejected: bool) {
    let unions = ":is(*, *) ".repeat(depth);
    let selector =
        format!("structure :not({leading} {unions} $s(:not([var|s])) integer) [var|s ?= false]");
    let start = std::time::Instant::now();
    check_marked_selector(
        &selector,
        "@mark structure S {}",
        rejected.then_some("example#S"),
    );
    let elapsed = start.elapsed();
    eprintln!("{depth} duplicate unions: {elapsed:?}");
    assert!(elapsed < std::time::Duration::from_secs(3), "{elapsed:?}");
}

#[test_case(8; "full root captures at the cache budget")]
#[test_case(32; "full root captures beyond the cache budget")]
fn duplicate_union_preserves_odd_write_parity_with_unused_captures(count: usize) {
    let mut captures = String::new();
    for i in 0..count {
        write!(captures, "$v{i}(:root(*)) ").unwrap();
    }
    let unions = ":is(*, *, *) ".repeat(20);
    let selector = format!("structure {captures}:not({unions}$s(:not([var|s])) integer) [var|s]");
    let start = std::time::Instant::now();
    check_marked_selector(&selector, "@mark structure S {}", None);
    assert!(start.elapsed() < std::time::Duration::from_secs(3));
}

#[test_case("", "", ""; "terminal set retains the successful output")]
#[test_case("$a(", "", ") [var|a] [var|s ?= false]"; "captured set retains output and even write parity")]
#[test_case("$a(:is(", ", *)", ") [var|a] [var|s]"; "forwarding union preserves odd write parity")]
fn duplicate_union_set_fanout(prefix: &str, after_unions: &str, suffix: &str) {
    let unions = ":is(*, *) ".repeat(30);
    let selector = format!("structure {prefix}{unions}{after_unions} $s(:not([var|s])){suffix}");
    let start = std::time::Instant::now();
    check_marked_selector(&selector, "@mark structure S {}", None);
    assert!(start.elapsed() < std::time::Duration::from_secs(3));
}

#[test_case(":not(:in(> member ", "))"; "membership rejects every member")]
#[test_case(":recursive(", ")"; "recursion ignores repeated discoveries")]
#[test_case(":not(:in(> member ", ")) [var|s ?= false]"; "rejected members retain even write parity")]
#[test_case(":in(:is(> member ", ", * $s(*), * $s(integer))) [var|s]"; "membership stops at first matching sibling")]
#[test_case(":recursive(", ") $seen(:not([var|seen])) [var|seen]"; "recursive tail runs once")]
fn duplicate_union_terminal_fanout(prefix: &str, suffix: &str) {
    let unions = ":is(*, *) ".repeat(30);
    let selector = format!("structure {prefix}{unions} $s(:not([var|s])){suffix}");
    let start = std::time::Instant::now();
    check_marked_selector(&selector, "@mark structure S { x: String }", None);
    assert!(start.elapsed() < std::time::Duration::from_secs(3));
}

#[test]
fn duplicate_error_union_fanout_preserves_even_write_parity() {
    let unions = ":is(*, *, > [trait|error]) ".repeat(30);
    let start = std::time::Instant::now();
    check_unknown_targets(
        &format!("structure :not({unions} $s(:not([var|s])) integer) [var|s ?= false]"),
        "@mark structure S {}\noperation Other { errors: [Missing] }",
        1,
    );
    assert!(start.elapsed() < std::time::Duration::from_secs(3));
}

#[test_case(":is(*, *)"; "second emission satisfies receiver")]
#[test_case(":is(:is(*, *), *)"; "receiver stops before third emission")]
fn duplicate_union_receiver_observes_writes(union: &str) {
    check_marked_selector(
        &format!("structure :test({union} $s(:not([var|s])) [var|s ?= false]) [var|s ?= false]"),
        "@mark structure S {}",
        None,
    );
}

fn check_capture_fanout(members: usize, depth: usize, filter: &str, missing: bool) {
    let mut body = String::from("@mark structure A {\n");
    for i in 0..members {
        writeln!(body, "m{i:03}: String").unwrap();
    }
    body.push('}');
    if missing {
        body.push_str("\noperation Other { errors: [Missing] }");
    }
    let reads =
        format!("${{x}} {filter} $s(*) $y(< structure > member :not(:in(${{s}}))) ").repeat(depth);
    check_unknown_targets(
        &format!(
            "structure $x(> member) :not({reads}integer) [var|s|id|member=m{last:03}] [var|y|id|member=m000] :not([var|y|id|member=m{last:03}])",
            last = members - 1,
        ),
        &body,
        usize::from(missing),
    );
}

#[test_case(64; "sixty four members")]
#[test_case(65; "sixty five members")]
#[test_case(128; "one hundred twenty eight members")]
fn repeated_full_fanout_preserves_last_write(members: usize) {
    let mut body = String::from("@mark structure A {\n");
    for i in 0..members {
        writeln!(body, "m{i:03}: String").unwrap();
    }
    body.push('}');
    let reads = "${x} $s(*) ".repeat(7);
    check_marked_selector(
        &format!(
            "structure $x(> member) :not({reads}integer) [var|s|id|member=m{:03}]",
            members - 1
        ),
        &body,
        None,
    );
}

#[test_case(32, true; "first sixty four predicate effects")]
#[test_case(33, true; "recurring predicates after saturation")]
#[test_case(128, true; "repeat predicate eviction preserves final writes")]
#[test_case(32, false; "first sixty four read effects")]
#[test_case(34, false; "recurring reads after saturation")]
#[test_case(128, false; "repeat read eviction preserves final writes")]
fn failed_continuations_reuse_late_effects(members: usize, predicate: bool) {
    let mut body = String::from("@mark structure A {\n");
    for i in 0..members {
        writeln!(body, "m{i:03}: String").unwrap();
    }
    body.push('}');
    let depth = 26;
    let nested = if predicate {
        format!(
            "{}integer{}",
            ":test(${x} $s(*) ".repeat(depth),
            ")".repeat(depth)
        )
    } else {
        format!("{}integer", "${x} $s(*) ".repeat(depth))
    };
    check_marked_selector(
        &format!(
            "structure $x(> member [id|member=m000,m001]) \
             :not(> member $m(*) {nested}) [var|s|id|member=m001] [var|m|id|member=m{:03}]",
            members - 1
        ),
        &body,
        None,
    );
}

#[test_case(":topdown(*)"; "every resource qualifies")]
#[test_case(":topdown([id|name=R9999])"; "late ancestor qualifies already visited descendants")]
fn topdown_shares_deep_resource_subtrees(selector: &str) {
    let mut body = String::from("@mark resource R0 {}\n");
    for i in 1..=9999 {
        writeln!(body, "resource R{i} {{ resources: [R{}] }}", i - 1).unwrap();
    }
    check_marked_selector(selector, &body, None);
}

#[test_case("${x} ", ""; "read only")]
#[test_case("${x} $s(*) ", ""; "alternating capture after every read")]
#[test_case("${x} ", "$s(integer) "; "redundant empty capture")]
#[test_case("${x} ", "$s(${x}) "; "redundant nonempty capture")]
#[test_case("${x} ", "$s(*) "; "alternating member capture")]
#[test_case("${x} [id|member] :test(member) ", "$s(*) "; "alternating writes across filtered reads")]
fn repeated_variable_reads_share_failed_continuations(read: &str, store: &str) {
    let reads = read.repeat(40);
    check_marked_selector(
        &format!("structure $x(> member) :not({reads}{store}integer)"),
        "@mark structure A { a: String, b: String }",
        None,
    );
}

#[test_case(":is"; "union branch")]
#[test_case(":recursive"; "recursive argument")]
fn nested_failed_reads_preserve_last_write(receiver: &str) {
    let reads = "${x} * $s(*) ".repeat(40);
    check_marked_selector(
        &format!("structure $x(> member) :not({receiver}({reads}integer)) [var|s|id|member=b]"),
        "@mark structure A { a: String, b: String }",
        None,
    );
}

#[test_case("${a} $last(${m}) integer"; "uncached read states still apply late writes")]
#[test_case("${a} :test($last(${m}) integer)"; "uncached predicate states still apply late writes")]
fn uncached_states_still_apply_late_writes(tail: &str) {
    let mut body = String::from("@mark structure A {\n");
    for i in 100..200 {
        writeln!(body, "m{i}: String").unwrap();
    }
    body.push('}');
    check_marked_selector(
        &format!("structure $a(*) :not(> member $m(*) {tail}) [var|last|id|member=m199]"),
        &body,
        None,
    );
}

#[test]
fn variable_predicate_stops_on_deep_fanout() {
    let steps = "${all} ".repeat(4096);
    check_marked_selector(
        &format!("structure $all(:root(*)) :test({steps})"),
        "@mark structure A {}",
        None,
    );
}

#[test]
fn recursive_neighbor_stops_on_cycles() {
    let document = parse_document("$version: \"2.0\"\nnamespace example\n@uniqueItems list Items { member: Item }\nstructure Item { children: Items }").unwrap();
    let model = assemble(&[("test", &document)]).unwrap();
    assert!(model.shapes.contains_key("example#Items"));
}
