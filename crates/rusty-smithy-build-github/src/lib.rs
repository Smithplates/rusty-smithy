#![doc = include_str!("../README.md")]

pub mod catalog;
mod client;
mod documentation;
mod json;
mod manifest;
mod records;
mod release;
mod release_set;
mod tagged;
mod transport;

pub use documentation::{Docs, DocsFile, PluginDocs};
pub use manifest::{Asset, Dependency, Manifest, Plugin};
pub use records::{
    AssetEvidence, Metadata, ReleasePin, ReviewedPackage, ReviewedRelease, Status, parse_package,
};
pub use release::{ReleaseRequest, ReleaseTrust, VerifiedRelease, resolve};
pub use release_set::validate_release_set;
pub use transport::{GitHub, Response, Transport};
pub use ureq::http::HeaderMap;

use manifest::is_hex;

/// Reserved name and download key for the original publisher manifest.
pub const METADATA: &str = "rusty-smithy.json";
/// Maximum size of a publisher manifest in bytes.
pub const MAX_METADATA: u64 = 256 * 1024;
const MAX_JSON: u64 = 8 * 1024 * 1024;

fn api(transport: &dyn Transport, url: &str, accept: &str) -> Result<serde_json::Value, String> {
    api_with_headers(transport, url, accept).map(|(value, _)| value)
}

fn api_with_headers(
    transport: &dyn Transport,
    url: &str,
    accept: &str,
) -> Result<(serde_json::Value, HeaderMap), String> {
    let (bytes, headers) = transport::fetch_with_headers(transport, url, accept, MAX_JSON)?;
    let value = json::parse(&bytes).map_err(|_| "invalid GitHub JSON")?;
    Ok((value, headers))
}

fn repository_identity(transport: &dyn Transport, name: &str) -> Result<(String, u64), String> {
    let repo = client::Repository::new(transport, name)?.get_repository()?;
    let id = release::positive_id(&repo)?;
    let canonical = repo["full_name"]
        .as_str()
        .ok_or("missing canonical repository")?;
    if !canonical.eq_ignore_ascii_case(name) {
        return Err("GitHub repository identity changed".into());
    }
    Ok((canonical.to_owned(), id))
}

#[cfg(test)]
mod tests;
