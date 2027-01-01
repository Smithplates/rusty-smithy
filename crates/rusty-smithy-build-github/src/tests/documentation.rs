use test_case::test_case;

use super::*;

#[test_case("docs/report/"; "optional trailing slash")]
#[test_case("_docs/v1.2/report-guide"; "nested portable path")]
#[test_case(&"d/".repeat(12); "maximum directory depth")]
#[test_case(&format!("{}/{}/{}/", "a".repeat(100), "b".repeat(100), "c".repeat(38)); "maximum path before slash")]
fn publisher_directory_round_trips(directory: &str) {
    let mut manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    manifest["plugins"][0]["docsDir"] = json!(directory);
    let mut fixture = Fixture::new();
    fixture.publish(&manifest);
    let verified = resolve(&fixture, REQUEST).unwrap();
    assert_eq!(
        serde_json::to_value(&verified.pin.manifest).unwrap(),
        manifest
    );
    assert_eq!(
        *fixture.downloads.borrow(),
        [META, "/releases/assets/302", "/releases/assets/301"]
    );
}

#[test_case(json!(""); "empty")]
#[test_case(Value::Null; "null")]
#[test_case(json!(42); "number")]
#[test_case(json!(["docs"]); "array")]
#[test_case(json!("/docs"); "absolute")]
#[test_case(json!("C:/docs"); "drive")]
#[test_case(json!("https://example.org/docs"); "url")]
#[test_case(json!("docs\\report"); "backslash")]
#[test_case(json!("docs//report"); "empty component")]
#[test_case(json!("docs//"); "second trailing slash")]
#[test_case(json!("docs/./report"); "dot component")]
#[test_case(json!("docs/../guide"); "parent component")]
#[test_case(json!("docs/%2e%2e/guide"); "percent encoded")]
#[test_case(json!("docs/.github"); "hidden component")]
#[test_case(json!("-docs"); "leading dash")]
#[test_case(json!("docs./report"); "trailing dot")]
#[test_case(json!("docs/aUx.txt"); "device stem")]
#[test_case(json!("døcs"); "non ASCII")]
#[test_case(json!("docs/ "); "space")]
#[test_case(json!("d/".repeat(13)); "too many components")]
#[test_case(json!("a".repeat(101)); "long component")]
#[test_case(json!(format!("{}/{}/{}", "a".repeat(100), "b".repeat(100), "c".repeat(39))); "long path")]
fn invalid_directory_stops_before_payload_downloads(directory: Value) {
    let mut manifest: Value = serde_json::from_slice(MANIFEST).unwrap();
    manifest["plugins"][0]["docsDir"] = directory;
    let mut fixture = Fixture::new();
    fixture.publish(&manifest);
    let error = resolve(&fixture, REQUEST).unwrap_err();
    assert!(error.contains("invalid docsDir"), "{error}");
    assert_eq!(*fixture.downloads.borrow(), [META]);
}

fn file(path: &str, size: u64) -> Value {
    json!({"path": path, "size": size, "sha256": "a".repeat(64)})
}

fn record() -> Value {
    let mut package: Value = serde_json::from_str(HISTORY).unwrap();
    let entry = &mut package["releases"][0];
    entry["manifest"]["plugins"][0]["docsDir"] = json!("docs/report/");
    refresh_manifest_digest(entry);
    entry["docs"] = json!({
        "sourceCommit": "b".repeat(40),
        "plugins": {"report": {"files": [file("index.md", 1)]}}
    });
    package
}

fn parse(package: &Value) -> Result<ReviewedPackage, String> {
    parse_package(&serde_json::to_vec(package).unwrap())
}

#[test_case(false; "uploaded manifest")]
#[test_case(true; "tagged manifest")]
fn review_round_trips_separately_from_pin(tagged: bool) {
    let mut package = record();
    let entry = &mut package["releases"][0];
    if tagged {
        entry["metadata"] = json!({
            "commit": entry["docs"]["sourceCommit"],
            "size": entry["metadata"]["size"],
            "sha256": entry["metadata"]["sha256"]
        });
    }
    let history = parse(&package).unwrap();
    let release = history.release(REQUEST.tag).unwrap();
    let entry = &package["releases"][0];
    let docs = release.docs().unwrap();
    assert_eq!(serde_json::to_value(docs).unwrap(), entry["docs"]);
    let pin = release.pin();
    pin.validate_metadata(&serde_json::to_vec(&entry["manifest"]).unwrap())
        .unwrap();
    let mut lock = serde_json::to_value(pin).unwrap();
    assert!(lock.get("docs").is_none());
    assert_eq!(lock["manifest"], entry["manifest"]);
    assert_eq!(
        serde_json::from_value::<ReleasePin>(lock.clone()).unwrap(),
        *pin
    );
    lock["docs"] = entry["docs"].clone();
    assert!(serde_json::from_value::<ReleasePin>(lock).is_err());
}

#[test]
fn reviewed_docs_stay_out_of_downloads_and_pin_comparisons() {
    let mut package = record();
    let history = parse(&package).unwrap();
    let mut fixture = Fixture::new();
    fixture.publish(&package["releases"][0]["manifest"]);
    let verified = resolve(&fixture, reviewed(&history)).unwrap();
    assert_eq!(verified.downloads.len(), 3);
    package["releases"][0]["docs"]["plugins"]["report"]["files"][0]["sha256"] =
        json!("c".repeat(64));
    let revised = parse(&package).unwrap();
    assert_ne!(history.releases[0].docs(), revised.releases[0].docs());
    let replay = verified
        .pin
        .replay(reviewed(&revised), verified.downloads)
        .unwrap();
    assert_eq!(replay.pin, *history.releases[0].pin());
}

#[test]
fn uploaded_manifest_rejects_a_different_peeled_commit() {
    let mut package = record();
    package["releases"][0]["docs"]["sourceCommit"] = json!("c".repeat(40));
    let history = parse(&package).unwrap();
    let mut fixture = Fixture::new();
    fixture.publish(&package["releases"][0]["manifest"]);
    assert_eq!(
        resolve(&fixture, reviewed(&history)).unwrap_err(),
        "tag does not match the reviewed docs sourceCommit"
    );
    assert!(fixture.downloads.borrow().is_empty());
}

#[test_case(false; "plugins without docsDir")]
#[test_case(true; "model only")]
fn omission_needs_no_license_or_evidence(model_only: bool) {
    let mut package: Value = serde_json::from_str(HISTORY).unwrap();
    let entry = &mut package["releases"][0];
    let manifest = entry["manifest"].as_object_mut().unwrap();
    drop(manifest.remove("license"));
    if model_only {
        drop(manifest.remove("plugins"));
        entry["assets"].as_array_mut().unwrap().truncate(1);
    }
    let history = parse(&package).unwrap();
    let release = history.release(REQUEST.tag).unwrap();
    assert!(release.docs().is_none());
    assert_eq!(
        serde_json::to_value(&release.pin().manifest).unwrap(),
        package["releases"][0]["manifest"]
    );
    package["releases"][0]["docs"] = json!({"sourceCommit": "b".repeat(40), "plugins": {}});
    assert!(parse(&package).unwrap_err().contains("exactly the plugins"));
}

#[test]
fn documented_names_must_be_distinct_ignoring_case() {
    let mut package = record();
    let entry = &mut package["releases"][0];
    entry["manifest"]["plugins"][1]["name"] = json!("Report");
    entry["manifest"]["plugins"][1]["docsDir"] = json!("docs/check");
    entry["docs"]["plugins"]["Report"] = entry["docs"]["plugins"]["report"].clone();
    assert_eq!(
        parse(&package).unwrap_err(),
        "ambiguous plugin names with docsDir"
    );
}

#[test_case("/docs", "missing docs"; "no evidence")]
#[test_case("/docs/plugins/report", "exactly the plugins"; "missing plugin")]
#[test_case("/docs/sourceCommit", "sourceCommit"; "no uploaded manifest commit")]
#[test_case("/manifest/plugins/0/docsDir", "exactly the plugins"; "undeclared evidence")]
#[test_case("/manifest/license", "license"; "missing license")]
fn required_evidence_and_attribution(path: &str, message: &str) {
    let mut package = record();
    let (parent, key) = path.rsplit_once('/').unwrap();
    let object = package["releases"][0].pointer_mut(parent).unwrap();
    drop(object.as_object_mut().unwrap().remove(key).unwrap());
    let error = parse(&package).unwrap_err();
    assert!(error.contains(message), "{error}");
}

#[test_case("/tag", json!("latest"), "exact GitHub release tag"; "floating tag")]
#[test_case("/tag", json!("v1.x"), "exact GitHub release tag"; "version range")]
#[test_case("/manifest/description", Value::Null, "invalid type"; "null description")]
#[test_case("/manifest/license", json!(" "), "package information"; "blank license")]
#[test_case("/manifest/authors", json!([" "]), "package information"; "blank author")]
#[test_case("/manifest/authors", json!([]), "package information"; "no authors")]
#[test_case("/manifest/version", json!(format!("{}.0.0", "1".repeat(97))), "100 characters"; "long version")]
#[test_case("/manifest/version", json!("1.2.x"), "package information"; "nonnumeric version")]
#[test_case("/manifest/plugins/0/name", json!("a".repeat(101)), "100 characters"; "long plugin name")]
#[test_case("/manifest/plugins/0/docsDir", Value::Null, "invalid docsDir"; "null directory")]
#[test_case("/manifest/plugins/0/install", json!("run"), "unknown field"; "unknown plugin field")]
#[test_case("/manifest/plugins/1/docsDir", json!("Docs/check"), "capitalization"; "directory prefix alias")]
#[test_case("/manifest/plugins/1/docsDir", json!("docs/check"), "exactly the plugins"; "one missing plugin")]
#[test_case("/metadata", json!({"commit":"c".repeat(40),"size":1,"sha256":"a".repeat(64)}), "sourceCommit"; "tagged manifest commit disagrees")]
#[test_case("/docs", Value::Null, "incorrect document shape"; "null evidence")]
#[test_case("/docs/sourceCommit", json!("A".repeat(40)), "sourceCommit"; "uppercase commit")]
#[test_case("/docs/sourceCommit", json!("b".repeat(39)), "sourceCommit"; "short commit")]
#[test_case("/docs/sourceCommit", Value::Null, "invalid type"; "null commit")]
#[test_case("/docs/tag", json!("other"), "unknown field"; "unknown docs field")]
#[test_case("/docs/plugins", json!({"Report":{"files":[file("index.md",1)]}}), "exactly the plugins"; "case sensitive id")]
#[test_case("/docs/plugins/extra", json!({"files":[file("index.md",1)]}), "exactly the plugins"; "extra plugin")]
#[test_case("/docs/plugins/report", Value::Null, "invalid type"; "null inventory")]
#[test_case("/docs/plugins/report/name", json!("other"), "unknown field"; "unknown inventory field")]
#[test_case("/docs/plugins/report/files", Value::Null, "invalid type"; "null files")]
#[test_case("/docs/plugins/report/files", json!([["index.md",1,"a".repeat(64)]]), "incorrect document shape"; "positional file")]
#[test_case("/docs/plugins/report/files/0/url", json!("other"), "unknown field"; "unknown file field")]
#[test_case("/docs/plugins/report/files/0/path", Value::Null, "invalid type"; "null file path")]
#[test_case("/docs/plugins/report/files/0/size", json!(0), "size"; "empty file")]
#[test_case("/docs/plugins/report/files/0/size", json!(512 * 1024 + 1), "size"; "large markdown")]
#[test_case("/docs/plugins/report/files/0/size", json!(u64::MAX), "size"; "extreme size")]
#[test_case("/docs/plugins/report/files/0/size", json!(true), "invalid type"; "boolean size")]
#[test_case("/docs/plugins/report/files/0/sha256", json!("a".repeat(63)), "SHA-256"; "short digest")]
#[test_case("/docs/plugins/report/files/0/sha256", json!("A".repeat(64)), "SHA-256"; "uppercase digest")]
#[test_case("/docs/plugins/report/files/0/sha256", json!("g".repeat(64)), "SHA-256"; "non hex digest")]
#[test_case("/docs/plugins/report/files/0/sha256", Value::Null, "invalid type"; "null digest")]
fn invalid_review(path: &str, value: Value, message: &str) {
    let mut package = record();
    let (parent, key) = path.rsplit_once('/').unwrap();
    package["releases"][0].pointer_mut(parent).unwrap()[key] = value;
    let error = parse(&package).unwrap_err();
    assert!(error.contains(message), "{error}");
}

#[test_case(&[], "missing index.md"; "empty inventory")]
#[test_case(&["Index.md"], "missing index.md"; "case sensitive index")]
#[test_case(&["sub/index.md"], "missing index.md"; "nested index only")]
#[test_case(&["index.md", "a.md"], "strictly sorted"; "unsorted")]
#[test_case(&["index.md", "index.md"], "strictly sorted"; "duplicate")]
#[test_case(&["../a.md", "index.md"], "file path"; "traversal")]
#[test_case(&["/a.md", "index.md"], "file path"; "absolute")]
#[test_case(&["a.md/", "index.md"], "file path"; "file trailing slash")]
#[test_case(&["a\\b.md", "index.md"], "file path"; "backslash")]
#[test_case(&["COM9.png", "index.md"], "file path"; "device")]
#[test_case(&["A.md", "a.md", "index.md"], "file path"; "case collision")]
#[test_case(&["A/one.md", "a/two.md", "index.md"], "file path"; "prefix case collision")]
#[test_case(&["a.md", "a.md/b.md", "index.md"], "file path"; "file used as directory")]
#[test_case(&["a.md", "a/index.md", "index.md"], "Markdown route"; "duplicate route")]
#[test_case(&["A.md", "a/index.md", "index.md"], "Markdown route"; "case folded route")]
#[test_case(&["a.svg", "index.md"], "extension"; "unsupported image")]
#[test_case(&["a.MD", "index.md"], "extension"; "uppercase extension")]
fn invalid_inventory(paths: &[&str], message: &str) {
    let mut package = record();
    package["releases"][0]["docs"]["plugins"]["report"]["files"] =
        Value::Array(paths.iter().map(|path| file(path, 1)).collect());
    let error = parse(&package).unwrap_err();
    assert!(error.contains(message), "{error}");
}

#[test_case("docs", "docs/", json!([file("a.md", 1), file("index.md", 1)]), json!([file("a.md", 1), file("index.md", 1)]), true; "shared directory agrees")]
#[test_case("docs", "docs/", json!([file("a.md", 1), file("index.md", 1)]), json!([file("index.md", 1)]), false; "shared directory omits file")]
#[test_case("docs", "docs/", json!([file("index.md", 1)]), json!([file("index.md", 2)]), false; "shared file size differs")]
#[test_case("docs", "docs/", json!([file("index.md", 1)]), json!([{"path": "index.md", "size": 1, "sha256": "c".repeat(64)}]), false; "shared file digest differs")]
#[test_case("docs", "docs/sub/", json!([file("index.md", 1), file("sub/index.md", 2), file("sub/page.md", 3), file("submarine.md", 4)]), json!([file("index.md", 2), file("page.md", 3)]), true; "complete nested subtree")]
#[test_case("docs", "docs/sub", json!([file("index.md", 1)]), json!([file("index.md", 1)]), false; "parent omits nested subtree")]
#[test_case("docs", "docs/sub", json!([file("index.md", 1), file("sub/index.md", 1), file("sub/page.md", 1)]), json!([file("index.md", 1)]), false; "nested inventory omits parent file")]
#[test_case("docs", "docs/sub", json!([file("index.md", 1), file("sub/index.md", 1)]), json!([file("index.md", 2)]), false; "nested file size differs")]
#[test_case("docs", "docs/sub", json!([file("index.md", 1), file("sub/index.md", 1)]), json!([{"path": "index.md", "size": 1, "sha256": "c".repeat(64)}]), false; "nested file digest differs")]
#[test_case("docs", "docs/sub", json!([file("index.md", 1), file("sub/Page.md", 1), file("sub/index.md", 1)]), json!([file("index.md", 1), file("page.md", 1)]), false; "nested file spelling differs")]
#[test_case("docs", "docs/sub", json!([file("Sub/index.md", 1), file("index.md", 1)]), json!([file("index.md", 1)]), false; "nested directory spelling differs")]
#[test_case("docs", "docs/sub.png", json!([file("index.md", 1), file("sub.png", 1)]), json!([file("index.md", 1)]), false; "nested directory is a file")]
#[test_case("docs", "docs/sub.png/deeper", json!([file("index.md", 1), file("sub.png", 1)]), json!([file("index.md", 1)]), false; "ancestor of nested directory is a file")]
#[test_case("docs", "docs-extra", json!([file("index.md", 1)]), json!([file("index.md", 2)]), true; "directory prefix without component boundary")]
fn overlapping_inventories(
    report_dir: &str,
    check_dir: &str,
    report_files: Value,
    check_files: Value,
    valid: bool,
) {
    let mut package = record();
    let entry = &mut package["releases"][0];
    entry["manifest"]["plugins"][0]["docsDir"] = json!(report_dir);
    entry["manifest"]["plugins"][1]["docsDir"] = json!(check_dir);
    refresh_manifest_digest(entry);
    entry["docs"]["plugins"]["report"]["files"] = report_files;
    entry["docs"]["plugins"]["check-service"]["files"] = check_files;
    let result = parse(&package);
    if valid {
        assert!(result.is_ok(), "{result:?}");
    } else {
        let error = result.unwrap_err();
        assert!(error.contains("overlapping docs inventories"), "{error}");
    }
}

#[test_case(2 * 1024 * 1024, true; "maximum image")]
#[test_case(2 * 1024 * 1024 + 1, false; "one excess byte")]
fn permitted_file_types_and_sizes(size: u64, valid: bool) {
    let mut package = record();
    package["releases"][0]["docs"]["plugins"]["report"]["files"] = json!([
        file("guides/setup.md", 10),
        file("images/a.gif", 1),
        file("images/b.jpeg", 2),
        file("images/c.jpg", 3),
        file("images/d.png", 4),
        file("images/e.webp", size),
        file("index.md", 512 * 1024)
    ]);
    let result = parse(&package);
    if valid {
        assert_eq!(
            result.unwrap().releases[0].docs().unwrap().plugins["report"]
                .files
                .len(),
            7
        );
    } else {
        assert!(result.unwrap_err().contains("file size"));
    }
}

#[test_case("docs/check", 127, None; "128 files across plugins")]
#[test_case("docs/check", 128, Some("128 files"); "129 files across plugins")]
#[test_case("docs/report", 64, None; "128 files from shared directory")]
#[test_case("docs/report", 65, Some("128 files"); "130 files from shared directory")]
fn release_file_limit(check_dir: &str, file_count: usize, error: Option<&str>) {
    let mut package = record();
    let entry = &mut package["releases"][0];
    entry["manifest"]["plugins"][1]["docsDir"] = json!(check_dir);
    let mut files = vec![file("index.md", 1)];
    files.extend((1..file_count).map(|n| file(&format!("page-{n:03}.md"), 1)));
    let inventory = json!({"files": files});
    if check_dir == "docs/report" {
        entry["docs"]["plugins"]["report"] = inventory.clone();
    }
    entry["docs"]["plugins"]["check-service"] = inventory;
    let result = parse(&package);
    if let Some(message) = error {
        assert!(result.unwrap_err().contains(message));
    } else {
        assert!(result.is_ok());
    }
}

#[test_case("docs/check", 0, 0; "8 MiB across plugins")]
#[test_case("docs/check", 0, 1; "one excess byte across plugins")]
#[test_case("docs/report", 0, 0; "8 MiB from shared directory")]
#[test_case("docs/report", 1, 1; "two excess bytes from shared directory")]
fn release_size_limit(check_dir: &str, report_excess: u64, check_excess: u64) {
    let mut package = record();
    let entry = &mut package["releases"][0];
    entry["manifest"]["plugins"][1]["docsDir"] = json!(check_dir);
    let inventory = json!({"files": [
        file("index.md", 512 * 1024),
        file("one.png", 2 * 1024 * 1024),
        file("two.png", 1536 * 1024)
    ]});
    entry["docs"]["plugins"]["report"] = inventory.clone();
    entry["docs"]["plugins"]["check-service"] = inventory;
    entry["docs"]["plugins"]["report"]["files"][2]["size"] = json!(1536 * 1024 + report_excess);
    entry["docs"]["plugins"]["check-service"]["files"][2]["size"] =
        json!(1536 * 1024 + check_excess);
    let result = parse(&package);
    if report_excess + check_excess == 0 {
        assert!(result.is_ok());
    } else {
        assert_eq!(result.unwrap_err(), "release docs exceed 8 MiB");
    }
}
