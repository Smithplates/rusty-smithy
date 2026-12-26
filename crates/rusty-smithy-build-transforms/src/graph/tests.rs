use rusty_smithy_serialization::from_projected_json_ast;
use serde_json::json;
use test_case::test_case;

use crate::{Ids, transform, transform_recording_removed_traits};

#[test_case(true; "required")]
#[test_case(false; "optional")]
fn unused_shapes_follows_id_ref_traits(fail_when_missing: bool) {
    let mut model = json!({"smithy":"2.0","shapes":{
        "a#Service":{"type":"service","version":"1","traits":{
            "a#reference":"a#Target",
            "smithy.api#documentation":"a#Unrelated"
        }},
        "a#reference":{"type":"string","traits":{
            "smithy.api#trait":{},
            "smithy.api#idRef":{"failWhenMissing":fail_when_missing}
        }},
        "a#Target":{"type":"structure","members":{"leaf":{"target":"a#Leaf"}}},
        "a#Leaf":{"type":"string"},
        "a#Unrelated":{"type":"string"}
    }});
    transform("removeUnusedShapes", &json!({}), &mut model).unwrap();
    let projected = from_projected_json_ast(&model.to_string(), &Ids::new()).unwrap();
    assert_eq!(
        projected.shapes.keys().collect::<Vec<_>>(),
        ["a#Leaf", "a#Service", "a#Target", "a#reference"]
    );
}

#[test]
fn retains_metadata_definitions_and_their_dependencies() {
    let mut model = json!({"smithy":"2.0","shapes":{
        "a#Settings":{"type":"structure","traits":{"smithy.api#metadata":{"key":"settings"}},
            "members":{"value":{"target":"a#Setting"}}},
        "a#Setting":{"type":"string"},
        "a#Unused":{"type":"string"}
    }});
    transform("removeUnusedShapes", &json!({}), &mut model).unwrap();
    let shapes = model["shapes"].as_object().unwrap();
    assert_eq!(
        shapes.keys().collect::<Vec<_>>(),
        ["a#Settings", "a#Setting"]
    );
}

#[test]
fn unused_shapes_follows_nested_id_refs_in_member_applies() {
    let mut model = json!({"smithy":"2.0","shapes":{
        "a#Service":{"type":"service","version":"1","operations":[{"target":"a#Op"}]},
        "a#Op":{"type":"operation","input":{"target":"a#Input"}},
        "a#Input":{"type":"structure","mixins":[{"target":"a#Base"}]},
        "a#Base":{"type":"structure","traits":{"smithy.api#mixin":{}},
            "members":{"text":{"target":"smithy.api#String"}}},
        "a#Input$text":{"type":"apply","traits":{"a#references":{"ids":{"a#Key":"a#Target$field"}}}},
        "a#references":{"type":"structure","traits":{"smithy.api#trait":{}},"members":{
            "ids":{"target":"a#Ids"}
        }},
        "a#Ids":{"type":"map",
            "key":{"target":"smithy.api#String","traits":{"smithy.api#idRef":{"failWhenMissing":true}}},
            "value":{"target":"a#Id"}},
        "a#Id":{"type":"string","traits":{"smithy.api#idRef":{"failWhenMissing":true}}},
        "a#Key":{"type":"string"},
        "a#Target":{"type":"structure","members":{"field":{"target":"smithy.api#String"}}}
    }});
    transform("removeUnusedShapes", &json!({}), &mut model).unwrap();
    let projected = from_projected_json_ast(&model.to_string(), &Ids::new()).unwrap();
    assert!(projected.shapes.contains_key("a#Key"));
    assert!(projected.shapes.contains_key("a#Target"));
}

#[test]
fn trait_definition_scrub_keeps_applications_shared_and_unrelated_shapes() {
    let mut model = json!({"smithy":"2.0","metadata":{"note":"gone"},"shapes":{
        "a#removed":{"type":"structure","traits":{"smithy.api#trait":{}},
            "members":{"value":{"target":"a#PrivateList"},"shared":{"target":"a#Shared"}}},
        "a#PrivateList":{"type":"list","member":{"target":"a#PrivateLeaf"}},
        "a#PrivateLeaf":{"type":"string"},
        "a#Shared":{"type":"string"},
        "a#Unrelated":{"type":"structure","traits":{"a#removed":{"value":["text"]}},
            "members":{"value":{"target":"a#Shared"}}},
        "a#exported":{"type":"structure",
            "traits":{"smithy.api#trait":{},"smithy.api#tags":["export"]},
            "members":{"kept":{"target":"a#ExportedValue"}}},
        "a#ExportedValue":{"type":"string"}
    }});
    let mut removed = Ids::new();
    transform_recording_removed_traits(
        "removeTraitDefinitions",
        &json!({"exportTagged":["export"]}),
        &mut model,
        &mut removed,
    )
    .unwrap();
    assert_eq!(removed, Ids::from(["a#removed".to_owned()]));
    assert!(model.get("metadata").is_none());
    let projected = from_projected_json_ast(&model.to_string(), &removed).unwrap();
    assert_eq!(
        projected.shapes.keys().collect::<Vec<_>>(),
        ["a#ExportedValue", "a#Shared", "a#Unrelated", "a#exported"]
    );
    assert_eq!(
        model["shapes"]["a#Unrelated"]["traits"]["a#removed"],
        json!({"value":["text"]})
    );
}
