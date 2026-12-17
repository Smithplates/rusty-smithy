use rusty_smithy_interpreter::{MetadataValue, ResolvedShape, assemble, is_prelude_id, prelude};
use rusty_smithy_parser::parse_document;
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

#[test_case("TraitDiffRule", "unknown target example#TraitDiffRule"; "private name does not fall back")]
#[test_case("smithy.api#TraitDiffRule", "unknown target smithy.api#TraitDiffRule"; "absolute private target")]
#[test_case("required", "trait definition smithy.api#required cannot be a member target"; "trait as data")]
fn rejects_restricted_target(target: &str, message: &str) {
    let source =
        format!("$version: \"2.0\"\nnamespace example\nstructure Record {{ value: {target} }}");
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
    assert!(uri.traits.contains(r#""smithy.api#required":{}"#));
    assert!(
        uri.traits
            .contains(r#""smithy.api#documentation":"The URI pattern"#)
    );
    let target = prelude::lookup(uri.target).unwrap();
    assert!(!target.is_public);
    assert!(target.traits.contains(r#""smithy.api#length":{"min":1}"#));
}
