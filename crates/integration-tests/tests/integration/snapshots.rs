use rusty_smithy_ast::{NodeKind, StatementKind};
use rusty_smithy_interpreter::{
    AssembledModel, DiagnosticKind, MetadataValue, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{
    ModelSnapshot, from_json_ast, json_ast_to_idl, to_json_ast, to_json_writer,
};
use test_case::test_case;

#[test_case(true; "apply before owner")]
#[test_case(false; "apply after owner")]
fn joint_assembly_preserves_json_application_order(first: bool) {
    let owner = r#""ns#S":{"type":"structure","members":{
        "x":{"target":"smithy.api#String","traits":{"smithy.api#tags":["inline"]}}}}"#;
    let apply = r#""ns#S$x":{"type":"apply","traits":{"smithy.api#tags":["external"]}}"#;
    let entries = if first {
        [apply, owner]
    } else {
        [owner, apply]
    };
    let json = format!(r#"{{"smithy":"2","shapes":{{{}}}}}"#, entries.join(","));
    let files = json_ast_to_idl(&json).unwrap();
    let doc = parse_document(&files["ns.smithy"]).unwrap();
    assert_eq!(
        assemble(&[("model", &doc)]).unwrap(),
        from_json_ast(&json).unwrap()
    );
}

#[test]
fn joint_assembly_defers_integer_enum_values_to_imports() {
    let json = r#"{"smithy":"2","shapes":{"ns#N":{"type":"intEnum","members":{
        "X":{"target":"smithy.api#Unit"}}}}}"#;
    let files = json_ast_to_idl(json).unwrap();
    let doc = parse_document(&files["ns.smithy"]).unwrap();
    assert!(assemble(&[("model", &doc)]).is_err());
    let import = parse_document("namespace other\napply ns#N$X @enumValue(7)").unwrap();
    let model = assemble(&[("model", &doc), ("import", &import)]).unwrap();
    assert_eq!(
        model.traits["ns#N$X"]["smithy.api#enumValue"],
        MetadataValue::Number("7".into())
    );
}

#[test_case(false; "single declaration")]
#[test_case(true; "reconciled declarations")]
fn immutable_and_ordinary_writers_agree(repeated: bool) {
    let doc = parse_document(
        "$version: \"2.1\"\nmetadata amount = 1.2300e5\nnamespace sample\n\
         @trait(selector: \"structure > member:test(> string)\") structure text {}\n\
         @mixin structure Base { @text value: String }\nstructure Record with [Base] {}",
    )
    .unwrap();
    let mut files = vec![("first", &doc)];
    if repeated {
        files.push(("second", &doc));
    }
    let report = assemble_with_diagnostics(&files);
    let (assembled, diagnostics) = AssembledModel::assemble(&files);
    assert_eq!(report.diagnostics, diagnostics);
    let snapshot = ModelSnapshot::from(assembled.unwrap());
    let expected = to_json_ast(&report.model.unwrap()).unwrap();
    assert_eq!(snapshot.to_json_ast().unwrap(), expected);
    assert_eq!(
        snapshot.to_json_value().unwrap(),
        rusty_smithy_serialization::parse_json_value(&expected).unwrap()
    );
    let inspected = ModelSnapshot::inspect(&expected).unwrap();
    assert_eq!(inspected.error(), None);
    assert_eq!(inspected.to_json_ast().unwrap(), expected);
}

#[test]
fn successful_assembly_does_not_certify_node_syntax() {
    let mut doc = parse_document("metadata value = 1").unwrap();
    let StatementKind::Metadata { value, .. } = &mut doc.statements[0].kind else {
        unreachable!()
    };
    value.kind = NodeKind::Number("01".into());
    let (assembled, _) = AssembledModel::assemble(&[("constructed", &doc)]);
    let snapshot = ModelSnapshot::from(assembled.unwrap());
    assert_eq!(
        snapshot.to_json_ast(),
        Err("invalid node number: 01".into())
    );
}

#[test]
fn failed_empty_apply_is_not_lost_when_decoding_a_projection() {
    let snapshot = ModelSnapshot::inspect(
        r#"{"smithy":"2.0","shapes":{"ns#S":{"type":"structure"},
            "ns#S$missing":{"type":"apply","traits":{}}}}"#,
    )
    .unwrap();
    let error = "unknown trait target ns#S$missing";
    assert_eq!(snapshot.error(), Some(error));
    assert_eq!(snapshot.to_json_ast(), Err(error.into()));
    assert_eq!(snapshot.to_json_value(), Err(error.into()));
}

#[test]
fn consuming_a_snapshot_discards_selector_evidence() {
    let doc = parse_document(
        "namespace sample\n@trait(selector: \"string\") structure text {}\n@text string Name",
    )
    .unwrap();
    let (assembled, _) = AssembledModel::assemble(&[("model", &doc)]);
    let snapshot = ModelSnapshot::from(assembled.unwrap());
    assert!(snapshot.to_json_ast().is_ok());
    let mut model = snapshot.into_model();
    let definition = model.traits.get_mut("sample#text").unwrap();
    let MetadataValue::Object(fields) = definition.get_mut("smithy.api#trait").unwrap() else {
        unreachable!()
    };
    drop(fields.insert("selector".into(), MetadataValue::String("integer".into())));
    let expected = model.validate_trait_selectors().unwrap_err().to_string();
    assert_eq!(to_json_ast(&model), Err(expected.clone()));
    let mut bytes = Vec::new();
    assert_eq!(
        to_json_writer(&mut bytes, &model).unwrap_err().to_string(),
        expected
    );
    assert_eq!(bytes.as_slice(), b"");
}

fn service_document(prefix: &str) -> rusty_smithy_ast::Document {
    use std::fmt::Write;
    let mut text = prefix.to_owned();
    for index in 0..512 {
        writeln!(text, "\nstructure Item{index} {{ @required name: String }}").unwrap();
    }
    parse_document(&text).unwrap()
}

#[test]
fn aggregate_errors_still_precede_selector_failures_on_large_models() {
    let doc = service_document(
        "namespace sample\n@trait(selector: \"string\") structure text {}\n\
         @text integer Count\nunion Empty {}",
    );
    let files = [("large", &doc)];
    let (model, diagnostics) = AssembledModel::assemble(&files);
    assert!(model.is_none());
    let [aggregate, selector] = &diagnostics[..] else {
        panic!("{diagnostics:?}");
    };
    assert_eq!(
        aggregate.kind,
        DiagnosticKind::EmptyUnion("sample#Empty".into())
    );
    assert!(
        matches!(&selector.kind, DiagnosticKind::InvalidTraitTarget { target, .. }
        if target == "sample#Count")
    );
    assert_eq!(assemble(&files).unwrap_err().span, aggregate.primary.span);
}

#[test]
fn concurrent_first_writes_match_the_checked_model() {
    let doc = service_document("namespace sample");
    let (model, _) = AssembledModel::assemble(&[("large", &doc)]);
    let snapshot = ModelSnapshot::from(model.unwrap());
    let expected = to_json_ast(snapshot.model()).unwrap();
    std::thread::scope(|scope| {
        let compact = scope.spawn(|| snapshot.to_json_ast().unwrap());
        let pretty = snapshot.to_pretty_json_ast().unwrap();
        assert_eq!(compact.join().unwrap(), expected);
        assert_eq!(from_json_ast(&pretty).unwrap(), *snapshot.model());
    });
}
