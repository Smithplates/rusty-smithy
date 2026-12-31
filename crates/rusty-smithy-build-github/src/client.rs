//! Adapt generated GitHub requests to the resolver's bounded GET transport.

#[expect(
    unreachable_pub,
    dead_code,
    reason = "The generated module is private and the transport uses the full URL"
)]
#[expect(
    unused_results,
    clippy::enum_variant_names,
    reason = "Smithplates discards the validated IPv6 address and prefixes errors with Invalid"
)]
mod bindings;

use bindings::{
    BindingError, GetBlobInput, GetObjectInput, GetReferenceInput, GetRepositoryInput, Payload,
    Request,
};
pub(super) use bindings::{get_commit, get_tag, get_tree};
use serde_json::Value;

use crate::{Transport, api, transport};

const API: &str = "https://api.github.com";

impl Request {
    fn accept(&self, expected: Payload) -> Result<&str, String> {
        if self.method != "GET" || self.status != 200 || self.payload != expected {
            return Err("unsupported GitHub request or response binding".into());
        }
        match self.headers.as_slice() {
            [("Accept", value)] if !value.trim().is_empty() => Ok(value),
            _ => Err("expected a single GitHub Accept header".into()),
        }
    }
}

pub(super) struct Repository<'a> {
    transport: &'a dyn Transport,
    owner: &'a str,
    repo: &'a str,
}

impl<'a> Repository<'a> {
    pub(super) fn new(transport: &'a dyn Transport, repository: &'a str) -> Result<Self, String> {
        let (owner, repo) = repository
            .split_once('/')
            .ok_or("invalid GitHub repository")?;
        Ok(Self {
            transport,
            owner,
            repo,
        })
    }

    fn document(&self, binding: Result<Request, BindingError>) -> Result<Value, String> {
        let request = binding.map_err(|_| "invalid GitHub request")?;
        api(
            self.transport,
            &request.url,
            request.accept(Payload::Document)?,
        )
    }

    pub(super) fn get_repository(&self) -> Result<Value, String> {
        let input = GetRepositoryInput {
            owner: self.owner.into(),
            repo: self.repo.into(),
            accept: None,
        };
        self.document(bindings::get_repository(API, &input))
    }

    pub(super) fn get_reference(&self, reference: &str) -> Result<Value, String> {
        let input = GetReferenceInput {
            owner: self.owner.into(),
            repo: self.repo.into(),
            reference: reference.into(),
            accept: None,
        };
        self.document(bindings::get_reference(API, &input))
    }

    pub(super) fn get_object(
        &self,
        bind: fn(&str, &GetObjectInput) -> Result<Request, BindingError>,
        sha: &str,
    ) -> Result<Value, String> {
        let input = GetObjectInput {
            owner: self.owner.into(),
            repo: self.repo.into(),
            sha: sha.into(),
            accept: None,
        };
        self.document(bind(API, &input))
    }

    pub(super) fn get_blob(&self, sha: &str, limit: u64) -> Result<Vec<u8>, String> {
        let input = GetBlobInput {
            owner: self.owner.into(),
            repo: self.repo.into(),
            sha: sha.into(),
            accept: None,
        };
        let request = bindings::get_blob(API, &input).map_err(|_| "invalid GitHub request")?;
        transport::fetch(
            self.transport,
            &request.url,
            request.accept(Payload::Blob)?,
            limit,
        )
    }
}

#[cfg(test)]
mod tests {
    use test_case::test_case;

    use super::*;

    #[test_case(|r| r.method = "POST"; "wrong method")]
    #[test_case(|r| r.status = 201; "wrong status")]
    #[test_case(|r| r.payload = Payload::Blob; "wrong payload")]
    #[test_case(|r| r.headers.clear(); "missing accept")]
    #[test_case(|r| r.headers[0].1.clear(); "empty accept")]
    #[test_case(|r| r.headers[0].1 = " ".into(); "blank accept")]
    #[test_case(|r| r.headers[0].0 = "Authorization"; "other header")]
    #[test_case(|r| r.headers.push(("Accept", "text/plain".into())); "additional header")]
    fn rejects_unsupported_requests(change: fn(&mut Request)) {
        let input = GetRepositoryInput {
            owner: "team".into(),
            repo: "sdk".into(),
            accept: None,
        };
        let mut request = bindings::get_repository(API, &input).unwrap();
        change(&mut request);
        assert!(request.accept(Payload::Document).is_err());
    }
}
