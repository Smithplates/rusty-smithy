use serde_json::{Value, json};
use test_case::test_case;

use super::{TAGS, transform};

#[test_case("structure",true;"shape selector reaches dependencies")]
#[test_case("structure > member",false;"member selector does not reach its container")]
fn closure_selector(selector: &str, container: bool) {
    let mut model = json!({"smithy":"2.0","metadata":{"shapeClosures":[{"id":"a#Public","includeBySelector":selector,"documentation":"Selected API"}]},"shapes":{
        "a#Input":{"type":"structure","members":{"id":{"target":"b#Key"}}},"b#Key":{"type":"string"},"b#Other":{"type":"string"}
    }});
    transform(
        "includeClosures",
        &json!({"closures":["a#Public"]}),
        &mut model,
    )
    .unwrap();
    assert_eq!(model["shapes"].get("a#Input").is_some(), container);
    assert!(model["shapes"].get("b#Key").is_some());
    assert!(model["shapes"].get("b#Other").is_none());
}

#[test_case("includeShapesByTag", &json!({"tags":["public"]}); "tag include")]
#[test_case("excludeShapesByTag", &json!({"__args":["hidden"]}); "legacy tag exclude")]
#[test_case("excludeShapesByTrait", &json!({"traits":["internal"]}); "prelude shorthand")]
#[test_case("includeNamespaces", &json!(["a"]); "namespace")]
#[test_case("includeShapesBySelector", &json!({"selector":"string"}); "selector include")]
#[test_case("excludeShapesBySelector", &json!({"selector":"boolean"}); "selector exclude")]
fn filters_roots(name: &str, args: &Value) {
    let mut model = json!({"smithy":"2.0","shapes":{
        "a#Keep":{"type":"string","traits":{"smithy.api#tags":["public"]}},
        "b#Hide":{"type":"boolean","traits":{"smithy.api#tags":["hidden"],"smithy.api#internal":{}}}
    }});
    transform(name, args, &mut model).unwrap();
    assert_eq!(model["shapes"]["a#Keep"]["type"], "string");
    assert!(model["shapes"].get("b#Hide").is_none());
}

#[test_case("excludeShapesByTrait", &json!({"traits":["internal"]}), &["a#Visible"]; "inherited internal")]
#[test_case("excludeShapesByTag", &json!({"tags":["hide"]}), &["a#Visible"]; "inherited tag exclude")]
#[test_case("includeShapesByTag", &json!({"tags":["hide"]}), &["a#Base", "a#Hidden", "a#Local"]; "inherited tag include")]
fn filters_shapes_by_effective_traits(name: &str, args: &Value, expected: &[&str]) {
    let mut model = json!({"smithy":"2.0","shapes":{
        "a#Base":{"type":"structure","traits":{
            "smithy.api#mixin":{},"smithy.api#internal":{},"smithy.api#tags":["hide"]
        }},
        "a#Hidden":{"type":"structure","mixins":[{"target":"a#Base"}]},
        "a#Local":{"type":"structure","traits":{
            "smithy.api#mixin":{"localTraits":["smithy.api#internal","smithy.api#tags"]},
            "smithy.api#internal":{},"smithy.api#tags":["hide"]
        }},
        "a#Visible":{"type":"structure","mixins":[{"target":"a#Local"}]}
    }});
    transform(name, args, &mut model).unwrap();
    let shapes = model["shapes"].as_object().unwrap();
    assert_eq!(shapes.keys().collect::<Vec<_>>(), expected);
    if let Some(hidden) = shapes.get("a#Hidden") {
        assert!(hidden.get("traits").is_none());
        assert_eq!(hidden["mixins"], json!([{"target":"a#Base"}]));
    }
    drop(rusty_smithy_serialization::from_json_ast(&model.to_string()).unwrap());
}

#[test_case("excludeTraitsByTag", "a#overridden", "a#inherited"; "inherited definition tag exclude")]
#[test_case("includeTraitsByTag", "a#inherited", "a#overridden"; "inherited definition tag include")]
fn filters_trait_definitions_by_effective_tags(name: &str, kept: &str, removed: &str) {
    let mut model = json!({"smithy":"2.0","shapes":{
        "a#TagSource":{"type":"structure","traits":{"smithy.api#mixin":{},"smithy.api#tags":["hide"]}},
        "a#inherited":{"type":"structure","mixins":[{"target":"a#TagSource"}],
            "traits":{"smithy.api#trait":{}}},
        "a#overridden":{"type":"structure","mixins":[{"target":"a#TagSource"}],
            "traits":{"smithy.api#trait":{},"smithy.api#tags":["keep"]}}
    }});
    let expected = model["shapes"][kept].clone();
    transform(name, &json!({"tags":["hide"]}), &mut model).unwrap();
    assert!(model["shapes"].get(removed).is_none());
    assert_eq!(model["shapes"][kept], expected);
    drop(rusty_smithy_serialization::from_json_ast(&model.to_string()).unwrap());
}

#[test_case("removeUnusedShapes", "A"; "shapes")]
#[test_case("removeTraitDefinitions", "a"; "trait definitions")]
fn export_tagged_uses_effective_tags(name: &str, prefix: &str) {
    let inherited = format!("a#{prefix}Inherited");
    let local = format!("a#{prefix}Local");
    let overridden = format!("a#{prefix}Overridden");
    let traits = if name == "removeTraitDefinitions" {
        json!({"smithy.api#trait":{}})
    } else {
        json!({})
    };
    let mut model = json!({"smithy":"2.0","shapes":{
        "a#TagSource":{"type":"structure","traits":{"smithy.api#mixin":{},"smithy.api#tags":["export"]}},
        "a#LocalSource":{"type":"structure","traits":{
            "smithy.api#mixin":{"localTraits":["smithy.api#tags"]},"smithy.api#tags":["export"]
        }},
        (&inherited):{"type":"structure","mixins":[{"target":"a#TagSource"}],"traits":traits},
        (&local):{"type":"structure","mixins":[{"target":"a#LocalSource"}],"traits":traits},
        (&overridden):{"type":"structure","mixins":[{"target":"a#TagSource"}],"traits":traits}
    }});
    model["shapes"][&overridden]["traits"][TAGS] = json!(["other"]);
    transform(name, &json!({"exportTagged":["export"]}), &mut model).unwrap();
    let retained = &model["shapes"][&inherited];
    assert_eq!(retained["mixins"], json!([{"target":"a#TagSource"}]));
    assert!(retained["traits"].get(TAGS).is_none());
    assert!(model["shapes"].get(&local).is_none());
    assert!(model["shapes"].get(&overridden).is_none());
    drop(rusty_smithy_serialization::from_json_ast(&model.to_string()).unwrap());
}

#[test]
fn change_list_to_set_emits_a_unique_list() {
    let mut model = json!({"smithy":"2.0","shapes":{"a#Names":{
        "type":"list","member":{"target":"smithy.api#String"},
        "traits":{"smithy.api#documentation":"Names"}
    }}});
    let mut expected = model.clone();
    expected["shapes"]["a#Names"]["traits"]["smithy.api#uniqueItems"] = json!({});
    transform(
        "changeTypes",
        &json!({"shapeTypes":{"a#Names":"set"}}),
        &mut model,
    )
    .unwrap();
    assert_eq!(model, expected);
    drop(rusty_smithy_serialization::from_json_ast(&model.to_string()).unwrap());
}

#[test_case("list", &json!({"type":"list","member":{"target":"smithy.api#String"}}); "list member")]
#[test_case("map", &json!({"type":"map","key":{"target":"smithy.api#String"},"value":{"target":"smithy.api#String"}}); "map slots")]
fn keeps_required_collection_slots(selector: &str, collection: &Value) {
    let mut model = json!({"smithy":"2.0","shapes":{"a#Collection":collection}});
    transform(
        "includeShapesBySelector",
        &json!({"selector":selector}),
        &mut model,
    )
    .unwrap();
    assert_eq!(&model["shapes"]["a#Collection"], collection);
}

#[test]
fn removes_collections_transitively_when_target_is_filtered() {
    let mut model = json!({"smithy":"2.0","shapes":{
        "a#Item":{"type":"string"},
        "a#Inner":{"type":"list","member":{"target":"a#Item"}},
        "a#Outer":{"type":"list","member":{"target":"a#Inner"}},
        "a#Keep":{"type":"list","member":{"target":"smithy.api#String"}}
    }});
    transform(
        "includeShapesBySelector",
        &json!({"selector":"list"}),
        &mut model,
    )
    .unwrap();
    assert_eq!(
        model["shapes"],
        json!({
            "a#Keep":{"type":"list","member":{"target":"smithy.api#String"}}
        })
    );
}

#[test_case("list", &json!({"member":{"target":"a#Item"}}); "inherited list member")]
#[test_case("map", &json!({"key":{"target":"smithy.api#String"},"value":{"target":"a#Item"}}); "inherited map slots")]
fn removes_inherited_collections_when_target_is_filtered(kind: &str, slots: &Value) {
    let mut model = json!({"smithy":"2.0","shapes":{
        "a#Item":{"type":"string"},
        "a#Base":{"type":kind,"traits":{"smithy.api#mixin":{}}},
        "a#Mid":{"type":kind,"mixins":[{"target":"a#Base"}],"traits":{"smithy.api#mixin":{}}},
        "a#Child":{"type":kind,"mixins":[{"target":"a#Mid"}]}
    }});
    model["shapes"]["a#Base"]
        .as_object_mut()
        .unwrap()
        .extend(slots.as_object().unwrap().clone());
    transform(
        "includeShapesBySelector",
        &json!({"selector":kind}),
        &mut model,
    )
    .unwrap();
    assert_eq!(model["shapes"], json!({}));
    drop(rusty_smithy_serialization::from_json_ast(&model.to_string()).unwrap());
}

#[test]
fn retains_sparse_collection_with_surviving_mixin() {
    let mut model = json!({"smithy":"2.0","shapes":{
        "a#Removed":{"type":"list","member":{"target":"smithy.api#String"},"traits":{"smithy.api#mixin":{}}},
        "a#Kept":{"type":"list","member":{"target":"smithy.api#String"},"traits":{"smithy.api#mixin":{}}},
        "a#Child":{"type":"list","mixins":[{"target":"a#Removed"},{"target":"a#Kept"}]}
    }});
    transform(
        "excludeShapesBySelector",
        &json!({"selector":"[id = a#Removed]"}),
        &mut model,
    )
    .unwrap();
    assert!(model["shapes"].get("a#Removed").is_none());
    assert_eq!(
        model["shapes"]["a#Child"],
        json!({"type":"list","mixins":[{"target":"a#Kept"}]})
    );
    drop(rusty_smithy_serialization::from_json_ast(&model.to_string()).unwrap());
}

#[test_case("excludeMetadata", &json!({"keys":["b"]}); "exclude metadata")]
#[test_case("includeMetadata", &json!({"keys":["a"]}); "include metadata")]
fn preserves_numbers(name: &str, args: &Value) {
    let mut model: Value = serde_json::from_str(
        r#"{"metadata":{"a":123456789012345678901234567890,"b":1},"shapes":{}}"#,
    )
    .unwrap();
    transform(name, args, &mut model).unwrap();
    assert_eq!(
        model["metadata"].to_string(),
        r#"{"a":123456789012345678901234567890}"#
    );
}

#[test_case("excludeTags", &json!({"tags":["private"]}); "exclude tags")]
#[test_case("includeTags", &json!({"tags":["public"]}); "include tags")]
fn filters_member_tags(name: &str, args: &Value) {
    let mut model = json!({"shapes":{"a#X":{"type":"list","member":{"target":"smithy.api#String","traits":{"smithy.api#tags":["private","public"]}}}}});
    transform(name, args, &mut model).unwrap();
    assert_eq!(
        model["shapes"]["a#X"]["member"]["traits"][TAGS],
        json!(["public"])
    );
}

#[test_case("includeTraits", &json!({"traits":["smithy.api#"]}), false; "include trait namespace")]
#[test_case("excludeTraits", &json!({"traits":["a#"]}), false; "exclude trait namespace")]
#[test_case("excludeTraitsByTag", &json!({"tags":["hidden"]}), false; "exclude trait tag")]
#[test_case("includeTraitsByTag", &json!({"tags":["public"]}), false; "include trait tag")]
#[test_case("removeTraitDefinitions", &json!({}), true; "retain applications")]
fn removes_definition(name: &str, args: &Value, retain: bool) {
    let mut model = json!({"shapes":{
        "a#flag":{"type":"structure","traits":{"smithy.api#trait":{},"smithy.api#tags":["hidden"]}},
        "a#X":{"type":"structure","members":{"x":{"target":"smithy.api#String","traits":{"a#flag":{},"smithy.api#required":{}}}}}
    }});
    transform(name, args, &mut model).unwrap();
    assert!(model["shapes"].get("a#flag").is_none());
    let traits = &model["shapes"]["a#X"]["members"]["x"]["traits"];
    assert_eq!(traits.get("a#flag").is_some(), retain);
    assert!(traits.get("smithy.api#required").is_some());
}

#[test_case("protocolDefinition", "service", &["a#first", "a#hidden", "a#last"], &json!({"traits":["a#first","a#last"]}); "protocol retains other entries")]
#[test_case("authDefinition", ":is(service, operation)", &["a#last", "a#hidden", "a#first"], &json!({"traits":["a#last","a#first"]}); "auth retains other entries")]
#[test_case("protocolDefinition", "service", &["a#hidden"], &json!({}); "protocol omits emptied list")]
#[test_case("authDefinition", ":is(service, operation)", &["a#hidden"], &json!({}); "auth omits emptied list")]
fn cleans_definition_trait_lists(kind: &str, selector: &str, entries: &[&str], expected: &Value) {
    let definition = format!("smithy.api#{kind}");
    let mut model = json!({"smithy":"2.0","shapes":{
        "a#hidden":{"type":"structure","traits":{"smithy.api#trait":{},"smithy.api#internal":{}}},
        "a#first":{"type":"structure","traits":{"smithy.api#trait":{}}},
        "a#last":{"type":"structure","traits":{"smithy.api#trait":{}}},
        "a#definition":{"type":"structure","traits":{
            "smithy.api#trait":{"selector":selector}, (&definition):{"traits":entries}
        }}
    }});
    drop(rusty_smithy_serialization::from_json_ast(&model.to_string()).unwrap());
    transform(
        "excludeShapesByTrait",
        &json!({"traits":["internal"]}),
        &mut model,
    )
    .unwrap();
    drop(rusty_smithy_serialization::from_json_ast(&model.to_string()).unwrap());
    assert!(model["shapes"].get("a#hidden").is_none());
    assert_eq!(
        &model["shapes"]["a#definition"]["traits"][definition],
        expected
    );
}

#[test]
fn prunes_after_service_selection() {
    let mut model = json!({"shapes":{
        "a#S":{"type":"service","operations":[{"target":"a#Op"}]},
        "a#Other":{"type":"service"},
        "a#Op":{"type":"operation","input":{"target":"a#In"}},
        "a#In":{"type":"structure","members":{"x":{"target":"a#In","traits":{"a#flag":{}}}}},
        "a#flag":{"type":"structure","traits":{"smithy.api#trait":{}}},
        "a#Unused":{"type":"string"},
        "a#Export":{"type":"boolean","traits":{"smithy.api#tags":["keep"]}}
    }});
    transform("includeServices", &json!({"services":["a#S"]}), &mut model).unwrap();
    assert!(model["shapes"].get("a#Other").is_none());
    assert!(model["shapes"].get("a#Unused").is_some());
    transform(
        "removeUnusedShapes",
        &json!({"exportTagged":["keep"]}),
        &mut model,
    )
    .unwrap();
    assert_eq!(
        model["shapes"]
            .as_object()
            .unwrap()
            .keys()
            .collect::<Vec<_>>(),
        ["a#S", "a#Op", "a#In", "a#flag", "a#Export"]
    );
}

#[test_case("2024-02-29",true;"leap day")]
#[test_case("2023-02-29",false;"invalid calendar date")]
#[test_case("1.10.0",false;"equal version")]
#[test_case("1.9.0",true;"numeric version")]
#[test_case("1.10.0-beta",true;"prerelease")]
fn filters_deprecated_members(since: &str, removed: bool) {
    let mut model = json!({"shapes":{"a#S":{"type":"structure","members":{"x":{"target":"smithy.api#String","traits":{"smithy.api#deprecated":{"since":since}}}}}}});
    transform(
        "removeDeprecatedShapes",
        &json!({"relativeDate":"2024-03-01","relativeVersion":"1.10.0"}),
        &mut model,
    )
    .unwrap();
    assert_eq!(
        model["shapes"]["a#S"]["members"].get("x").is_none(),
        removed
    );
}

#[test_case(&json!({}), &json!({}), false; "inherited deprecation removes consumer")]
#[test_case(&json!({"localTraits":["smithy.api#deprecated"]}), &json!({}), true; "local deprecation keeps consumer")]
#[test_case(&json!({}), &json!({"smithy.api#deprecated":{"since":"3.0.0"}}), true; "override keeps consumer")]
fn filters_effective_deprecation(mixin: &Value, traits: &Value, survives: bool) {
    let mut model = json!({"smithy":"2.0","shapes":{
        "a#Old":{"type":"structure","traits":{
            "smithy.api#mixin":mixin,"smithy.api#deprecated":{"since":"1.0.0"}
        }},
        "a#Consumer":{"type":"structure","mixins":[{"target":"a#Old"}],"traits":traits}
    }});
    drop(rusty_smithy_serialization::from_json_ast(&model.to_string()).unwrap());
    transform(
        "removeDeprecatedShapes",
        &json!({"relativeVersion":"2.0.0"}),
        &mut model,
    )
    .unwrap();
    assert!(model["shapes"].get("a#Old").is_none());
    let consumer = model["shapes"].get("a#Consumer");
    assert_eq!(consumer.is_some(), survives);
    if let Some(consumer) = consumer {
        assert!(consumer.get("mixins").is_none());
        assert_eq!(
            consumer["traits"].get("smithy.api#deprecated"),
            traits.get("smithy.api#deprecated")
        );
    }
    drop(rusty_smithy_serialization::from_json_ast(&model.to_string()).unwrap());
}

#[test]
fn flatten_preserves_literal_metadata_keys() {
    let mut model = json!({"smithy":"2.0","shapes":{},
        "metadata":{"example":{"$serde_json::private::Number":"123"}}});
    transform("flattenAndRemoveMixins", &json!({}), &mut model).unwrap();
    assert_eq!(
        model["metadata"]["example"]["$serde_json::private::Number"],
        "123"
    );
}

#[test]
fn expands_member_overrides() {
    let mut model = json!({"smithy":"2.0","shapes":{
        "ns#Child$x":{"type":"apply","traits":{"smithy.api#documentation":"override"}},
        "ns#Child":{"type":"structure","mixins":[{"target":"ns#Base"}]},
        "ns#Base":{"type":"structure","traits":{"smithy.api#mixin":{}},
            "members":{"x":{"target":"smithy.api#String","traits":{"smithy.api#documentation":"base"}}}}
    }});
    transform("flattenAndRemoveMixins", &json!({}), &mut model).unwrap();
    assert_eq!(model["shapes"].as_object().unwrap().len(), 1);
    let child = &model["shapes"]["ns#Child"];
    assert!(child.get("mixins").is_none());
    assert_eq!(
        child["members"]["x"]["traits"]["smithy.api#documentation"],
        "override"
    );
}

#[test_case("changeTypes", &json!({"shapeTypes":{"a#X":"enum"},"synthesizeEnumNames":true}); "explicit enum conversion")]
#[test_case("changeStringEnumsToEnumShapes", &json!({"synthesizeNames":true}); "implicit enum conversion")]
fn synthesizes_enum_names(name: &str, args: &Value) {
    let mut model = json!({"shapes":{"a#X":{"type":"string","traits":{"smithy.api#enum":[{"value":"foo:bar","deprecated":true}]}}}});
    transform(name, args, &mut model).unwrap();
    let traits = &model["shapes"]["a#X"]["members"]["foo_bar"]["traits"];
    assert_eq!(traits["smithy.api#enumValue"], "foo:bar");
    assert!(traits["smithy.api#deprecated"].is_object());
}

#[test]
fn rewrites_closure_keys_and_targets() {
    let mut model = json!({"metadata":{"shapeClosures":[{"id":"a#Shapes","includeNamespaces":["a"],"rename":{"a#X":"Y"}}]},"shapes":{
        "a#X":{"type":"string"},"a#Z":{"type":"list","member":{"target":"a#X"}},"other#T":{"type":"string"}
    }});
    transform(
        "flattenClosureNamespaces",
        &json!({"closure":"a#Shapes","namespace":"flat"}),
        &mut model,
    )
    .unwrap();
    assert_eq!(
        model["metadata"]["shapeClosures"][0]["rename"]["flat#Y"],
        "Y"
    );
    assert_eq!(model["shapes"]["flat#Z"]["member"]["target"], "flat#Y");
    assert!(model["shapes"].get("other#T").is_some());
}

#[test_case("renameShapes", &json!({"renamed":{"a#X":"a#Y"}}), "collision"; "rename collision")]
#[test_case("renameShapes", &json!({"renamed":{"a#X":"Y"}}), "absolute"; "relative rename")]
#[test_case("changeTypes", &json!({"shapeTypes":{"a#X":"boolean","a#Y":"service"}}), "unsupported"; "invalid conversion")]
#[test_case("filterSuppressions", &json!({"removeUnused":true}), "validation events"; "missing suppression context")]
#[test_case("includeNamespaces", &json!({"namespaces":[3]}), "strings"; "invalid list")]
#[test_case("absent", &json!({}), "unsupported"; "unknown transform")]
fn rejects_without_mutation(name: &str, args: &Value, reason: &str) {
    let mut model = json!({"shapes":{"a#X":{"type":"string"},"a#Y":{"type":"structure"}}});
    let before = model.clone();
    let error = transform(name, args, &mut model).unwrap_err();
    assert!(error.contains(reason), "{error}");
    assert_eq!(model, before);
}

#[test]
fn removes_empty_apply_when_trait_is_filtered() {
    let mut model = json!({"smithy":"2.0","shapes":{
        "ns#flag":{"type":"structure","traits":{"smithy.api#trait":{},"smithy.api#tags":["hide"]}},
        "ns#Child$x":{"type":"apply","traits":{"ns#flag":{}}},
        "ns#Child":{"type":"structure","mixins":[{"target":"ns#Base"}]},
        "ns#Base":{"type":"structure","traits":{"smithy.api#mixin":{}},
            "members":{"x":{"target":"smithy.api#String"}}}
    }});
    transform("excludeShapesByTag", &json!({"tags":["hide"]}), &mut model).unwrap();
    assert!(model["shapes"].get("ns#Child$x").is_none());
    let resolved = rusty_smithy_serialization::from_json_ast(&model.to_string()).unwrap();
    assert_eq!(resolved.shapes["ns#Child"], resolved.shapes["ns#Base"]);
}

#[test_case(&json!({"type":"structure","mixins":[{"target":"ns#Base"}]}), false; "removed direct supplier")]
#[test_case(&json!({"type":"structure","mixins":[{"target":"ns#Mid"}]}), false; "removed transitive supplier")]
#[test_case(&json!({"type":"structure","mixins":[{"target":"ns#Base"},{"target":"ns#Other"}]}), true; "surviving direct supplier")]
#[test_case(&json!({"type":"structure","mixins":[{"target":"ns#Mid"},{"target":"ns#OtherMid"}]}), true; "surviving transitive supplier")]
#[test_case(&json!({"type":"structure","mixins":[{"target":"ns#Base"}],"members":{"x":{"target":"smithy.api#String"}}}), true; "surviving local member")]
fn filters_orphaned_member_applies(child: &Value, survives: bool) {
    let mut model = json!({"smithy":"2.0","shapes":{
        "ns#Child$x":{"type":"apply","traits":{"smithy.api#documentation":"override"}},
        "ns#Child":child,
        "ns#Base":{"type":"structure","traits":{
            "smithy.api#mixin":{"localTraits":["smithy.api#tags"]},"smithy.api#tags":["hide"]},
            "members":{"x":{"target":"smithy.api#String"}}},
        "ns#Mid":{"type":"structure","traits":{"smithy.api#mixin":{}},
            "mixins":[{"target":"ns#Base"}]},
        "ns#Other":{"type":"structure","traits":{"smithy.api#mixin":{}},
            "members":{"x":{"target":"smithy.api#String"}}},
        "ns#OtherMid":{"type":"structure","traits":{"smithy.api#mixin":{}},
            "mixins":[{"target":"ns#Other"}]}
    }});
    transform("excludeShapesByTag", &json!({"tags":["hide"]}), &mut model).unwrap();
    assert!(model["shapes"].get("ns#Base").is_none());
    assert_eq!(model["shapes"].get("ns#Child$x").is_some(), survives);
    let resolved = rusty_smithy_serialization::from_json_ast(&model.to_string()).unwrap();
    let documentation = resolved
        .traits
        .get("ns#Child$x")
        .and_then(|traits| traits.get("smithy.api#documentation"));
    assert_eq!(documentation.is_some(), survives);
}

#[test]
fn resolves_service_aliases_before_flattening() {
    let mut model = json!({"shapes":{
        "a#S":{"type":"service","operations":[{"target":"b#Op"}],"rename":{"c#X":"Input"}},
        "b#Op":{"type":"operation","input":{"target":"c#X"}},
        "c#X":{"type":"structure"},
        "d#Extra":{"type":"string","traits":{"smithy.api#tags":["keep"]}}
    }});
    transform(
        "flattenNamespaces",
        &json!({"service":"a#S","namespace":"flat","includeTagged":["keep"]}),
        &mut model,
    )
    .unwrap();
    assert!(model["shapes"]["flat#S"].get("rename").is_none());
    assert_eq!(model["shapes"]["flat#Op"]["input"]["target"], "flat#Input");
    assert_eq!(model["shapes"]["flat#Extra"]["type"], "string");
}

#[test]
fn rewrites_member_ids_and_changes_types() {
    let mut model = json!({"metadata":{"example":"a#Y$x"},"shapes":{
        "a#X":{"type":"string"},
        "a#Y":{"type":"structure","members":{"x":{"target":"a#X"}}}
    }});
    transform(
        "renameShapes",
        &json!({"renamed":{"a#X":"b#T","a#Y":"b#U"}}),
        &mut model,
    )
    .unwrap();
    transform(
        "changeTypes",
        &json!({"shapeTypes":{"b#T":"boolean","b#U":"union"}}),
        &mut model,
    )
    .unwrap();
    assert_eq!(model["metadata"]["example"], "b#U$x");
    assert_eq!(model["shapes"]["b#T"]["type"], "boolean");
    assert_eq!(model["shapes"]["b#U"]["type"], "union");
    assert_eq!(model["shapes"]["b#U"]["members"]["x"]["target"], "b#T");
}

#[test]
fn filters_suppressions_and_reasons() {
    let mut model = json!({"metadata":{"suppressions":[{"id":"A","reason":"why"},{"id":"B"}]},
        "shapes":{"a#X":{"type":"string","traits":{"smithy.api#suppress":["A","B"]}}}});
    transform(
        "filterSuppressions",
        &json!({"eventIdDenyList":["B"],"removeReasons":true}),
        &mut model,
    )
    .unwrap();
    assert_eq!(model["metadata"]["suppressions"], json!([{"id":"A"}]));
    assert_eq!(
        model["shapes"]["a#X"]["traits"]["smithy.api#suppress"],
        json!(["A"])
    );
}

#[test]
fn keeps_closure_dependencies_without_renaming() {
    let mut model = json!({"metadata":{"shapeClosures":[{"id":"a#Shapes","includeNamespaces":["a"],"rename":{"a#X":"Y"}}]},"shapes":{
        "a#X":{"type":"list","member":{"target":"b#Z"}},"b#Z":{"type":"string"},"b#Other":{"type":"string"}
    }});
    transform(
        "includeClosures",
        &json!({"closures":["a#Shapes"]}),
        &mut model,
    )
    .unwrap();
    assert_eq!(model["shapes"]["a#X"]["member"]["target"], "b#Z");
    assert!(model["shapes"].get("b#Other").is_none());
}

#[test]
fn marks_required_tokens_client_optional() {
    let mut model = json!({"shapes":{"a#In":{"type":"structure","members":{
        "token":{"target":"smithy.api#String","traits":{"smithy.api#required":{},"smithy.api#idempotencyToken":{}}},
        "other":{"target":"smithy.api#String","traits":{"smithy.api#required":{}}}
    }}}});
    transform(
        "makeIdempotencyTokensClientOptional",
        &json!({}),
        &mut model,
    )
    .unwrap();
    let members = &model["shapes"]["a#In"]["members"];
    assert!(members["token"]["traits"]["smithy.api#clientOptional"].is_object());
    assert!(
        members["other"]["traits"]
            .get("smithy.api#clientOptional")
            .is_none()
    );
}
