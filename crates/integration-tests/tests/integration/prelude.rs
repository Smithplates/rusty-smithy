use rusty_smithy_ast::SimpleType;
use rusty_smithy_interpreter::{
    DiagnosticKind, MetadataValue, Model, ResolvedShape, Severity, assemble,
    assemble_with_diagnostics, is_prelude_id, prelude,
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

#[test_case("http", &DiagnosticKind::DuplicateShape("smithy.api#http".into()); "exact ID")]
#[test_case("Http", &DiagnosticKind::ShapeCaseCollision("smithy.api#Http".into(), "smithy.api#http".into()); "case variant")]
fn rejected_prelude_declaration_cannot_supply_metadata_members(
    name: &str,
    declaration_error: &DiagnosticKind,
) {
    let source = format!(
        "$version: \"2.0\"\nmetadata ref = [http$uri, {name}$fake]\n\
         namespace smithy.api\nstructure {name} {{ fake: String }}"
    );
    let document = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("redeclared.smithy", &document)]);
    assert!(report.model.is_none());
    let [duplicate, unknown] = report.diagnostics.as_slice() else {
        panic!("expected two diagnostics, got {:?}", report.diagnostics);
    };
    assert_eq!(&duplicate.kind, declaration_error);
    assert_eq!(
        unknown.kind,
        DiagnosticKind::UnknownMetadataTarget(format!("smithy.api#{name}$fake"))
    );
    assert_eq!(
        &source[unknown.primary.span.clone()],
        format!("{name}$fake")
    );
}

#[test_case("smithy.api", "Required", "required"; "shape name case")]
#[test_case("Smithy.API", "required", "required"; "namespace case")]
#[test_case("Smithy.API", "Required", "required"; "namespace and shape name case")]
#[test_case("smithy.api", "traitdiffrule", "TraitDiffRule"; "private shape name case")]
fn rejects_case_insensitive_prelude_declaration(namespace: &str, name: &str, canonical: &str) {
    let source = format!("$version: \"2.0\"\nnamespace {namespace}\nstring {name}");
    let document = parse_document(&source).unwrap();
    let error = assemble(&[("collision.smithy", &document)]).unwrap_err();
    assert_eq!(&source[error.span], name);
    assert_eq!(
        error.message,
        format!(
            "case-insensitive shape ID collision: {namespace}#{name} and smithy.api#{canonical}"
        )
    );
}

#[test_case("smithy.api#Required", "smithy.api#required"; "shape name case")]
#[test_case("Smithy.API#required", "smithy.api#required"; "namespace case")]
#[test_case("Smithy.API#Required", "smithy.api#required"; "namespace and shape name case")]
#[test_case("smithy.api#traitdiffrule", "smithy.api#TraitDiffRule"; "private shape name case")]
#[test_case("smithy.api#TraitDiffRule", "smithy.api#TraitDiffRule"; "exact private ID")]
fn rejects_reserved_prelude_declaration_in_serialization(id: &str, canonical: &str) {
    let json = format!(r#"{{"smithy":"2.0","shapes":{{"{id}":{{"type":"string"}}}}}}"#);
    let expected = format!("invalid user shape ID: {id}");
    assert_eq!(from_json_ast(&json).unwrap_err(), expected);

    let model = Model {
        shapes: [(id.to_owned(), ResolvedShape::Simple(SimpleType::String))].into(),
        metadata: std::collections::BTreeMap::new(),
        traits: std::collections::BTreeMap::new(),
    };
    let aggregate_result = if id == canonical {
        Ok(())
    } else {
        Err(DiagnosticKind::ShapeCaseCollision(
            id.into(),
            canonical.into(),
        ))
    };
    assert_eq!(model.validate_aggregates(), aggregate_result);
    assert_eq!(to_json_ast(&model).unwrap_err(), expected);
    assert_eq!(to_idl(&model).unwrap_err(), expected);
}

#[test_case("example", "Required"; "same name in another namespace")]
#[test_case("Smithy.API", "Record"; "unreserved name in case variant namespace")]
fn accepts_unreserved_prelude_like_declaration(namespace: &str, name: &str) {
    let source = format!("$version: \"2.0\"\nnamespace {namespace}\nstring {name}");
    let document = parse_document(&source).unwrap();
    let model = assemble(&[("unreserved.smithy", &document)]).unwrap();
    assert!(model.shapes.contains_key(&format!("{namespace}#{name}")));
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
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

#[test_case(""; "unused import")]
#[test_case("structure Record { value: TraitDiffRule }\n"; "used import")]
fn rejects_private_import_outside_defining_namespace(body: &str) {
    let id = "smithy.api#TraitDiffRule";
    let source = format!("$version: \"2.0\"\nnamespace example\nuse {id}\n{body}");
    let document = parse_document(&source).unwrap();
    let files = [("import.smithy", &document)];
    let report = assemble_with_diagnostics(&files);
    let (unknown, targets) = report.diagnostics.split_first().unwrap();
    assert_eq!(unknown.kind, DiagnosticKind::UnknownImport(id.into()));
    assert_eq!(unknown.severity(), Severity::Warning);
    assert_eq!(&source[unknown.primary.span.clone()], id);
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.span, unknown.primary.span);
    assert_eq!(strict.message, format!("unknown import {id}"));

    assert_eq!(report.model.is_some(), body.is_empty());
    if body.is_empty() {
        assert_eq!(targets, []);
    } else {
        let [target] = targets else {
            panic!("expected one target diagnostic, got {targets:?}");
        };
        assert_eq!(target.kind, DiagnosticKind::UnknownTarget(id.into()));
        assert_eq!(&source[target.primary.span.clone()], "TraitDiffRule");
        assert_eq!(target.related.as_ref(), Some(&unknown.primary));
    }
}

#[test]
fn rejects_imported_prelude_trait_as_data_at_use_site() {
    let source = "$version: \"2.0\"\n// café\nnamespace example\nuse smithy.api#required\n\
                  structure Record { value: required }";
    let document = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("import.smithy", &document)]);
    let [target] = report.diagnostics.as_slice() else {
        panic!(
            "expected one target diagnostic, got {:?}",
            report.diagnostics
        );
    };
    assert_eq!(
        target.kind,
        DiagnosticKind::TraitTarget("smithy.api#required".into())
    );
    assert_eq!(target.primary.span.start, source.rfind("required").unwrap());
    assert_eq!(&source[target.primary.span.clone()], "required");
    let related = target.related.as_ref().unwrap();
    assert_eq!(related.source, "import.smithy");
    assert_eq!(&source[related.span.clone()], "smithy.api#required");
    assert!(report.model.is_none());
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
#[test_case("example", "smithy.api#required", "trait definition smithy.api#required cannot be a member target"; "absolute trait as data")]
#[test_case("smithy.api", "required", "trait definition smithy.api#required cannot be a member target"; "trait as data in defining namespace")]
#[test_case("example", "string", "unknown target example#string"; "relative case mismatch")]
#[test_case("example", "smithy.api#string", "unknown target smithy.api#string"; "absolute shape name case mismatch")]
#[test_case("example", "Smithy.API#String", "unknown target Smithy.API#String"; "absolute namespace case mismatch")]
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
