use std::cell::{Cell, RefCell};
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
const TAG_REF: &str = "/git/ref/tags/tools-v1.2.3";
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
    after_downloads: BTreeMap<String, Value>,
    page_headers: HeaderMap,
    recheck_headers: Option<HeaderMap>,
    ref_reads: Cell<usize>,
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
                (
                    TAG_REF.into(),
                    json!({"ref":format!("refs/tags/{}",REQUEST.tag),"object":{"type":"commit","sha":"b".repeat(40)}}),
                ),
            ]),
            after_downloads: BTreeMap::new(),
            page_headers: HeaderMap::new(),
            recheck_headers: None,
            ref_reads: Cell::new(0),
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

    fn embed(&mut self, asset: Value) {
        self.routes.get_mut(RELEASE).unwrap()["assets"] = Value::Array(vec![asset]);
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
        if path == TAG_REF {
            self.ref_reads.set(self.ref_reads.get() + 1);
        }
        let headers = if path == FILES {
            self.recheck_headers
                .as_ref()
                .filter(|_| !self.downloads.borrow().is_empty())
                .unwrap_or(&self.page_headers)
                .clone()
        } else {
            HeaderMap::new()
        };
        let changed = self
            .after_downloads
            .get(path)
            .filter(|_| !self.downloads.borrow().is_empty());
        let data = if let Some(row) = changed.or_else(|| self.routes.get(path)) {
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
            headers,
            body: Box::new(Cursor::new(data)),
        })
    }
}

#[test]
fn registry_repository_request() {
    let fixture = Fixture::new();
    let repo = client::Repository::new(&fixture, REQUEST.repository).unwrap();
    assert_eq!(repo.get_repository().unwrap(), fixture.routes[""]);
}

#[test_case("heads/../private"; "parent segment")]
#[test_case("tags/private//tip"; "empty segment")]
fn registry_reference_fails_before_transport(reference: &str) {
    let fixture = Fixture::new();
    let repo = client::Repository::new(&fixture, REQUEST.repository).unwrap();
    assert_eq!(
        repo.get_reference(reference).unwrap_err(),
        "invalid GitHub request"
    );
}

#[test_case(|repo| repo.get_reference("heads/main"), "/git/ref/heads/main"; "branch")]
#[test_case(|repo| repo.get_reference("tags/A+B/C+D"), "/git/ref/tags/A%2BB/C%2BD"; "nested tag with plus signs")]
#[test_case(|repo| repo.get_object(client::get_tag, "abc"), "/git/tags/abc"; "annotated tag")]
#[test_case(|repo| repo.get_object(client::get_commit, "abc"), "/git/commits/abc"; "commit")]
#[test_case(|repo| repo.get_object(client::get_tree, "abc"), "/git/trees/abc"; "tree")]
fn registry_json_request(
    request: fn(&client::Repository<'_>) -> Result<Value, String>,
    path: &str,
) {
    let mut fixture = Fixture::new();
    let expected = json!({"path": path});
    fixture.routes = BTreeMap::from([(path.to_owned(), expected.clone())]);
    let repo = client::Repository::new(&fixture, REQUEST.repository).unwrap();
    assert_eq!(request(&repo).unwrap(), expected);
}

#[test_case(4, None; "exact binary payload")]
#[test_case(3, Some("GitHub response exceeds size limit"); "one excess byte")]
fn registry_blob_request(limit: u64, error: Option<&str>) {
    let mut fixture = Fixture::new();
    let raw = b"\0\xff\r\n";
    drop(fixture.bytes.insert("/git/blobs/abc".into(), raw.to_vec()));
    let repo = client::Repository::new(&fixture, REQUEST.repository).unwrap();
    let result = repo.get_blob("abc", limit);
    if let Some(error) = error {
        assert_eq!(result.unwrap_err(), error);
    } else {
        assert_eq!(result.unwrap(), raw);
    }
    assert_eq!(*fixture.downloads.borrow(), ["/git/blobs/abc"]);
}

#[test]
fn reviewed_shared_executable_and_model_replay() {
    let package = parse_package(HISTORY.as_bytes()).unwrap();
    let request = reviewed(&package);
    let fixture = Fixture::new();
    let result = resolve(&fixture, request).unwrap();
    assert_eq!(fixture.ref_reads.get(), 2);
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

#[test_case("models","report-linux", 0; "binary only")]
#[test_case("plugins","traits.smithy", 1; "model only")]
fn unregistered_release(omit: &str, selected: &str, model_count: usize) {
    let mut fixture = Fixture::new();
    let mut manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    drop(manifest.as_object_mut().unwrap().remove(omit));
    manifest["description"] = json!("${HOME}");
    fixture.publish(&manifest);
    let result = resolve(&fixture, REQUEST).unwrap();
    assert_eq!(result.pin.manifest.description, "${HOME}");
    assert_eq!(result.downloads.len(), 2);
    assert!(result.downloads.contains_key(selected));
    let request = ReleaseRequest {
        host: "",
        ..REQUEST
    };
    assert_eq!(
        result.pin.required_models(request).unwrap().len(),
        model_count
    );
    let mut raw = result.downloads[METADATA].clone();
    result.pin.validate_metadata(&raw).unwrap();
    raw[0] ^= 1;
    assert_eq!(
        result.pin.validate_metadata(&raw).unwrap_err(),
        "metadata disagrees with release pin"
    );
}

#[test_case(HOST, "unexpected cached file set"; "missing executable on supported host")]
#[test_case("x86_64-unknown-linux-musl", "unsupported host for report"; "no matching ABI")]
#[test_case("aarch64-unknown-linux-gnu", "unsupported host for check-service"; "partial host support")]
#[test_case("", "unsupported host for report"; "no host provided")]
fn mixed_package_validation_skips_executables(host: &str, replay_error: &str) {
    let package = parse_package(HISTORY.as_bytes()).unwrap();
    let request = ReleaseRequest {
        host,
        ..reviewed(&package)
    };
    let pin = package.releases[0].pin();
    let models = pin.required_models(request).unwrap();
    assert_eq!(models.len(), 1);
    assert_eq!(models[0].asset, "traits.smithy");
    pin.validate_metadata(MANIFEST).unwrap();
    let files = BTreeMap::from([
        (METADATA.into(), MANIFEST.to_vec()),
        ("traits.smithy".into(), b"example model\n".to_vec()),
    ]);
    assert_eq!(
        pin.clone().replay(request, files).unwrap_err(),
        replay_error
    );
}

#[test]
fn model_selection_checks_the_entire_review() {
    let package = parse_package(HISTORY.as_bytes()).unwrap();
    let mut pin = package.releases[0].pin().clone();
    let executable = pin
        .assets
        .iter_mut()
        .find(|a| a.asset == "report-arm")
        .unwrap();
    executable.asset_id = 400;
    executable.url = records::asset_url(REQUEST.repository, 400);
    assert!(pin.required_models(REQUEST).is_ok());
    assert_eq!(
        pin.required_models(reviewed(&package)).unwrap_err(),
        "release evidence differs from request or review"
    );
}

#[test_case("example/other", REQUEST.tag; "different repository")]
#[test_case(REQUEST.repository, "tools-V1.2.3"; "case sensitive tag")]
fn model_selection_checks_coordinate(repository: &str, tag: &str) {
    let package = parse_package(HISTORY.as_bytes()).unwrap();
    let request = ReleaseRequest {
        repository,
        tag,
        ..REQUEST
    };
    assert_eq!(
        package.releases[0]
            .pin()
            .required_models(request)
            .unwrap_err(),
        "release evidence differs from request or review"
    );
}

#[test_case(|p| p.manifest.plugins.as_mut().unwrap()[0].protocol.clear(), "invalid plugin name, protocol or targets"; "invalid protocol")]
#[test_case(|p| p.manifest.plugins.as_mut().unwrap()[0].targets.clear(), "invalid plugin name, protocol or targets"; "missing targets")]
#[test_case(|p| p.manifest.minimum_cli_version = Some("9999.0.0".into()), "release requires a newer CLI"; "minimum CLI")]
#[test_case(|p| p.manifest.models.as_mut().unwrap()[0].sha256 = "0".repeat(64), "asset evidence disagrees with manifest"; "corrupt model digest")]
fn model_selection_rechecks_pin(change: fn(&mut ReleasePin), error: &str) {
    let package = parse_package(HISTORY.as_bytes()).unwrap();
    let mut pin = package.releases[0].pin().clone();
    change(&mut pin);
    assert_eq!(pin.required_models(REQUEST).unwrap_err(), error);
}

const FILE_LIMIT: u64 = 256 * 1024 * 1024;

#[test_case([FILE_LIMIT - 1, 1, 1], true; "below file limit")]
#[test_case([FILE_LIMIT, 1, 1], true; "at file limit")]
#[test_case([FILE_LIMIT + 1, 1, 1], false; "above file limit")]
#[test_case([FILE_LIMIT, FILE_LIMIT - 2, 1], true; "below total limit")]
#[test_case([FILE_LIMIT, FILE_LIMIT - 1, 1], true; "at total limit")]
#[test_case([FILE_LIMIT, FILE_LIMIT, 1], false; "above total limit")]
fn selected_payload_limits(sizes: [u64; 3], valid: bool) {
    let package = parse_package(HISTORY.as_bytes()).unwrap();
    let mut pin = package.releases[0].pin().clone();
    pin.manifest.plugins = None;
    let mut models = Vec::new();
    for (file, size) in pin.assets.iter_mut().zip(sizes) {
        file.asset.push_str(".json");
        file.size = size;
        models.push(Asset {
            asset: file.asset.clone(),
            sha256: file.sha256.clone(),
        });
    }
    pin.manifest.models = Some(models);
    let selected = pin.required_models(REQUEST);
    assert_eq!(selected, pin.required_assets(REQUEST));
    if valid {
        assert_eq!(selected.unwrap().len(), 3);
    } else {
        assert_eq!(selected.unwrap_err(), "release download limit exceeded");
    }
}

fn tagged_fixture(raw: Vec<u8>) -> Fixture {
    let mut fixture = Fixture::new();
    drop(fixture.files().remove(0));
    let tag = "a".repeat(40);
    let commit = "b".repeat(40);
    let tree = "c".repeat(40);
    // git hash-object fixtures/rusty-smithy.json
    let blob = "96cc8403c04d621cf6a5356572782b5a56b762ff";
    fixture.routes.extend([
        (TAG_REF.into(),json!({"ref":format!("refs/tags/{}",REQUEST.tag),"object":{"type":"tag","sha":tag}})),
        (format!("/git/tags/{tag}"),json!({"sha":tag,"object":{"type":"commit","sha":commit}})),
        (format!("/git/commits/{commit}"),json!({"sha":commit,"tree":{"sha":tree}})),
        (format!("/git/trees/{tree}"),json!({"sha":tree,"truncated":false,
            "tree":[{"path":METADATA,"mode":"100644","type":"blob","sha":blob,"size":MANIFEST.len()}]})),
    ]);
    drop(fixture.bytes.insert(format!("/git/blobs/{blob}"), raw));
    fixture
}

#[test]
fn exact_annotated_tag_fallback() {
    let fixture = tagged_fixture(MANIFEST.to_vec());
    let commit = "b".repeat(40);
    let mut record: Value = serde_json::from_str(HISTORY).unwrap();
    let metadata = &mut record["releases"][0]["metadata"];
    *metadata = json!({"commit":commit,"size":MANIFEST.len(),"sha256":metadata["sha256"]});
    let package = parse_package(&serde_json::to_vec(&record).unwrap()).unwrap();
    let result = resolve(&fixture, reviewed(&package)).unwrap();
    assert_eq!(fixture.ref_reads.get(), 2);
    assert!(matches!(result.pin.metadata,Metadata::Tagged{commit:c,..} if c == commit));
}

#[test]
fn rejects_same_size_tagged_edit_without_registry_evidence() {
    let edited = std::str::from_utf8(MANIFEST)
        .unwrap()
        .replace("Example tools", "Example Tools");
    assert_eq!(edited.len(), MANIFEST.len());
    assert_ne!(edited.as_bytes(), MANIFEST);
    let fixture = tagged_fixture(edited.into_bytes());
    assert_eq!(
        resolve(&fixture, REQUEST).unwrap_err(),
        "metadata Git blob identity mismatch"
    );
    assert_eq!(fixture.downloads.borrow().len(), 1);
}

#[test]
fn detects_replaced_asset_after_downloads() {
    let mut fixture = Fixture::new();
    let mut changed = fixture.routes[FILES].clone();
    changed[2] = row("report-linux", 400, 19);
    fixture.after_downloads = BTreeMap::from([(FILES.into(), changed)]);
    assert_eq!(
        resolve(&fixture, REQUEST).unwrap_err(),
        "GitHub release changed during resolution"
    );
    assert_eq!(fixture.downloads.borrow().len(), 3);
}

#[test_case(true, true; "tagged metadata changed tip same commit")]
#[test_case(false, true; "uploaded metadata changed tip same commit")]
#[test_case(true, false; "tagged metadata same tip changed commit")]
#[test_case(false, false; "uploaded metadata same tip changed commit")]
fn detects_moved_tag_after_downloads(tagged: bool, change_tip: bool) {
    let mut fixture = tagged_fixture(MANIFEST.to_vec());
    if !tagged {
        fixture.files().push(row(METADATA, 300, MANIFEST.len()));
    }
    let path = if change_tip {
        TAG_REF.into()
    } else {
        format!("/git/tags/{}", "a".repeat(40))
    };
    let mut changed = fixture.routes[&path].clone();
    let commit = if change_tip { "b" } else { "e" };
    changed["object"] = json!({"type":"commit","sha":commit.repeat(40)});
    fixture.after_downloads = BTreeMap::from([(path, changed)]);
    assert_eq!(
        resolve(&fixture, REQUEST).unwrap_err(),
        "GitHub release changed during resolution"
    );
    assert_eq!(fixture.downloads.borrow().len(), 3);
}

fn links(values: &[&str]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for value in values {
        let _ = headers.append("lInK", value.parse().unwrap());
    }
    headers
}

#[test_case(&["<other>; rel=\"next\""]; "next")]
#[test_case(&["<first>; rel=first, <https://example.org/>; rel=next"]; "combined next")]
#[test_case(&["<other>; rel=next", "<first>; rel=first"]; "next before first")]
#[test_case(&["<first>; rel=first", "<other>; ReL = \"NeXt\""]; "next after first")]
#[test_case(&["<other>; rel=last"]; "last")]
#[test_case(&["<other>; rel=\"prev next\""]; "multiple relations")]
#[test_case(&["<other>; rel=prev,"]; "trailing comma")]
#[test_case(&["<>; rel=first"]; "empty target")]
#[test_case(&["<other>; rel=prev; rel=next"]; "extra parameter")]
#[test_case(&[""]; "empty field")]
fn incomplete_short_page_blocks_tag_fallback(values: &[&str]) {
    let mut fixture = tagged_fixture(MANIFEST.to_vec());
    fixture.page_headers = links(values);
    assert_eq!(
        resolve(&fixture, REQUEST).unwrap_err(),
        "incomplete GitHub asset list"
    );
    assert!(fixture.downloads.borrow().is_empty());
}

#[test]
fn accepts_only_back_links_on_both_snapshots() {
    let mut fixture = Fixture::new();
    fixture.page_headers = links(&[
        "<a,b>; REL = \"PreV\", <first>; rel=first",
        "<other>; rel=prev",
    ]);
    assert!(resolve(&fixture, REQUEST).is_ok());
    fixture.recheck_headers = Some(links(&["<first>; rel=first", "<other>; rel=next"]));
    fixture.downloads.borrow_mut().clear();
    assert_eq!(
        resolve(&fixture, REQUEST).unwrap_err(),
        "incomplete GitHub asset list"
    );
    assert_eq!(fixture.downloads.borrow().len(), 3);
}

#[test]
fn second_page_prevents_fallback() {
    let mut fixture = Fixture::new();
    fixture.page_headers = links(&["<https://example.org/>; rel=next"]);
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
#[test_case(RELEASE, "/assets",json!([row("unknown",8,1)]),"inventory"; "inconsistent inventory")]
#[test_case(FILES,"/0/name",json!("Rusty-Smithy.json"),"metadata upload"; "incorrect metadata case")]
#[test_case(FILES,"/0/state",json!("starter"),"metadata upload"; "pending upload")]
#[test_case(FILES,"/0",row(METADATA,390,MANIFEST.len()),"upload changed"; "replaced metadata")]
#[test_case(FILES,"/1/name",json!("other"),"missing asset"; "missing model")]
#[test_case(FILES,"/2/name",json!("REPORT-ARM"),"ambiguous"; "duplicate name")]
#[test_case(FILES,"/2",row("report-linux",301,19),"duplicate"; "duplicate ID")]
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

#[test_case("checK-linux"; "ASCII uppercase K")]
#[test_case("chec\u{212A}-linux"; "Unicode Kelvin sign")]
fn rejects_duplicate_unadvertised_asset_names(alias: &str) {
    let mut fixture = Fixture::new();
    fixture
        .files()
        .extend([row("check-linux", 304, 1), row(alias, 305, 1)]);
    assert_eq!(
        resolve(&fixture, REQUEST).unwrap_err(),
        "ambiguous release asset name"
    );
    assert!(fixture.downloads.borrow().is_empty());
}

#[test_case("url", json!(format!("{ROOT}/releases/assets/303")), "asset URL"; "wrong canonical URL")]
#[test_case("size", json!(20), "inconsistent release inventory"; "size mismatch")]
#[test_case("state", json!("starter"), "inconsistent release inventory"; "state mismatch")]
#[test_case("digest", json!(42), "invalid GitHub asset digest"; "invalid digest type")]
#[test_case("digest", json!(format!("sha256:{}", "0".repeat(64))), "inconsistent release inventory"; "conflicting hashes for asset 302")]
fn rejects_inconsistent_embedded_asset(field: &str, value: Value, error: &str) {
    let mut fixture = Fixture::new();
    fixture.files()[2]["digest"] = json!(format!(
        "sha256:{}",
        records::digest(b"example executable\n")
    ));
    let mut embedded = fixture.files()[2].clone();
    embedded[field] = value;
    fixture.embed(embedded);
    let reason = resolve(&fixture, REQUEST).unwrap_err();
    assert!(reason.contains(error), "{reason}");
    assert!(fixture.downloads.borrow().is_empty());
}

#[test_case(0, METADATA; "metadata")]
#[test_case(2, "report-linux"; "selected executable")]
#[test_case(3, "report-arm"; "unselected executable")]
fn checks_embedded_digest_when_inventory_digest_is_null(index: usize, name: &str) {
    let mut fixture = Fixture::new();
    let mut embedded = fixture.files()[index].clone();
    embedded["digest"] = json!(format!("sha256:{}", "0".repeat(64)));
    fixture.embed(embedded);
    assert_eq!(
        resolve(&fixture, REQUEST).unwrap_err(),
        format!("invalid uploaded release asset: {name}")
    );
    assert_eq!(*fixture.downloads.borrow(), [META]);
}

#[test_case(true, false; "only embedded")]
#[test_case(false, true; "only paginated")]
#[test_case(true, true; "matching hashes")]
fn accepts_consistent_digests(in_release: bool, in_inventory: bool) {
    let mut fixture = Fixture::new();
    let file = &mut fixture.files()[2];
    drop(file.as_object_mut().unwrap().remove("digest"));
    let mut embedded = file.clone();
    let digest = format!("sha256:{}", records::digest(b"example executable\n"));
    if in_release {
        embedded["digest"] = json!(digest);
    }
    if in_inventory {
        file["digest"] = json!(digest);
    }
    fixture.embed(embedded);
    assert!(resolve(&fixture, REQUEST).is_ok());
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
    assert_eq!(
        package.releases[0]
            .pin()
            .required_models(reviewed(&package))
            .unwrap_err(),
        "withdrawn release"
    );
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
fn rejects_manifest(key: &str, value: Value) {
    let mut fixture = Fixture::new();
    let mut manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    manifest[key] = value;
    fixture.publish(&manifest);
    assert!(resolve(&fixture, REQUEST).is_err());
    assert_eq!(*fixture.downloads.borrow(), [META]);
}

#[test_case("Example/Tools", "v2", true, "duplicate or self dependency"; "self dependency")]
#[test_case("a/b", "v2", false, "undeclared prerequisite a/b:v2"; "undeclared dependency")]
#[test_case("a/b", "v1.x", true, "expected an exact GitHub release tag"; "floating version")]
fn rejects_manifest_dependency(repository: &str, tag: &str, declared: bool, error: &str) {
    let dependencies = [Dependency {
        repository: repository.into(),
        tag: tag.into(),
    }];
    let mut fixture = Fixture::new();
    let mut manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    manifest["dependencies"] = json!(dependencies);
    fixture.publish(&manifest);
    let request = ReleaseRequest {
        dependencies: if declared { &dependencies } else { &[] },
        ..REQUEST
    };
    assert_eq!(resolve(&fixture, request).unwrap_err(), error);
    assert_eq!(*fixture.downloads.borrow(), [META]);
}

#[test_case("x"; "bare wildcard")]
#[test_case("X.X.X"; "uppercase wildcard")]
#[test_case("rust-x.1.2"; "wildcard major after package prefix")]
#[test_case("rust-v1.2.x-beta"; "wildcard before prerelease")]
#[test_case("1.2.x+build"; "wildcard before metadata")]
#[test_case("1.+"; "plus wildcard")]
#[test_case("rust-x"; "prefixed bare wildcard")]
#[test_case("rust-tools-x"; "multipart prefix")]
#[test_case("rust-x+build"; "prefixed wildcard with metadata")]
#[test_case("rust-tools-x+build"; "multipart prefix with metadata")]
#[test_case("v2.X"; "floating tag")]
#[test_case("latest"; "latest")]
#[test_case("tag.lock"; "git lock")]
fn rejects_non_exact_review_tag(tag: &str) {
    let raw = HISTORY.replace(REQUEST.tag, tag);
    assert_eq!(
        parse_package(raw.as_bytes()).unwrap_err(),
        "expected an exact GitHub release tag"
    );
}

#[test_case("1.2.3+build.x"; "metadata")]
#[test_case("x-v1.2.3"; "package name")]
#[test_case("1.2.3-x.x.x"; "prerelease")]
fn accepts_literal_x(tag: &str) {
    let raw = HISTORY.replace(REQUEST.tag, tag);
    assert!(
        parse_package(raw.as_bytes())
            .unwrap()
            .release(tag)
            .is_some()
    );
}

#[test_case("example/tools","example/AuX.txt","expected owner/repo:tag"; "repository device")]
#[test_case("example/tools","com1/tools","expected owner/repo:tag"; "owner device")]
#[test_case("report-arm","LPT1.exe","missing, invalid or ambiguous release assets"; "asset device")]
#[test_case("report-arm","../report","missing, invalid or ambiguous release assets"; "asset path")]
#[test_case("check-service","NUL.plugin","invalid plugin name, protocol or targets"; "plugin device")]
#[test_case("check-service","report","duplicate plugin"; "repeated plugin")]
#[test_case("smithy-run-v1","shell","invalid plugin name, protocol or targets"; "unsupported protocol")]
#[test_case("{output}","--out={output}","invalid plugin argument placeholder"; "partial substitution")]
#[test_case("\"active\"","\"deprecated\"","missing or empty registry advisory"; "missing advisory")]
fn invalid_review(before: &str, after: &str, error: &str) {
    let raw = HISTORY.replace(before, after);
    assert_ne!(raw, HISTORY);
    assert_eq!(parse_package(raw.as_bytes()).unwrap_err(), error);
}

#[test]
fn conflicting_shared_digest() {
    let mut record: Value = serde_json::from_str(HISTORY).unwrap();
    let plugins = &mut record["releases"][0]["manifest"]["plugins"];
    plugins[1]["targets"][HOST]["sha256"] = json!("0".repeat(64));
    assert_eq!(
        parse_package(&serde_json::to_vec(&record).unwrap()).unwrap_err(),
        "conflicting asset declarations"
    );
}

#[test_case("\"repositoryId\": 100","\"repositoryId\": 100.0"; "non integer")]
#[test_case("\"repositoryId\": 100","/* note */ \"repositoryId\": 100"; "comment")]
fn invalid_registry_json(before: &str, after: &str) {
    let raw = HISTORY.replace(before, after);
    assert_ne!(raw, HISTORY);
    assert!(parse_package(raw.as_bytes()).is_err());
}

#[test_case("0001-01-01T00:00:00Z", true; "minimum year")]
#[test_case("9999-12-31T23:59:59Z", true; "maximum year")]
#[test_case("0000-01-01T00:00:00Z", false; "year zero")]
#[test_case("-0001-01-01T00:00:00Z", false; "negative year")]
#[test_case("+10000-01-01T00:00:00Z", false; "expanded year")]
#[test_case("2026-01-02T00:00:00.0Z", false; "fractional second")]
#[test_case("2026-01-02T00:00:00+00:00", false; "offset")]
#[test_case("2026-01-02T00:00:60Z", false; "leap second")]
fn publication_timestamp(value: &str, valid: bool) {
    assert_eq!(records::is_timestamp(value), valid);
}

#[test_case(0, false; "empty")]
#[test_case(1, true; "minimum")]
#[test_case(MAX_METADATA, true; "maximum")]
#[test_case(MAX_METADATA + 1, false; "oversized")]
fn registry_metadata_size(size: u64, valid: bool) {
    let mut record: Value = serde_json::from_str(HISTORY).unwrap();
    record["releases"][0]["metadata"]["size"] = json!(size);
    let result = parse_package(&serde_json::to_vec(&record).unwrap());
    if valid {
        assert!(result.is_ok());
    } else {
        assert_eq!(result.unwrap_err(), "invalid metadata size or digest");
    }
}

#[test_case(false; "uploaded metadata")]
#[test_case(true; "tagged metadata")]
fn oversized_pin_metadata(tagged: bool) {
    let mut pin = resolve(&Fixture::new(), REQUEST).unwrap().pin;
    let Metadata::Uploaded(file) = &mut pin.metadata else {
        panic!("expected uploaded fixture metadata");
    };
    file.size = MAX_METADATA + 1;
    if tagged {
        pin.metadata = Metadata::Tagged {
            commit: "a".repeat(40),
            size: file.size,
            sha256: file.sha256.clone(),
        };
    }
    let error = "invalid metadata size or digest";
    assert_eq!(pin.required_assets(REQUEST).unwrap_err(), error);
    assert_eq!(pin.required_models(REQUEST).unwrap_err(), error);
    assert_eq!(pin.validate_metadata(MANIFEST).unwrap_err(), error);
    let raw = serde_json::to_vec(&pin).unwrap();
    assert_eq!(
        serde_json::from_slice::<ReleasePin>(&raw)
            .unwrap_err()
            .to_string(),
        error
    );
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
#[test_case("traits.smithy"; "changed model bytes")]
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
fn release_set_requires_the_actual_prerequisite_after_replay() {
    let tools = resolve(&Fixture::new(), REQUEST).unwrap();
    let models = model_pin("other/models", 1, &["Third/Library"]);
    let dependencies = [Dependency {
        repository: "third/library".into(),
        tag: "V1".into(),
    }];
    let downloads = BTreeMap::from([
        (
            METADATA.into(),
            serde_json::to_vec(&models.manifest).unwrap(),
        ),
        ("model.smithy".into(), b"namespace other".to_vec()),
    ]);
    let models = models
        .replay(
            ReleaseRequest {
                repository: "other/models",
                tag: "V1",
                dependencies: &dependencies,
                ..REQUEST
            },
            downloads,
        )
        .unwrap();
    assert_eq!(
        validate_release_set([&tools.pin, &models.pin]).unwrap_err(),
        "other/models:V1 requires missing prerequisite Third/Library:V1"
    );
    let library = model_pin("third/library", 2, &[]);
    validate_release_set([&tools.pin, &models.pin, &library]).unwrap();
}

fn model_pin(repository: &str, id: u64, requires: &[&str]) -> ReleasePin {
    let sha = records::digest(b"namespace other");
    let dependencies: Vec<_> = requires
        .iter()
        .map(|name| json!({"repository": name, "tag": "V1"}))
        .collect();
    let manifest: Manifest = serde_json::from_value(json!({
        "schemaVersion": 1, "name": "Models", "version": "1.0.0",
        "authors": ["Other"], "description": "Shared shapes",
        "models": [{"asset": "model.smithy", "sha256": sha}],
        "dependencies": dependencies,
    }))
    .unwrap();
    let raw = serde_json::to_vec(&manifest).unwrap();
    ReleasePin {
        repository: repository.into(),
        repository_id: id,
        release_id: id,
        tag: "V1".into(),
        published_at: "2026-01-02T00:00:00Z".into(),
        manifest,
        metadata: Metadata::Tagged {
            commit: "a".repeat(40),
            size: raw.len() as u64,
            sha256: records::digest(&raw),
        },
        assets: vec![AssetEvidence {
            asset: "model.smithy".into(),
            asset_id: id,
            url: records::asset_url(repository, id),
            size: b"namespace other".len() as u64,
            sha256: sha,
        }],
    }
}

#[test_case("Example/TOOLS", 1, 1, 1, "duplicate GitHub repository"; "case folded repository at another tag")]
#[test_case("other/models", 100, 1, 1, "duplicate GitHub repository"; "repository ID under another name")]
#[test_case("other/models", 1, 200, 1, "duplicate GitHub release ID 200"; "release ID")]
#[test_case("other/models", 1, 1, 300, "duplicate asset identity"; "uploaded metadata and model")]
#[test_case("other/models", 1, 1, 303, "duplicate asset identity"; "unselected target and model")]
fn conflicting_release_identities(
    name: &str,
    repository_id: u64,
    release_id: u64,
    asset_id: u64,
    error: &str,
) {
    let tools = resolve(&Fixture::new(), REQUEST).unwrap();
    let mut models = model_pin(name, asset_id, &[]);
    models.repository_id = repository_id;
    models.release_id = release_id;
    validate_release_set([&models]).unwrap();
    let message = validate_release_set([&tools.pin, &models]).unwrap_err();
    assert!(message.contains(error), "{message}");
}

#[test]
fn release_set_checks_tags_even_for_visited_prerequisites() {
    let mut models = model_pin("a/models", 1, &[]);
    models.tag = "v1".into();
    let tools = model_pin("b/tools", 2, &["A/Models"]);
    assert_eq!(
        validate_release_set([&models, &tools]).unwrap_err(),
        "b/tools:V1 requires A/Models:V1, found tag v1"
    );
}

#[test]
fn release_set_allows_shared_prerequisites_in_any_order() {
    let pins = [
        model_pin("a/root", 1, &["b/left", "c/right"]),
        model_pin("b/left", 2, &["D/Base"]),
        model_pin("c/right", 3, &["d/base"]),
        model_pin("d/base", 4, &[]),
    ];
    validate_release_set(&pins).unwrap();
    validate_release_set(pins.iter().rev()).unwrap();
}

#[test]
fn release_set_checks_disconnected_cycles() {
    let pins = [
        model_pin("a/free", 1, &[]),
        model_pin("b/one", 2, &["c/two"]),
        model_pin("c/two", 3, &["B/ONE"]),
    ];
    assert!(
        validate_release_set(&pins)
            .unwrap_err()
            .contains("release dependency cycle")
    );
}

#[test]
fn deep_release_chain_uses_bounded_stack() {
    let mut pins: Vec<_> = (1..4096)
        .map(|id| model_pin(&format!("a/p{id}"), id, &[&format!("a/p{}", id + 1)]))
        .collect();
    pins.push(model_pin("a/p4096", 4096, &[]));
    validate_release_set(&pins).unwrap();
}

#[test]
fn declared_prerequisite_never_fetched() {
    let mut manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    manifest["dependencies"] = json!([{"repository":"Other/Models","tag":"V1"}]);
    let mut fixture = Fixture::new();
    fixture.publish(&manifest);
    let mut dependencies = [Dependency {
        repository: "other/models".into(),
        tag: "V1".into(),
    }];
    let request = ReleaseRequest {
        dependencies: &dependencies,
        ..REQUEST
    };
    let pin = resolve(&fixture, request).unwrap().pin;
    assert_eq!(pin.required_models(request).unwrap().len(), 1);
    let error = "undeclared prerequisite Other/Models:V1";
    assert_eq!(pin.required_models(REQUEST).unwrap_err(), error);
    dependencies[0].tag = "v1".into();
    let wrong_tag = ReleaseRequest {
        dependencies: &dependencies,
        ..REQUEST
    };
    assert_eq!(pin.required_models(wrong_tag).unwrap_err(), error);
}
