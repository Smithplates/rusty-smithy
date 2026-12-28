//! Smithy Java 1.75.1: `HttpMethodSemantics.UnexpectedPayload`.

use rusty_smithy_interpreter::{DiagnosticKind, Severity, assemble_with_diagnostics};
use rusty_smithy_parser::parse_document;
use test_case::test_case;

fn check(source: &str, expected: Option<&str>) {
    let document = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("model.smithy", &document)]);
    assert_eq!(report.model.is_none(), expected.is_some(), "{report:?}");
    let Some(message) = expected else {
        assert!(report.diagnostics.is_empty(), "{report:?}");
        return;
    };
    let [diagnostic] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(diagnostic.severity(), Severity::Danger);
    assert!(source[diagnostic.primary.span.clone()].contains("http"));
    let DiagnosticKind::UnexpectedHttpPayload(event) = &diagnostic.kind else {
        panic!("{diagnostic:?}");
    };
    assert_eq!(event.target, "example#Read");
    assert!(
        diagnostic
            .kind
            .to_string()
            .starts_with("HttpMethodSemantics.UnexpectedPayload on example#Read: ")
    );
    assert!(event.message.contains(message), "{event:?}");
}

#[test_case("GET", Some("`GET` method"); "get")]
#[test_case("gEt", Some("`GET` method"); "mixed case")]
#[test_case("HEAD", Some("`HEAD` method"); "head")]
#[test_case("TRACE", Some("`TRACE` method"); "trace")]
#[test_case("DELETE", Some("`DELETE` method"); "delete")]
#[test_case("POST", None; "post")]
#[test_case("PATCH", None; "patch")]
#[test_case("PUT", None; "put")]
#[test_case("OPTIONS", None; "options")]
#[test_case("CUSTOM", None; "extension")]
fn method(method: &str, expected: Option<&str>) {
    check(
        &format!(
            r#"$version: "2"
namespace example
@http(method: "{method}", uri: "/")
operation Read {{ input := {{ data: String }} }}
"#
        ),
        expected,
    );
}

const TAGS: &str = "map Tags { key: String, value: String }";
const PARAMS: &str = r#"@mixin structure Headers { @httpHeader("X-Name") name: String }
structure Params with [Headers] { page: String }
apply Params$page @httpQuery("page")"#;
const BODY: &str = "@mixin structure Fields { data: String }
structure Body with [Fields] {}";

#[test_case("", "", "/", None; "unit")]
#[test_case("", "input := {}", "/", None; "empty")]
#[test_case("", "output := { value: String }", "/", None; "response only")]
#[test_case("", "input := { @httpPayload contents: Blob }", "/", Some("`contents` member is sent as the payload"); "explicit payload")]
#[test_case("", r#"input := { z: String, @httpQuery("x") x: String, a: String }"#, "/", Some("request: `a`, `z`."); "sorted document excludes query")]
#[test_case("", "input := { @required @httpLabel name: String }", "/{name}", None; "label")]
#[test_case(TAGS, "input := { @httpQueryParams tags: Tags }", "/", None; "query map")]
#[test_case(TAGS, r#"input := { @httpPrefixHeaders("X-") tags: Tags }"#, "/", None; "prefix headers")]
#[test_case(PARAMS, "input: Params", "/", None; "inherited header and applied query")]
#[test_case(BODY, "input: Body", "/", Some("request: `data`."); "inherited document")]
fn bindings(definitions: &str, io: &str, uri: &str, expected: Option<&str>) {
    check(
        &format!(
            r#"$version: "2"
namespace example
{definitions}
@readonly @http(method: "GET", uri: "{uri}")
operation Read {{ {io} }}
"#
        ),
        expected,
    );
}

#[test_case("structure Request { @httpQuery(example#Missing) q: String }"; "direct query")]
#[test_case("structure Request { q: String }\napply Request$q @httpQuery(example#Missing)"; "applied query")]
#[test_case("@mixin structure Params { @httpQuery(example#Missing) q: String }\nstructure Request with [Params] {}"; "inherited query")]
fn unresolved_query_preserves_binding(request: &str) {
    check_only_missing_reference(&format!(
        r#"{request}
@readonly @http(method: "GET", uri: "/")
operation Read {{ input: Request }}
"#
    ));
}

#[test_case("@readonly(Missing)", "data: Integer"; "operation annotation")]
#[test_case("@readonly", "@required(Missing) data: Integer"; "input annotation")]
#[test_case("@readonly", "data: Integer = Missing"; "integer default")]
fn invalid_value_blocks_redirect_and_payload(annotation: &str, member: &str) {
    check_only_missing_reference(&format!(
        r#"{annotation} @http(method: "GET", uri: "/", code: 302)
operation Read {{ input := {{ {member}
}} }}
"#
    ));
}

fn check_only_missing_reference(body: &str) {
    let document = parse_document(&format!("$version: \"2\"\nnamespace example\n{body}")).unwrap();
    let report = assemble_with_diagnostics(&[("model", &document)]);
    assert!(report.model.is_none());
    let [missing] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        missing.kind,
        DiagnosticKind::UnknownTraitValueTarget("example#Missing".into())
    );
}

#[test_case("HttpMethodSemantics.UnexpectedPayload", true; "exact")]
#[test_case("HttpMethodSemantics", true; "parent")]
#[test_case("HttpMethod", false; "partial parent")]
#[test_case("HttpMethodSemantics.", false; "trailing dot")]
#[test_case("HttpMethodSemantics.Unexpected", false; "partial child")]
#[test_case("HttpMethodSemantics.UnexpectedPayload.More", false; "descendant")]
#[test_case("HttpMethodSemantics.MissingReadonlyTrait", false; "sibling")]
#[test_case("HttpResponseCodeSemantics", false; "response only")]
fn suppression(id: &str, suppressed: bool) {
    check(
        &format!(
            r#"$version: "2"
namespace example
@suppress(["{id}"])
@readonly @http(method: "GET", uri: "/")
operation Read {{ input := {{ data: String }} }}
"#
        ),
        (!suppressed).then_some("`data`"),
    );
}

#[test_case("HttpMethodSemantics", "example", true; "namespace and parent")]
#[test_case("HttpMethodSemantics.UnexpectedPayload", "*", true; "wildcard and exact")]
#[test_case("HttpMethodSemantics", "example.other", false; "different namespace")]
#[test_case("HttpMethodSemantics.", "*", false; "dot boundary")]
fn metadata(id: &str, namespace: &str, suppressed: bool) {
    check(
        &format!(
            r#"$version: "2"
metadata suppressions = [{{id:"{id}", namespace:"{namespace}"}}]
metadata severityOverrides = [{{id:"HttpMethodSemantics.UnexpectedPayload", namespace:"*", severity:"WARNING"}}]
namespace example
@readonly @http(method: "GET", uri: "/")
operation Read {{ input := {{ data: String }} }}
"#
        ),
        (!suppressed).then_some("`data`"),
    );
}

#[test]
fn suppression_stays_on_the_operation() {
    check(
        r#"$version: "2"
namespace example
@suppress(["HttpMethodSemantics"])
structure Request { data: String }
@suppress(["HttpMethodSemantics.UnexpectedPayload"])
@readonly @http(method: "GET", uri: "/other")
operation Other { input: Request }
operation Read { input: Request }
apply Read @http(method: "GET", uri: "/")
"#,
        Some("`data`"),
    );
}

#[test]
fn private_prelude_input_keeps_document_members() {
    let document = parse_document(
        r#"$version: "2"
namespace example
@readonly @http(method: "GET", uri: "/")
operation Read { input: smithy.api#TraitDiffRule }
"#,
    )
    .unwrap();
    let report = assemble_with_diagnostics(&[("model", &document)]);
    assert!(report.model.is_none());
    let [access, payload] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        access.kind,
        DiagnosticKind::UnknownTarget("smithy.api#TraitDiffRule".into())
    );
    assert!(matches!(
        &payload.kind,
        DiagnosticKind::UnexpectedHttpPayload(event)
            if event.target == "example#Read"
                && event.message.contains("request: `change`, `message`, `path`, `severity`.")
    ));
}

#[test]
fn request_suppression_preserves_response_danger() {
    let document = parse_document(
        r#"$version: "2"
namespace example
@suppress(["HttpMethodSemantics"])
@readonly @http(method: "GET", uri: "/", code: 302)
operation Read { input := { data: String } }
"#,
    )
    .unwrap();
    let report = assemble_with_diagnostics(&[("model", &document)]);
    assert!(report.model.is_none());
    assert_eq!(report.diagnostics.len(), 1);
    assert!(matches!(
        report.diagnostics[0].kind,
        DiagnosticKind::HttpResponseCodeSemantics(_)
    ));
}

#[test_case("smithy.api", true; "exact prelude namespace")]
#[test_case("smithy.api.something", false; "nested namespace")]
fn http_event_namespace(namespace: &str, filtered: bool) {
    let document = parse_document(&format!(
        r#"$version: "2"
namespace {namespace}
@readonly @http(method: "GET", uri: "/", code: 302)
operation Read {{ input := {{ data: String }} }}
"#
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("model", &document)]);
    assert_eq!(report.model.is_some(), filtered, "{report:?}");
    if filtered {
        assert!(report.diagnostics.is_empty(), "{report:?}");
    } else {
        let [response, request] = report.diagnostics.as_slice() else {
            panic!("{report:?}");
        };
        assert!(matches!(
            response.kind,
            DiagnosticKind::HttpResponseCodeSemantics(_)
        ));
        assert!(matches!(
            request.kind,
            DiagnosticKind::UnexpectedHttpPayload(_)
        ));
    }
}

#[test]
fn empty_union_preserves_both_http_findings() {
    let document = parse_document(
        r#"$version: "2"
namespace example
@readonly @http(method: "GET", uri: "/", code: 302)
operation Read { input := { data: String } }
union Bad {}
"#,
    )
    .unwrap();
    let report = assemble_with_diagnostics(&[("model", &document)]);
    let [union, response, request] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(matches!(union.kind, DiagnosticKind::EmptyUnion(_)));
    assert!(matches!(
        response.kind,
        DiagnosticKind::HttpResponseCodeSemantics(_)
    ));
    assert!(matches!(
        request.kind,
        DiagnosticKind::UnexpectedHttpPayload(_)
    ));
}

#[test]
fn reconciled_graph_error_precedes_payload() {
    let api = parse_document(
        r#"$version: "2"
namespace example
string V
@http(method: "GET", uri: "/") operation Read { input := { data: String } }
resource R { read: Read }
"#,
    )
    .unwrap();
    let repeat = parse_document("namespace example\nstring V").unwrap();
    let files = [("api", &api), ("repeat", &repeat)];
    let report = assemble_with_diagnostics(&files);
    let [graph, payload] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(matches!(
        graph.kind,
        DiagnosticKind::InvalidRelationship {
            property: "read",
            ..
        }
    ));
    assert!(matches!(
        payload.kind,
        DiagnosticKind::UnexpectedHttpPayload(_)
    ));
    let first = rusty_smithy_interpreter::assemble(&files).unwrap_err();
    assert_eq!(first.message, graph.kind.to_string());
}
