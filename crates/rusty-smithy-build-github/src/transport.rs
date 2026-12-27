use std::fmt;
use std::io::Read;
use std::time::Duration;

use ureq::http::Request;
use ureq::http::header::{ACCEPT, AUTHORIZATION, HeaderValue, LOCATION};
use url::Url;

const DOWNLOAD: &str = "application/octet-stream";
const MAX_REDIRECTS: u8 = 2;
const MAX_RETRIES: u8 = 2;

/// One HTTP exchange. Implementations must leave redirects to the resolver.
pub trait Transport {
    /// Send a GET with the requested media type. Return HTTP errors as responses.
    ///
    /// # Errors
    /// Return a sanitized error if no response is available.
    fn get(&self, url: &str, accept: &str) -> Result<Response, String>;
}

/// Streaming response to a single GET.
pub struct Response {
    /// HTTP status code.
    pub status: u16,
    /// Redirect target. May contain a signed download URL.
    pub location: Option<String>,
    /// Untrusted bytes. Enforce the byte limit while reading.
    pub body: Box<dyn Read>,
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// HTTPS transport for the GitHub API and release assets.
///
/// Keep `ureq` and `ureq_proto` wire tracing disabled: TRACE exposes credentials
/// and signed download URLs.
pub struct GitHub {
    agent: ureq::Agent,
    token: Option<String>,
}

impl fmt::Debug for GitHub {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GitHub").finish_non_exhaustive()
    }
}

#[derive(PartialEq, Eq)]
enum Destination {
    Api,
    Asset,
}

fn destination(url: &str, accept: &str) -> Option<Destination> {
    let parsed = Url::parse(url).ok()?;
    // Reject ambiguous spellings before passing the URL to a second parser.
    if parsed.as_str() != url
        || parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    match (parsed.host_str()?, accept) {
        ("api.github.com", _) => Some(Destination::Api),
        ("release-assets.githubusercontent.com" | "objects.githubusercontent.com", DOWNLOAD) => {
            Some(Destination::Asset)
        }
        _ => None,
    }
}

impl GitHub {
    /// Use the optional bearer token only for requests to `api.github.com`.
    #[must_use]
    pub fn new(token: Option<String>) -> Self {
        let agent = ureq::Agent::config_builder()
            .https_only(true)
            .max_redirects(0)
            .proxy(None)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(60)))
            .user_agent(concat!("rusty-smithy/", env!("CARGO_PKG_VERSION")))
            .build()
            .into();
        Self { agent, token }
    }

    fn request(&self, url: &str, accept: &str) -> Result<Request<()>, String> {
        let target = destination(url, accept).ok_or("untrusted GitHub URL")?;
        let mut request = Request::get(url).header(ACCEPT, accept);
        if let (Destination::Api, Some(token)) = (target, &self.token) {
            let mut value = HeaderValue::from_str(&format!("Bearer {token}"))
                .map_err(|_| "invalid GitHub token")?;
            value.set_sensitive(true);
            request = request.header(AUTHORIZATION, value);
        }
        request
            .body(())
            .map_err(|_| "invalid GitHub request".into())
    }
}

impl Transport for GitHub {
    fn get(&self, url: &str, accept: &str) -> Result<Response, String> {
        let response = self
            .agent
            .run(self.request(url, accept)?)
            .map_err(|_| "GitHub request failed")?;
        Ok(Response {
            status: response.status().as_u16(),
            location: response
                .headers()
                .get(LOCATION)
                .and_then(|value| value.to_str().ok())
                .map(str::to_owned),
            body: Box::new(response.into_body().into_reader()),
        })
    }
}

pub(crate) fn fetch(
    transport: &impl Transport,
    url: &str,
    accept: &str,
    limit: u64,
) -> Result<Vec<u8>, String> {
    if destination(url, accept) != Some(Destination::Api) {
        return Err("untrusted GitHub API URL".into());
    }
    let mut current = url.to_owned();
    let mut redirects = 0;
    let mut retries = 0;
    loop {
        let failure = match transport.get(&current, accept) {
            Ok(Response {
                status: 200, body, ..
            }) => {
                let mut bytes = Vec::new();
                match body.take(limit.saturating_add(1)).read_to_end(&mut bytes) {
                    Ok(_) if bytes.len() as u64 > limit => {
                        return Err("GitHub response exceeds size limit".into());
                    }
                    Ok(_) => return Ok(bytes),
                    Err(_) => "failed to read GitHub response".to_owned(),
                }
            }
            Ok(Response {
                status: 301 | 302 | 303 | 307 | 308,
                location,
                ..
            }) => {
                if redirects == MAX_REDIRECTS {
                    return Err("too many GitHub redirects".into());
                }
                current = location
                    .filter(|next| destination(next, accept) == Some(Destination::Asset))
                    .ok_or("untrusted GitHub redirect")?;
                redirects += 1;
                continue;
            }
            Ok(response) => {
                let message = format!("GitHub returned HTTP {}", response.status);
                if !matches!(response.status, 408 | 429 | 500 | 502 | 503 | 504) {
                    return Err(message);
                }
                message
            }
            Err(_) => "GitHub request failed".to_owned(),
        };
        if retries == MAX_RETRIES {
            return Err(failure);
        }
        retries += 1;
        std::thread::sleep(Duration::from_millis(100 * u64::from(retries)));
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::VecDeque;
    use std::io;

    use test_case::test_case;

    use super::*;

    const API: &str = "https://api.github.com/repos/owner/project/releases/assets/1";
    const CDN: &str = "https://release-assets.githubusercontent.com/file?sig=secret%2Bkey";
    const OBJECTS: &str = "https://objects.githubusercontent.com/file?sig=secret";
    const JSON: &str = "application/vnd.github+json";

    type Exchange = (&'static str, Result<Response, String>);

    struct Script(RefCell<VecDeque<Exchange>>);

    fn script(replies: impl IntoIterator<Item = Exchange>) -> Script {
        Script(RefCell::new(replies.into_iter().collect()))
    }

    impl Transport for Script {
        fn get(&self, url: &str, _: &str) -> Result<Response, String> {
            let (expected, reply) = self.0.borrow_mut().pop_front().expect("unexpected request");
            assert_eq!(url, expected);
            reply
        }
    }

    fn response(status: u16, location: Option<&str>) -> Response {
        Response {
            status,
            location: location.map(str::to_owned),
            body: Box::new(&b"data"[..]),
        }
    }

    #[test]
    fn production_disables_implicit_routing() {
        let github = GitHub::new(None);
        let config = github.agent.config();
        assert!(config.https_only());
        assert!(config.proxy().is_none());
        assert_eq!(config.max_redirects(), 0);
        assert!(!config.http_status_as_error());
        assert!(config.timeouts().global.is_some());
        let request = github.request(API, JSON).unwrap();
        assert!(!request.headers().contains_key(AUTHORIZATION));
    }

    #[test]
    fn token_is_sensitive_and_debug_omits_secrets() {
        let github = GitHub::new(Some("secret".into()));
        let request = github.request(API, DOWNLOAD).unwrap();
        let auth = &request.headers()[AUTHORIZATION];
        assert_eq!(auth, "Bearer secret");
        assert!(auth.is_sensitive());
        assert!(!format!("{github:?}").contains("secret"));
        assert!(!format!("{:?}", response(302, Some(CDN))).contains("secret"));
    }

    #[test_case(CDN, 302; "release assets")]
    #[test_case(OBJECTS, 307; "objects")]
    fn follows_signed_download_without_credentials(url: &'static str, status: u16) {
        let github = GitHub::new(Some("secret".into()));
        let request = github.request(url, DOWNLOAD).unwrap();
        assert_eq!(request.uri(), url);
        assert_eq!(request.headers()[ACCEPT], DOWNLOAD);
        assert!(!request.headers().contains_key(AUTHORIZATION));
        let script = script([
            (API, Ok(response(status, Some(url)))),
            (url, Ok(response(200, None))),
        ]);
        assert_eq!(fetch(&script, API, DOWNLOAD, 4).unwrap(), b"data");
    }

    #[test_case("http://api.github.com/x"; "plaintext")]
    #[test_case("https://api.github.com.example.org/x"; "suffix")]
    #[test_case("https://api.github.com@evil.example/x"; "host in username")]
    #[test_case("https://secret@api.github.com/x"; "userinfo")]
    #[test_case("https://api.github.com:8443/x"; "nonstandard port")]
    #[test_case("https://api.github.com/x#secret"; "fragment")]
    #[test_case("https://evil.example\\@api.github.com/x"; "backslash")]
    #[test_case("https://%61pi.github.com/x"; "encoded authority")]
    fn refuses_untrusted_urls_before_io(url: &str) {
        assert_eq!(
            GitHub::new(Some("secret".into()))
                .request(url, DOWNLOAD)
                .unwrap_err(),
            "untrusted GitHub URL"
        );
        assert_eq!(
            fetch(&script([]), url, DOWNLOAD, 4).unwrap_err(),
            "untrusted GitHub API URL"
        );
    }

    #[test]
    fn rejects_direct_download_from_cdn() {
        assert_eq!(
            fetch(&script([]), CDN, DOWNLOAD, 4).unwrap_err(),
            "untrusted GitHub API URL"
        );
    }

    #[test_case(JSON, Some(CDN); "JSON")]
    #[test_case("application/vnd.github.raw+json", Some(CDN); "raw blob")]
    #[test_case(DOWNLOAD, None; "missing location")]
    #[test_case(DOWNLOAD, Some(API); "return to API")]
    #[test_case(DOWNLOAD, Some("/relative"); "relative")]
    #[test_case(DOWNLOAD, Some("http://objects.githubusercontent.com/x"); "insecure")]
    #[test_case(DOWNLOAD, Some("https://raw.githubusercontent.com/x"); "unrelated CDN")]
    #[test_case(DOWNLOAD, Some("https://objects.githubusercontent.com.evil.example/x?sig=secret"); "spoofed CDN")]
    #[test_case(DOWNLOAD, Some("https://secret@release-assets.githubusercontent.com/x"); "embedded credentials")]
    fn rejects_unsafe_redirects(accept: &str, location: Option<&str>) {
        let script = script([(API, Ok(response(302, location)))]);
        assert_eq!(
            fetch(&script, API, accept, 4).unwrap_err(),
            "untrusted GitHub redirect"
        );
    }

    #[test]
    fn bounds_redirect_chains() {
        let script = script([
            (API, Ok(response(302, Some(CDN)))),
            (CDN, Ok(response(307, Some(OBJECTS)))),
            (OBJECTS, Ok(response(308, Some(CDN)))),
        ]);
        assert_eq!(
            fetch(&script, API, DOWNLOAD, 4).unwrap_err(),
            "too many GitHub redirects"
        );
    }

    #[test_case(408; "timeout")]
    #[test_case(429; "rate limit")]
    #[test_case(503; "unavailable")]
    fn retries_transient_status(status: u16) {
        let script = script([
            (API, Ok(response(status, None))),
            (API, Ok(response(200, None))),
        ]);
        assert_eq!(fetch(&script, API, JSON, 4).unwrap(), b"data");
    }

    #[test_case(403; "forbidden")]
    #[test_case(404; "not found")]
    #[test_case(206; "partial")]
    fn rejects_permanent_status_without_retry(status: u16) {
        let script = script([(API, Ok(response(status, None)))]);
        assert_eq!(
            fetch(&script, API, JSON, 4).unwrap_err(),
            format!("GitHub returned HTTP {status}")
        );
    }

    #[test]
    fn shares_retry_budget_across_redirects_and_discards_transport_errors() {
        let script = script([
            (API, Ok(response(502, None))),
            (API, Ok(response(302, Some(CDN)))),
            (CDN, Err(CDN.into())),
            (CDN, Err(CDN.into())),
        ]);
        assert_eq!(
            fetch(&script, API, DOWNLOAD, 4).unwrap_err(),
            "GitHub request failed"
        );
        assert!(script.0.borrow().is_empty());
    }

    struct Broken;

    impl Read for Broken {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            Err(io::Error::other(CDN))
        }
    }

    #[test]
    fn stops_after_first_excess_byte() {
        let mut reply = response(200, None);
        reply.body = Box::new(io::repeat(0).take(5).chain(Broken));
        let script = script([(API, Ok(reply))]);
        assert_eq!(
            fetch(&script, API, DOWNLOAD, 4).unwrap_err(),
            "GitHub response exceeds size limit"
        );
    }

    #[test]
    fn discards_partial_reads_and_their_errors() {
        let replies = (0..3).map(|_| {
            let mut reply = response(200, None);
            reply.body = Box::new(reply.body.chain(Broken));
            (API, Ok(reply))
        });
        assert_eq!(
            fetch(&script(replies), API, DOWNLOAD, 4).unwrap_err(),
            "failed to read GitHub response"
        );
    }
}
