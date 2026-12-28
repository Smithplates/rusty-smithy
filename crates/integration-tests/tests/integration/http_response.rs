//! Smithy Java 4a9450b: `HttpResponseCodeSemanticsValidator` and `HttpBindingIndex`.

use rusty_smithy_interpreter::{
    AssemblyReport, DiagnosticKind, Severity, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use test_case::test_case;

fn assemble(source: &str) -> AssemblyReport {
    let document = parse_document(source).unwrap();
    assemble_with_diagnostics(&[("model.smithy", &document)])
}

fn check(source: &str, expected: Option<Severity>, message: &str) {
    let report = assemble(source);
    assert_eq!(
        report.model.is_some(),
        expected != Some(Severity::Danger),
        "{report:?}"
    );
    if let Some(severity) = expected {
        let [diagnostic] = report.diagnostics.as_slice() else {
            panic!("{report:?}")
        };
        assert_eq!(diagnostic.severity(), severity);
        let DiagnosticKind::HttpResponseCodeSemantics(event) = &diagnostic.kind else {
            panic!("{diagnostic:?}");
        };
        assert_eq!(event.target, "example#Read");
        assert!(event.message.contains(message), "{event}");
    } else {
        assert!(report.diagnostics.is_empty(), "{report:?}");
    }
}

#[test_case("", false; "default")]
#[test_case(", code: 199", true; "below success")]
#[test_case(", code: 200", false; "first success")]
#[test_case(", code: 299", false; "last success")]
#[test_case(", code: 300", true; "above success")]
#[test_case(", code: 302", true; "redirect")]
fn operation(code: &str, invalid: bool) {
    check(
        &format!(
            "$version: \"2\"\nnamespace example\n@readonly @http(method: \"GET\", uri: \"/\"{code})\noperation Read {{}}\n"
        ),
        invalid.then_some(Severity::Danger),
        "Expected an `http` code in the 2xx range",
    );
}

#[test_case("foo"; "relative path")]
#[test_case("/x#frag"; "fragment")]
#[test_case("/x//y"; "empty path segment")]
#[test_case("/x/{bad-name}"; "invalid label")]
#[test_case("/{id}/{ID+}"; "repeated label")]
#[test_case("/x?"; "trailing question mark")]
#[test_case("/x?k={id}"; "query label")]
#[test_case("/x?k&k=v"; "repeated query key")]
fn malformed_http_uri(uri: &str) {
    let report = assemble(&format!(
        r#"$version: "2"
namespace example
@readonly @http(method: "GET", uri: "{uri}", code: 302)
operation Read {{ input := {{ data: Integer }} }}
"#
    ));
    assert!(report.model.is_none());
    let [invalid] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(invalid.severity(), Severity::Error);
    assert!(
        matches!(&invalid.kind, DiagnosticKind::InvalidTraitValue { trait_id, reason, .. }
        if trait_id == "smithy.api#http" && reason.contains("$.uri")),
        "{invalid:?}"
    );
}

#[test]
fn labeled_path_and_query_literals_keep_redirect() {
    check(
        r#"$version: "2"
namespace example
@http(method: "POST", uri: "/x/{id}/{key+}/?a&b=x/y", code: 302)
operation Read { input := { @required @httpLabel id: String, @required @httpLabel key: String } }
"#,
        Some(Severity::Danger),
        "302",
    );
}

#[test_case("metadata test = example#Missing", "", &DiagnosticKind::UnknownMetadataTarget("example#Missing".into()); "unresolved metadata")]
#[test_case("", "structure Bad { @required next: Bad }", &DiagnosticKind::InvalidRecursion("example#Bad".into()); "required cycle")]
#[test_case("", "union Bad {}", &DiagnosticKind::EmptyUnion("example#Bad".into()); "empty union")]
#[test_case("", "structure Bad { foo: Unit }", &DiagnosticKind::UnitTarget("example#Bad$foo".into()); "unit member")]
#[test_case("", "@input structure In {}\noperation A { input: In }\noperation B { input: In }",
    &DiagnosticKind::ReusedOperationIo("example#In".into()); "shared input")]
#[test_case("", "@input structure In {}\noperation Bad { output: In }",
    &DiagnosticKind::InvalidOperationTarget { property: "output", target: "example#In".into() }; "input as output")]
#[test_case("", "@output structure Out {}\nstructure Bad { item: Out }",
    &DiagnosticKind::InvalidMemberTarget("example#Out".into()); "output as member")]
#[test_case("", "structure Bad { item: smithy.api#Identifier }",
    &DiagnosticKind::UnknownTarget("smithy.api#Identifier".into()); "private prelude member")]
#[test_case("", "operation Bad { input: smithy.api#TraitDiffRule }",
    &DiagnosticKind::UnknownTarget("smithy.api#TraitDiffRule".into()); "private prelude input")]
#[test_case("", "resource R { identifiers: { id: smithy.api#Identifier } }",
    &DiagnosticKind::UnknownTarget("smithy.api#Identifier".into()); "private prelude identifier")]
#[test_case("", "resource R { read: Read }", &DiagnosticKind::InvalidRelationship {
    property: "read", target: "example#Read".into()
}; "missing lifecycle trait")]
#[test_case("", "resource R { identifiers: { id: String }, operations: [Read] }",
    &DiagnosticKind::InvalidRelationship { property: "operations", target: "example#Read".into() };
    "missing identifier binding")]
fn independent_redirect(metadata: &str, shape: &str, expected: &DiagnosticKind) {
    let report = assemble(&format!(
        r#"$version: "2"
{metadata}
namespace example
@http(method: "POST", uri: "/", code: 302) operation Read {{}}
{shape}
"#
    ));
    check_redirect(&report, expected, true);
}

#[test_case("", "Unit", true; "unit")]
#[test_case("@input structure In {}", "In", true; "dedicated input")]
#[test_case("", "smithy.api#TraitDiffRule", true; "private prelude structure")]
#[test_case("", "Read", false; "operation")]
fn redirect_with_unused_property(declaration: &str, target: &str, redirect: bool) {
    let report = assemble(&format!(
        r#"$version: "2"
namespace example
@http(method: "POST", uri: "/", code: 302) operation Read {{}}
{declaration}
resource R {{ properties: {{ value: {target} }} }}
"#
    ));
    assert!(report.model.is_none());
    let [first, unused, rest @ ..] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(
        first.kind,
        DiagnosticKind::InvalidRelationship {
            property: "properties",
            ..
        } | DiagnosticKind::UnknownTarget(_)
    ));
    assert_eq!(
        unused.kind,
        DiagnosticKind::InvalidResourceField("value".into())
    );
    check_redirect_events(rest, redirect);
}

#[test_case("resource R { resources: [R] }", &DiagnosticKind::ResourceCycle("example#R".into()), false; "resource cycle")]
#[test_case("resource R { operations: [Read] }\nservice S { operations: [Read], resources: [R] }",
    &DiagnosticKind::MultipleBindings("example#Read".into()), false; "multiple operation bindings")]
#[test_case("resource R { read: Read }", &DiagnosticKind::InvalidRelationship {
    property: "read", target: "example#Read".into()
}, true; "resource lifecycle")]
fn reconciled_redirect(shape: &str, expected: &DiagnosticKind, redirect: bool) {
    let api = parse_document(&format!(
        r#"$version: "2"
namespace example
string V
@http(method: "POST", uri: "/", code: 302) operation Read {{}}
{shape}
"#
    ))
    .unwrap();
    let repeat = parse_document("namespace example\nstring V").unwrap();
    let files = [("api", &api), ("repeat", &repeat)];
    let report = assemble_with_diagnostics(&files);
    check_redirect(&report, expected, redirect);
    let first = rusty_smithy_interpreter::assemble(&files).unwrap_err();
    assert_eq!(first.message, expected.to_string());
}

fn check_redirect(report: &AssemblyReport, expected: &DiagnosticKind, redirect: bool) {
    assert!(report.model.is_none());
    let [other, rest @ ..] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(&other.kind, expected);
    check_redirect_events(rest, redirect);
}

fn check_redirect_events(rest: &[rusty_smithy_interpreter::Diagnostic], redirect: bool) {
    assert_eq!(rest.len(), usize::from(redirect), "{rest:?}");
    if let [event] = rest {
        assert_eq!(event.severity(), Severity::Danger);
        assert!(
            matches!(&event.kind, DiagnosticKind::HttpResponseCodeSemantics(code)
            if code.target == "example#Read")
        );
    }
}

#[test_case("structure Bad { item: other#Hidden }", "structure Hidden {}", &DiagnosticKind::PrivateTarget("other#Hidden".into()), true; "private member")]
#[test_case(r#"structure Bad { @httpHeader("X") item: other#Hidden }"#, "string Hidden",
    &DiagnosticKind::PrivateTarget("other#Hidden".into()), true; "private header string")]
#[test_case(r#"structure Bad { @default("x") item: other#Hidden }"#, "integer Hidden",
    &DiagnosticKind::PrivateTarget("other#Hidden".into()), false; "invalid private integer default")]
#[test_case("structure Bad { @default(1) item: other#Hidden }", "integer Hidden",
    &DiagnosticKind::PrivateTarget("other#Hidden".into()), true; "valid private integer default")]
#[test_case("operation Bad { output: other#Hidden }", "structure Hidden {}", &DiagnosticKind::PrivateTarget("other#Hidden".into()), true; "private output")]
#[test_case("structure Bad { item: other#Missing }", "structure Hidden {}", &DiagnosticKind::UnknownTarget("other#Missing".into()), false; "missing member")]
#[test_case("operation Bad { errors: [other#Hidden] }", "structure Hidden {}", &DiagnosticKind::InvalidOperationTarget {
    property: "errors", target: "other#Hidden".into()
}, false; "private structure is not an error")]
#[test_case("map M { key: other#Hidden, value: String }", "integer Hidden",
    &DiagnosticKind::InvalidMapKey("other#Hidden".into()), false; "private integer key")]
#[test_case("structure S { m: {other#Hidden: String} }", "integer Hidden",
    &DiagnosticKind::InvalidMapKey("other#Hidden".into()), false; "private inline integer key")]
#[test_case("map M { key: other#Hidden, value: String }", "string Hidden",
    &DiagnosticKind::PrivateTarget("other#Hidden".into()), true; "private string key")]
#[test_case("service S { operations: [other#Hidden] }", "integer Hidden",
    &DiagnosticKind::InvalidRelationship { property: "operations", target: "other#Hidden".into() }, false; "private nonoperation")]
#[test_case("service S { errors: [other#Hidden] }", r#"@error("client") structure Hidden {}"#,
    &DiagnosticKind::PrivateTarget("other#Hidden".into()), true; "private service error")]
#[test_case("resource R { identifiers: { id: other#Hidden } }", "integer Hidden",
    &DiagnosticKind::InvalidRelationship { property: "identifiers", target: "other#Hidden".into() }, false; "private integer identifier")]
fn redirect_with_foreign_target(
    shape: &str,
    hidden: &str,
    expected: &DiagnosticKind,
    redirect: bool,
) {
    let api = parse_document(&format!(
        r#"$version: "2.1"
namespace example
@http(method: "POST", uri: "/", code: 302) operation Read {{}}
{shape}
"#
    ))
    .unwrap();
    let other = parse_document(&format!(
        r#"$version: "2.1"
namespace other
@private {hidden}
"#
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("api", &api), ("other", &other)]);
    check_redirect(&report, expected, redirect);
}

#[test_case("namespace example\n@input structure In {}", "In", &DiagnosticKind::InvalidMemberTarget("example#In".into()); "dedicated input")]
#[test_case("namespace other\n@private structure Hidden {}", "other#Hidden", &DiagnosticKind::PrivateTarget("other#Hidden".into()); "private structure")]
#[test_case("", "smithy.api#TraitDiffRule", &DiagnosticKind::UnknownTarget("smithy.api#TraitDiffRule".into()); "private prelude structure")]
fn rejected_header_target(declaration: &str, target: &str, expected: &DiagnosticKind) {
    let api = parse_document(&format!(
        r#"$version: "2"
namespace example
@http(method: "POST", uri: "/", code: 302) operation Read {{}}
structure Bad {{ @httpHeader("X") item: {target} }}
"#
    ))
    .unwrap();
    let other = parse_document(declaration).unwrap();
    let report = assemble_with_diagnostics(&[("api", &api), ("other", &other)]);
    assert!(report.model.is_none());
    let [rejection, selector] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(&rejection.kind, expected);
    assert!(
        matches!(&selector.kind, DiagnosticKind::InvalidTraitTarget { target, trait_id, .. }
        if target == "example#Bad$item" && trait_id == "smithy.api#httpHeader"),
        "{report:?}"
    );
}

#[test_case(99, ""; "below trait range")]
#[test_case(1000, ""; "above trait range")]
#[test_case(302, "operation Bad { input: String }"; "critical target failure")]
#[test_case(302, "operation Bad { output := @input {} }"; "conflicting inline output marker")]
#[test_case(302, "operation Bad { input := @output {} }"; "conflicting inline input marker")]
#[test_case(302, "map M { key: Unit, value: String }"; "unit map key")]
#[test_case(302, "resource R { read: String }"; "invalid lifecycle target")]
#[test_case(302, "@input structure In {}\nmap M { key: In, value: String }"; "dedicated map key")]
#[test_case(302, "@output structure Out {}\nstructure Bad { @default(null) item: Out }"; "rejected default blocks redirect without cascading")]
#[test_case(302, "@input structure In {}\noperation Bad { errors: [In] }"; "input without error trait")]
#[test_case(302, "resource R { identifiers: { id: Unit } }"; "unit identifier")]
#[test_case(302, "operation Bad { input: smithy.api#Identifier }"; "private prelude string input")]
#[test_case(302, "map M { key: smithy.api#TraitDiffRule, value: String }"; "private prelude structure key")]
#[test_case(302, "resource R { identifiers: { id: smithy.api#TraitDiffRule } }"; "private prelude structure identifier")]
fn critical_error_prevents_response_check(code: u16, shape: &str) {
    let report = assemble(&format!(
        r#"$version: "2"
namespace example
@http(method: "POST", uri: "/", code: {code}) operation Read {{}}
{shape}
"#
    ));
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(error.severity(), Severity::Error);
    assert!(matches!(
        error.kind,
        DiagnosticKind::InvalidTraitValue { .. }
            | DiagnosticKind::InvalidOperationTarget { .. }
            | DiagnosticKind::InvalidMemberTarget(_)
            | DiagnosticKind::UnknownTarget(_)
            | DiagnosticKind::UnitTarget(_)
            | DiagnosticKind::InvalidRelationship { .. }
    ));
}

#[test_case("client", 399, true; "below client")]
#[test_case("client", 400, false; "first client")]
#[test_case("client", 499, false; "last client")]
#[test_case("client", 500, true; "server code on client")]
#[test_case("server", 499, true; "client code on server")]
#[test_case("server", 500, false; "first server")]
#[test_case("server", 599, false; "last server")]
#[test_case("server", 600, true; "above server")]
fn error_structure(kind: &str, code: u16, invalid: bool) {
    check(
        &format!(
            "$version: \"2\"\nnamespace example\n@error(\"{kind}\") @httpError({code}) structure Read {{}}\n"
        ),
        invalid.then_some(Severity::Danger),
        &format!("for a `{kind}` error, but found {code}"),
    );
}

#[test_case(204, "", "", false; "no output")]
#[test_case(205, "output := {}", "", false; "empty output")]
#[test_case(204, "output := { value: String }", "", true; "document")]
#[test_case(205, "output := { @httpPayload data: Blob }", "", true; "payload")]
#[test_case(204, r#"output := { @httpHeader("Name") name: String, @httpResponseCode status: Integer }"#, "", false; "headers and status")]
#[test_case(205, r#"output := { @httpPrefixHeaders("X-") tags: Tags }"#,
    "map Tags { key: String, value: String }", false; "prefix headers")]
#[test_case(205, "output: Output", "@mixin structure Body { data: String }\nstructure Output with [Body] {}",
    true; "inherited document member")]
#[test_case(204, "output: HeaderOnly", r#"@mixin structure Headers { @httpHeader("X-Name") name: String }
structure HeaderOnly with [Headers] {}"#, false; "inherited binding")]
fn response_body(code: u16, output: &str, declarations: &str, warn: bool) {
    check(
        &format!(
            r#"$version: "2"
namespace example
{declarations}
@readonly @http(method: "GET", uri: "/", code: {code})
operation Read {{ {output} }}
"#
        ),
        warn.then_some(Severity::Warning),
        &format!("HTTP {code} status code does not allow a response body"),
    );
}

#[test_case(204, "", Severity::Warning; "private prelude output")]
#[test_case(205, r#"metadata severityOverrides = [{id:"HttpResponseCodeSemantics", namespace:"example", severity:"DANGER"}]"#, Severity::Danger; "escalated private prelude output")]
fn prelude_response_body(code: u16, metadata: &str, severity: Severity) {
    let report = assemble(&format!(
        r#"$version: "2"
{metadata}
namespace example
@http(method: "POST", uri: "/", code: {code})
operation Read {{ output: smithy.api#TraitDiffRule }}
"#
    ));
    assert!(report.model.is_none());
    let [private, response] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        private.kind,
        DiagnosticKind::UnknownTarget("smithy.api#TraitDiffRule".into())
    );
    assert_eq!(response.severity(), severity);
    assert!(
        matches!(&response.kind, DiagnosticKind::HttpResponseCodeSemantics(event)
        if event.target == "example#Read" && event.message.contains(&format!("HTTP {code}")))
    );
}

#[test_case("@suppress([\"HttpResponseCodeSemantics\"])", false; "local")]
#[test_case("@suppress([\"HttpResponseCodeSemantics.Other\"])", true; "other event")]
#[test_case("", true; "unsuppressed")]
fn applied_redirect(annotation: &str, invalid: bool) {
    let shape = parse_document(&format!(
        "$version: \"2\"\nnamespace example\n{annotation}\noperation Read {{}}\n"
    ))
    .unwrap();
    let source =
        "namespace other\napply example#Read @http(method: \"POST\", uri: \"/\", code: 302)\n";
    let application = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("shape", &shape), ("apply", &application)]);
    assert_eq!(report.model.is_none(), invalid, "{report:?}");
    if invalid {
        let [event] = report.diagnostics.as_slice() else {
            panic!("{report:?}")
        };
        assert_eq!(event.primary.source, "apply");
        assert!(source[event.primary.span.clone()].contains("http"));
        assert_eq!(event.severity(), Severity::Danger);
    } else {
        assert!(report.diagnostics.is_empty(), "{report:?}");
    }
}

#[test_case(r#"@suppress(["HttpResponseCodeSemantics", example#Missing])
@http(method: "POST", uri: "/", code: 302) operation Read {}"#, false; "partial suppression")]
#[test_case(r#"@http(method: "POST", uri: "/", code: 204)
operation Read { output := { @httpHeader(example#Missing) name: String } }"#, false; "header binding")]
#[test_case(r#"@mixin structure Headers { @httpHeader(example#Missing) name: String }
structure Out with [Headers] {}
@http(method: "POST", uri: "/", code: 204) operation Read { output: Out }"#, false; "inherited header binding")]
#[test_case(r#"@http(method: example#Missing, uri: "/", code: 302) operation Read {}"#, true; "known redirect with unresolved method")]
#[test_case(r#"@trait list checks { member: Check }
structure Check { count: Integer }
@checks([{count: Missing}]) @http(method: "POST", uri: "/", code: 302) operation Read {}"#, false; "integer field in trait list")]
#[test_case(r#"@trait structure checks { names: Names }
list Names { member: String }
@checks(names: [Missing]) @http(method: "POST", uri: "/", code: 302) operation Read {}"#, true; "string item in trait structure")]
fn unresolved_trait_reference(body: &str, redirect: bool) {
    let source = format!("$version: \"2\"\nnamespace example\n{body}\n");
    let report = assemble(&source);
    let missing = DiagnosticKind::UnknownTraitValueTarget("example#Missing".into());
    check_redirect(&report, &missing, redirect);
    if redirect {
        assert!(source[report.diagnostics[1].primary.span.clone()].contains("http"));
    }
}

#[test_case(r#"@http(method: "POST", uri: "/", code: example#Missing) operation Bad {}
@http(method: "POST", uri: "/", code: 302) operation Read {}"#, "example#Bad", "smithy.api#http"; "unresolved http code blocks other redirect")]
#[test_case(r#"@readonly @http(method: "GET", uri: Missing, code: 302)
operation Read { input := { data: Integer } }"#, "example#Read", "smithy.api#http"; "unresolved uri blocks both HTTP events")]
#[test_case(r#"@http(method: "POST", uri: "/", code: 204)
operation Read { output := { @httpPayload(Missing) data: Blob } }"#, "example#ReadOutput$data", "smithy.api#httpPayload"; "malformed payload blocks body warning")]
#[test_case(r#"@error(Missing) structure Bad {}
@http(method: "POST", uri: "/", code: 302) operation Read {}"#, "example#Bad", "smithy.api#error"; "malformed error blocks redirect")]
#[test_case(r#"structure Bad { @required @httpLabel(Missing) id: String }
@http(method: "GET", uri: "/", code: 302) operation Read { input := { data: String } }"#, "example#Bad$id", "smithy.api#httpLabel"; "malformed label blocks both HTTP events")]
#[test_case(r#"map Tags { key: String, value: String }
structure Bad { @httpQueryParams(Missing) tags: Tags }
@http(method: "GET", uri: "/", code: 302) operation Read { input := { data: String } }"#, "example#Bad$tags", "smithy.api#httpQueryParams"; "malformed query map blocks both HTTP events")]
fn unresolved_trait_schema_error(body: &str, expected_target: &str, expected_trait: &str) {
    let report = assemble(&format!("$version: \"2\"\nnamespace example\n{body}\n"));
    assert!(report.model.is_none());
    let [missing, invalid] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        missing.kind,
        DiagnosticKind::UnknownTraitValueTarget("example#Missing".into())
    );
    assert!(
        matches!(&invalid.kind, DiagnosticKind::InvalidTraitValue { target, trait_id, .. }
        if target == expected_target && trait_id == expected_trait),
        "{report:?}"
    );
}

#[test_case("", "@required(Missing) data: String", false; "required annotation")]
#[test_case("", "@sensitive(Missing) data: String", false; "sensitive annotation")]
#[test_case("@readonly(Missing)", "data: String", false; "readonly annotation")]
#[test_case("", "@documentation(Missing) data: String", true; "documentation string")]
#[test_case("", "@length(min: Missing) @httpPayload data: Blob", false; "payload length bound")]
#[test_case("", "@range(min: Missing) @httpResponseCode status: Integer\ndata: String", false; "status range bound")]
#[test_case("", "@deprecated(message: Missing) data: String", true; "deprecation message")]
#[test_case("", "data: Integer = Missing", false; "integer assignment")]
#[test_case("", "@default(Missing) data: Integer", false; "explicit integer default")]
#[test_case("", "@httpResponseCode status: Integer = Missing\ndata: String", false; "status default")]
#[test_case("", "data: String = Missing", true; "string assignment")]
fn unresolved_response_value(operation: &str, members: &str, warn: bool) {
    let report = assemble(&format!(
        r#"$version: "2"
namespace example
{operation} @http(method: "POST", uri: "/", code: 204)
operation Read {{ output := {{ {members}
}} }}
"#
    ));
    assert!(report.model.is_none());
    let [missing, rest @ ..] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        missing.kind,
        DiagnosticKind::UnknownTraitValueTarget("example#Missing".into())
    );
    assert_eq!(rest.len(), usize::from(warn), "{rest:?}");
    if let [warning] = rest {
        assert_eq!(warning.severity(), Severity::Warning);
        assert!(
            matches!(&warning.kind, DiagnosticKind::HttpResponseCodeSemantics(event)
            if event.target == "example#Read" && event.message.contains("204"))
        );
    }
}

#[test]
fn unresolved_default_keeps_forbidden_target_error() {
    let report = assemble(
        r#"$version: "2"
namespace example
@default(Missing) @http(method: "POST", uri: "/", code: 302) operation Read {}
"#,
    );
    assert!(report.model.is_none());
    let [missing, invalid] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        missing.kind,
        DiagnosticKind::UnknownTraitValueTarget("example#Missing".into())
    );
    assert_eq!(
        invalid.kind,
        DiagnosticKind::InvalidDefaultTarget("example#Read".into())
    );
}

#[test_case("example", 302, None; "matching namespace")]
#[test_case("*", 204, None; "wildcard precedes escalation")]
#[test_case("example.other", 302, Some(Severity::Danger); "no namespace prefix match")]
#[test_case("other", 205, Some(Severity::Danger); "escalate body warning")]
fn metadata(namespace: &str, code: u16, expected: Option<Severity>) {
    check(
        &format!(
            r#"$version: "2"
metadata suppressions = [{{id: "HttpResponseCodeSemantics", namespace: "{namespace}"}}]
metadata severityOverrides = [{{id: "HttpResponseCodeSemantics", namespace: "*", severity: "DANGER"}}]
namespace example
@http(method: "POST", uri: "/", code: {code})
operation Read {{ output := {{ value: String }} }}
"#
        ),
        expected,
        &code.to_string(),
    );
}

#[test_case("suppressions", r#"[{id:"HttpResponseCodeSemantics", namespace:"*", reason:false}]"#, "reason"; "boolean reason")]
#[test_case("suppressions", r#"[{id:"HttpResponseCodeSemantics", namespace:"*"}, 1]"#, "object"; "trailing number after match")]
#[test_case("suppressions", r#"[{id:"Other"}]"#, "namespace"; "unrelated rule missing namespace")]
#[test_case("severityOverrides", "{}", "array"; "non array overrides")]
#[test_case("severityOverrides", r#"[{id:1, namespace:"*", severity:"WARNING"}]"#, "id"; "numeric id")]
#[test_case("severityOverrides", r#"[{id:"HttpResponseCodeSemantics", namespace:"*", severity:"ERROR"}]"#, "severity"; "unsupported severity")]
fn malformed_metadata(key: &str, rules: &str, reason: &str) {
    let report = assemble(&format!(
        r#"$version: "2"
metadata {key} = {rules}
namespace example
@http(method: "POST", uri: "/", code: 302) operation Read {{}}
"#
    ));
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(report.model.is_none());
    assert_eq!(error.severity(), Severity::Error);
    let DiagnosticKind::InvalidEventRule(name, message) = &error.kind else {
        panic!("{error:?}")
    };
    assert_eq!(name, key);
    assert!(message.contains(reason), "{message}");
}

#[test_case(r#"{id:"HttpResponseCodeSemantics", namespace:"*"}, {id:example#Missing, namespace:"*"}"#, false; "earlier suppression")]
#[test_case(r#"{id:"HttpResponseCodeSemantics", namespace:"*", reason:example#Missing}"#, false; "same rule suppression")]
#[test_case(r#"{id:example#Missing, namespace:"*", reason:false}"#, true; "malformed sibling field")]
fn unresolved_suppression_reference(rules: &str, malformed: bool) {
    let report = assemble(&format!(
        r#"$version: "2"
metadata suppressions = [{rules}]
namespace example
@http(method: "POST", uri: "/", code: 302) operation Read {{}}
"#
    ));
    assert!(report.model.is_none());
    let [missing, rest @ ..] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        missing.kind,
        DiagnosticKind::UnknownMetadataTarget("example#Missing".into())
    );
    if malformed {
        assert!(
            matches!(rest, [error] if matches!(&error.kind,
            DiagnosticKind::InvalidEventRule(_, reason) if reason.contains("reason"))),
            "{rest:?}"
        );
    } else {
        assert!(rest.is_empty(), "{rest:?}");
    }
}
