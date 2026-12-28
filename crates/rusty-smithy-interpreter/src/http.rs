use std::{collections::HashSet, fmt};

use rusty_smithy_ast::is_valid_identifier;

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue as Value, Model, ResolvedShape,
    Severity, Traits, ValidationSources, operation::ERROR, prelude,
};

pub(super) const HTTP: &str = "smithy.api#http";
const HTTP_ERROR: &str = "smithy.api#httpError";
const HTTP_PAYLOAD: &str = "smithy.api#httpPayload";
const HTTP_LABEL: &str = "smithy.api#httpLabel";
const HTTP_QUERY: &str = "smithy.api#httpQuery";
const HTTP_QUERY_PARAMS: &str = "smithy.api#httpQueryParams";
const SUPPRESS: &str = "smithy.api#suppress";
const NON_BODY_BINDINGS: [&str; 4] = [
    "smithy.api#httpHeader",
    "smithy.api#httpPrefixHeaders",
    "smithy.api#httpResponseCode",
    "smithy.api#trailer",
];

pub(super) fn is_http_validation_trait(id: &str) -> bool {
    matches!(
        id,
        HTTP | HTTP_ERROR
            | ERROR
            | HTTP_PAYLOAD
            | HTTP_LABEL
            | HTTP_QUERY
            | HTTP_QUERY_PARAMS
            | SUPPRESS
    ) || NON_BODY_BINDINGS.contains(&id)
}

// Only the checks made by Java 1.75.1's UriPattern.parse during trait construction.
pub(super) fn uri_pattern_error(uri: &str) -> Option<&'static str> {
    if uri.ends_with('?') {
        return Some("URI pattern must not end with '?'");
    }
    if !uri.starts_with('/') {
        return Some("URI pattern must start with '/'");
    }
    if uri.contains('#') {
        return Some("URI pattern must not contain a fragment");
    }
    let (path, query) = uri.split_once('?').unwrap_or((uri, ""));
    let mut labels = HashSet::new();
    // Java's split drops trailing empty segments.
    for segment in path.trim_end_matches('/').split('/').skip(1) {
        if let Some(label) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
            let name = label.strip_suffix('+').unwrap_or(label);
            if !is_valid_identifier(name) || !labels.insert(name.to_ascii_lowercase()) {
                return Some("invalid or repeated URI label");
            }
        } else if segment.is_empty() || segment.contains(['{', '}']) {
            return Some("empty or malformed URI segment");
        }
    }
    if query.contains(['{', '}']) {
        return Some("URI labels must not appear in the query string");
    }
    let mut keys = HashSet::new();
    for pair in query.trim_end_matches('&').split_terminator('&') {
        if !keys.insert(pair.split_once('=').map_or(pair, |(key, _)| key)) {
            return Some("repeated literal query parameter");
        }
    }
    None
}

/// A request payload on an HTTP method that disallows it.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct UnexpectedPayloadEvent {
    /// Absolute operation ID.
    pub target: String,
    /// Smithy validation message.
    pub message: String,
}

impl UnexpectedPayloadEvent {
    /// Smithy validator ID used in suppressions and build reports.
    pub const ID: &str = "HttpMethodSemantics.UnexpectedPayload";
}

/// A response-code finding on an effective operation or error structure.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct HttpResponseCodeEvent {
    /// Absolute shape ID.
    pub target: String,
    /// Effective severity after applying model overrides.
    pub severity: Severity,
    /// Smithy validation message.
    pub message: String,
    trait_id: Option<&'static str>,
}

impl HttpResponseCodeEvent {
    /// Smithy validator ID used in suppressions and build reports.
    pub const ID: &str = "HttpResponseCodeSemantics";
}

impl fmt::Display for HttpResponseCodeEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write_event(f, Self::ID, &self.target, &self.message)
    }
}

pub(super) fn write_event(
    f: &mut fmt::Formatter<'_>,
    id: &str,
    target: &str,
    message: &str,
) -> fmt::Result {
    write!(f, "{id} on {target}: {message}")
}

impl Model {
    fn http_event_targets(&self) -> impl Iterator<Item = (&String, &Traits)> {
        self.traits
            .iter()
            .filter(|(target, _)| !target.starts_with("smithy.api#"))
    }

    /// Check effective HTTP bindings after trait validation and [`Self::validate_event_rules`].
    /// Suppressed events and findings in the exact `smithy.api` namespace are omitted.
    pub fn http_response_code_events(&self) -> impl Iterator<Item = HttpResponseCodeEvent> {
        self.http_event_targets().filter_map(|(target, traits)| {
            let (trait_id, message) = if let Some(Value::Object(http)) = traits.get(HTTP) {
                // An omitted code defaults to 200.
                let code = status_code(http.get("code")?)?;
                let ResolvedShape::Operation(op) = self.shapes.get(target)? else {
                    return None;
                };
                self.operation_response(code, &op.output)?
            } else {
                let code = status_code(traits.get(HTTP_ERROR)?)?;
                let ResolvedShape::Structure(_) = self.shapes.get(target)? else {
                    return None;
                };
                (Some(HTTP_ERROR), error_message(traits, code)?)
            };
            if self.is_http_suppressed(target, traits, HttpResponseCodeEvent::ID) {
                return None;
            }
            let severity = if trait_id.is_some()
                || self.http_rules("severityOverrides", target, HttpResponseCodeEvent::ID).any(
                    |rule| matches!(rule.get("severity"), Some(Value::String(s)) if s == "DANGER"),
                ) {
                Severity::Danger
            } else {
                Severity::Warning
            };
            Some(HttpResponseCodeEvent {
                target: target.clone(),
                severity,
                message,
                trait_id,
            })
        })
    }

    fn operation_response(
        &self,
        code: i32,
        output: &str,
    ) -> Option<(Option<&'static str>, String)> {
        match code {
            204 | 205 if self.has_response_body(output) => Some((
                None,
                format!(
                    "The HTTP {code} status code does not allow a response body. To use this status code, \
                 all output members need to be bound to @httpHeader, @httpPrefixHeaders, @httpResponseCode, etc."
                ),
            )),
            200..=299 => None,
            _ => Some((
                Some(HTTP),
                format!("Expected an `http` code in the 2xx range, but found {code}"),
            )),
        }
    }

    /// Return unsuppressed `DANGER` findings for effective request bindings.
    /// Findings in the exact `smithy.api` namespace are omitted.
    /// Run after trait validation and [`Self::validate_event_rules`].
    pub fn unexpected_payload_events(&self) -> impl Iterator<Item = UnexpectedPayloadEvent> {
        self.http_event_targets().filter_map(|(target, traits)| {
            let Value::Object(http) = traits.get(HTTP)? else {
                return None;
            };
            let Value::String(method) = http.get("method")? else {
                return None;
            };
            let method = ["GET", "HEAD", "TRACE", "DELETE"]
                .into_iter()
                .find(|expected| method.eq_ignore_ascii_case(expected))?;
            let ResolvedShape::Operation(op) = self.shapes.get(target)? else {
                return None;
            };
            let message = self.request_payload_message(method, &op.input)?;
            if self.is_http_suppressed(target, traits, UnexpectedPayloadEvent::ID) {
                return None;
            }
            Some(UnexpectedPayloadEvent {
                target: target.clone(),
                message,
            })
        })
    }

    fn request_payload_message(&self, method: &str, input: &str) -> Option<String> {
        let Some(shape @ ResolvedShape::Structure(_)) = self.shapes.get(input) else {
            // Private prelude inputs still participate in HTTP validation.
            // The pinned prelude has no HTTP bindings on its data members.
            let shape = prelude::member_target_from(input, "smithy.api")
                .filter(|shape| shape.kind == "structure")?;
            return document_payload_message(
                method,
                shape.members.iter().map(|m| m.name).collect(),
            );
        };
        let mut document = Vec::new();
        for (member, traits) in self.members_with_traits(input, shape) {
            let name = member.name.as_str();
            if let Some(traits) = traits {
                if [
                    "smithy.api#httpHeader",
                    "smithy.api#httpPrefixHeaders",
                    HTTP_QUERY,
                    HTTP_QUERY_PARAMS,
                ]
                .iter()
                .any(|id| traits.contains_key(*id))
                {
                    continue;
                }
                // With an explicit payload, unbound members are not document bindings.
                if traits.contains_key(HTTP_PAYLOAD) {
                    return Some(format!(
                        "This operation uses the `{method}` method in the `http` trait, but the `{name}` member \
                         is sent as the payload of the request because it is marked with the `httpPayload` trait. \
                         Many HTTP clients do not support payloads with {method} requests. Consider binding this \
                         member to other parts of the HTTP request such as a query string parameter using the \
                         `httpQuery` trait, a header using the `httpHeader` trait, or a path segment using the \
                         `httpLabel` trait."
                    ));
                }
                if traits.contains_key(HTTP_LABEL) || traits.contains_key("smithy.api#trailer") {
                    continue;
                }
            }
            document.push(name);
        }
        document_payload_message(method, document)
    }

    fn is_http_suppressed(&self, target: &str, traits: &Traits, id: &'static str) -> bool {
        matches!(traits.get(SUPPRESS), Some(Value::Array(ids))
            if ids.iter().any(|rule| matches_id(rule, id)))
            || self.http_rules("suppressions", target, id).next().is_some()
    }

    fn http_rules<'a>(
        &'a self,
        key: &str,
        target: &'a str,
        id: &'static str,
    ) -> impl Iterator<Item = &'a Traits> {
        let rules = match self.metadata.get(key) {
            Some(Value::Array(rules)) => rules.as_slice(),
            _ => &[],
        };
        let namespace = target.split_once('#').map(|(ns, _)| ns);
        rules.iter().filter_map(move |rule| {
            let Value::Object(fields) = rule else {
                return None;
            };
            let Value::String(ns) = fields.get("namespace")? else {
                return None;
            };
            (matches_id(fields.get("id")?, id) && (ns == "*" || Some(ns.as_str()) == namespace))
                .then_some(fields)
        })
    }

    fn has_response_body(&self, output: &str) -> bool {
        let is_body =
            |traits: &Traits| !NON_BODY_BINDINGS.iter().any(|id| traits.contains_key(*id));
        match self.shapes.get(output) {
            Some(shape @ ResolvedShape::Structure(_)) => self
                .members_with_traits(output, shape)
                .any(|(_, traits)| traits.is_none_or(is_body)),
            Some(_) => false,
            // Privacy is checked separately. The prelude still defines the output members.
            None => prelude::member_target_from(output, "smithy.api").is_some_and(|shape| {
                shape.kind == "structure"
                    && shape.members.iter().any(|member| {
                        is_body(self.schema_traits(&format!("{output}${}", member.name)))
                    })
            }),
        }
    }

    pub(super) fn check_http_bindings<E>(
        &self,
        declarations: &Declarations<'_>,
        sources: &ValidationSources,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        let location = |target: &str, trait_id: Option<&str>| {
            trait_id
                .and_then(|id| sources.origins.get(target)?.get(id))
                .map_or_else(
                    || declarations[target].name_range(),
                    |site| site.location(None),
                )
        };
        for event in self.http_response_code_events() {
            emit(Diagnostic {
                primary: location(&event.target, event.trait_id),
                kind: DiagnosticKind::HttpResponseCodeSemantics(event),
                related: None,
            })?;
        }
        for event in self.unexpected_payload_events() {
            emit(Diagnostic {
                primary: location(&event.target, Some(HTTP)),
                kind: DiagnosticKind::UnexpectedHttpPayload(event),
                related: None,
            })?;
        }
        Ok(())
    }
}

fn document_payload_message(method: &str, mut document: Vec<&str>) -> Option<String> {
    if document.is_empty() {
        return None;
    }
    document.sort_unstable();
    Some(format!(
        "This operation uses the `{method}` method in the `http` trait, but the following members \
         are sent as part of the payload of the request: `{}`. These members are sent as part of the \
         payload because they are not explicitly configured to be sent in headers, in the query string, \
         or in a URI segment. Many HTTP clients do not support payloads with {method} requests. Consider \
         binding these members to other parts of the HTTP request such as query string parameters using \
         the `httpQuery` trait, headers using the `httpHeader` trait, or URI segments using the `httpLabel` trait.",
        document.join("`, `")
    ))
}

fn status_code(value: &Value) -> Option<i32> {
    let Value::Number(number) = value else {
        return None;
    };
    number.parse().ok()
}

fn error_message(traits: &Traits, code: i32) -> Option<String> {
    let Value::String(error) = traits.get(ERROR)? else {
        return None;
    };
    let range = match error.as_str() {
        "client" if !(400..500).contains(&code) => "4xx",
        "server" if !(500..600).contains(&code) => "5xx",
        _ => return None,
    };
    Some(format!(
        "Expected an `httpError` code in the {range} range for a `{error}` error, but found {code}"
    ))
}

fn matches_id(value: &Value, id: &str) -> bool {
    matches!(value, Value::String(rule)
        if id.strip_prefix(rule).is_some_and(|suffix| suffix.is_empty() || suffix.starts_with('.')))
}
