use std::collections::BTreeMap;
use std::io::Cursor;

use serde_json::{Value, json};
use sha1::{Digest as _, Sha1};

use super::{HeaderMap, Response, Transport};

pub(super) const NAMES: &[u8] = include_bytes!("plugin_list_index.txt");
pub(super) const ROWS: &str = include_str!("search-index.json");
pub(super) const TOOLS: &str = include_str!("packages/example/tools.json");
pub(super) const CHECKS: &[u8] = include_bytes!("packages/other/checks.json");
pub(super) const FIRST: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
pub(super) const SECOND: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

pub(super) struct CatalogFiles<'a> {
    pub(super) names: &'a [u8],
    pub(super) rows: &'a [u8],
    pub(super) tools: &'a [u8],
    pub(super) checks: &'a [u8],
}

#[derive(Default)]
pub(super) struct CatalogResponses {
    pub(super) json: BTreeMap<String, Value>,
    pub(super) blobs: BTreeMap<String, Vec<u8>>,
}

impl CatalogResponses {
    pub(super) fn add_catalog(
        &mut self,
        repo: &str,
        id: u64,
        commit: &str,
        files: &CatalogFiles<'_>,
    ) {
        let root = format!("https://api.github.com/repos/{repo}");
        let mut file = |name: &str, bytes: &[u8]| {
            let mut hash = Sha1::new();
            hash.update(format!("blob {}\0", bytes.len()));
            hash.update(bytes);
            let sha = hex::encode(hash.finalize());
            drop(
                self.blobs
                    .insert(format!("{root}/git/blobs/{sha}"), bytes.to_vec()),
            );
            json!({"path":name,"mode":"100644","type":"blob","sha":sha,"size":bytes.len()})
        };
        let hash = |sha: &str| {
            if commit == FIRST {
                sha.repeat(40)
            } else {
                format!("2{}", sha.repeat(39))
            }
        };
        let directory = |name: &str, sha: &str| json!({"path":name,"mode":"040000","type":"tree","sha":hash(sha)});
        let tree = |sha: &str, entries: Value| {
            (
                format!("{root}/git/trees/{}", hash(sha)),
                json!({"sha":hash(sha),"truncated":false,"tree":entries}),
            )
        };
        let mut db = vec![
            file("plugin_list_index.txt", files.names),
            file("search-index.json", files.rows),
        ];
        if let Some(key) = std::str::from_utf8(files.names).unwrap().lines().next() {
            let (owner, name) = key.split_once('/').unwrap();
            db.push(directory("packages", "e"));
            self.json.extend([
                tree("e", json!([directory(owner, "f"), directory("other", "1")])),
                tree("f", json!([file(&format!("{name}.json"), files.tools)])),
                tree("1", json!([file("checks.json", files.checks)])),
            ]);
        }
        self.json.extend([
            (root.clone(), json!({"full_name":repo,"id":id})),
            (
                format!("{root}/git/ref/heads/main"),
                json!({"ref":"refs/heads/main","object":{"type":"commit","sha":commit}}),
            ),
            (
                format!("{root}/git/commits/{commit}"),
                json!({"sha":commit,"tree":{"sha":hash("c")}}),
            ),
            tree("c", json!([directory("plugin_db", "d")])),
            tree("d", Value::Array(db)),
        ]);
    }

    fn body(&self, url: &str, accept: &str) -> Vec<u8> {
        if let Some(value) = self.json.get(url) {
            assert_eq!(accept, "application/vnd.github+json");
            serde_json::to_vec(value).unwrap()
        } else if let Some(bytes) = self.blobs.get(url) {
            assert_eq!(accept, "application/vnd.github.raw+json");
            bytes.clone()
        } else {
            panic!("unexpected request: {url}");
        }
    }
}

impl Transport for CatalogResponses {
    fn get(&self, url: &str, accept: &str) -> Result<Response, String> {
        Ok(Response {
            status: 200,
            headers: HeaderMap::new(),
            body: Box::new(Cursor::new(self.body(url, accept))),
        })
    }
}
