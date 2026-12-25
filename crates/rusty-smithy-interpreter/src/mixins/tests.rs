use std::collections::BTreeMap;

use rusty_smithy_parser::parse_document;

use super::{EnumKind, Kind, MIXIN, Model, ResolvedMember, ResolvedShape, Value, operation};
use crate::{ResolvedOperation, UNIT, assemble};

fn assembled(body: &str) -> Model {
    let source = format!("$version: \"2.0\"\nnamespace example\n{body}");
    let document = parse_document(&source).unwrap();
    assemble(&[("test", &document)]).unwrap()
}

fn validate(model: &Model) -> Result<(), Kind> {
    let result = model.validate_mixins();
    assert_eq!(result, model.validate_mixin_replay(model.mixin_snapshot()));
    result
}

#[test]
fn validation_omits_unrelated_shapes_and_applications() {
    let model = assembled(
        "@mixin enum Base { X }\nenum Child with [Base] {}\n\
         @mixin(localTraits: [documentation]) @documentation(\"local\") string Unused\n\
         @documentation(\"unrelated\") enum Other { Y }",
    );
    let snapshot = model.mixin_validation_snapshot();
    assert!(!snapshot.shapes.contains_key("example#Other"));
    assert!(!snapshot.traits.contains_key("example#Other"));
    assert!(!snapshot.traits.contains_key("example#Other$Y"));
    assert!(!snapshot.inferred_enum_values.contains("example#Other$Y"));
    assert!(snapshot.is_inferred_enum_value("example#Base$X"));
    validate(&model).unwrap();
}

#[test]
fn unrelated_operation_marker_keeps_its_kind_and_follows_cycle_detection() {
    let mut model =
        assembled("@mixin structure Base {}\nstructure Child with [Base] {}\noperation Other {}");
    drop(
        model
            .traits
            .entry("example#Other".into())
            .or_default()
            .insert(MIXIN.into(), Value::Null),
    );
    assert_eq!(
        validate(&model),
        Err(Kind::InvalidOperationMixin("example#Other".into()))
    );
    drop(
        model
            .mixins
            .insert("example#Base".into(), vec!["example#Child".into()]),
    );
    assert_eq!(
        validate(&model),
        Err(Kind::MixinCycle("example#Base".into()))
    );
}

#[test]
fn unrelated_member_marker_is_checked_even_without_a_shape() {
    let mut model = assembled("@mixin string Base\nstring Child with [Base]");
    let target = "missing#Other$x";
    drop(model.traits.insert(
        target.into(),
        [(MIXIN.into(), Value::Object(BTreeMap::new()))].into(),
    ));
    assert_eq!(validate(&model), Err(super::member_marker_error(target)));
}

#[test]
fn local_traits_are_checked_after_removing_inherited_applications() {
    let mut model = assembled("@sensitive @mixin string Base\n@mixin string Child with [Base]");
    let config = Value::Object(
        [(
            "localTraits".into(),
            Value::Array(vec![Value::String("smithy.api#sensitive".into())]),
        )]
        .into(),
    );
    drop(
        model
            .traits
            .get_mut("example#Child")
            .unwrap()
            .insert(MIXIN.into(), config),
    );
    model.validate_mixin_traits().unwrap();
    assert!(
        matches!(validate(&model), Err(Kind::InvalidMixinTrait { target, .. }) if target == "example#Child")
    );
}

fn private_target_model(base: ResolvedShape, child: ResolvedShape) -> Model {
    let marker = Value::Object(BTreeMap::new());
    Model {
        shapes: [
            ("example#Base".into(), base),
            ("example#Child".into(), child),
        ]
        .into(),
        traits: [
            (
                "example#Base".into(),
                [(MIXIN.into(), marker.clone())].into(),
            ),
            (
                "hidden#Target".into(),
                [(operation::PRIVATE.into(), marker)].into(),
            ),
        ]
        .into(),
        mixins: [("example#Child".into(), vec!["example#Base".into()])].into(),
        ..Model::default()
    }
}

#[test]
fn inherited_member_checks_privacy_outside_the_graph() {
    let field = ResolvedMember {
        name: "x".into(),
        target: "hidden#Target".into(),
    };
    let model = private_target_model(
        ResolvedShape::Structure(vec![field]),
        ResolvedShape::Structure(vec![]),
    );
    assert_eq!(
        validate(&model),
        Err(Kind::PrivateInheritedTarget {
            member: "example#Child$x".into(),
            target: "hidden#Target".into(),
        })
    );
}

#[test]
fn inherited_operation_error_checks_privacy_outside_the_graph() {
    let base = ResolvedOperation {
        errors: vec!["hidden#Target".into()],
        ..ResolvedOperation::default()
    };
    let model = private_target_model(
        ResolvedShape::Operation(base),
        ResolvedShape::Operation(ResolvedOperation::default()),
    );
    assert_eq!(
        validate(&model),
        Err(Kind::PrivateInheritedOperationError {
            operation: "example#Child".into(),
            target: "hidden#Target".into(),
        })
    );
}

#[test]
fn malformed_enum_root_can_infer_a_value_on_an_inherited_member() {
    let mut model =
        assembled("@mixin structure Base { x: String }\nstructure Child with [Base] {}");
    for id in ["example#Base", "example#Child"] {
        let Some(ResolvedShape::Structure(fields)) = model.shapes.get_mut(id) else {
            panic!("expected structure");
        };
        fields[0].name = "slot$x".into();
    }
    let target = "example#Child$slot$x";
    let inherited = model.inherited.remove("example#Child$x").unwrap();
    drop(model.inherited.insert(target.into(), inherited));
    let member = ResolvedMember {
        name: "x".into(),
        target: UNIT.into(),
    };
    drop(model.shapes.insert(
        "example#Child$slot".into(),
        ResolvedShape::Enum(EnumKind::String, vec![member]),
    ));
    assert_eq!(validate(&model), Err(Kind::MixinConflict(target.into())));
}
