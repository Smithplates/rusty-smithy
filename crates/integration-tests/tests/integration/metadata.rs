//! Resolve and merge metadata independently of file-local shape lookup.

use rusty_smithy_interpreter::{MetadataValue as Value, assemble};
use rusty_smithy_parser::parse_document;

#[test]
fn uses_prelude_for_bare_metadata_ids_only() {
    let types = parse_document("namespace other\nstring String").unwrap();
    for scope in ["string String", "use other#String"] {
        let document = parse_document(&format!(
            "metadata data = {{ String: String, literal: \"String\" }}\nnamespace test\n{scope}"
        ))
        .unwrap();
        let model = assemble(&[("main", &document), ("types", &types)]).unwrap();
        let Value::Object(values) = &model.metadata["data"] else {
            panic!("expected object");
        };
        assert_eq!(values["String"], Value::String("smithy.api#String".into()));
        assert_eq!(values["literal"], Value::String("String".into()));
    }
}

#[test]
fn reports_unknown_nested_reference_at_its_spelling() {
    for id in ["Missing", "other#Missing", "test#S$absent"] {
        let source =
            format!("// café\nmetadata x=[{{key:{id}}}]\nnamespace test\nstructure S {{}}");
        let document = parse_document(&source).unwrap();
        let error = assemble(&[("main", &document)]).unwrap_err();
        assert_eq!(error.source, "main");
        assert_eq!(&source[error.span], id);
        assert!(error.message.contains(id));
    }
}

#[test]
fn merges_top_level_arrays_in_input_order_and_coalesces_equal_objects() {
    let first =
        parse_document("metadata a=[1]\nmetadata a=[1]\nmetadata b={x:true,y:[null]}").unwrap();
    let second = parse_document("metadata a=[2]\nmetadata b={y:[null],x:true}").unwrap();
    let a = ("first", &first);
    let b = ("second", &second);
    for (files, expected) in [([a, b], ["1", "1", "2"]), ([b, a], ["2", "1", "1"])] {
        let model = assemble(&files).unwrap();
        assert_eq!(model.metadata.len(), 2);
        assert_eq!(
            model.metadata["a"],
            Value::Array(expected.map(|n| Value::Number(n.into())).into())
        );
    }
}

#[test]
fn assembles_equal_objects_at_the_parser_depth_limit() {
    let source = format!("metadata deep={}true{}", "{x:".repeat(64), "}".repeat(64));
    let document = parse_document(&source).unwrap();
    let model = assemble(&[("first", &document), ("second", &document)]).unwrap();
    assert_eq!(model.metadata.len(), 1);
}

#[test]
fn rejects_unequal_values_with_both_sources() {
    for (left, right) in [
        ("1", "1.0"),
        ("9007199254740992", "9007199254740993"),
        ("{x:[1,2]}", "{x:[2,1]}"),
        ("[]", "null"),
        ("String", "\"String\""),
    ] {
        let first = parse_document(&format!("metadata x={left}")).unwrap();
        let second = parse_document(&format!("metadata x={right}")).unwrap();
        let error = assemble(&[("first", &first), ("second", &second)]).unwrap_err();
        assert_eq!(error.source, "second");
        let start = "metadata x=".len();
        assert_eq!(error.span, start..start + right.len());
        assert!(
            error
                .message
                .contains(&format!("first at bytes {start}..{}", start + left.len())),
            "{error}"
        );
    }
}
