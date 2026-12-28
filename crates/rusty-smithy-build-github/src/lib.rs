#![doc = include_str!("../README.md")]

mod json;
mod manifest;
mod records;
mod release;
mod release_set;
mod tagged;
mod transport;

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
const MAX_METADATA: u64 = 256 * 1024;
const MAX_JSON: u64 = 8 * 1024 * 1024;

fn api(transport: &impl Transport, url: &str) -> Result<serde_json::Value, String> {
    api_with_headers(transport, url).map(|(value, _)| value)
}

fn api_with_headers(
    transport: &impl Transport,
    url: &str,
) -> Result<(serde_json::Value, HeaderMap), String> {
    let (bytes, headers) =
        transport::fetch_with_headers(transport, url, "application/vnd.github+json", MAX_JSON)?;
    let value = json::parse(&bytes).map_err(|_| "invalid GitHub JSON")?;
    Ok((value, headers))
}

#[cfg(test)]
mod tests;
