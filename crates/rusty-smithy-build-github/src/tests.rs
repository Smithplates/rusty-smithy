use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::Cursor;

use serde_json::{Value, json};
use test_case::test_case;

use super::*;

const HISTORY: &str = include_str!("../fixtures/package.json");
const MANIFEST: &[u8] = include_bytes!("../fixtures/rusty-smithy.json");
const ROOT: &str = "https://api.github.com/repos/example/tools";
const RELEASE: &str = "/releases/tags/tools-v1.2.3";
const FILES: &str = "/releases/200/assets?per_page=100&page=1";
const META: &str = "/releases/assets/300";
const HOST: &str = "x86_64-unknown-linux-gnu";
const REQUEST: ReleaseRequest<'_> = ReleaseRequest {
    repository: "example/tools",
    tag: "tools-v1.2.3",
    host: HOST,
    dependencies: &[],
    trust: ReleaseTrust::UnregisteredExplicit,
};

fn reviewed(package: &ReviewedPackage) -> ReleaseRequest<'_> {
    ReleaseRequest {
        trust: ReleaseTrust::Reviewed(package.release(REQUEST.tag).unwrap()),
        ..REQUEST
    }
}

struct Fixture {
    routes: BTreeMap<String, Value>,
    bytes: BTreeMap<String, Vec<u8>>,
    downloads: RefCell<Vec<String>>,
}

fn row(name: &str, id: u64, size: usize) -> Value {
    json!({"name":name,"id":id,"url":format!("{ROOT}/releases/assets/{id}"),"size":size,"state":"uploaded","digest":null})
}

impl Fixture {
    fn new() -> Self {
        let files = json!([
            row(METADATA, 300, MANIFEST.len()),
            row("traits.smithy", 301, 14),
            row("report-linux", 302, 19),
            row("report-arm", 303, 23)
        ]);
        Self {
            routes: BTreeMap::from([
                (
                    String::new(),
                    json!({"full_name":REQUEST.repository,"id":100}),
                ),
                (
                    RELEASE.into(),
                    json!({"id":200,"url":format!("{ROOT}/releases/200"),"draft":false,
                    "published_at":"2026-01-02T00:00:00Z","tag_name":REQUEST.tag,"assets":[]}),
                ),
                (FILES.into(), files),
            ]),
            bytes: BTreeMap::from([
                (META.into(), MANIFEST.to_vec()),
                ("/releases/assets/301".into(), b"example model\n".to_vec()),
                (
                    "/releases/assets/302".into(),
                    b"example executable\n".to_vec(),
                ),
            ]),
            downloads: RefCell::default(),
        }
    }

    fn files(&mut self) -> &mut Vec<Value> {
        self.routes.get_mut(FILES).unwrap().as_array_mut().unwrap()
    }

    fn publish(&mut self, manifest: &Value) {
        let raw = serde_json::to_vec(manifest).unwrap();
        self.files()[0]["size"] = json!(raw.len());
        drop(self.bytes.insert(META.into(), raw));
    }
}

impl Transport for Fixture {
    fn get(&self, url: &str, accept: &str) -> Result<Response, String> {
        let path = url.strip_prefix(ROOT).expect("unexpected repository");
        let data = if let Some(row) = self.routes.get(path) {
            assert_eq!(accept, "application/vnd.github+json");
            serde_json::to_vec(row).unwrap()
        } else {
            self.downloads.borrow_mut().push(path.to_owned());
            let expected = if path.starts_with("/git/blobs/") {
                "application/vnd.github.raw+json"
            } else {
                "application/octet-stream"
            };
            assert_eq!(accept, expected);
            self.bytes
                .get(path)
                .unwrap_or_else(|| panic!("unexpected download: {path}"))
                .clone()
        };
        Ok(Response {
            status: 200,
            location: None,
            body: Box::new(Cursor::new(data)),
        })
    }
}

#[test]
fn reviewed_shared_executable_and_model_replay() {
    let package = parse_package(HISTORY.as_bytes()).unwrap();
    let request = reviewed(&package);
    let fixture = Fixture::new();
    let result = resolve(&fixture, request).unwrap();
    assert_eq!(result.pin.assets.len(), 3);
    assert_eq!(result.downloads[METADATA], MANIFEST);
    assert_eq!(
        *fixture.downloads.borrow(),
        [META, "/releases/assets/302", "/releases/assets/301"]
    );
    let raw = serde_json::to_vec(&result.pin).unwrap();
    let pin: ReleasePin = serde_json::from_slice(&raw).unwrap();
    assert_eq!(
        pin.replay(request, result.downloads).unwrap().pin,
        result.pin
    );
}

#[test_case("models","report-linux"; "binary only")]
#[test_case("plugins","traits.smithy"; "model only")]
fn unregistered_release(omit: &str, selected: &str) {
    let mut fixture = Fixture::new();
    let mut manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    drop(manifest.as_object_mut().unwrap().remove(omit));
    manifest["description"] = json!("${HOME}");
    fixture.publish(&manifest);
    let result = resolve(&fixture, REQUEST).unwrap();
    assert_eq!(result.pin.manifest.description, "${HOME}");
    assert_eq!(result.downloads.len(), 2);
    assert!(result.downloads.contains_key(selected));
}

#[test]
fn exact_annotated_tag_fallback() {
    let mut fixture = Fixture::new();
    drop(fixture.files().remove(0));
    let tag = "a".repeat(40);
    let commit = "b".repeat(40);
    let tree = "c".repeat(40);
    let blob = "d".repeat(40);
    fixture.routes.extend([
        (format!("/git/ref/tags/{}",REQUEST.tag),json!({"ref":format!("refs/tags/{}",REQUEST.tag),"object":{"type":"tag","sha":tag}})),
        (format!("/git/tags/{tag}"),json!({"sha":tag,"object":{"type":"commit","sha":commit}})),
        (format!("/git/commits/{commit}"),json!({"sha":commit,"tree":{"sha":tree}})),
        (format!("/git/trees/{tree}"),json!({"sha":tree,"truncated":false,
            "tree":[{"path":METADATA,"mode":"100644","type":"blob","sha":blob,"size":MANIFEST.len()}]})),
    ]);
    drop(
        fixture
            .bytes
            .insert(format!("/git/blobs/{blob}"), MANIFEST.to_vec()),
    );
    let mut record: Value = serde_json::from_str(HISTORY).unwrap();
    let metadata = &mut record["releases"][0]["metadata"];
    *metadata = json!({"commit":commit,"size":MANIFEST.len(),"sha256":metadata["sha256"]});
    let package = parse_package(&serde_json::to_vec(&record).unwrap()).unwrap();
    let result = resolve(&fixture, reviewed(&package)).unwrap();
    assert!(matches!(result.pin.metadata,Metadata::Tagged{commit:c,..} if c == commit));
}

#[test]
fn second_page_prevents_fallback() {
    let mut fixture = Fixture::new();
    let upload = fixture.files().remove(0);
    fixture
        .files()
        .extend((0..97).map(|n| row(&format!("other-{n}"), n + 400, 1)));
    drop(fixture.routes.insert(
        "/releases/200/assets?per_page=100&page=2".into(),
        json!([upload]),
    ));
    assert!(resolve(&fixture, REQUEST).is_ok());
}

#[test_case("", "/id",json!(101),"repository identity"; "repository ID")]
#[test_case("", "/full_name",json!("other/tools"),"repository identity"; "renamed repository")]
#[test_case(RELEASE, "/draft",json!(true),"published release"; "draft")]
#[test_case(RELEASE, "/tag_name",json!("Tools-v1.2.3"),"published release"; "tag case")]
#[test_case(RELEASE, "/published_at",json!("2026-02-30T00:00:00Z"),"unpublished"; "invalid date")]
#[test_case(RELEASE, "/assets",json!([{"name":"unknown","id":8}]),"inventory"; "inconsistent inventory")]
#[test_case(FILES,"/0/name",json!("Rusty-Smithy.json"),"metadata upload"; "incorrect metadata case")]
#[test_case(FILES,"/0/state",json!("starter"),"metadata upload"; "pending upload")]
#[test_case(FILES,"/0",row(METADATA,390,MANIFEST.len()),"upload changed"; "replaced metadata")]
#[test_case(FILES,"/1/name",json!("other"),"missing asset"; "missing model")]
#[test_case(FILES,"/2/name",json!("REPORT-ARM"),"ambiguous"; "duplicate name")]
#[test_case(FILES,"/2/id",json!(301),"duplicate"; "duplicate ID")]
#[test_case(FILES,"/2/digest",json!("sha256:1234"),"invalid uploaded"; "GitHub digest")]
#[test_case(FILES,"/3/state",json!("starter"),"invalid uploaded"; "pending other host")]
#[test_case(FILES,"/3",row("report-arm",399,23),"differs"; "unselected asset ID")]
fn rejects_changed_release(path: &str, pointer: &str, value: Value, error: &str) {
    let mut fixture = Fixture::new();
    *fixture
        .routes
        .get_mut(path)
        .unwrap()
        .pointer_mut(pointer)
        .unwrap() = value;
    let package = parse_package(HISTORY.as_bytes()).unwrap();
    let reason = resolve(&fixture, reviewed(&package)).unwrap_err();
    assert!(reason.contains(error), "{reason}");
    assert!(fixture.downloads.borrow().iter().all(|s| s == META));
}

#[test_case(META,b"invalid"; "broken upload never falls back")]
#[test_case("/releases/assets/302",b"substituted binary\n"; "same length executable")]
#[test_case("/releases/assets/301",b"example model"; "short model")]
fn rejects_changed_bytes(path: &str, bytes: &[u8]) {
    let mut fixture = Fixture::new();
    drop(fixture.bytes.insert(path.into(), bytes.to_vec()));
    assert!(resolve(&fixture, REQUEST).is_err());
}

#[test_case("x86_64-unknown-linux-musl"; "different ABI")]
#[test_case("aarch64-unknown-linux-gnu"; "second plugin unsupported")]
fn exact_host_required(host: &str) {
    let fixture = Fixture::new();
    let error = resolve(&fixture, ReleaseRequest { host, ..REQUEST }).unwrap_err();
    assert!(error.contains("unsupported host"));
    assert_eq!(*fixture.downloads.borrow(), [META]);
}

#[test]
fn withdrawn_before_network() {
    let raw = HISTORY.replace("\"active\"", "\"withdrawn\", \"advisory\":\"removed\"");
    let package = parse_package(raw.as_bytes()).unwrap();
    let mut fixture = Fixture::new();
    fixture.routes.clear();
    assert_eq!(
        resolve(&fixture, reviewed(&package)).unwrap_err(),
        "withdrawn release"
    );
}

#[test_case("schemaVersion",json!(2); "schema version")]
#[test_case("version",json!("01.2.3"); "version")]
#[test_case("license",Value::Null; "explicit null")]
#[test_case("documentation",json!("https://user@example.org"); "embedded credentials")]
#[test_case("name",json!("invisible\u{200b}"); "format character")]
#[test_case("authors",json!(["a","a"]); "duplicate authors")]
#[test_case("minimumCliVersion",json!("9999.0.0"); "newer CLI")]
#[test_case("install",json!("hook"); "unknown field")]
#[test_case("dependencies",json!([{"repository":"Example/Tools","tag":"v2"}]); "self dependency")]
#[test_case("dependencies",json!([{"repository":"a/b","tag":"v2"}]); "undeclared dependency")]
#[test_case("dependencies",json!([{"repository":"a/b","tag":"v1.x"}]); "floating version")]
fn rejects_manifest(key: &str, value: Value) {
    let mut fixture = Fixture::new();
    let mut manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    manifest[key] = value;
    fixture.publish(&manifest);
    assert!(resolve(&fixture, REQUEST).is_err());
    assert_eq!(*fixture.downloads.borrow(), [META]);
}

#[test_case("example/tools","example/AuX.txt"; "repository device")]
#[test_case("example/tools","com1/tools"; "owner device")]
#[test_case("tools-v1.2.3","v2.X"; "floating tag")]
#[test_case("tools-v1.2.3","latest"; "latest")]
#[test_case("tools-v1.2.3","tag.lock"; "git lock")]
#[test_case("report-arm","LPT1.exe"; "asset device")]
#[test_case("report-arm","../report"; "asset path")]
#[test_case("check-service","NUL.plugin"; "plugin device")]
#[test_case("check-service","report"; "repeated plugin")]
#[test_case("smithy-run-v1","shell"; "unsupported protocol")]
#[test_case("{output}","--out={output}"; "partial substitution")]
#[test_case("e37c297c","00000000"; "conflicting shared digest")]
#[test_case("\"active\"","\"deprecated\""; "missing advisory")]
#[test_case("\"repositoryId\": 100","\"repositoryId\": 100.0"; "non integer")]
#[test_case("\"repositoryId\": 100","/* note */ \"repositoryId\": 100"; "comment")]
fn invalid_review(before: &str, after: &str) {
    let raw = HISTORY.replacen(before, after, 1);
    assert_ne!(raw, HISTORY);
    assert!(parse_package(raw.as_bytes()).is_err());
}

#[test]
fn duplicate_target_after_unescaping() {
    let raw = HISTORY.replacen(
        "\"x86_64-unknown-linux-gnu\":",
        r#""x86_64-unknown-linux-gn\u0075":{}, "x86_64-unknown-linux-gnu":"#,
        1,
    );
    assert!(
        parse_package(raw.as_bytes())
            .unwrap_err()
            .contains("duplicate")
    );
}

#[test]
fn replay_rejects_an_edited_manifest() {
    let mut result = resolve(&Fixture::new(), REQUEST).unwrap();
    result.pin.manifest.plugins.as_mut().unwrap()[0]
        .args
        .clear();
    assert!(
        result
            .pin
            .replay(REQUEST, result.downloads)
            .unwrap_err()
            .contains("metadata disagrees")
    );
}

#[test_case(METADATA; "changed metadata bytes")]
#[test_case("report-linux"; "changed executable bytes")]
fn replay_rehashes_original_files(name: &str) {
    let mut result = resolve(&Fixture::new(), REQUEST).unwrap();
    result.downloads.get_mut(name).unwrap()[0] ^= 1;
    assert!(result.pin.replay(REQUEST, result.downloads).is_err());
}

#[test]
fn pin_deserialization_checks_identity() {
    let mut pin = serde_json::to_value(resolve(&Fixture::new(), REQUEST).unwrap().pin).unwrap();
    pin["assets"][1]["assetId"] = json!(999);
    assert!(serde_json::from_value::<ReleasePin>(pin).is_err());
}

#[test]
fn no_fallback_if_reviewed_upload_disappears() {
    let package = parse_package(HISTORY.as_bytes()).unwrap();
    let mut fixture = Fixture::new();
    drop(fixture.files().remove(0));
    assert_eq!(
        resolve(&fixture, reviewed(&package)).unwrap_err(),
        "missing reviewed metadata upload"
    );
}

#[test]
fn declared_prerequisite_never_fetched() {
    let mut manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    manifest["dependencies"] = json!([{"repository":"Other/Models","tag":"V1"}]);
    let mut fixture = Fixture::new();
    fixture.publish(&manifest);
    let dependencies = [Dependency {
        repository: "other/models".into(),
        tag: "V1".into(),
    }];
    let request = ReleaseRequest {
        dependencies: &dependencies,
        ..REQUEST
    };
    assert!(resolve(&fixture, request).is_ok());
}
