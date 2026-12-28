//! Unreferenced mixin validation and source-ordered trait application.

use rusty_smithy_build as _;
use rusty_smithy_build_executable as _;
use rusty_smithy_interpreter::{
    DiagnosticKind as Kind, MetadataValue as Value, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_smithplates as _;
use tempfile as _;
use test_case::test_case;

#[test_case("documentation"; "documentation shorthand")]
#[test_case("\"smithy.api#tags\""; "absolute string")]
#[test_case("note"; "imported user trait")]
fn unused_marker_keeps_local_and_deferred_traits(local: &str) {
    let root =
        parse_document("namespace example\n/// here\n@tags([\"first\"]) structure T {}").unwrap();
    let marker = parse_document(&format!(
        "namespace example\nuse other#note\napply T @mixin(localTraits: [{local}])"
    ))
    .unwrap();
    let later = parse_document(
        "namespace other\n@trait structure note {}\napply example#T { @note @tags([\"second\"]) }",
    )
    .unwrap();
    let files = [("root", &root), ("marker", &marker), ("later", &later)];
    let model = assemble(&files).unwrap();
    assert!(model.is_mixin("example#T"));
    let traits = &model.traits["example#T"];
    assert!(traits.contains_key("other#note"));
    assert_eq!(
        traits["smithy.api#documentation"],
        Value::String("here".into())
    );
    assert_eq!(
        traits["smithy.api#tags"],
        Value::Array(vec![
            Value::String("first".into()),
            Value::String("second".into())
        ])
    );
}

#[test]
fn unused_marker_rejects_failed_local_trait_before_later_errors() {
    let root =
        parse_document("namespace example\n@mixin(localTraits: [documentation]) structure T {}")
            .unwrap();
    let later = parse_document("namespace example\napply T @documentation(Missing)").unwrap();
    let files = [("root", &root), ("later", &later)];
    let report = assemble_with_diagnostics(&files);
    let [marker, failure] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert!(
        matches!(&marker.kind, Kind::InvalidMixinTrait { target, .. } if target == "example#T")
    );
    assert_eq!(failure.primary.source, "later");
    assert_eq!(assemble(&files).unwrap_err().source, "root");
}

#[test_case("", "base"; "composed mixin inherits deferred application")]
#[test_case("@tags([\"local\"])", "local"; "composed mixin overrides deferred application")]
fn composed_mixin_keeps_deferred_precedence(annotation: &str, expected: &str) {
    let doc = parse_document(&format!(
        "namespace example\n@mixin @tags([\"base\"]) @private structure Base {{}}\n\
         @mixin {annotation} structure T with [Base] {{}}"
    ))
    .unwrap();
    let model = assemble(&[("model", &doc)]).unwrap();
    let traits = &model.traits["example#T"];
    assert!(traits.contains_key("smithy.api#private"));
    assert_eq!(
        traits["smithy.api#tags"],
        Value::Array(vec![Value::String(expected.into())])
    );
}
