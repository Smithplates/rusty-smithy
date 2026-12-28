use std::{collections::HashSet, fmt};

use rusty_smithy_ast::is_valid_identifier;

use crate::{
    Declarations, Diagnostic, DiagnosticKind, Emit, MetadataValue as Value, Model, ResolvedShape,
    Severity, Traits, ValidationSources, operation::ERROR, prelude,
};

pub(super) const HTTP: &str = "smithy.api#http";
const HTTP_ERROR: &str = "smithy.api#httpError";
const SUPPRESS: &str = "smithy.api#suppress";
const NON_BODY_BINDINGS: [&str; 4] = [
    "smithy.api#httpHeader",
    "smithy.api#httpPrefixHeaders",
    "smithy.api#httpResponseCode",
    "smithy.api#trailer",
];

pub(super) fn is_response_trait(id: &str) -> bool {
    matches!(
        id,
        HTTP | HTTP_ERROR | ERROR | "smithy.api#httpPayload" | SUPPRESS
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
        write!(f, "{} on {}: {}", Self::ID, self.target, self.message)
    }
}

impl Model {
    /// Check effective HTTP bindings after trait validation and [`Self::validate_event_rules`].
    /// Suppressed events and findings in the exact `smithy.api` namespace are omitted.
    pub fn http_response_code_events(&self) -> impl Iterator<Item = HttpResponseCodeEvent> {
        self.traits.iter().filter_map(|(target, traits)| {
            if target.starts_with("smithy.api#") {
                return None;
            }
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
            if matches!(traits.get(SUPPRESS), Some(Value::Array(ids))
                if ids.iter().any(is_response_code_id))
                || self.response_rules("suppressions", target).next().is_some()
            {
                return None;
            }
            let severity = if trait_id.is_some()
                || self.response_rules("severityOverrides", target).any(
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

    fn response_rules<'a>(
        &'a self,
        key: &str,
        target: &'a str,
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
            (is_response_code_id(fields.get("id")?)
                && (ns == "*" || Some(ns.as_str()) == namespace))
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

    pub(super) fn check_http_response_codes<E>(
        &self,
        declarations: &Declarations<'_>,
        sources: &ValidationSources,
        emit: &mut Emit<'_, E>,
    ) -> Result<(), E> {
        for event in self.http_response_code_events() {
            let primary = event
                .trait_id
                .and_then(|id| sources.origins.get(&event.target)?.get(id))
                .map_or_else(
                    || declarations[&event.target].name_range(),
                    |site| site.location(None),
                );
            emit(Diagnostic {
                kind: DiagnosticKind::HttpResponseCodeSemantics(event),
                primary,
                related: None,
            })?;
        }
        Ok(())
    }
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

fn is_response_code_id(value: &Value) -> bool {
    matches!(value, Value::String(id) if id == HttpResponseCodeEvent::ID)
}
