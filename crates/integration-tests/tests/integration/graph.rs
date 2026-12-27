//! Service reachability, recursive data and effective trait validation.

use rusty_smithy_interpreter::{
    AssemblyReport, DiagnosticKind as Kind, ResolvedShape, Severity, assemble,
    assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

const SERVICE: &str = include_str!("../../fixtures/graph/service.smithy");
const JAVA: &str = include_str!("../../fixtures/graph/model.json");
const LABEL: &str = "example.graph#Branch$label";
const RANK: &str = "example.graph#rank";
const DIRECT_OPERATION_SELECTOR: &str =
    "service -[operation]-> operation ~> structure > member:test(> string)";

#[test]
fn recursive_service_matches_java_and_round_trips() {
    let doc = parse_document(SERVICE).unwrap();
    let model = assemble(&[("service.smithy", &doc)]).unwrap();
    let reloaded = from_json_ast(JAVA).unwrap();
    assert_eq!(reloaded, model);
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    let files = to_idl(&reloaded).unwrap();
    let rebuilt = parse_document(&files["example.graph.smithy"]).unwrap();
    assert_eq!(assemble(&[("rebuilt", &rebuilt)]).unwrap(), model);
}

fn check_errors(source: &str, expected: &[(Kind, &str)]) {
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("service.smithy", &doc)]);
    check_report(source, report, expected);
}

fn check_report(source: &str, report: AssemblyReport, expected: &[(Kind, &str)]) {
    assert!(report.model.is_none(), "{report:?}");
    let errors: Vec<_> = report
        .diagnostics
        .into_iter()
        .map(|error| {
            assert_eq!(error.severity(), Severity::Error);
            assert_eq!(error.primary.source, "service.smithy");
            (error.kind, &source[error.primary.span])
        })
        .collect();
    assert_eq!(errors, expected);
}

fn rejected_rank() -> (Kind, &'static str) {
    (
        Kind::InvalidTraitTarget {
            target: LABEL.into(),
            trait_id: RANK.into(),
            selector: "service ~> structure > member:test(> string)".into(),
        },
        "@rank(5)",
    )
}

#[test_case("label: String", "label: Integer", rejected_rank(); "wrong member type")]
#[test_case("root: Node", "root: String", rejected_rank(); "detached data")]
#[test_case("[Read]", "[]", rejected_rank(); "unbound operation")]
#[test_case("> string)", "> string", (Kind::InvalidTraitSelector {
    trait_id: RANK.into(), offset: 43,
}, r#"@trait(selector: "service ~> structure > member:test(> string")"#); "malformed selector")]
#[test_case("@rank(5)", "@rank(6)", (Kind::InvalidTraitValue {
    target: LABEL.into(), trait_id: RANK.into(), reason: "$: smithy.api#range max 5, found 6".into(),
}, "@rank(6)"); "rank above maximum")]
#[test_case("label: String", "@recommended label: String", (Kind::ConflictingTraits {
    target: LABEL.into(), pairs: vec![("smithy.api#recommended".into(), "smithy.api#required".into())],
}, "@recommended"); "incompatible member traits")]
#[test_case("next: Node", "@required next: Node", (Kind::InvalidRecursion("example.graph#Node".into()), "Node"); "required self cycle")]
#[test_case("[Read]", "[Read, Missing]", (Kind::UnknownTarget("example.graph#Missing".into()), "Missing"); "missing sibling operation")]
#[test_case("[Read]", "[Missing]", (Kind::UnknownTarget("example.graph#Missing".into()), "Missing"); "missing sole operation")]
#[test_case("[Read]", "[ReadOutput]", (Kind::InvalidRelationship {
    property: "operations", target: "example.graph#ReadOutput".into(),
}, "ReadOutput"); "wrong kind sole operation")]
#[test_case("[Read]", "[Read, Node]", (Kind::InvalidRelationship {
    property: "operations", target: "example.graph#Node".into(),
}, "Node"); "structure as operation")]
fn reports_one_error(before: &str, after: &str, expected: (Kind, &str)) {
    check_errors(&SERVICE.replace(before, after), &[expected]);
}

#[test]
fn required_mutual_cycle_reports_only_participants() {
    check_errors(
        &SERVICE.replace("parent: Node", "@required parent: Node"),
        &[
            (Kind::InvalidRecursion("example.graph#Node".into()), "Node"),
            (
                Kind::InvalidRecursion("example.graph#Branch".into()),
                "Branch",
            ),
        ],
    );
}

#[test_case("[Read, Missing]", "label: String", "label: Integer"; "broken sibling")]
#[test_case("[Missing]", "label: String", "label: Integer"; "wrong member type")]
#[test_case("[Missing]", "root: Node", "root: String"; "detached data")]
#[test_case("[Missing]", "structure Node", "operation Other {}\nstructure Node"; "ambiguous operations")]
fn preserves_independent_selector_error(operations: &str, before: &str, after: &str) {
    let source = SERVICE.replace("[Read]", operations).replace(before, after);
    check_errors(
        &source,
        &[
            (
                Kind::UnknownTarget("example.graph#Missing".into()),
                "Missing",
            ),
            rejected_rank(),
        ],
    );
}

#[test_case(
    "structure Cycle { @required next: Cycle }", Kind::InvalidRecursion("example.graph#Cycle".into());
    "required recursion"
)]
#[test_case(
    "@mixin structure Cycle with [Cycle] {}", Kind::MixinCycle("example.graph#Cycle".into());
    "mixin cycle"
)]
fn selector_retry_requires_valid_assembly(extra: &str, kind: Kind) {
    let source = SERVICE.replace("[Read]", "[Missing]");
    check_errors(
        &format!("{source}\n{extra}"),
        &[
            (kind, "Cycle"),
            (
                Kind::UnknownTarget("example.graph#Missing".into()),
                "Missing",
            ),
            rejected_rank(),
        ],
    );
}

#[test_case(""; "resource alone")]
#[test_case("service Other { operations: [Absent] }"; "disconnected missing operation")]
fn independent_resource_match(other: &str) {
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "service:test(-[resource]-> *)") structure mark {{}}
@mark service Api {{ resources: [Text] }}
string Text
{other}
"#
    );
    let mut errors = vec![(
        Kind::InvalidRelationship {
            property: "resources",
            target: "example#Text".into(),
        },
        "Text",
    )];
    if !other.is_empty() {
        errors.push((Kind::UnknownTarget("example#Absent".into()), "Absent"));
    }
    check_errors(&source, &errors);
}

#[test_case(
    "service:is(:test(-[operation]-> operation):test(-[resource]-> string), :not(-[operation]-> operation))",
    true, true; "removing declared operation cannot create a negative alternative"
)]
#[test_case(
    "service:test(:is(:test(-[operation]-> operation):test(-[resource]-> string), :test(:not(:root(service -[operation]-> operation)))))",
    true, true; "nested predicate and root retain the declared operation"
)]
#[test_case(
    "service:is(:test(-[operation]-> operation):test(-[resource]-> string), :not(~> string))",
    true, false; "removing invalid resource cannot create a negative closure"
)]
#[test_case(
    "service:is(:test(-[operation]-> operation):test(-[resource]-> string), :not(:not(-[operation]-> operation)):test(-[resource]-> string))",
    true, true; "double negation still requires the declared operation"
)]
#[test_case(
    "service:test(:is(:test(-[operation]-> operation):test(-[resource]-> string), :test(-[resource]-> string)))",
    false, true; "nested resource-only alternative remains independent"
)]
#[test_case(
    "service:test(:is(:test(-[operation]-> operation):test(-[resource]-> string), :test(-[operation]-> operation)))",
    false, false; "nested operation-only alternative survives invalid resource"
)]
#[test_case(
    "service:not(-[operation]-> [trait|documentation])",
    false, false; "unknown operation trait retains ordinary negation behavior"
)]
fn service_selector_needs_original_evidence(
    selector: &str,
    rejected: bool,
    repaired_rejected: bool,
) {
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
@mark service Api {{ operations: [Missing], resources: [Text] }}
string Text
"#
    );
    let rejection = (
        Kind::InvalidTraitTarget {
            target: "example#Api".into(),
            trait_id: "example#mark".into(),
            selector: selector.into(),
        },
        "@mark",
    );
    let repaired = source.replace("resources: [Text]", "resources: [R]")
        + "operation Missing {}\nresource R {}\n";
    if repaired_rejected {
        check_errors(&repaired, std::slice::from_ref(&rejection));
    } else {
        let doc = parse_document(&repaired).unwrap();
        assert!(assemble(&[("service.smithy", &doc)]).is_ok());
    }
    let mut errors = vec![
        missing_operation(),
        (
            Kind::InvalidRelationship {
                property: "resources",
                target: "example#Text".into(),
            },
            "Text",
        ),
    ];
    if rejected {
        errors.push(rejection);
    }
    check_errors(&source, &errors);
}

#[test_case(
    "service:not(:root(service -[operation]-> :is([trait|documentation])))",
    true, false; "layered optional attribute"
)]
#[test_case(
    "service:not(:root(service -[operation]-> :is([trait|documentation])))",
    false, false; "unlayered optional attribute"
)]
#[test_case(
    "service:not(:root(service -[operation]-> [trait|documentation]))",
    true, false; "optional attribute without a union"
)]
#[test_case(
    "service:not(:root(service -[operation]-> :is(:test([trait|documentation]))))",
    true, false; "layered nested optional predicate"
)]
#[test_case(
    "service:not(:root(service -[operation]-> :is(:topdown([trait|documentation]))))",
    true, false; "layered topdown qualifier"
)]
#[test_case(
    "service:is(:test(-[operation]-> operation):test(-[resource]-> string), :not(:root(service -[operation]-> :is(operation))))",
    true, true; "layered negation still sees the excluded operation"
)]
fn unrelated_missing_error_preserves_ordinary_evidence(
    selector: &str,
    missing_error: bool,
    rejected: bool,
) {
    let read = if missing_error {
        "operation Read { errors: [Absent] }"
    } else {
        ""
    };
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
@mark service Api {{ operations: [Missing], resources: [Text] }}
string Text
{read}
"#
    );
    let mut errors = Vec::new();
    if missing_error {
        errors.push((Kind::UnknownTarget("example#Absent".into()), "Absent"));
    }
    errors.extend([
        missing_operation(),
        (
            Kind::InvalidRelationship {
                property: "resources",
                target: "example#Text".into(),
            },
            "Text",
        ),
    ]);
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Api".into(),
                trait_id: "example#mark".into(),
                selector: selector.into(),
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("[trait|error=client]", false; "no excluded relationship")]
#[test_case("[trait|error=client]", true; "unrelated excluded relationship")]
#[test_case(":is([trait|error=client])", true; "layered unrelated excluded relationship")]
fn excluded_relationship_preserves_missing_error_choices(predicate: &str, invalid_resource: bool) {
    let extra = if invalid_resource {
        "service Other { resources: [Text] }\nstring Text"
    } else {
        ""
    };
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "operation:not(-[error]-> {predicate})") structure mark {{}}
service Api {{ operations: [Missing] }}
@mark operation Read {{ errors: [Absent] }}
{extra}
"#
    );
    let mut errors = vec![
        (Kind::UnknownTarget("example#Absent".into()), "Absent"),
        missing_operation(),
    ];
    if invalid_resource {
        errors.push((
            Kind::InvalidRelationship {
                property: "resources",
                target: "example#Text".into(),
            },
            "Text",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("string", true; "excluded input still defeats nested negation")]
#[test_case("structure", false; "valid input supports the positive alternative")]
fn missing_error_predicate_keeps_edge_polarity(kind: &str, rejected: bool) {
    let selector = format!(
        "operation:test(:root(service -[operation]-> operation[id|name=Missing])) :is(:test(-[error]-> :test(<-[error]- operation -[input]-> {kind})), :test(-[error]-> :not(<-[error]- operation -[input]-> {kind})))"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing] }}
@mark operation Read {{ input: Input, errors: [Absent] }}
{kind} Input{body}
"#,
        body = if rejected { "" } else { " {}" },
    );
    let mut errors = Vec::new();
    if rejected {
        errors.push((
            Kind::InvalidOperationTarget {
                property: "input",
                target: "example#Input".into(),
            },
            "Input",
        ));
    }
    errors.extend([
        (Kind::UnknownTarget("example#Absent".into()), "Absent"),
        missing_operation(),
    ]);
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Read".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test]
fn same_selector_checks_placeholder_dependence_per_target() {
    let selector = "service:test(-[operation]-> operation) -[resource]-> string";
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing], resources: [Text] }}
service Other {{ operations: [Read], resources: [Name] }}
operation Read {{}}
@mark string Text
@mark string Name
"#
    );
    check_errors(
        &source,
        &[
            missing_operation(),
            (
                Kind::InvalidRelationship {
                    property: "resources",
                    target: "example#Text".into(),
                },
                "Text",
            ),
            (
                Kind::InvalidRelationship {
                    property: "resources",
                    target: "example#Name".into(),
                },
                "Name",
            ),
            (
                Kind::InvalidTraitTarget {
                    target: "example#Text".into(),
                    trait_id: "example#mark".into(),
                    selector: selector.into(),
                },
                "@mark",
            ),
        ],
    );
}

#[test_case("input", " -[operation]-> operation -[input]-> string", true; "invalid sibling input")]
#[test_case("output", " -[operation]-> operation -[output]-> string", true; "invalid sibling output")]
#[test_case("input", "", false; "direct operation role survives invalid input")]
fn declared_operation_evidence(property: &'static str, traversal: &str, rejected: bool) {
    let selector = format!("service:test(-[operation]-> operation[id|name = Missing]){traversal}");
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
{api}service Api {{ operations: [Missing, Read] }}
service Other {{ operations: [Absent] }}
operation Read {{ {property}: Text }}
{text}string Text
"#,
        api = if rejected { "" } else { "@mark " },
        text = if rejected { "@mark " } else { "" }
    );
    let mut errors = vec![
        (
            Kind::InvalidOperationTarget {
                property,
                target: "example#Text".into(),
            },
            "Text",
        ),
        missing_operation(),
        (Kind::UnknownTarget("example#Absent".into()), "Absent"),
    ];
    if rejected {
        let error = (
            Kind::InvalidTraitTarget {
                target: "example#Text".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        );
        let corrected = source.replace(": Text", ": Request")
            + "structure Request {}\noperation Missing {}\noperation Absent {}\n";
        check_errors(&corrected, std::slice::from_ref(&error));
        errors.push(error);
    }
    check_errors(&source, &errors);
}

#[test_case(
    "", "input: Text", "service -[operation]-> operation -[input]-> string",
    [(Kind::InvalidOperationTarget { property: "input", target: "example#Text".into() }, "Text"), missing_operation()];
    "invalid operation input"
)]
#[test_case(
    "resources: [Text]", "", "service:test(-[operation]-> operation) -[resource]-> string",
    [missing_operation(), (Kind::InvalidRelationship { property: "resources", target: "example#Text".into() }, "Text")];
    "invalid service resource"
)]
#[test_case(
    "resources: [Text]", "", "string:test(<-[resource]- service:test(-[operation]-> operation))",
    [missing_operation(), (Kind::InvalidRelationship { property: "resources", target: "example#Text".into() }, "Text")];
    "invalid service resource in reverse"
)]
fn selector_retry_requires_valid_relationships(
    resources: &str,
    input: &str,
    selector: &str,
    [first, second]: [(Kind, &str); 2],
) {
    let source = format!(
        r#"$version: "2.0"
namespace example

@trait(selector: "{selector}")
structure mark {{}}

service Api {{
    operations: [Missing]
    {resources}
}}
operation Read {{ {input} }}
@mark
string Text
"#
    );
    check_errors(
        &source,
        &[
            first,
            second,
            (
                Kind::InvalidTraitTarget {
                    target: "example#Text".into(),
                    trait_id: "example#mark".into(),
                    selector: selector.into(),
                },
                "@mark",
            ),
        ],
    );
}

const MISSING_OPERATION_TEST: &str = ":test(-[operation]-> operation[id|name=Missing])";

#[test_case("for Read", "", ":test(> number)", &[(
    Kind::InvalidRelationship { property: "for", target: "example#Read".into() }, "Read"
)], true; "non-resource binding cannot supply an elided endpoint")]
#[test_case("for Read", "", ":is(:test(> number), :not(> *))", &[(
    Kind::InvalidRelationship { property: "for", target: "example#Read".into() }, "Read"
)], true; "invalid binding remains possible under negation")]
#[test_case("for Absent", "", ":test(> number)", &[(
    Kind::UnknownTarget("example#Absent".into()), "Absent"
)], false; "unresolved resource could still supply the field")]
#[test_case("", "", ":test(> number)", &[(Kind::MissingElision("id".into()), "$id")], true;
    "an unbound field has no supplier")]
#[test_case("for R", "resource R {}", ":test(> number)", &[(Kind::MissingElision("id".into()), "$id")], true;
    "a known resource without the field has no supplier")]
#[test_case("for Read with [Fields]", "@mixin structure Fields { id: Integer }", ":test(> number)", &[(
    Kind::InvalidRelationship { property: "for", target: "example#Read".into() }, "Read"
)], false; "invalid binding preserves the inherited numeric target")]
#[test_case("for Read with [Fields]", "@mixin structure Fields { id: Absent }", ":test(> [id=example#Absent] number)", &[
    (Kind::UnknownTarget("example#Absent".into()), "Absent"),
    (Kind::InvalidRelationship { property: "for", target: "example#Read".into() }, "Read")
], false; "invalid binding preserves an unresolved inherited target")]
fn declared_operation_evidence_checks_elision_bindings(
    binding: &str,
    provider: &str,
    predicate: &str,
    findings: &[(Kind, &str)],
    rejected: bool,
) {
    let selector = format!(
        "service{MISSING_OPERATION_TEST} -[operation]-> operation -[input]-> structure > member{predicate}"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing, Read] }}
operation Read {{ input: Input }}
{provider}
structure Input {binding} {{ @mark $id }}
"#
    );
    let mut errors = findings.to_vec();
    errors.push(missing_operation());
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Input$id".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("Integer", "", ":test(> number)", true; "invalid identifier cannot supply a number")]
#[test_case("Integer", "", ":is(:test(> number), :not(> *))", true; "invalid identifier still defeats negation")]
#[test_case("Absent", "", ":test(> [id=example#Absent] string)", false; "unresolved identifier preserves its identity and string role")]
#[test_case("String", "", ":test(> string)", false; "valid identifier supports the missing operation path")]
#[test_case("String", "operation Missing {}", ":test(> number)", true; "repair exposes the incompatible selector")]
#[test_case("String", "operation Missing {}", ":test(> string)", false; "repaired model accepts the compatible selector")]
fn declared_operation_evidence_checks_elided_identifiers(
    identifier: &str,
    operation: &str,
    predicate: &str,
    rejected: bool,
) {
    let selector = format!(
        "service{MISSING_OPERATION_TEST} -[operation]-> operation -[input]-> structure > member{predicate}"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing, Read] }}
operation Read {{ input: Input }}
resource R {{ identifiers: {{ id: {identifier} }} }}
structure Input for R {{ @mark $id }}
{operation}
"#
    );
    let mut errors = Vec::new();
    if operation.is_empty() {
        errors.push(missing_operation());
    }
    match identifier {
        "Integer" => errors.push((
            Kind::InvalidRelationship {
                property: "identifiers",
                target: "smithy.api#Integer".into(),
            },
            identifier,
        )),
        "Absent" => errors.push((Kind::UnknownTarget("example#Absent".into()), identifier)),
        _ => {}
    }
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Input$id".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    if errors.is_empty() {
        let doc = parse_document(&source).unwrap();
        drop(assemble(&[("service.smithy", &doc)]).unwrap());
    } else {
        check_errors(&source, &errors);
    }
}

#[test_case("First", "Read", "number", true; "a rejected property cannot loosen the identifier role")]
#[test_case("First", "Read", "[id=example#First] string", false; "a rejected property leaves the unresolved identifier")]
#[test_case("First", "Read", "[id=example#Read] string", true; "a known invalid property cannot supply its identity")]
#[test_case("Read", "First", "[id=example#First] number", false; "a rejected identifier leaves a data property")]
#[test_case("Read", "First", "[id=example#Read] number", true; "a known invalid identifier cannot supply its identity")]
#[test_case("First", "Second", "number", false; "distinct unresolved suppliers retain the possible property role")]
#[test_case("First", "First", "[id=example#First] string", false; "the same unresolved supplier retains its identity")]
#[test_case("First", "First", "number", true; "the same unresolved supplier retains its string restriction")]
fn declared_operation_evidence_filters_elision_suppliers(
    identifier: &str,
    property: &str,
    endpoint: &str,
    rejected: bool,
) {
    let selector = format!(
        "service{MISSING_OPERATION_TEST} -[operation]-> operation -[input]-> structure > member:test(> {endpoint})"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing, Read] }}
operation Read {{ input: Input }}
resource R {{ identifiers: {{ id: {identifier} }}, properties: {{ id: {property} }} }}
structure Input for R {{ @mark $id }}
"#
    );
    let mut errors = vec![missing_operation()];
    errors.extend(
        [("identifiers", identifier), ("properties", property)]
            .into_iter()
            .map(|(role, target)| {
                let id = format!("example#{target}");
                let kind = if target == "Read" {
                    Kind::InvalidRelationship {
                        property: role,
                        target: id,
                    }
                } else {
                    Kind::UnknownTarget(id)
                };
                (kind, target)
            }),
    );
    // The property overlaps an identifier and has no operation binding.
    let invalid_property = (Kind::InvalidResourceField("id".into()), property);
    errors.extend([invalid_property.clone(), invalid_property]);
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Input$id".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("foo: Integer, Foo: Text", "> member[id|member=Foo] > string", true; "case conflict cannot support the target")]
#[test_case("foo: Text, Foo: Text", "> member[id|member=foo] > string", false; "accepted spelling keeps the shared target")]
#[test_case("foo: Integer, Foo: Text, other: Text", "> member[id|member=other] > string", false; "valid sibling keeps the shared target")]
#[test_case(
    "foo: Integer, Foo: Text, other: Text",
    ":is(> member[id|member=Foo] > string, :not(> member[id|member=Foo] > string) > member[id|member=other] > string)",
    true; "case conflict remains possible under negation"
)]
#[test_case("code: Integer, Foo: Text", "> member[id|member=Foo] > string", false; "distinct spelling supports the target")]
fn declared_operation_evidence_checks_member_case_conflicts(
    members: &str,
    suffix: &str,
    rejected: bool,
) {
    let selector = format!(
        "service{MISSING_OPERATION_TEST} -[operation]-> operation -[input]-> structure {suffix}"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing, Read] }}
operation Read {{ input: Input }}
structure Input {{ {members} }}
@mark string Text
"#
    );
    let mut errors = Vec::new();
    if members.starts_with("foo:") {
        errors.push((
            Kind::MemberCaseConflict("example#Input$Foo".into(), "example#Input$foo".into()),
            "Foo",
        ));
    }
    errors.push(missing_operation());
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Text".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("integer", MISSING_OPERATION_TEST, "key", ">", true; "placeholder cannot rely on a wrong kind map key")]
#[test_case("string", MISSING_OPERATION_TEST, "key", ">", false; "placeholder can rely on a valid map key")]
#[test_case("integer", "", "key", ">", false; "independent match does not cascade")]
#[test_case("integer", MISSING_OPERATION_TEST, "value", ">", false; "a valid value edge to the same shape survives")]
#[test_case(
    "integer", MISSING_OPERATION_TEST, "key",
    ":is(> integer, :not(> integer) :root(integer[id|name=Number]))",
    true; "excluding a map key edge cannot create a negative match"
)]
fn declared_operation_evidence_checks_map_keys(
    kind: &str,
    operation_test: &str,
    member: &str,
    suffix: &str,
    rejected: bool,
) {
    let selector = format!(
        "service{operation_test} -[operation]-> operation -[input]-> structure > member > map > member[id|member={member}] {suffix}"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing, Read] }}
operation Read {{ input: Request }}
structure Request {{ table: Table }}
map Table {{ key: Number, value: {value} }}
@mark {kind} Number
"#,
        value = if member == "value" {
            "Number"
        } else {
            "String"
        },
    );
    let mut errors = Vec::new();
    if kind == "integer" {
        errors.push((Kind::InvalidMapKey("example#Number".into()), "Number"));
    }
    errors.push(missing_operation());
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Number".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("Unit", true; "unit is not evidence for a map key")]
#[test_case("String", false; "string is evidence for a map key")]
fn declared_operation_evidence_requires_eligible_map_key(key: &str, rejected: bool) {
    let selector = format!(
        "service{MISSING_OPERATION_TEST} -[operation]-> operation -[input]-> structure > member > map > member:test(> [id=smithy.api#{key}])"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing, Read] }}
operation Read {{ input: Request }}
structure Request {{ table: Table }}
map Table {{ @mark key: {key}, value: String }}
"#
    );
    let mut errors = Vec::new();
    if rejected {
        errors.push((Kind::UnitTarget("example#Table$key".into()), "Unit"));
    }
    errors.push(missing_operation());
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Table$key".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case(
    "structure Request { @mark value: Unit }", "> member:test(> [id=smithy.api#Unit])",
    "Request$value", Some((Kind::UnitTarget("example#Request$value".into()), "Unit")), true;
    "structure unit is ineligible"
)]
#[test_case(
    "structure Request { @mark value: Unit }",
    "> member:is(:test(> [id=smithy.api#Unit]), :not(> [id=smithy.api#Unit]))",
    "Request$value", Some((Kind::UnitTarget("example#Request$value".into()), "Unit")), true;
    "excluded member edge still defeats negation"
)]
#[test_case(
    "structure Request { items: Items }\nlist Items { @mark member: Unit }",
    "> member > list > member:test(> [id=smithy.api#Unit])",
    "Items$member", Some((Kind::UnitTarget("example#Items$member".into()), "Unit")), true;
    "list unit is ineligible"
)]
#[test_case(
    "structure Request { table: Table }\nmap Table { key: String, @mark value: Unit }",
    "> member > map > member:test(> [id=smithy.api#Unit])",
    "Table$value", Some((Kind::UnitTarget("example#Table$value".into()), "Unit")), true;
    "map value unit is ineligible"
)]
#[test_case(
    "structure Request { @mark value: String }", "> member:test(> string)",
    "Request$value", None, false; "valid structure member"
)]
#[test_case(
    "structure Request { @mark value: Absent }", "> member:test(> [id=example#Absent] dataType)",
    "Request$value", Some((Kind::UnknownTarget("example#Absent".into()), "Absent")), false;
    "declared member placeholder is preserved"
)]
#[test_case(
    "structure Request { choice: Choice }\nunion Choice { @mark empty: Unit }",
    "> member > union > member:test(> [id=smithy.api#Unit])",
    "Choice$empty", None, false; "union unit remains eligible"
)]
#[test_case(
    "structure Request { choice: Choice }\nenum Choice { @mark A }",
    "> member > enum > member:not(>)", "Choice$A", None, false; "enum member has no target edge"
)]
#[test_case(
    "structure Request { choice: Choice }\nintEnum Choice {\n    @mark A = 1\n}",
    "> member > intEnum > member:not(>)", "Choice$A", None, false;
    "intEnum member has no target edge"
)]
fn declared_operation_evidence_checks_aggregate_members(
    shapes: &str,
    suffix: &str,
    target: &str,
    finding: Option<(Kind, &str)>,
    rejected: bool,
) {
    let selector = format!(
        "service{MISSING_OPERATION_TEST} -[operation]-> operation -[input]-> structure {suffix}"
    );
    let extra = if rejected {
        ""
    } else {
        "service Other { resources: [Text] }\nstring Text"
    };
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing, Read] }}
operation Read {{ input: Request }}
{shapes}
{extra}
"#
    );
    let mut errors: Vec<_> = finding.into_iter().collect();
    errors.push(missing_operation());
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: format!("example#{target}"),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    } else {
        errors.push((
            Kind::InvalidRelationship {
                property: "resources",
                target: "example#Text".into(),
            },
            "Text",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case(MISSING_OPERATION_TEST, ":test(> string)", "Read", Some(Kind::InvalidMemberTarget("example#Read".into())), true; "rejected member cannot supply a string")]
#[test_case(MISSING_OPERATION_TEST, ":is(:test(> *), :not(> *))", "Read", Some(Kind::InvalidMemberTarget("example#Read".into())), true; "rejected member still defeats negation")]
#[test_case("", ":test(> string)", "Read", Some(Kind::InvalidMemberTarget("example#Read".into())), false; "independent member match does not cascade")]
#[test_case(MISSING_OPERATION_TEST, ":test(> [id=example#Absent] dataType)", "Absent", Some(Kind::UnknownTarget("example#Absent".into())), false; "unresolved member preserves its identity")]
#[test_case(MISSING_OPERATION_TEST, ":test(> string)", "String", None, false; "resolved string member")]
fn declared_operation_evidence_distinguishes_rejected_members(
    operation_test: &str,
    predicate: &str,
    target: &str,
    finding: Option<Kind>,
    rejected: bool,
) {
    let selector = format!(
        "service{operation_test} -[operation]-> operation -[input]-> structure > member{predicate}"
    );
    let extra = if matches!(target, "Absent" | "String") {
        "service Other { resources: [Text] }\nstring Text"
    } else {
        ""
    };
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing, Read] }}
operation Read {{ input: Request }}
structure Request {{ @mark value: {target} }}
{extra}
"#
    );
    let mut errors: Vec<_> = finding.into_iter().map(|kind| (kind, target)).collect();
    errors.push(missing_operation());
    if !extra.is_empty() {
        errors.push((
            Kind::InvalidRelationship {
                property: "resources",
                target: "example#Text".into(),
            },
            "Text",
        ));
    }
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Request$value".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("other#Secret", "@private integer Secret", ":test(> string)", Some(Kind::PrivateTarget), true; "private target cannot supply a typed placeholder")]
#[test_case("other#Secret", "@private integer Secret", ":is(:test(> *), :not(> *))", Some(Kind::PrivateTarget), true; "private target still defeats negation")]
#[test_case("smithy.api#Identifier", "string Secret", ":test(> string)", Some(Kind::UnknownTarget), true; "private prelude target cannot supply a typed placeholder")]
#[test_case("other#Absent", "@private integer Secret", ":test(> string)", Some(Kind::UnknownTarget), false; "unresolved target can supply a typed placeholder")]
#[test_case("other#Secret", "string Secret", ":test(> string)", None, false; "public string target remains eligible")]
fn declared_operation_evidence_respects_member_visibility(
    target: &str,
    foreign_shape: &str,
    predicate: &str,
    finding: Option<fn(String) -> Kind>,
    rejected: bool,
) {
    let selector = format!(
        "service{MISSING_OPERATION_TEST} -[operation]-> operation -[input]-> structure > member{predicate}"
    );
    let extra = if rejected {
        ""
    } else {
        "service Other { resources: [Text] }\nstring Text"
    };
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing, Read] }}
operation Read {{ input: Request }}
structure Request {{ @mark value: {target} }}
{extra}
"#
    );
    let local = parse_document(&source).unwrap();
    let foreign = parse_document(&format!(
        "$version: \"2.0\"\nnamespace other\n{foreign_shape}"
    ))
    .unwrap();
    let report =
        assemble_with_diagnostics(&[("service.smithy", &local), ("foreign.smithy", &foreign)]);
    let mut errors = Vec::new();
    if let Some(kind) = finding {
        errors.push((kind(target.into()), target));
    }
    errors.push(missing_operation());
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Request$value".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    } else {
        errors.push((
            Kind::InvalidRelationship {
                property: "resources",
                target: "example#Text".into(),
            },
            "Text",
        ));
    }
    check_report(&source, report, &errors);
}

#[test_case("read", "read: Read", "-[read]-> operation:not(-[input]-> structure)", false, true; "read lacks an identifier binding")]
#[test_case("operations", "operations: [Read]", "-[operation]-> operation:not(-[input]-> structure)", false, true; "ordinary instance operation lacks an identifier binding")]
#[test_case("read", "read: Read", "-[read]-> operation:test(-[input]-> structure)", true, false; "read binds the identifier")]
#[test_case("collectionOperations", "collectionOperations: [Read]", "-[collectionOperation]-> operation:not(-[input]-> structure)", false, false; "collection operation can omit the identifier")]
#[test_case("collectionOperations", "collectionOperations: [Read]", "-[collectionOperation]-> operation:test(-[input]-> structure)", true, true; "collection operation cannot bind every identifier")]
#[test_case(
    "read", "read: Read",
    ":is(-[read]-> operation, :not(-[read]-> operation) :root(operation[id|name=Read]))",
    false, true; "excluded identifier binding still defeats negation"
)]
#[test_case(
    "read", "read: Read, operations: [Read]",
    "-[operation]-> operation:not(-[input]-> structure)",
    false, true; "a deduplicated diagnostic still excludes the sibling binding"
)]
fn declared_operation_evidence_requires_resource_identifiers(
    role: &'static str,
    binding: &str,
    suffix: &str,
    has_input: bool,
    rejected: bool,
) {
    let selector = format!("service{MISSING_OPERATION_TEST} -[resource]-> resource {suffix}");
    let input = if has_input { "input: Request" } else { "" };
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing], resources: [R] }}
resource R {{ identifiers: {{ id: String }}, {binding} }}
@mark @readonly operation Read {{ {input} }}
structure Request {{ @required id: String }}
"#
    );
    let mut errors = vec![missing_operation()];
    if rejected {
        errors.extend([
            (
                Kind::InvalidRelationship {
                    property: role,
                    target: "example#Read".into(),
                },
                "Read",
            ),
            (
                Kind::InvalidTraitTarget {
                    target: "example#Read".into(),
                    trait_id: "example#mark".into(),
                    selector,
                },
                "@mark",
            ),
        ]);
    }
    check_errors(&source, &errors);
}

#[test_case("bogus", "-[read]->", true; "invalid read identifier alias")]
#[test_case("bogus", "-[operation]->", true; "invalid alias also excludes a sibling role")]
#[test_case("id", "-[read]->", false; "valid identifier alias")]
fn declared_operation_evidence_checks_identifier_alias(
    alias: &str,
    traversal: &str,
    rejected: bool,
) {
    let selector = format!(
        "service{MISSING_OPERATION_TEST} -[resource]-> resource {traversal} operation:test(-[input]-> structure > member[trait|resourceIdentifier={alias}])"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing], resources: [R] }}
resource R {{ identifiers: {{ id: String }}, read: Read, operations: [Read] }}
@mark @readonly operation Read {{ input: Request }}
structure Request {{ @required @resourceIdentifier("{alias}") alias: String }}
"#
    );
    let mut errors = vec![missing_operation()];
    if rejected {
        errors.extend([
            (Kind::InvalidResourceField("bogus".into()), "Read"),
            (
                Kind::InvalidTraitTarget {
                    target: "example#Read".into(),
                    trait_id: "example#mark".into(),
                    selector,
                },
                "@mark",
            ),
        ]);
    }
    check_errors(&source, &errors);
}

#[test_case(true, "\"id\"", "-[read]-> operation", true; "duplicate input alias excludes read")]
#[test_case(true, "\"id\"", "-[operation]-> operation", true; "duplicate input alias excludes ordinary role")]
#[test_case(false, "42", "-[read]-> operation", true; "numeric output alias excludes read")]
#[test_case(false, "42", "-[operation]-> operation", true; "numeric output alias excludes ordinary role")]
#[test_case(false, "\"\"", "-[read]-> operation", true; "empty output alias excludes read")]
#[test_case(false, "\"\"", "-[operation]-> operation", true; "empty output alias excludes ordinary role")]
#[test_case(false, "42", ":not(-[read]-> operation) :root(operation[id|name=Read])", true; "malformed output binding still defeats negation")]
#[test_case(false, "\"\"", ":not(:not(-[operation]-> operation)) :root(operation[id|name=Read])", true; "double negation requires valid output binding")]
#[test_case(false, "\"id\"", "-[read]-> operation", false; "valid input and output aliases")]
fn declared_operation_evidence_checks_explicit_identifier_errors(
    duplicate: bool,
    output: &str,
    suffix: &str,
    rejected: bool,
) {
    let selector = format!("service{MISSING_OPERATION_TEST} -[resource]-> resource {suffix}");
    let second = if duplicate {
        "@required @resourceIdentifier(\"id\") second: String"
    } else {
        ""
    };
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing], resources: [R] }}
resource R {{ identifiers: {{ id: String }}, read: Read, operations: [Read] }}
@mark @readonly operation Read {{ input: Request, output: Response }}
structure Request {{ @required @resourceIdentifier("id") first: String {second} }}
structure Response {{ @required @resourceIdentifier({output}) result: String }}
"#
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("service.smithy", &doc)]);
    let kinds: Vec<_> = report
        .diagnostics
        .into_iter()
        .map(|error| error.kind)
        .collect();
    assert!(kinds.contains(&missing_operation().0), "{kinds:?}");
    assert_eq!(
        kinds.contains(&Kind::InvalidTraitTarget {
            target: "example#Read".into(),
            trait_id: "example#mark".into(),
            selector,
        }),
        rejected,
        "{kinds:?}"
    );
    if rejected {
        let field = if duplicate { "id" } else { "result" };
        assert!(
            kinds.contains(&Kind::InvalidResourceField(field.into())),
            "{kinds:?}"
        );
    }
}

#[test_case("used: T, unused: T", "used: T", "-[property]-> string", false; "used sibling supports direct property edge")]
#[test_case("used: T, unused: T", "used: T", ":not(-[property]-> string) :root(string[id|name=T])", true; "used sibling defeats negation")]
#[test_case("used: T, unused: T", "used: T", ":not(:not(-[property]-> string)) :root(string[id|name=T])", false; "used sibling supports double negation")]
#[test_case("unused: T, alsoUnused: T", "", "-[property]-> string", true; "all property fields rejected")]
#[test_case("unused: T, alsoUnused: T", "", ":not(-[property]-> string) :root(string[id|name=T])", true; "excluded properties still defeat negation")]
#[test_case("unused: T, alsoUnused: T", "", ":not(:not(-[property]-> string)) :root(string[id|name=T])", true; "double negation needs a valid property field")]
fn declared_operation_evidence_keeps_shared_property_targets(
    fields: &str,
    output: &str,
    suffix: &str,
    rejected: bool,
) {
    let selector = format!("service{MISSING_OPERATION_TEST} -[resource]-> resource {suffix}");
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing], resources: [R] }}
resource R {{ properties: {{ {fields} }}, read: Read }}
@readonly operation Read {{ output: Response }}
structure Response {{ {output} }}
@mark string T
"#
    );
    let mut errors = vec![missing_operation()];
    if output.is_empty() {
        errors.push((Kind::InvalidResourceField("alsoUnused".into()), "T"));
    }
    errors.push((Kind::InvalidResourceField("unused".into()), "T"));
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#T".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case(":test(-[property]-> dataType)"; "rejected placeholder cannot support a direct test")]
#[test_case(":not(-[property]-> dataType)"; "rejected placeholder still defeats negation")]
#[test_case(":not(:not(-[property]-> dataType))"; "double negation requires an eligible property")]
fn declared_operation_evidence_rejects_unused_property_placeholders(predicate: &str) {
    let selector =
        format!("service:test(-[operation]-> operation) -[resource]-> resource{predicate}");
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing], resources: [R] }}
@mark resource R {{ properties: {{ unused: T, alsoUnused: T }} }}
"#
    );
    check_errors(
        &source,
        &[
            missing_operation(),
            (Kind::UnknownTarget("example#T".into()), "T"),
            (Kind::UnknownTarget("example#T".into()), "T"),
            (Kind::InvalidResourceField("alsoUnused".into()), "T"),
            (Kind::InvalidResourceField("unused".into()), "T"),
            (
                Kind::InvalidTraitTarget {
                    target: "example#R".into(),
                    trait_id: "example#mark".into(),
                    selector,
                },
                "@mark",
            ),
        ],
    );
}

#[test_case("", ":test(-[operation]-> operation[id|name=Read]) -[resource]-> resource -[operation]-> operation[id|name=Read]", "Read", true; "requires both conflicting operation owners")]
#[test_case("", "-[resource]-> resource:not(-[operation]-> operation[id|name=Read]) :root(operation[id|name=Read])", "Read", true; "rejected operation binding still defeats negation")]
#[test_case("", "-[resource]-> resource:not(:not(-[operation]-> operation[id|name=Read])) :root(operation[id|name=Read])", "Read", true; "double negation needs an eligible operation binding")]
#[test_case("", "-[resource]-> resource -[operation]-> operation[id|name=Sibling]", "Sibling", false; "nonconflicting sibling remains eligible")]
#[test_case("", ":is(-[resource]-> resource -[operation]-> operation[id|name=Read], -[operation]-> operation[id|name=Read])", "Read", false; "accepted owner still supplies a single role alternative")]
#[test_case("read: Read", "-[resource]-> resource -[operation]-> operation[id|name=Read]", "Read", true; "one rejection excludes both roles of the rejected owner")]
#[test_case("read: Read", "-[resource]-> resource -[read]-> operation[id|name=Read]", "Read", true; "lifecycle role of rejected owner is excluded")]
fn declared_operation_evidence_checks_conflicting_owners(
    lifecycle: &str,
    suffix: &str,
    target: &str,
    rejected: bool,
) {
    let selector = format!("service{MISSING_OPERATION_TEST} {suffix}");
    let readonly = if lifecycle.is_empty() {
        ""
    } else {
        "@readonly "
    };
    let read_mark = if target == "Read" { "@mark " } else { "" };
    let sibling_mark = if target == "Sibling" { "@mark " } else { "" };
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing, Read], resources: [R] }}
resource R {{ {lifecycle} operations: [Read, Sibling] }}
{read_mark}{readonly}operation Read {{}}
{sibling_mark}operation Sibling {{}}
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::MultipleBindings("example#Read".into()), "Read"),
    ];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: format!("example#{target}"),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("service Other { operations: [Read] }", "-[operation]->"; "same operation in independent service closures")]
#[test_case("", "-[read]->"; "lifecycle and ordinary roles on one owner are legal")]
fn declared_operation_evidence_keeps_independent_bindings(other: &str, traversal: &str) {
    let selector =
        format!("service{MISSING_OPERATION_TEST} -[resource]-> resource {traversal} operation");
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing], resources: [R], rename: {{ "example#R": "Renamed" }} }}
resource R {{ read: Read, operations: [Read] }}
@mark @readonly operation Read {{}}
{other}
"#
    );
    check_errors(
        &source,
        &[
            missing_operation(),
            (Kind::InvalidRename("example#R".into()), "\"example#R\""),
        ],
    );
}

const SHARED_RESOURCE_DIRECT: &str = "-[resource]-> resource -[operation]-> operation";
const SHARED_RESOURCE_DOUBLE_NEGATION: &str = "-[resource]-> resource :is(:not(:not(-[operation]-> operation[id|name=Read])) :root(operation[id|name=Read]), -[operation]-> operation[id|name=Sibling])";

#[test_case("A", SHARED_RESOURCE_DIRECT, false, false; "earlier conflicting closure cannot hide direct traversal")]
#[test_case("Z", SHARED_RESOURCE_DIRECT, false, false; "later conflicting closure cannot hide direct traversal")]
#[test_case("A", SHARED_RESOURCE_DOUBLE_NEGATION, false, false; "earlier conflicting closure cannot hide double negation")]
#[test_case("Z", SHARED_RESOURCE_DOUBLE_NEGATION, false, false; "later conflicting closure cannot hide double negation")]
#[test_case("A", SHARED_RESOURCE_DIRECT, true, false; "other unresolved closure cannot hide the shared binding")]
#[test_case("Z", SHARED_RESOURCE_DOUBLE_NEGATION, true, false; "other unresolved closure cannot hide the shared binding under double negation")]
#[test_case("A", ":test(-[operation]-> operation[id|name=Read]) -[resource]-> resource -[operation]-> operation[id|name=Read]", true, true; "earlier conflicting closure still rejects both owners")]
#[test_case("Z", ":test(-[operation]-> operation[id|name=Read]) -[resource]-> resource -[operation]-> operation[id|name=Read]", true, true; "later conflicting closure still rejects both owners")]
#[test_case("A", ":test(-[operation]-> operation[id|name=Read]) -[resource]-> resource:not(:not(-[operation]-> operation[id|name=Read])) :root(operation[id|name=Read])", true, true; "conflicting closure still rejects both owners under double negation")]
#[test_case("A", "-[resource]-> resource -[operation]-> operation[id|name=Sibling] <-[operation]- resource -[operation]-> operation[id|name=Read]", true, true; "passing through a shared operation cannot restore a rejected binding")]
#[test_case("A", "-[resource]-> resource -[operation]-> operation[id|name=Sibling] <-[operation]- resource :is(-[operation]-> operation[id|name=Read], :not(-[operation]-> operation[id|name=Read]) :root(operation[id|name=Read]))", true, true; "rejected binding remains visible under negation after a shared operation")]
#[test_case("A", "-[resource]-> resource -[operation]-> operation[id|name=Sibling] <-[operation]- resource:not(:not(-[operation]-> operation[id|name=Read])) :root(operation[id|name=Read])", true, true; "double negation after a shared operation still requires an eligible binding")]
fn declared_operation_evidence_scopes_shared_resources(
    conflicting: &str,
    suffix: &str,
    both_unresolved: bool,
    same_closure: bool,
) {
    let (service, operation) = if same_closure {
        (conflicting, "Absent")
    } else {
        ("Other", "Missing")
    };
    let selector = format!(
        "service[id|name={service}]:test(-[operation]-> operation[id|name={operation}]) {suffix}"
    );
    let unresolved = if both_unresolved { ", Absent" } else { "" };
    let sibling_mark = if same_closure { "" } else { "@mark " };
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Other {{ operations: [Missing], resources: [R] }}
resource R {{ operations: [Read, Sibling] }}
@mark operation Read {{}}
{sibling_mark}operation Sibling {{}}
service {conflicting} {{ operations: [Read{unresolved}], resources: [R] }}
"#
    );
    let mut errors = vec![missing_operation()];
    if both_unresolved {
        let index = usize::from(conflicting > "Other");
        errors.insert(
            index,
            (Kind::UnknownTarget("example#Absent".into()), "Absent"),
        );
    }
    errors.push((Kind::MultipleBindings("example#Read".into()), "Read"));
    if same_closure {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Read".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("Read", true; "root witness cannot bypass another closure's rejection")]
#[test_case("Sibling", false; "root witness can support a valid sibling in another closure")]
fn declared_operation_evidence_applies_scope_after_root(target: &str, rejected: bool) {
    let selector = format!(
        "service[id|name=A]:test(:root(service[id|name=Other] -[operation]-> operation[id|name=Missing])) -[resource]-> resource -[operation]-> operation[id|name={target}]"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Other {{ operations: [Missing], resources: [R] }}
service A {{ operations: [Read], resources: [R] }}
resource R {{ operations: [Read, Sibling] }}
operation Read {{}}
operation Sibling {{}}
apply {target} @mark
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::MultipleBindings("example#Read".into()), "Read"),
    ];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: format!("example#{target}"),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("", "-[resource]-> resource -[operation]-> operation[id|name=Sibling]"; "two conflicting closures can supply distinct witnesses")]
#[test_case("service C { operations: [Sibling], resources: [R] }", "-[resource]-> resource -[operation]-> operation[id|name=Sibling]"; "overlapping closure cannot hide the direct witness")]
#[test_case("service C { operations: [Sibling], resources: [R] }", "-[resource]-> resource:not(:not(-[operation]-> operation[id|name=Sibling])) :root(operation[id|name=Sibling])"; "overlapping closure cannot hide the double-negated witness")]
fn declared_operation_evidence_keeps_witnesses_from_multiple_closures(extra: &str, suffix: &str) {
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "service[id|name=A]:test(-[operation]-> operation[id|name=Missing]):test(:root(service[id|name=B] -[operation]-> operation[id|name=Absent])) {suffix}")
structure mark {{}}
service A {{ operations: [Missing, Read], resources: [R] }}
service B {{ operations: [Absent, Write], resources: [S] }}
resource R {{ operations: [Read, Sibling] }}
resource S {{ operations: [Write] }}
operation Read {{}}
operation Write {{}}
@mark operation Sibling {{}}
{extra}
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::UnknownTarget("example#Absent".into()), "Absent"),
        (Kind::MultipleBindings("example#Read".into()), "Read"),
        (Kind::MultipleBindings("example#Write".into()), "Write"),
    ];
    if !extra.is_empty() {
        errors.push((Kind::MultipleBindings("example#Sibling".into()), "Sibling"));
    }
    check_errors(&source, &errors);
}

#[test_case("Other", "-[resource]-> resource -[resource]-> resource", false; "another service's duplicate containment cannot hide a child")]
#[test_case("Other", "-[resource]-> resource:not(:not(-[resource]-> resource[id|name=Child])) :root(resource[id|name=Child])", false; "another service's duplicate containment cannot hide a double-negated child")]
#[test_case("A", "-[resource]-> resource[id|name=R] -[resource]-> resource", true; "duplicate containment is rejected within its closure")]
#[test_case("A", "-[resource]-> resource[id|name=R]:not(-[resource]-> resource[id|name=Child]) :root(resource[id|name=Child])", true; "duplicate containment still defeats single negation")]
#[test_case("A", "-[resource]-> resource[id|name=R]:not(:not(-[resource]-> resource[id|name=Child])) :root(resource[id|name=Child])", true; "double negation cannot supply a duplicate child")]
#[test_case("A", "-[resource]-> resource[id|name=R] -[resource]-> resource[id|name=Leaf] <-[resource]- resource[id|name=R] -[resource]-> resource[id|name=Child]", true; "reverse traversal cannot escape the containment scope")]
#[test_case("A", "-[resource]-> resource[id|name=R] -[operation]-> operation[id|name=Sibling] <-[operation]- resource[id|name=R] -[resource]-> resource[id|name=Child]", true; "an operation round trip cannot escape the containment scope")]
fn declared_operation_evidence_scopes_duplicate_containment(
    service: &str,
    suffix: &str,
    rejected: bool,
) {
    let witness = if service == "Other" {
        MISSING_OPERATION_TEST
    } else {
        ":test(:root(service[id|name=Other] -[operation]-> operation[id|name=Missing]))"
    };
    let selector = format!("service[id|name={service}]{witness} {suffix}");
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Other {{ operations: [Missing, Absent], resources: [R] }}
resource R {{ resources: [Child, Leaf], operations: [Sibling] }}
@mark resource Child {{}}
resource Leaf {{}}
operation Sibling {{}}
service A {{ resources: [R, Child] }}
"#,
    );
    let mut errors = vec![
        (Kind::UnknownTarget("example#Absent".into()), "Absent"),
        missing_operation(),
        (Kind::MultipleBindings("example#Child".into()), "Child"),
    ];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Child".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("<-[resource]- service[id|name=A]", "A", false; "shared resource retains its reverse edge to the conflicting service")]
#[test_case(":is(<-[resource]- service[id|name=A] -[resource]-> resource -[operation]-> operation[id|name=Read], :not(<-[resource]- service[id|name=A]) :root(operation[id|name=Read]))", "Read", true; "reverse edge to the conflicting service defeats single negation")]
#[test_case(":not(:not(<-[resource]- service[id|name=A])) :root(service[id|name=A])", "A", false; "shared resource can reach the conflicting service under double negation")]
#[test_case("<-[resource]- service[id|name=A] -[resource]-> resource -[operation]-> operation[id|name=Read]", "Read", true; "reverse traversal into a service establishes its scope")]
#[test_case("<-[resource]- service[id|name=A] -[resource]-> resource <-[resource]- service[id|name=Other] -[resource]-> resource -[operation]-> operation[id|name=Read]", "Read", false; "reverse traversal back into the other service restores its valid path")]
fn declared_operation_evidence_keeps_shared_reverse_paths(
    suffix: &str,
    target: &str,
    rejected: bool,
) {
    let selector =
        format!("service[id|name=Other]{MISSING_OPERATION_TEST} -[resource]-> resource {suffix}");
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Other {{ operations: [Missing], resources: [R] }}
service A {{ operations: [Read], resources: [R] }}
resource R {{ operations: [Read, Sibling] }}
operation Read {{}}
operation Sibling {{}}
apply {target} @mark
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::MultipleBindings("example#Read".into()), "Read"),
    ];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: format!("example#{target}"),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

const REVERSE_READ: &str = "operation[id|name=Read] <-[operation]- resource <-[resource]- service";
const REVERSE_CHILD: &str =
    "resource[id|name=Child] <-[resource]- resource[id|name=R] <-[resource]- service";

#[test_case(REVERSE_READ, "A", true; "reverse operation witness cannot use its destination's rejected binding")]
#[test_case(REVERSE_READ, "Other", false; "reverse operation witness still reaches an unrelated closure")]
#[test_case("operation[id|name=Sibling] <-[operation]- resource <-[resource]- service", "A", false; "a valid operation sibling still supports the reverse witness")]
#[test_case("operation[id|name=Read] <-[operation]- resource :is(<-[resource]- service, :not(<-[resource]- service[id|name=A]) :root(service[id|name=A]))", "A", true; "a deferred reverse exclusion cannot invent a negative branch")]
#[test_case(":not(:not(:in(:root(operation[id|name=Read] <-[operation]- resource <-[resource]- service))))", "A", true; "double negation cannot restore a rejected reverse binding")]
#[test_case(":is(:in(:root(operation[id|name=Read] <-[operation]- resource <-[resource]- service)), :not(:in(:root(operation[id|name=Read] <-[operation]- resource <-[resource]- service))))", "A", true; "rejected reverse binding still defeats negation")]
#[test_case(REVERSE_CHILD, "A", true; "reverse child witness cannot use its destination's rejected binding")]
#[test_case(REVERSE_CHILD, "Other", false; "reverse child witness still reaches an unrelated closure")]
fn declared_operation_evidence_checks_reverse_destination(
    traversal: &str,
    target: &str,
    rejected: bool,
) {
    let (binding, resources, duplicate) = if traversal == REVERSE_CHILD {
        ("", "R, Child", "Child")
    } else {
        (", Read", "R", "Read")
    };
    let missing = if target == "A" { "Missing" } else { "Absent" };
    let gate = format!(":test(-[operation]-> operation[id|name={missing}])");
    let selector = if traversal.starts_with(':') {
        format!("service[id|name={target}]{gate}{traversal}")
    } else {
        format!("{traversal}{gate}")
    };
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service A {{ operations: [Missing{binding}], resources: [{resources}] }}
service Other {{ operations: [Absent], resources: [R] }}
resource R {{ resources: [Child], operations: [Read, Sibling] }}
resource Child {{}}
operation Read {{}}
operation Sibling {{}}
apply {target} @mark
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::UnknownTarget("example#Absent".into()), "Absent"),
        (
            Kind::MultipleBindings(format!("example#{duplicate}")),
            duplicate,
        ),
    ];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: format!("example#{target}"),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case(":test(<-[resource]- service[id|name=B])", "", false; "predicate and continuation can choose different services")]
#[test_case(":not(:not(<-[resource]- service[id|name=B]))", "", false; "double negation can choose its own eligible service")]
#[test_case(":test(<-[resource]- service[id|name=A])", "", true; "predicate cannot use an excluded reverse prefix")]
#[test_case(":not(:not(<-[resource]- service[id|name=A]))", "", true; "double negation still checks the reverse prefix")]
#[test_case(":not(<-[resource]- service[id|name=A])", "", true; "single negation still sees the possible reverse path")]
#[test_case(":test(<-[resource]- service[id|name=B])", ", Read", true; "a valid predicate cannot authorize an excluded continuation")]
fn reverse_predicate_and_continuation_check_their_own_services(
    predicate: &str,
    direct_read: &str,
    rejected: bool,
) {
    let selector = format!(
        "operation[id|name=Read] <-[operation]- resource{predicate} <-[resource]- service{MISSING_OPERATION_TEST}"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service A {{ operations: [Read], resources: [R] }}
service B {{ operations: [Write], resources: [R] }}
@mark service C {{ operations: [Missing{direct_read}], resources: [R] }}
resource R {{ operations: [Read, Write] }}
operation Read {{}}
operation Write {{}}
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::MultipleBindings("example#Read".into()), "Read"),
        (Kind::MultipleBindings("example#Write".into()), "Write"),
    ];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#C".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("", true; "independent reverse prefixes cannot supply the two checks")]
#[test_case(", ItemShared", false; "one reverse prefix can supply both checks")]
fn reverse_checks_keep_the_predicate_and_continuation_on_the_same_prefix(
    shared: &str,
    rejected: bool,
) {
    let selector = format!(
        "operation[id|name^=Item] <-[operation]- resource:test(<-[resource]- service[id|name=B]) <-[resource]- service{MISSING_OPERATION_TEST}"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service B {{ operations: [ItemB], resources: [R] }}
@mark service C {{ operations: [Missing, ItemC], resources: [R] }}
resource R {{ operations: [ItemB, ItemC{shared}] }}
operation ItemB {{}}
operation ItemC {{}}
operation ItemShared {{}}
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::MultipleBindings("example#ItemB".into()), "ItemB"),
        (Kind::MultipleBindings("example#ItemC".into()), "ItemC"),
    ];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#C".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("resource", false; "either reverse path can support the destination")]
#[test_case("resource[id|name=Kept]", false; "accepted binding still supports the destination")]
#[test_case("resource[id|name=Rejected]", true; "binding accepted elsewhere cannot support the destination")]
fn declared_reverse_evidence_keeps_alternate_paths(resource: &str, rejected: bool) {
    let selector = format!(
        "operation[id|name=Read] <-[operation]- {resource} <-[resource]- service{MISSING_OPERATION_TEST}"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
@mark service A {{ operations: [Missing], resources: [Kept, Rejected] }}
service B {{ operations: [Read], resources: [Kept] }}
resource Kept {{ operations: [Read] }}
resource Rejected {{ operations: [Read] }}
operation Read {{}}
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::MultipleBindings("example#Read".into()), "Read"),
        (Kind::MultipleBindings("example#Read".into()), "Read"),
    ];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#A".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test]
fn recursive_reverse_evidence_scales_with_distinct_service_scopes() {
    use std::fmt::Write as _;

    let mut source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "service{MISSING_OPERATION_TEST} :root(operation[id|name=Read]) :recursive(<-[operation]- resource -[operation]-> operation)")
structure mark {{}}
service Anchor {{ operations: [Missing] }}
@mark operation Read {{}}
"#
    );
    let mut errors = vec![missing_operation()];
    for index in 0..64 {
        writeln!(
            source,
            "service A{index:02} {{ operations: [Read], resources: [R{index:02}] }}\n\
             resource R{index:02} {{ operations: [Read] }}"
        )
        .unwrap();
        errors.push((Kind::MultipleBindings("example#Read".into()), "Read"));
    }
    check_errors(&source, &errors);
}

#[test_case("", ""; "operation selector leaves disconnected resource forks alone")]
#[test_case(", resources: [R000]", ""; "operation selector leaves connected resource forks alone")]
#[test_case(", resources: [R000]", " :root(resource[id|name=R000]) -[resource]-> resource[id|name=R001] :root(service[id|name=S])"; "a connected selector can demand its resource scope")]
fn declared_operation_evidence_with_rejoining_resource_forks(binding: &str, path: &str) {
    use std::fmt::Write as _;

    let mut source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "service:test(-[operation]-> operation){path}") structure mark {{}}
@mark service S {{ operations: [Missing]{binding} }}
"#
    );
    let size = 48;
    for i in 0..size {
        writeln!(
            source,
            "resource R{i:03} {{ resources: [R{:03}, R{:03}] }}",
            i + 1,
            i + 2,
        )
        .unwrap();
    }
    writeln!(
        source,
        "resource R{size:03} {{}}\nresource R{:03} {{}}",
        size + 1
    )
    .unwrap();
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("service.smithy", &doc)]);
    assert_eq!(report.diagnostics.len(), size);
    assert_eq!(report.diagnostics[0].kind, missing_operation().0);
    assert!(
        report.diagnostics[1..]
            .iter()
            .all(|d| matches!(&d.kind, Kind::MultipleBindings(_)))
    );
}

#[test_case("Parent", "-[resource]-> resource[id|name=R] -[resource]-> resource[id|name=Child]", true; "resource fork cannot supply its duplicate child")]
#[test_case("Top", "-[resource]-> resource[id|name=Parent] -[resource]-> resource[id|name=R] -[resource]-> resource[id|name=Child]", true; "linear resource prefix keeps its fork exclusions")]
#[test_case("Other", "-[resource]-> resource[id|name=R] -[resource]-> resource[id|name=Child]", false; "another resource root keeps its shared child")]
#[test_case("Parent", "-[resource]-> resource[id|name=Child]", false; "direct child of the resource fork stays eligible")]
#[test_case("Parent", "-[resource]-> resource[id|name=R] :is(-[resource]-> resource[id|name=Child], :not(-[resource]-> resource[id|name=Child]) :root(resource[id|name=Child]))", true; "resource fork's rejected binding still defeats negation")]
#[test_case("Parent", "-[resource]-> resource[id|name=R]:not(:not(-[resource]-> resource[id|name=Child])) :root(resource[id|name=Child])", true; "resource fork cannot supply the child under double negation")]
fn declared_operation_evidence_scopes_resource_only_forks(
    root: &str,
    suffix: &str,
    rejected: bool,
) {
    let selector =
        format!("service{MISSING_OPERATION_TEST} :root(resource[id|name={root}]) {suffix}");
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service A {{ operations: [Missing] }}
resource Top {{ resources: [Parent] }}
resource Parent {{ resources: [R, Child] }}
resource Other {{ resources: [R] }}
resource R {{ resources: [Child] }}
@mark resource Child {{}}
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::MultipleBindings("example#Child".into()), "Child"),
    ];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Child".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("<-[resource]- resource[id|name=R] <-[resource]- resource", "Parent", true; "reverse traversal cannot use the fork's rejected child")]
#[test_case("<-[resource]- resource[id|name=R] <-[resource]- resource", "Other", false; "reverse traversal retains an unrelated shared path")]
#[test_case("<-[resource]- resource", "Parent", false; "direct reverse edge supports the fork")]
#[test_case(":not(:not(:in(:root(resource[id|name=Child] <-[resource]- resource[id|name=R] <-[resource]- resource))))", "Parent", true; "double negation cannot restore the rejected child")]
fn declared_reverse_evidence_checks_resource_forks(traversal: &str, target: &str, rejected: bool) {
    let selector = if traversal.starts_with(':') {
        format!("service{MISSING_OPERATION_TEST} :root(resource[id|name={target}]) {traversal}")
    } else {
        format!("service{MISSING_OPERATION_TEST} :root(resource[id|name=Child]) {traversal}")
    };
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service A {{ operations: [Missing] }}
resource Parent {{ resources: [R, Child] }}
resource Other {{ resources: [R] }}
resource R {{ resources: [Child] }}
resource Child {{}}
apply {target} @mark
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::MultipleBindings("example#Child".into()), "Child"),
    ];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: format!("example#{target}"),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case(false; "two rejected alternatives cannot be combined across forks")]
#[test_case(true; "one path can support both successive forks")]
fn declared_reverse_evidence_preserves_paths_across_forks(with_leaf: bool) {
    let leaf = if with_leaf { "resource Leaf {}" } else { "" };
    let binding = if with_leaf { ", Leaf" } else { "" };
    let selector = format!(
        "service{MISSING_OPERATION_TEST} :root(resource) <-[resource]- resource[id|name=R] <-[resource]- resource[id|name=Parent] <-[resource]- resource[id|name=Top]"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service A {{ operations: [Missing] }}
@mark resource Top {{ resources: [Parent, Sibling] }}
resource Parent {{ resources: [R, Child] }}
resource R {{ resources: [Child, Sibling{binding}] }}
resource Child {{}}
resource Sibling {{}}
{leaf}
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::MultipleBindings("example#Child".into()), "Child"),
        (Kind::MultipleBindings("example#Sibling".into()), "Sibling"),
    ];
    if !with_leaf {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Top".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("Parent", true; "checked resource hop rejects the possible excluded prefix")]
#[test_case("Other", false; "another resource fork can use the possible prefix")]
fn nested_negation_retains_reverse_resource_exclusions(parent: &str, rejected: bool) {
    let selector = format!(
        "service{MISSING_OPERATION_TEST} :root(resource[id|name=Child]) :not(<-[resource]- resource[id|name=R] :not(<-[resource]- resource[id|name={parent}]))"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service S {{ operations: [Missing] }}
resource Parent {{ resources: [Child, R] }}
resource Other {{ resources: [R, Leaf] }}
resource R {{ resources: [Child, Leaf] }}
@mark resource Child {{}}
resource Leaf {{}}
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::MultipleBindings("example#Child".into()), "Child"),
        (Kind::MultipleBindings("example#Leaf".into()), "Leaf"),
    ];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Child".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("Api", true; "checked service hop rejects the possible excluded prefix")]
#[test_case("Other", false; "another scoped service can use the possible prefix")]
fn nested_negation_retains_reverse_service_exclusions(service: &str, rejected: bool) {
    let selector = format!(
        "service{MISSING_OPERATION_TEST} :root(operation[id|name=Read]) :not(<-[operation]- resource[id|name=R] :not(<-[resource]- service[id|name={service}]))"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing, Read], resources: [R] }}
service Other {{ operations: [Sibling], resources: [R] }}
resource R {{ operations: [Read, Sibling] }}
@mark operation Read {{}}
operation Sibling {{}}
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::MultipleBindings("example#Read".into()), "Read"),
        (Kind::MultipleBindings("example#Sibling".into()), "Sibling"),
    ];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Read".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("", false; "reverse ancestor selects its scope without a nested fork")]
#[test_case(", Sub", true; "reverse ancestor replaces an intermediate fork before the forward turn")]
fn declared_reverse_evidence_pins_the_ancestor_at_the_forward_turn(
    binding: &str,
    nested_fork: bool,
) {
    let selector = format!(
        "service{MISSING_OPERATION_TEST} :root(resource[id|name=Leaf] <-[resource]- resource[id|name=R] <-[resource]- resource[id|name=Parent]) -[resource]-> resource[id|name=R] -[resource]-> resource[id|name=Child]"
    );
    let sub = if nested_fork {
        "resource Sub { resources: [Leaf] }"
    } else {
        ""
    };
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service S {{ operations: [Missing] }}
resource Parent {{ resources: [R, Child] }}
resource R {{ resources: [Leaf, Child{binding}] }}
resource Leaf {{}}
@mark resource Child {{}}
{sub}
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::MultipleBindings("example#Child".into()), "Child"),
    ];
    if nested_fork {
        errors.push((Kind::MultipleBindings("example#Leaf".into()), "Leaf"));
    }
    errors.push((
        Kind::InvalidTraitTarget {
            target: "example#Child".into(),
            trait_id: "example#mark".into(),
            selector,
        },
        "@mark",
    ));
    check_errors(&source, &errors);
}

#[test_case(false, ""; "binary rejoin retains the unscoped operation path")]
#[test_case(true, ""; "binary rejoin retains the operation path with an unrelated missing error")]
#[test_case(true, ":root(operation[id|name=Unrelated] -[error]-> :is([trait|error=client], [trait|error=server]))"; "binary rejoin retains the path through complementary error layers")]
fn declared_reverse_evidence_bounds_binary_rejoins(unrelated_error: bool, error_gate: &str) {
    use std::fmt::Write as _;

    let mut source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "service{MISSING_OPERATION_TEST} {error_gate} :root(operation[id|name=O0]) :recursive(:is(operation <-[operation]- resource <-[resource]- resource -[operation]-> operation, operation <-[operation]- resource <-[resource]- resource <-[resource]- resource)) operation")
structure mark {{}}
service S {{ operations: [Missing] }}
"#
    );
    let size = 12;
    for i in 0..size {
        let next = i + 1;
        writeln!(
            source,
            "resource Start{i} {{ operations: [O{i}] }}\n\
             resource A{i} {{ resources: [Start{i}], operations: [O{next}] }}\n\
             resource B{i} {{ resources: [Start{i}], operations: [O{next}] }}\n\
             resource FA{i} {{ resources: [A{i}, Start{i}] }}\n\
             resource FB{i} {{ resources: [B{i}, Start{i}] }}\n\
             operation O{i} {{}}"
        )
        .unwrap();
    }
    writeln!(source, "@mark operation O{size} {{}}").unwrap();
    if unrelated_error {
        source.push_str("operation Unrelated { errors: [NotThere] }\n");
    }
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("service.smithy", &doc)]);
    assert_eq!(
        report.diagnostics.len(),
        1 + 2 * size + usize::from(unrelated_error)
    );
    assert!(
        report
            .diagnostics
            .iter()
            .all(|d| { matches!(&d.kind, Kind::UnknownTarget(_) | Kind::MultipleBindings(_)) })
    );
}

#[test_case(false, "", false; "cyclic fork histories retain the child")]
#[test_case(true, "", false; "an unrelated missing error does not expand the fork histories")]
#[test_case(true, ":not(<-[resource]- resource[id|name=R0] <-[resource]- resource[id|name=P0])", true; "overflow cannot establish absence of a reverse fork path")]
fn declared_reverse_evidence_bounds_cyclic_forks(
    unrelated_error: bool,
    suffix: &str,
    rejected: bool,
) {
    use std::fmt::Write as _;

    let selector = format!(
        "service{MISSING_OPERATION_TEST} :root(resource[id|name=Child]) :recursive(<-[resource]- resource[id|name^=R] :is(-[resource]-> resource[id|name=Child], <-[resource]- resource)) {suffix}"
    );
    let mut source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service S {{ operations: [Missing] }}
@mark resource Child {{}}
"#
    );
    let size = 15;
    for i in 0..size {
        writeln!(
            source,
            "resource P{i} {{ resources: [R{i}, Child] }}\nresource R{i} {{ resources: [Child] }}"
        )
        .unwrap();
    }
    if unrelated_error {
        source.push_str("operation Unrelated { errors: [NotThere] }\n");
    }
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("service.smithy", &doc)]);
    let mut invalid_targets = Vec::new();
    for diagnostic in &report.diagnostics {
        match &diagnostic.kind {
            Kind::UnknownTarget(_) | Kind::MultipleBindings(_) => {}
            Kind::InvalidTraitTarget { target, .. } => invalid_targets.push(target.as_str()),
            other => panic!("unexpected diagnostic: {other:?}"),
        }
    }
    assert_eq!(
        report.diagnostics.len(),
        1 + size + usize::from(unrelated_error) + usize::from(rejected)
    );
    assert_eq!(
        invalid_targets,
        if rejected {
            &["example#Child"][..]
        } else {
            &[]
        }
    );
}

#[test_case("AHidden", 0; "ineligible owner sorts before the eligible owner")]
#[test_case("ZHidden", 1; "ineligible owner sorts after the eligible owner")]
fn declared_operation_evidence_skips_ineligible_owners(hidden: &str, diagnostic_position: usize) {
    let selector = format!(
        "service{MISSING_OPERATION_TEST} -[resource]-> resource[id|name=R] -[operation]-> operation[id|name=Read]"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing, {hidden}], resources: [R] }}
resource {hidden} {{ operations: [Read] }}
resource R {{ operations: [Read] }}
@mark operation Read {{}}
"#
    );
    let mut errors = vec![missing_operation()];
    errors.insert(
        diagnostic_position,
        (
            Kind::InvalidRelationship {
                property: "operations",
                target: format!("example#{hidden}"),
            },
            hidden,
        ),
    );
    // Diagnostic closure still includes the wrong-kind target.
    errors.push((Kind::MultipleBindings("example#Read".into()), "Read"));
    check_errors(&source, &errors);
}

#[test_case("", false; "an invalid lifecycle role cannot claim the operation")]
#[test_case("@readonly", true; "an eligible lifecycle role can claim the operation")]
fn declared_operation_evidence_uses_eligible_roles(readonly: &str, rejected: bool) {
    let selector = format!(
        "service{MISSING_OPERATION_TEST} -[resource]-> resource[id|name=R] -[operation]-> operation"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing], resources: [Early, R] }}
resource Early {{ read: Read }}
resource R {{ operations: [Read] }}
@mark {readonly} operation Read {{}}
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::MultipleBindings("example#Read".into()), "Read"),
    ];
    errors.push(if rejected {
        (
            Kind::InvalidTraitTarget {
                target: "example#Read".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        )
    } else {
        (
            Kind::InvalidRelationship {
                property: "read",
                target: "example#Read".into(),
            },
            "Read",
        )
    });
    check_errors(&source, &errors);
}

#[test_case("", "", "R", false; "both error choices reach the same terminal resource")]
#[test_case(":root(", ")", "R", false; "root keeps the same terminal resource for both error choices")]
#[test_case("", " -[operation]-> operation[id|name=Read]", "Read", true; "different intermediate scopes keep their operation exclusions")]
#[test_case("", " -[operation]-> operation[id|name=Sibling]", "Sibling", false; "both intermediate scopes can reach a valid sibling")]
fn declared_operation_evidence_intersects_logical_terminals(
    prefix: &str,
    suffix: &str,
    target: &str,
    rejected: bool,
) {
    let selector = format!(
        "{prefix}service{MISSING_OPERATION_TEST} -[error]-> :is([trait|error=client] <-[error]- service[id|name=A], [trait|error=server] <-[error]- service[id|name=B]) -[resource]-> resource{suffix}"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service A {{ operations: [Missing, Read], resources: [R], errors: [E] }}
service B {{ resources: [R], errors: [E] }}
resource R {{ operations: [Read, Sibling] }}
operation Read {{}}
operation Sibling {{}}
apply {target} @mark
"#
    );
    let mut errors = vec![
        (Kind::UnknownTarget("example#E".into()), "E"),
        missing_operation(),
        (Kind::UnknownTarget("example#E".into()), "E"),
        (Kind::MultipleBindings("example#Read".into()), "Read"),
    ];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: format!("example#{target}"),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case(":in"; "scoped resource is still a member of a set containing its original shape")]
#[test_case(":test"; "scoped resource can be returned as a trait target")]
fn declared_operation_evidence_preserves_scoped_resource_identity(predicate: &str) {
    let selector = format!(
        "service[id|name=A]:test(:root(service[id|name=Other] -[operation]-> operation[id|name=Missing])) -[resource]-> resource[id|name=R]{predicate}(:root(service[id|name=Other] -[resource]-> resource))"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Other {{ operations: [Missing], resources: [R] }}
@mark resource R {{ resources: [Child] }}
resource Child {{}}
service A {{ resources: [R, Child] }}
"#
    );
    check_errors(
        &source,
        &[
            missing_operation(),
            (Kind::MultipleBindings("example#Child".into()), "Child"),
        ],
    );
}

#[test_case(false, ":test(-[resource]-> resource[id|name=R])", true; "self containment cannot support a direct test")]
#[test_case(false, ":not(-[resource]-> resource[id|name=R])", true; "self containment still defeats negation")]
#[test_case(false, ":not(:not(-[resource]-> resource[id|name=R]))", true; "self containment cannot support double negation")]
#[test_case(true, ":test(-[resource]-> resource[id|name=S] -[resource]-> resource[id|name=R])", true; "multi-node cycle cannot support a direct test")]
#[test_case(true, ":not(-[resource]-> resource[id|name=S] -[resource]-> resource[id|name=R])", true; "multi-node cycle still defeats negation")]
#[test_case(true, ":not(:not(-[resource]-> resource[id|name=S] -[resource]-> resource[id|name=R]))", true; "multi-node cycle cannot support double negation")]
#[test_case(true, ":test(-[resource]-> resource[id|name=Sibling])", false; "unrelated sibling still supplies evidence")]
#[test_case(true, ":test(-[resource]-> resource[id|name=S] -[resource]-> resource[id|name=Leaf])", false; "valid children on both cycle vertices still supply evidence")]
fn declared_operation_evidence_checks_resource_cycles(
    multi_node: bool,
    predicate: &str,
    rejected: bool,
) {
    let selector =
        format!("service:test(-[operation]-> operation) -[resource]-> resource{predicate}");
    let (children, other_resources) = if multi_node {
        (
            "S, Sibling",
            "resource S { resources: [R, Leaf] }\nresource Leaf {}\nresource Sibling {}",
        )
    } else {
        ("R", "")
    };
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing], resources: [R] }}
@mark resource R {{ resources: [{children}] }}
{other_resources}
"#
    );
    let mut errors = vec![
        missing_operation(),
        (Kind::ResourceCycle("example#R".into()), "R"),
    ];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#R".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("", "-[resource]-> resource:not(-[identifier]-> *)", true; "child omits parent identifier")]
#[test_case(
    "", ":is(-[resource]-> resource, :not(-[resource]-> resource) :root(resource[id|name=Child]))",
    true; "invalid child edge still defeats negation"
)]
#[test_case("identifiers: { id: String }", "-[resource]-> resource:test(-[identifier]-> string)", false; "child retains parent identifier")]
fn declared_operation_evidence_checks_child_identifiers(
    identifiers: &str,
    suffix: &str,
    rejected: bool,
) {
    let selector = format!("service{MISSING_OPERATION_TEST} -[resource]-> resource {suffix}");
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing], resources: [R] }}
resource R {{ identifiers: {{ id: String }}, resources: [Child] }}
@mark resource Child {{ {identifiers} }}
"#
    );
    let mut errors = vec![missing_operation()];
    if rejected {
        errors.extend([
            (Kind::InvalidResourceField("id".into()), "Child"),
            (
                Kind::InvalidTraitTarget {
                    target: "example#Child".into(),
                    trait_id: "example#mark".into(),
                    selector,
                },
                "@mark",
            ),
        ]);
    }
    check_errors(&source, &errors);
}

#[test_case("read", "", MISSING_OPERATION_TEST, "-[read]-> operation:not([trait|readonly])", true, true; "read requires readonly")]
#[test_case("read", "@readonly ", MISSING_OPERATION_TEST, "-[read]-> operation[trait|readonly]", false, false; "valid read")]
#[test_case("list", "", MISSING_OPERATION_TEST, "-[list]-> operation:not([trait|readonly])", true, true; "list requires readonly")]
#[test_case("put", "", MISSING_OPERATION_TEST, "-[put]-> operation:not([trait|idempotent])", true, true; "put requires idempotent")]
#[test_case("put", "@idempotent ", MISSING_OPERATION_TEST, "-[put]-> operation[trait|idempotent]", false, false; "valid put")]
#[test_case("read", "", "", "-[read]-> operation:not([trait|readonly])", true, false; "independent lifecycle match does not cascade")]
#[test_case(
    "read", "", MISSING_OPERATION_TEST,
    ":is(-[read]-> operation, :not(-[read]-> operation) :root(operation[id|name=Read]))",
    true, true; "excluded lifecycle edge still defeats negation"
)]
fn declared_operation_evidence_checks_lifecycle_traits(
    role: &'static str,
    marker: &str,
    operation_test: &str,
    suffix: &str,
    invalid_binding: bool,
    rejected: bool,
) {
    let selector = format!("service{operation_test} -[resource]-> resource {suffix}");
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing], resources: [R] }}
resource R {{ {role}: Read }}
@mark {marker}operation Read {{}}
"#
    );
    let mut errors = vec![missing_operation()];
    if invalid_binding {
        errors.push((
            Kind::InvalidRelationship {
                property: role,
                target: "example#Read".into(),
            },
            "Read",
        ));
    }
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Read".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    check_errors(&source, &errors);
}

#[test_case("@mixin ", "operations: [Read]", "-[operation]-> operation", true; "mixin operation")]
#[test_case("@mixin ", "collectionOperations: [Read]", "-[collectionOperation]-> operation", true; "mixin collection operation")]
#[test_case("@mixin ", "read: Read", "-[read]-> operation", true; "mixin lifecycle operation")]
#[test_case("", "operations: [Read]", "-[operation]-> operation", false; "ordinary resource operation")]
#[test_case("", "operations: [Read]", ":topdown(*) operation", false; "topdown reaches an eligible operation")]
#[test_case(
    "@mixin ", "operations: [Read]",
    ":is(:topdown(*) operation, :not(:topdown(*) operation) :root(operation[id|name=Read]))",
    true; "topdown excludes a rejected operation but sees it under negation"
)]
#[test_case(
    "@mixin ", "operations: [Read]",
    ":is(-[operation]-> operation, :not(-[operation]-> operation) :root(operation[id|name=Read]))",
    true; "mixin relationship still defeats negation"
)]
fn declared_operation_evidence_checks_resource_owner(
    mixin: &str,
    binding: &str,
    suffix: &str,
    rejected: bool,
) {
    let selector =
        format!("service:test(-[operation]-> operation) :root(resource[id|name=Base]) {suffix}");
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
{mixin}resource Base {{ {binding} }}
service Api {{ operations: [Missing] }}
@mark @readonly operation Read {{}}
"#
    );
    let mut errors = vec![missing_operation()];
    if rejected {
        errors.extend([
            (Kind::MixinResource("example#Base".into()), "Read"),
            (
                Kind::InvalidTraitTarget {
                    target: "example#Read".into(),
                    trait_id: "example#mark".into(),
                    selector,
                },
                "@mark",
            ),
        ]);
    }
    check_errors(&source, &errors);
}

#[test_case(
    "structure Request { table: Table }\nmap Table { key: Number, value: String }\n@mark integer Number",
    "key: Number", "key: String",
    " > member > map > member[id|member = key] > integer", "example#Number",
    (Kind::InvalidMapKey("example#Number".into()), "Number");
    "wrong kind map key"
)]
#[test_case(
    "@mark structure Request { broken: Read }",
    "broken: Read", "broken: String",
    ":test(> member:not(> *))", "example#Request",
    (Kind::InvalidMemberTarget("example#Read".into()), "Read");
    "negative traversal over invalid member"
)]
#[test_case(
    "@mark structure Request { broken: Absent }",
    "broken: Absent", "broken: String",
    ":test(> member:not(> *))", "example#Request",
    (Kind::UnknownTarget("example#Absent".into()), "Absent");
    "negative traversal over unresolved member"
)]
fn selector_retry_cannot_rely_on_broken_members(
    shapes: &str,
    invalid: &str,
    valid: &str,
    traversal: &str,
    target: &str,
    member_error: (Kind, &str),
) {
    let selector = format!("service -[operation]-> operation -[input]-> structure{traversal}");
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}")
structure mark {{}}
service Api {{ operations: [Missing] }}
operation Read {{ input: Request }}
{shapes}
"#
    );
    let rejected = (
        Kind::InvalidTraitTarget {
            target: target.into(),
            trait_id: "example#mark".into(),
            selector,
        },
        "@mark",
    );
    check_errors(
        &source
            .replace("[Missing]", "[Read]")
            .replace(invalid, valid),
        std::slice::from_ref(&rejected),
    );
    check_errors(&source, &[member_error, missing_operation(), rejected]);
}

fn missing_operation() -> (Kind, &'static str) {
    (Kind::UnknownTarget("example#Missing".into()), "Missing")
}

#[test_case("Missing", "", false; "single authored reference permits repair")]
#[test_case("Missing", "service Api { operations: [Missing] }", true; "repeated service binding blocks repair")]
#[test_case("Missing", "service Api { operations: [example#Missing] }", true; "absolute repeat also blocks repair")]
#[test_case("Missing, Missing", "", true; "duplicate list entries block repair")]
fn hypothetical_repair_requires_one_authored_reference(
    operations: &str,
    extra: &str,
    rejected: bool,
) {
    let selector = "operation:test(<-[operation]- service)";
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure bound {{}}
service Api {{ operations: [{operations}] }}
@bound operation Read {{}}
string Other
"#
    );
    let service = parse_document(&source).unwrap();
    let other = parse_document(&format!(
        "$version: \"2.0\"\nnamespace example\nstring Other\n{extra}"
    ))
    .unwrap();
    let report =
        assemble_with_diagnostics(&[("service.smithy", &service), ("other.smithy", &other)]);
    let mut errors = vec![missing_operation()];
    if rejected {
        errors.push((
            Kind::InvalidTraitTarget {
                target: "example#Read".into(),
                trait_id: "example#bound".into(),
                selector: selector.into(),
            },
            "@bound",
        ));
    }
    check_report(&source, report, &errors);
}

#[test_case("metadata key = false\nnamespace example.graph\nstring Repeat", Kind::MetadataConflict("key".into()); "metadata conflict")]
#[test_case("namespace example.graph\nstring Repeat\nresource R { resources: [R] }", Kind::ResourceCycle("example.graph#R".into()); "deferred resource cycle")]
fn reconciled_repair_counts_late_errors(extra: &str, late: Kind) {
    let source = SERVICE.replace("[Read]", "[Missing]").replace(
        "namespace example.graph",
        "metadata key = true\nnamespace example.graph\nstring Repeat",
    );
    let service = parse_document(&source).unwrap();
    let other = parse_document(&format!("$version: \"2.0\"\n{extra}")).unwrap();
    let report = assemble_with_diagnostics(&[("service", &service), ("other", &other)]);
    assert!(report.model.is_none());
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        [
            Kind::UnknownTarget("example.graph#Missing".into()),
            rejected_rank().0,
            late
        ]
    );
}

#[test_case("operations: [Missing]", "resource:test(-[operation]-> operation:not(<-[operation]- service))", true; "shared operation cannot lack its service")]
#[test_case("operations: [Missing]", "resource:test(-[operation]-> operation:test(<-[operation]- service))", false; "shared operation retains its service")]
#[test_case("put: Missing", "service -[operation]-> operation <-[put]- resource", false; "service reaches resource through shared lifecycle operation")]
#[test_case("resources: [Missing]", "service -[operation]-> operation <-[resource]- resource", true; "resource role cannot share the operation")]
fn shared_service_endpoint(binding: &str, selector: &str, rejected: bool) {
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}")
structure mark {{}}
service Api {{ operations: [Missing] }}
@mark resource R {{ {binding} }}"#
    );
    let mut expected = vec![missing_operation(), missing_operation()];
    if rejected {
        expected.push((
            Kind::InvalidTraitTarget {
                target: "example#R".into(),
                trait_id: "example#mark".into(),
                selector: selector.into(),
            },
            "@mark",
        ));
    }
    check_errors(&source, &expected);
}

#[test_case("", None; "no declared operations")]
#[test_case("operation Read {}\noperation Write {}", None; "multiple declared operations")]
#[test_case("service Other { operations: [Absent] }", Some("Absent"); "distinct unresolved operations")]
#[test_case("service Other { operations: [Missing] }", Some("Missing"); "shared unresolved operation")]
fn missing_operation_still_has_a_known_role(extra: &str, other: Option<&str>) {
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "service:test(-[operation]-> operation)") structure mark {{}}
@mark service Api {{ operations: [Missing] }}
{extra}"#
    );
    let mut expected = vec![missing_operation()];
    if let Some(target) = other {
        expected.push((Kind::UnknownTarget(format!("example#{target}")), target));
    }
    check_errors(&source, &expected);
}

#[test]
fn declared_operation_role_with_valid_resource() {
    check_errors(
        r#"$version: "2.0"
namespace example
@trait(selector: "service:test(-[operation]-> operation) -[resource]-> resource")
structure mark {}
service Api { operations: [Missing], resources: [R] }
service Other { operations: [Absent], resources: [Text] }
@mark resource R {}
string Text"#,
        &[
            missing_operation(),
            (Kind::UnknownTarget("example#Absent".into()), "Absent"),
            (
                Kind::InvalidRelationship {
                    property: "resources",
                    target: "example#Text".into(),
                },
                "Text",
            ),
        ],
    );
}

#[test_case("", "service:not(-[operation]-> operation)"; "typed operation defeats negation")]
#[test_case("operation Read {}", "service:not(:root(service -[operation]-> operation))"; "root sees declared operation before repair")]
#[test_case("service Other { operations: [Absent] }", "service:not(-[operation]-> operation)"; "blocked repair cannot erase declared operation")]
fn declared_operation_precedes_negation(extra: &str, selector: &str) {
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
@mark service Api {{ operations: [Missing] }}
{extra}"#
    );
    let mut expected = vec![missing_operation()];
    if extra.contains("Absent") {
        expected.push((Kind::UnknownTarget("example#Absent".into()), "Absent"));
    }
    expected.push((
        Kind::InvalidTraitTarget {
            target: "example#Api".into(),
            trait_id: "example#mark".into(),
            selector: selector.into(),
        },
        "@mark",
    ));
    check_errors(&source, &expected);
}

#[test_case("@private", false; "foreign private operation is not a candidate")]
#[test_case("", true; "foreign public operation makes the repair ambiguous")]
fn service_repair_respects_visibility(marker: &str, rejected: bool) {
    let service = parse_document(
        r#"$version: "2.0"
namespace example
@trait(selector: "operation:test(<-[operation]- service)") structure bound {}
service Api { operations: [Missing] }
@bound operation Read {}"#,
    )
    .unwrap();
    let other = parse_document(&format!(
        "$version: \"2.0\"\nnamespace other\n{marker} operation Write {{}}"
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("service", &service), ("other", &other)]);
    let mut expected = vec![missing_operation().0];
    if rejected {
        expected.push(Kind::InvalidTraitTarget {
            target: "example#Read".into(),
            trait_id: "example#bound".into(),
            selector: "operation:test(<-[operation]- service)".into(),
        });
    }
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        expected
    );
}

#[test_case("@mixin service Base { operations: [Hidden] }", "service Api with [a#Base] {}", "Api", true; "inherited private operation")]
#[test_case("@mixin service Base { operations: [Hidden] }", "service Api with [a#Base] { operations: [a#Hidden] }", "a#Hidden", true; "local binding also inherited")]
#[test_case("@mixin service Base { operations: [Hidden] }\n@mixin service Mid with [Base] {}", "service Api with [a#Mid] { operations: [a#Hidden] }", "a#Hidden", true; "local binding also inherited transitively")]
#[test_case("service Base with [b#Api] {}", "@mixin service Api { operations: [a#Hidden] }", "a#Hidden", true; "mixin binding shared with consumer")]
#[test_case("@mixin service Base {}", "service Api with [a#Base] { operations: [a#Hidden] }", "a#Hidden", false; "local binding with unrelated mixin")]
#[test_case("@mixin service Base { operations: [b#Read] }", "service Api with [a#Base] {}", "", true; "corrected parent binds both services")]
fn selector_retry_requires_local_binding(base: &str, api: &str, private: &str, rejected: bool) {
    let selector = "operation:test(<-[operation]- service[id|name = Api]):not(<-[operation]- service[id|name = Base])";
    let parent = parse_document(&format!(
        "$version: \"2.0\"\nnamespace a\n@private operation Hidden {{}}\n{base}"
    ))
    .unwrap();
    let source = format!(
        r#"$version: "2.0"
namespace b
@trait(selector: "{selector}") structure bound {{}}
@bound operation Read {{}}
{api}"#
    );
    let service = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("parent", &parent), ("service.smithy", &service)]);
    let mut expected = Vec::new();
    if !private.is_empty() {
        expected.push((Kind::PrivateTarget("a#Hidden".into()), private));
    }
    if rejected {
        expected.push((
            Kind::InvalidTraitTarget {
                target: "b#Read".into(),
                trait_id: "b#bound".into(),
                selector: selector.into(),
            },
            "@bound",
        ));
    }
    check_report(&source, report, &expected);
}

#[test_case(""; "unchanged malformed selector permits repair")]
#[test_case(
    r#"@trait(selector: "operation:not(<-[operation]- service)") structure unbound {}
apply Read @unbound"#;
    "new target failure blocks repair despite unchanged malformed selector"
)]
fn selector_retry_preserves_malformed_selector(extra: &str) {
    let source = SERVICE.replace("[Read]", "[Missing]");
    let malformed = r#"@trait(selector: "service:test(")"#;
    let mut expected = vec![(
        Kind::UnknownTarget("example.graph#Missing".into()),
        "Missing",
    )];
    if !extra.is_empty() {
        expected.push(rejected_rank());
    }
    expected.push((
        Kind::InvalidTraitSelector {
            trait_id: "example.graph#broken".into(),
            offset: 13,
        },
        malformed,
    ));
    check_errors(
        &format!("{source}\n{malformed} structure broken {{}}\n{extra}"),
        &expected,
    );
}

#[test]
fn selector_retry_cannot_break_a_matching_application() {
    let source = r#"$version: "2.0"
namespace example

@trait(selector: "operation:test(<-[operation]- service)")
structure bound {}

@trait(selector: "operation:not(<-[operation]- service)")
structure unbound {}

service Api { operations: [Missing] }
@bound
@unbound
operation Read {}
"#;
    let bound = (
        Kind::InvalidTraitTarget {
            target: "example#Read".into(),
            trait_id: "example#bound".into(),
            selector: "operation:test(<-[operation]- service)".into(),
        },
        "@bound",
    );
    let unbound = (
        Kind::InvalidTraitTarget {
            target: "example#Read".into(),
            trait_id: "example#unbound".into(),
            selector: "operation:not(<-[operation]- service)".into(),
        },
        "@unbound",
    );
    check_errors(&source.replace("[Missing]", "[Read]"), &[unbound]);
    check_errors(
        &source.replace("[Missing]", "[]"),
        std::slice::from_ref(&bound),
    );
    check_errors(source, &[missing_operation(), bound]);
}

#[test]
fn selector_retry_requires_valid_service_indexes() {
    let source = r#"$version: "2.0"
namespace example
use smithy.protocols#indexed

@trait(selector: "service ~> structure")
structure mark {}

@indexed
service Api { operations: [Missing] }
operation Read { input: Request }
@mark
structure Request { value: String }
"#;
    let protocol =
        parse_document(include_str!("../../fixtures/protocol-index/indexed.smithy")).unwrap();
    let check = |source: &str, expected: &[(Kind, &str)]| {
        let doc = parse_document(source).unwrap();
        let report =
            assemble_with_diagnostics(&[("indexed.smithy", &protocol), ("service.smithy", &doc)]);
        check_report(source, report, expected);
    };
    let rejected = (
        Kind::InvalidTraitTarget {
            target: "example#Request".into(),
            trait_id: "example#mark".into(),
            selector: "service ~> structure".into(),
        },
        "@mark",
    );
    check(
        &source.replace("[Missing]", "[Read]"),
        &[(Kind::MissingIndex("example#Request$value".into()), "value")],
    );
    check(
        &source.replace("[Missing]", "[]"),
        std::slice::from_ref(&rejected),
    );
    check(
        &source.replace("value: String", "@smithy.protocols#idx(1) value: String"),
        &[missing_operation()],
    );
    check(source, &[missing_operation(), rejected]);
}

#[test_case("resources: [R]", ""; "direct resource")]
#[test_case("resources: [Parent]", "\nresource Parent { resources: [R] }"; "nested resource")]
fn resource_binding_prevents_duplicate_operation_recovery(resources: &str, parent: &str) {
    let source = SERVICE
        .replace("[Read]", &format!("[Missing]\n    {resources}"))
        .replace(
            "service ~> structure > member:test(> string)",
            DIRECT_OPERATION_SELECTOR,
        );
    let source = format!("{source}\nresource R {{ operations: [Read] }}{parent}");
    check_errors(
        &source,
        &[
            (
                Kind::UnknownTarget("example.graph#Missing".into()),
                "Missing",
            ),
            (
                Kind::InvalidTraitTarget {
                    target: LABEL.into(),
                    trait_id: RANK.into(),
                    selector: DIRECT_OPERATION_SELECTOR.into(),
                },
                "@rank(5)",
            ),
        ],
    );
}

#[test]
fn resource_reachable_only_through_removed_edge_does_not_block_recovery() {
    let source = SERVICE.replace("[Read]", "[R]").replace(
        "service ~> structure > member:test(> string)",
        DIRECT_OPERATION_SELECTOR,
    );
    let source = format!("{source}\nresource R {{ operations: [Read] }}");
    check_errors(
        &source,
        &[(
            Kind::InvalidRelationship {
                property: "operations",
                target: "example.graph#R".into(),
            },
            "R",
        )],
    );
}

#[test_case(":root(service ~> structure > member:test(> string))"; "borrowed root results")]
#[test_case("member:in(:root(service ~> structure > member:test(> string)))"; "cached predicate")]
fn rechecks_cached_root_and_only_recovers_matching_applications(selector: &str) {
    let source = SERVICE
        .replace("[Read]", "[Missing]")
        .replace("service ~> structure > member:test(> string)", selector)
        .replace("found: Boolean", "@rank(2) found: Boolean");
    check_errors(
        &source,
        &[
            (
                Kind::UnknownTarget("example.graph#Missing".into()),
                "Missing",
            ),
            (
                Kind::InvalidTraitTarget {
                    target: "example.graph#ReadOutput$found".into(),
                    trait_id: RANK.into(),
                    selector: selector.into(),
                },
                "@rank(2)",
            ),
        ],
    );
}

#[test]
fn valid_sibling_prevents_replacing_a_wrong_kind_edge() {
    let selector = "service:not(-[operation]-> structure) ~> structure > member:test(> string)";
    let source = SERVICE
        .replace("[Read]", "[Read, Branch]")
        .replace("service ~> structure > member:test(> string)", selector);
    check_errors(
        &source,
        &[
            (
                Kind::InvalidRelationship {
                    property: "operations",
                    target: "example.graph#Branch".into(),
                },
                "Branch",
            ),
            (
                Kind::InvalidTraitTarget {
                    target: LABEL.into(),
                    trait_id: RANK.into(),
                    selector: selector.into(),
                },
                "@rank(5)",
            ),
        ],
    );
}

#[test_case("service:not(-[operation]-> structure) ~> structure"; "forward")]
#[test_case("service ~> structure:not(<-[operation]- service)"; "reverse")]
fn replaces_wrong_kind_edge_instead_of_adding_a_binding(prefix: &str) {
    let source = SERVICE
        .replace("[Read]", "[Branch]")
        .replace("service ~> structure", prefix);
    check_errors(
        &source,
        &[(
            Kind::InvalidRelationship {
                property: "operations",
                target: "example.graph#Branch".into(),
            },
            "Branch",
        )],
    );
}

#[test]
fn multiple_broken_services_do_not_infer_bindings() {
    let mut source = SERVICE.replace("[Read]", "[Missing]");
    source.push_str("\nservice Other { version: \"1\" operations: [Absent] }");
    check_errors(
        &source,
        &[
            (Kind::UnknownTarget("example.graph#Absent".into()), "Absent"),
            (
                Kind::UnknownTarget("example.graph#Missing".into()),
                "Missing",
            ),
            rejected_rank(),
        ],
    );
}

#[test]
fn public_selector_validation_does_not_recover() {
    let mut model = from_json_ast(JAVA).unwrap();
    let ResolvedShape::Service(tree) = model.shapes.get_mut("example.graph#Tree").unwrap() else {
        panic!()
    };
    tree.operations = ["example.graph#Missing".into()].into();
    assert_eq!(model.validate_trait_selectors(), Err(rejected_rank().0));
}
