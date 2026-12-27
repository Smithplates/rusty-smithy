#![doc = include_str!("../README.md")]

mod json;
mod manifest;
mod records;
mod release;
mod tagged;
mod transport;

pub use manifest::{Asset, Dependency, Manifest, Plugin};
pub use records::{
    AssetEvidence, Metadata, ReleasePin, ReviewedPackage, ReviewedRelease, Status, parse_package,
};
pub use release::{ReleaseRequest, ReleaseTrust, VerifiedRelease, resolve};
pub use transport::{GitHub, Response, Transport};

use manifest::is_hex;

/// Reserved name and download key for the original publisher manifest.
pub const METADATA: &str = "rusty-smithy.json";
const MAX_METADATA: u64 = 256 * 1024;
const MAX_JSON: u64 = 8 * 1024 * 1024;

fn api(transport: &impl Transport, url: &str) -> Result<serde_json::Value, String> {
    let bytes = transport::fetch(transport, url, "application/vnd.github+json", MAX_JSON)?;
    json::parse(&bytes).map_err(|_| "invalid GitHub JSON".into())
}

#[cfg(test)]
mod tests;
