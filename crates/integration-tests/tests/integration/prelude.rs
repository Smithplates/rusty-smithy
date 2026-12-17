use rusty_smithy_interpreter::{
    DiagnosticKind, MetadataValue, ResolvedShape, assemble, assemble_with_diagnostics,
    is_prelude_id, prelude,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

#[test]
fn resolves_metadata_and_local_shadow_like_java() {
    let document = parse_document(include_str!("../../fixtures/prelude/public.smithy")).unwrap();
    let model = assemble(&[("public.smithy", &document)]).unwrap();
    let MetadataValue::Array(refs) = &model.metadata["refs"] else {
        panic!("expected references");
    };
    let ResolvedShape::Structure(members) = &model.shapes["example#Record"] else {
        panic!("expected structure");
    };
    let projection = refs
        .iter()
        .map(|value| match value {
            MetadataValue::String(id) => id.as_str(),
            _ => panic!("expected resolved ID"),
        })
        .chain(members.iter().map(|member| member.target.as_str()));
    assert!(projection.eq(include_str!("../../fixtures/prelude/expected.txt").lines()));
}

#[test_case("TraitDiffRule"; "private helper")]
#[test_case("smithy.api#TraitDiffRule$change"; "member of private helper")]
#[test_case("http$missing"; "missing trait member")]
#[test_case("required$member"; "empty trait")]
#[test_case("Required"; "case sensitive trait name")]
#[test_case("smithy.protocols#idx"; "protocol model is separate")]
fn rejects_metadata_reference(reference: &str) {
    let source = format!("$version: \"2.0\"\nmetadata ref = {reference}");
    let document = parse_document(&source).unwrap();
    let error = assemble(&[("metadata.smithy", &document)]).unwrap_err();
    assert_eq!(&source[error.span], reference);
    assert!(error.message.starts_with("unknown metadata target "));
}

#[test]
fn rejected_prelude_declaration_cannot_supply_metadata_members() {
    let source = "$version: \"2.0\"\nmetadata ref = [http$uri, http$fake]\n\
                  namespace smithy.api\nstructure http { fake: String }";
    let document = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("redeclared.smithy", &document)]);
    assert!(report.model.is_none());
    let [duplicate, unknown] = report.diagnostics.as_slice() else {
        panic!("expected two diagnostics, got {:?}", report.diagnostics);
    };
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateShape("smithy.api#http".into())
    );
    assert_eq!(
        unknown.kind,
        DiagnosticKind::UnknownMetadataTarget("smithy.api#http$fake".into())
    );
    assert_eq!(&source[unknown.primary.span.clone()], "http$fake");
}

#[test_case("", "TraitDiffRule"; "relative")]
#[test_case("", "smithy.api#TraitDiffRule"; "absolute")]
#[test_case("use smithy.api#TraitDiffRule\n", "TraitDiffRule"; "imported")]
fn resolves_private_data_in_defining_namespace(import: &str, target: &str) {
    let source = format!(
        "$version: \"2.0\"\nnamespace smithy.api\n{import}structure Record {{ value: {target} }}"
    );
    let document = parse_document(&source).unwrap();
    let model = assemble(&[("private.smithy", &document)]).unwrap();
    let ResolvedShape::Structure(members) = &model.shapes["smithy.api#Record"] else {
        panic!("expected structure");
    };
    assert_eq!(members[0].target, "smithy.api#TraitDiffRule");
    let files = to_idl(&model).unwrap();
    let (name, source) = files.first_key_value().unwrap();
    let document = parse_document(source).unwrap();
    assert_eq!(assemble(&[(name, &document)]).unwrap(), model);
}

#[test_case("smithy.api", "TraitDiffRule", None; "private in defining namespace")]
#[test_case("example", "TraitDiffRule", Some("unknown target smithy.api#TraitDiffRule for example#Record$value"); "private outside defining namespace")]
#[test_case("smithy.api", "required", Some("trait smithy.api#required cannot be a data target for smithy.api#Record$value"); "trait in defining namespace")]
fn enforces_prelude_target_visibility_in_json(namespace: &str, target: &str, error: Option<&str>) {
    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{"{namespace}#Record":{{"type":"structure","members":{{"value":{{"target":"smithy.api#{target}"}}}}}}}}}}"#
    );
    let result = from_json_ast(&json);
    if let Some(expected) = error {
        assert_eq!(result.unwrap_err(), expected);
    } else {
        let model = result.unwrap();
        assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    }
}

#[test]
fn rejects_private_import_outside_defining_namespace() {
    let source = "namespace example\nuse smithy.api#TraitDiffRule";
    let document = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("import.smithy", &document)]);
    let [unknown] = report.diagnostics.as_slice() else {
        panic!("expected one diagnostic, got {:?}", report.diagnostics);
    };
    assert_eq!(
        unknown.kind,
        DiagnosticKind::UnknownImport("smithy.api#TraitDiffRule".into())
    );
}

#[test]
fn rejects_private_metadata_even_with_defining_namespace() {
    let document = parse_document("metadata ref = TraitDiffRule\nnamespace smithy.api").unwrap();
    let report = assemble_with_diagnostics(&[("metadata.smithy", &document)]);
    let [unknown] = report.diagnostics.as_slice() else {
        panic!("expected one diagnostic, got {:?}", report.diagnostics);
    };
    assert_eq!(
        unknown.kind,
        DiagnosticKind::UnknownMetadataTarget("smithy.api#TraitDiffRule".into())
    );
}

#[test_case("example", "TraitDiffRule", "unknown target example#TraitDiffRule"; "private name does not fall back")]
#[test_case("example", "smithy.api#TraitDiffRule", "unknown target smithy.api#TraitDiffRule"; "absolute private target")]
#[test_case("example", "required", "trait definition smithy.api#required cannot be a member target"; "trait as data")]
#[test_case("smithy.api", "required", "trait definition smithy.api#required cannot be a member target"; "trait as data in defining namespace")]
fn rejects_restricted_target(namespace: &str, target: &str, message: &str) {
    let source =
        format!("$version: \"2.0\"\nnamespace {namespace}\nstructure Record {{ value: {target} }}");
    let document = parse_document(&source).unwrap();
    let error = assemble(&[("restricted.smithy", &document)]).unwrap_err();
    assert_eq!(&source[error.span], target);
    assert_eq!(error.message, message);
}

#[test_case("PrimitiveBoolean", "boolean", true, false; "primitive kind")]
#[test_case("default", "document", true, true; "document trait")]
#[test_case("tags", "list", true, true; "list trait")]
#[test_case("Severity", "enum", false, false; "private enum")]
fn records_definition(name: &str, kind: &str, public: bool, is_trait: bool) {
    let id = format!("smithy.api#{name}");
    assert!(is_prelude_id(&id));
    let shape = prelude::lookup(&id).unwrap();
    assert_eq!(
        (shape.kind, shape.is_public, shape.is_trait),
        (kind, public, is_trait)
    );
}

#[test]
fn retains_required_trait_member_and_private_constraint() {
    let http = prelude::lookup("smithy.api#http").unwrap();
    let uri = http
        .members
        .iter()
        .find(|member| member.name == "uri")
        .unwrap();
    assert_eq!(uri.traits, r#"{"smithy.api#required":{}}"#);
    let target = prelude::lookup(uri.target).unwrap();
    assert!(!target.is_public);
    assert!(target.traits.contains(r#""smithy.api#length":{"min":1}"#));
}
