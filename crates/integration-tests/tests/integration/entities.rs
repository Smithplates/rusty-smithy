use std::{collections::BTreeMap, fmt::Write};

use rusty_smithy_ast::{EntityPropertyKind as Property, Lifecycle, ShapeKind, StatementKind};
use rusty_smithy_interpreter::{
    DiagnosticKind, MetadataValue, ResolvedShape, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

const HEADER: &str = "$version: \"2.0\"\nnamespace ns\n";

#[test_case("A B", "", "second", "Right"; "later service wins")]
#[test_case("A Empty", "", "", "Left"; "later empty mixin overrides")]
#[test_case("Inherited Versionless", "", "", "Left"; "transitive empty version survives absent version")]
#[test_case("B A", "version: \"\"", "", "Left"; "empty local version overrides")]
#[test_case("A B", "version: \"local\" rename: {\"ns#E\": \"Local\"}", "local", "Local"; "consumer overrides")]
fn service_mixin_precedence(parents: &str, local: &str, version: &str, alias: &str) {
    let source = format!(
        r#"{HEADER}@error("client") structure E {{}}
@mixin service A {{ version: "first" errors: [E] rename: {{"ns#E": "Left"}} }}
@mixin service B {{ version: "second" errors: [E] rename: {{"ns#E": "Right"}} }}
@mixin service Empty {{ version: "" }}
@mixin service Inherited with [A Empty] {{}}
@mixin service Versionless {{}}
service S with [{parents}] {{ {local} }}"#
    );
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("service", &doc)]).unwrap();
    let ResolvedShape::Service(service) = &model.shapes["ns#S"] else {
        panic!()
    };
    assert_eq!(service.version.as_deref(), Some(version));
    assert_eq!(service.rename["ns#E"], alias);
    assert_eq!(service.errors, ["ns#E".into()].into());
    let reloaded = from_json_ast(&to_json_ast(&model).unwrap()).unwrap();
    let idl = to_idl(&reloaded).unwrap();
    let flattened = parse_document(&idl["ns.smithy"]).unwrap();
    let ResolvedShape::Service(service) =
        &assemble(&[("flattened", &flattened)]).unwrap().shapes["ns#S"]
    else {
        panic!()
    };
    assert_eq!(service.version.as_deref(), Some(version));
}

#[test]
fn inherits_empty_service_version_from_json_mixin() {
    let model = from_json_ast(
        r#"{"smithy":"2.0","shapes":{
            "ns#Base":{"type":"service","version":"","traits":{"smithy.api#mixin":{}}},
            "ns#S":{"type":"service","mixins":[{"target":"ns#Base"}]}
        }}"#,
    )
    .unwrap();
    let ResolvedShape::Service(service) = &model.shapes["ns#S"] else {
        panic!()
    };
    assert_eq!(service.version.as_deref(), Some(""));
}

#[test_case("operation M {}", "service S {operations: [M]}"; "service operation")]
#[test_case("resource M {}", "service S {resources: [M]}"; "service resource")]
#[test_case("@error(\"server\") structure M {}", "service S {errors: [M]}"; "service error")]
#[test_case("operation M {}", "resource R {read: M}"; "lifecycle operation")]
#[test_case("operation M {}", "resource R {operations: [M]}"; "instance operation")]
#[test_case("operation M {}", "resource R {collectionOperations: [M]}"; "collection operation")]
#[test_case("resource M {}", "resource R {resources: [M]}"; "nested resource")]
#[test_case("string M", "resource R {identifiers: {id: M}}"; "identifier")]
#[test_case("string M", "resource R {properties: {name: M}}"; "property")]
fn rejects_ordinary_mixin_target(base: &str, consumer: &str) {
    let source = format!("{HEADER}@mixin {base}\n{consumer}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert!(report.model.is_none());
    let finding = &report.diagnostics[0];
    assert_eq!(finding.kind, DiagnosticKind::MixinTarget("ns#M".into()));
    assert_eq!(&source[finding.primary.span.clone()], "M");
    assert!(finding.related.is_some());
}

#[test_case("identifiers: {key: String}"; "identifiers")]
#[test_case("properties: {title: String}"; "properties")]
#[test_case("read: Get"; "lifecycle")]
#[test_case("operations: [Get]"; "operations")]
#[test_case("collectionOperations: [Get]"; "collection operations")]
#[test_case("resources: [Child]"; "children")]
fn resource_mixins_only_contribute_traits(body: &str) {
    let source = format!(
        "{HEADER}@mixin resource Base {{ {body} }}\nresource R with [Base] {{}}\nresource Child {{}}\n@readonly operation Get {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(
        report.diagnostics[0].kind,
        DiagnosticKind::MixinResource("ns#Base".into())
    );
}

#[test]
fn preserves_decoded_keys_order_and_spans() {
    let source = format!(
        "{HEADER}resource R {{\r\n \"r\\u0065ad\": Read // café\r\n identifiers: {{z: String, a: other#Key}} operations: [O O] }}"
    );
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements.last().unwrap().kind else {
        panic!()
    };
    let ShapeKind::Resource(properties) = &shape.kind else {
        panic!()
    };
    let [read, identifiers, operations] = properties.as_slice() else {
        panic!()
    };
    assert_eq!(&source[read.span.clone()], "\"r\\u0065ad\": Read");
    assert!(matches!(&read.kind, Property::Lifecycle(Lifecycle::Read, id) if id.value == "Read"));
    let Property::Identifiers(entries) = &identifiers.kind else {
        panic!()
    };
    assert_eq!(entries[0].0.value, "z");
    assert_eq!(&source[entries[1].1.span.clone()], "other#Key");
    assert!(matches!(&operations.kind, Property::Operations(ids) if ids.len() == 2));
}

#[test_case("service S {version: 1}", "1"; "non string version")]
#[test_case("service S {read: Get}", "read"; "resource only role")]
#[test_case("resource R {errors: []}", "errors"; "service only role")]
#[test_case("resource R {properties: []}", "[]"; "expected object")]
#[test_case("resource R {read: [Get]}", "[Get]"; "expected one operation")]
#[test_case("service S {operations: Get}", "Get"; "expected operation array")]
#[test_case("service S {operations: [O$x]}", "O$x"; "member target")]
#[test_case("resource R {resources: [false]}", "false"; "literal instead of reference")]
#[test_case("service S {rename: {Key: \"K\"}}", "Key"; "relative rename key")]
#[test_case("service S {rename: {\"ns#Key\": \"not-valid\"}}", "\"not-valid\""; "invalid alias")]
#[test_case("resource R {identifiers: {\"!\": String}}", "\"!\""; "invalid name")]
#[test_case("resource R {read: Get \"read\": Get}", "\"read\""; "duplicate decoded property")]
fn rejects_entity_syntax(body: &str, token: &str) {
    let source = format!("{HEADER}{body}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(&source[error.span], token);
}

#[test_case("service S {operations: [String]}", "String"; "invalid operation")]
#[test_case("service S {resources: [S]}", "S"; "invalid child")]
#[test_case("service S {errors: [E]}\nstructure E {}", "E"; "unmarked error")]
#[test_case("service S {errors: [E]}\n@error(\"unknown\") structure E {}", "E"; "invalid error class")]
#[test_case("resource R {read: String}", "String"; "lifecycle kind")]
#[test_case("resource R {collectionOperations: [R]}", "R"; "collection kind")]
#[test_case("resource R {identifiers: {k: Integer}}", "Integer"; "non string identifier")]
#[test_case("resource R {identifiers: {id: O}}\noperation O {}", "O"; "operation identifier")]
#[test_case("resource R {identifiers: {id: OInput}}\noperation O {input := {}}", "OInput"; "dedicated input identifier")]
#[test_case("resource R {identifiers: {id: OOutput}}\noperation O {output := {}}", "OOutput"; "dedicated output identifier")]
#[test_case("resource R {properties: {k: R}}", "R"; "non data property")]
#[test_case("resource R {read: Get}\noperation Get {}", "Get"; "missing readonly")]
#[test_case("resource R {put: Set}\noperation Set {}", "Set"; "missing idempotent")]
#[test_case("resource R {delete: Remove}\n@idempotent @readonly operation Remove {}", "Remove"; "readonly delete")]
#[test_case("resource R {identifiers: {k: String} operations: [O]}\noperation O {input := {k: String}}", "O"; "optional identifier")]
#[test_case("resource R {identifiers: {k: String} collectionOperations: [O]}\noperation O {input := {@required k: String}}", "O"; "collection binds all")]
#[test_case("resource R {identifiers: {id: String} put: O}\nstring Wrong\n@idempotent operation O {input := {@required id: String @required @resourceIdentifier(\"id\") wrong: Wrong}}", "O"; "explicit identifier overrides matching implicit target")]
#[test_case("resource Parent {identifiers: {id: String} resources: [R]}\nresource R {identifiers: {id: String other: String} collectionOperations: [O]}\nstring Wrong\noperation O {input := {@required id: String @required @resourceIdentifier(\"id\") wrong: Wrong}}", "O"; "child collection must use selected parent identifier")]
fn reports_relationship_at_target(body: &str, token: &str) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert!(report.model.is_none());
    let first = &report.diagnostics[0];
    assert!(
        matches!(first.kind, DiagnosticKind::InvalidRelationship { .. }),
        "{report:?}"
    );
    assert_eq!(&source[first.primary.span.clone()], token);
}

#[test_case("@default(null) service S {}", "smithy.api#default cannot apply to ns#S"; "service root default")]
#[test_case("@default(\"x\") resource R {}", "smithy.api#default cannot apply to ns#R"; "resource root default")]
#[test_case("resource R {resources: [R]}", "resource containment cycle"; "self cycle")]
#[test_case("@mixin service Base {operations: [O]}\nservice S with [Base] {resources:[R]}\nresource R {operations: [O]}\noperation O {}", "multiple bindings"; "inherited binding conflicts with resource")]
#[test_case("@mixin service Base {errors:[E]}\n@error(\"server\") structure E {}\nservice S with [Base] {rename:{\"ns#E\":\"s\"}}", "closure collision"; "inherited error in closure")]
#[test_case("resource A {resources: [B]}\nresource B {resources: [A]}", "resource containment cycle"; "indirect cycle")]
#[test_case("resource A {resources: [B C]}\nresource B {resources: [C]}\nresource C {}", "multiple bindings"; "diamond")]
#[test_case("service S {operations: [O] resources: [R]}\nresource R {operations: [O]}\noperation O {}", "multiple bindings"; "service and resource")]
#[test_case("service S {operations: [Missing]}", "unknown target ns#Missing"; "unknown target")]
#[test_case("resource R {}\nstructure Data {r: R}", "cannot be a member target"; "resource as data")]
#[test_case("service S {}\nstructure Data {s: S}", "cannot be a member target"; "service as data")]
#[test_case("resource R {identifiers: {key: String} resources: [Child]}\nresource Child {}", "resource field key"; "missing parent identifier")]
#[test_case("resource R {properties: {key: String} identifiers: {Key: String}}", "resource field key"; "field overlap")]
#[test_case("resource R {properties: {title: String}}", "resource field title"; "unused property")]
#[test_case("resource R {identifiers: {k: String} properties: {title: String} list: All}\n@readonly operation All {input := {items: Items}}\nlist Items {member: Item}\nstructure Item {title: String}", "resource field title"; "list input cannot infer property bindings")]
#[test_case("resource Parent {identifiers: {x: String} resources: [Child]}\nresource Child {identifiers: {x: String y: String} collectionOperations: [All]}\noperation All {}", "invalid collectionOperations"; "collection omits parent identifier")]
#[test_case("resource R {properties: {k: String} operations: [O]}\noperation O {output := {k: Integer}}", "resource field k"; "wrong property target")]
#[test_case("resource R {identifiers: {id: String} list: All}\n@readonly operation All {output := {@required @resourceIdentifier(\"id\") a: String @required @resourceIdentifier(\"id\") b: String}}", "resource field id"; "duplicate list output identifiers")]
#[test_case("resource R {identifiers: {id: String} collectionOperations: [All]}\noperation All {output := {@required @resourceIdentifier(\"id\") a: String @required @resourceIdentifier(\"id\") b: String}}", "resource field id"; "duplicate collection output identifiers")]
#[test_case("resource R {identifiers: {id: String} put: O}\n@idempotent operation O {input := {@required @resourceIdentifier(\"id\") a: String @required @resourceIdentifier(\"id\") b: String}}", "resource field id"; "duplicate explicit identifiers")]
#[test_case("resource R {identifiers: {id: String} put: O}\n@idempotent operation O {input := {@resourceIdentifier(\"id\") alias: String @required id: String}}", "resource field id"; "optional explicit identifier overrides required implicit one")]
#[test_case("resource R {identifiers: {id: String} collectionOperations: [Batch]}\noperation Batch {input := {@resourceIdentifier(\"id\") alias: String}}", "resource field id"; "collection rejects optional explicit identifier")]
#[test_case("resource R {identifiers: {id: String} collectionOperations: [Batch]}\noperation Batch {input := {@required @resourceIdentifier(\"id\") alias: Integer}}", "resource field id"; "collection rejects nonstring explicit identifier")]
#[test_case("resource R {identifiers: {id: String} collectionOperations: [Batch]}\noperation Batch {input := {@required @resourceIdentifier(\"missing\") alias: String}}", "resource field missing"; "collection rejects unknown explicit identifier")]
#[test_case("resource R {identifiers: {id: String} properties: {title: String} read: O}\n@readonly operation O {input := {@required id: String} output := {@property(name: \"id\") label: String title: String}}", "resource field id"; "property alias cannot name identifier")]
#[test_case("resource R {identifiers: {id: String} properties: {title: String} read: O}\n@readonly operation O {input := {@required id: String} output := {id: String title: String}}", "resource field id"; "optional member is not an identifier binding")]
#[test_case("resource R {properties: {title: String} operations: [O]}\noperation O {output := {title: String @property(name: \"title\") label: String}}", "resource field title"; "duplicate property bindings")]
#[test_case("resource R {identifiers: {id: String} properties: {title: String} collectionOperations: [Batch]}\noperation Batch {input := {@nestedProperties items: Items}}\nlist Items {member: Item}\nstructure Item {title: String @notProperty @property(name: \"bogus\") label: String}", "resource field bogus"; "explicit nested property alias is checked before exclusion")]
#[test_case("resource R {properties: {title: String} operations: [O]}\noperation O {output := {@nestedProperties one: Item @nestedProperties two: Item}}\nstructure Item {title: String}", "resource field two"; "second nested property root")]
#[test_case("resource R {identifiers: {id: String} list: All}\n@readonly operation All {output := {@nestedProperties one: Item @nestedProperties two: Item}}\nstructure Item {}", "resource field two"; "second collection marker after a plain structure")]
#[test_case("resource R {identifiers: {id: String} properties: {title: String} list: All}\n@readonly operation All {output := {@nestedProperties item: Item items: Items}}\nlist Items {member: Item}\nstructure Item {title: String}", "resource field title"; "plain collection marker suppresses list inference")]
#[test_case("resource R {identifiers: {id: String} properties: {value: String} list: All}\n@readonly operation All {output := {@nestedProperties items: Items}}\nlist Items {member: Item}\nstructure Item {value: Integer}", "resource field value"; "explicit list element mismatch")]
#[test_case("resource R {identifiers: {id: String} properties: {title: String} list: All}\n@readonly operation All {output := {@nestedProperties items: Items}}\nlist Items {member: Item}\nstructure Item {title: String @required @resourceIdentifier(\"other\") alias: String}", "resource field other"; "explicit list element rejects foreign identifier")]
#[test_case("resource R {identifiers: {id: String} list: All}\n@readonly operation All {output := {items: Items}}\nlist Items {member: Item}\nstructure Item {@required @resourceIdentifier(\"other\") a: String @required @resourceIdentifier(\"other\") b: String}", "resource field other"; "inferred list element rejects duplicate foreign identifier")]
#[test_case("resource R {identifiers: {id: String} list: All}\n@readonly operation All {output := {items: Items others: Others}}\nlist Items {member: Item}\nlist Others {member: Other}\nstructure Other {}\nstructure Item {@required @resourceIdentifier(\"other\") a: String @required @resourceIdentifier(\"other\") b: String}", "resource field other"; "ambiguous list output rejects duplicate explicit identifiers")]
#[test_case("structure Item {@required @resourceIdentifier(\"id\") a: String @required b: String}\napply Item$b @resourceIdentifier(\"id\")", "resource field id"; "unbound structure rejects duplicate applied identifier")]
#[test_case("service S {operations: [O] rename: {\"ns#O\": \"Other\"}}\noperation O {}", "invalid service rename"; "operation rename")]
#[test_case("service S {resources: [R] rename: {\"ns#R\": \"Other\"}}\nresource R {}", "invalid service rename"; "resource rename")]
#[test_case("service S {rename: {\"ns#Data\": \"Other\"}}\nstructure Data {}", "invalid service rename"; "unreachable rename")]
#[test_case("service S {errors: [E] rename: {\"ns#E\": \"E\"}}\n@error(\"client\") structure E {}", "invalid service rename"; "no change")]
#[test_case("service S {errors: [E] rename: {\"ns#E\": \"s\"}}\n@error(\"client\") structure E {}", "closure collision"; "rename to service")]
#[test_case("resource R {identifiers: {id: String} properties: {value: String} list: All}\n@readonly operation All {output := {items: Items}}\nlist Items {member: Item}\nstructure Item {@required @resourceIdentifier(\"foreign\") value: String}\nresource Other {identifiers: {foreign: String} read: GetOther}\n@readonly operation GetOther {input: Item}", "resource field value"; "foreign identifier cannot supply inferred list property")]
#[test_case("resource R {identifiers: {id: String} properties: {value: String} read: Get}\n@readonly operation Get {input := {@required id: String} output := {@nestedProperties data: Item}}\nstructure Item {@required id: String value: String}", "resource field id"; "plain nested property structure cannot infer identifiers")]
#[test_case("resource R {identifiers: {id: String} properties: {value: String} read: Get}\n@readonly operation Get {input := {@required @property(name:\"value\") id: String}}", "resource field value"; "input identifier alias cannot supply property")]
#[test_case("resource R {identifiers: {id: String} properties: {value: String} list: All}\n@readonly operation All {output := {@nestedProperties items: Items}}\nlist Items {member: Item}\nstructure Item {@required @property(name:\"value\") id: String}", "resource field value"; "element identifier alias cannot supply property")]
#[test_case("resource R {identifiers: {id: String} properties: {value: String} read: Get}\n@readonly operation Get {input := {@required id: String} output := {@nestedProperties item: Item}}\nstructure Item {value: String @required @resourceIdentifier(\"\") key: String}", "length min 1"; "nested property cannot hide empty identifier")]
fn rejects_invalid_graph(body: &str, reason: &str) {
    let doc = parse_document(&format!("{HEADER}{body}")).unwrap();
    let error = assemble(&[("api", &doc)]).unwrap_err();
    assert!(error.message.contains(reason), "{error}");
}

#[test_case("resource R {identifiers: {id: String} list: All}\n@readonly operation All {output := {@required @resourceIdentifier(42) id: String}}", "resourceIdentifier", "$", "id"; "malformed list output identifier")]
#[test_case("resource R {identifiers: {id: String} read: Get}\n@readonly operation Get {input := {@required id: String} output := {@nestedProperties data: Data @required id: String}}\nstructure Data {}\napply GetOutput$id @resourceIdentifier(42)", "resourceIdentifier", "$", "id"; "nested properties cannot hide malformed output identifier")]
#[test_case("resource R {identifiers: {id: String} operations: [O]}\noperation O {input := {@required @resourceIdentifier(42) id: String}}", "resourceIdentifier", "$", "id"; "malformed identifier trait cannot fall back")]
#[test_case("resource R {identifiers: {id: String} operations: [O]}\noperation O {input := {@required id: String}}\napply OInput$id @resourceIdentifier(42)", "resourceIdentifier", "$", "id"; "malformed applied identifier trait cannot fall back")]
#[test_case("resource R {properties: {title: String} operations: [O]}\noperation O {output := {@property(name: 42) title: String}}", "property", "$.name", "title"; "non string property alias cannot fall back")]
#[test_case("resource R {identifiers: {id: String} properties: {value: String} read: Get}\n@readonly operation Get {input := {@required id: String} output := {@nestedProperties item: Item}}\nstructure Item {value: String @required @resourceIdentifier(42) key: String}", "resourceIdentifier", "$", "key"; "nested property cannot hide malformed identifier")]
fn rejects_malformed_binding(body: &str, marker: &str, path: &str, field: &str) {
    let doc = parse_document(&format!("{HEADER}{body}")).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert!(report.model.is_none());
    assert!(
        matches!(
            &report.diagnostics[0].kind,
            DiagnosticKind::InvalidTraitValue { trait_id, reason, .. }
                if trait_id == &format!("smithy.api#{marker}") && reason.starts_with(&format!("{path}: expected string"))
        ),
        "{report:?}"
    );
    assert!(
        report.diagnostics.iter().any(|diagnostic| matches!(
            &diagnostic.kind,
            DiagnosticKind::InvalidResourceField(name) if name == field
        )),
        "{report:?}"
    );
}

#[test_case("identifiers"; "identifiers")]
#[test_case("properties"; "properties")]
fn locates_each_invalid_resource_target(role: &str) {
    let source = format!("{HEADER}operation O {{}}\nresource R {{{role}: {{z: O a: O}}}}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let mut spans: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| matches!(d.kind, DiagnosticKind::InvalidRelationship { .. }))
        .map(|d| d.primary.span.clone())
        .collect();
    spans.sort_by_key(|span| span.start);
    let z = source.find("z: O").unwrap() + 3;
    let a = source.find("a: O").unwrap() + 3;
    assert_eq!(spans, [z..z + 1, a..a + 1]);
}

#[test_case("used: String unused: String"; "unused second")]
#[test_case("unused: String used: String"; "unused first")]
fn locates_unused_property_with_shared_target(fields: &str) {
    let source = format!(
        "{HEADER}resource R {{properties: {{{fields}}} operations: [O]}}\noperation O {{output := {{used: String}} }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        finding.kind,
        DiagnosticKind::InvalidResourceField("unused".into())
    );
    let start = source.find("unused: ").unwrap() + "unused: ".len();
    assert_eq!(finding.primary.span, start..start + "String".len());
}

#[test_case("structure Name {}", "structure name {}", false; "case insensitive structure collision")]
#[test_case("string Name", "string name", true; "compatible simple")]
#[test_case("string Name", "@sensitive string name", false; "incompatible traits")]
#[test_case("enum Name { A }", "enum name { A }", true; "matching enums")]
#[test_case("enum Name { A }", "enum name { B }", true; "enum member names do not affect shape traits")]
#[test_case("intEnum Name { A = 1\n}", "intEnum name { A = 1\n}", true; "matching integer enums")]
#[test_case("intEnum Name { A = 1\n}", "intEnum name { A = 2\n}", true; "integer enum values do not affect shape traits")]
#[test_case("enum Name { A }", "intEnum name { A = 1\n}", false; "different enum kinds")]
#[test_case("enum Name { A }", "string name", false; "enum and string")]
#[test_case("intEnum Name { A = 1\n}", "integer name", false; "integer enum and integer")]
#[test_case("enum Name { A }", "@sensitive enum name { A }", false; "different enum shape traits")]
#[test_case("list Name { member: A }\nenum A { X }", "list name { member: B }\nenum B { Y }", true; "compatible lists of enums")]
#[test_case("list Name { @range(min: 1.0) member: Double }", "list name { @range(min: 1.00) member: Double }", true; "equivalent list member traits")]
#[test_case("list Name { @range(min: 1.0) member: Double }", "list name { @range(min: 2.00) member: Double }", false; "different list member traits")]
#[test_case("list Name { member: String }", "list name { member: String }", true; "compatible lists")]
#[test_case("list Name { member: PrimitiveInteger }", "list name { member: PrimitiveInteger }", true; "compatible lists of prelude primitives")]
#[test_case("list Name { member: String }", "list name { member: Float }", false; "incompatible lists")]
fn follows_recursive_data_in_service_closure(left: &str, right: &str, valid: bool) {
    let api = parse_document(&format!("{HEADER}service S {{resources: [R]}}\nresource R {{operations: [O]}}\noperation O {{output: Data}}\nstructure Data {{next: Data a: Name b: other#name}}\n{left}")).unwrap();
    check_closure(&api, right, valid);
}

#[test_case("1.00", true; "equivalent decimal defaults")]
#[test_case("1.01", false; "different decimal defaults")]
fn compares_numeric_defaults_in_service_closure(value: &str, valid: bool) {
    let api = parse_document(&format!("{HEADER}service S {{operations: [Get]}}\noperation Get {{output := {{a: Name = null\nb: other#name = null\n}}}}\n@default(1.0) double Name")).unwrap();
    check_closure(&api, &format!("@default({value}) double name"), valid);
}

fn check_closure(api: &rusty_smithy_ast::Document, right: &str, valid: bool) {
    let other = parse_document(&format!("$version: \"2.0\"\nnamespace other\n{right}")).unwrap();
    let report = assemble_with_diagnostics(&[("api", api), ("other", &other)]);
    assert_eq!(report.model.is_some(), valid, "{report:?}");
    if !valid {
        assert!(matches!(
            report.diagnostics[0].kind,
            DiagnosticKind::ClosureCollision(..)
        ));
    }
}

#[test_case("PrimitiveInteger", "integer", "@default(0)", "", true; "matching pinned prelude traits")]
#[test_case("PrimitiveInteger", "integer", "@default(-0)", "", true; "equal numeric default with different spelling")]
#[test_case("PrimitiveBoolean", "boolean", "@default(false)", "", true; "matching boolean default")]
#[test_case("PrimitiveInteger", "integer", "@default(1)", "", false; "different default")]
#[test_case("PrimitiveInteger", "integer", "", "", false; "missing primitive default")]
#[test_case("PrimitiveInteger", "integer", "@default(0) @sensitive", "", false; "extra local trait on primitive")]
#[test_case("String", "string", "", "", true; "empty trait sets")]
#[test_case("String", "string", "@sensitive", "", false; "extra local trait on string")]
#[test_case("PrimitiveInteger", "long", "@default(0)", "", false; "different scalar kind")]
#[test_case("PrimitiveInteger", "integer", "@default(0)", r#"rename: {"ns#PrimitiveInteger": "primitiveInteger"}"#, false; "explicit case change still collides")]
fn compares_prelude_traits_in_service_closure(
    name: &str,
    kind: &str,
    traits: &str,
    rename: &str,
    valid: bool,
) {
    let source = format!(
        "{HEADER}service S {{resources: [R] {rename}}}
resource R {{operations: [Get]}}
operation Get {{output := {{
    prelude: smithy.api#{name} = null
    local: ns#{name} = null
}}}}
{traits}
{kind} {name}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    if valid {
        let model = report.model.unwrap();
        assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
        let files = to_idl(&model).unwrap();
        let doc = parse_document(&files["ns.smithy"]).unwrap();
        assert_eq!(assemble(&[("output", &doc)]).unwrap(), model);
    } else {
        assert!(report.model.is_none());
        assert!(matches!(
            report.diagnostics[0].kind,
            DiagnosticKind::ClosureCollision(..)
        ));
    }
}

#[test_case("service S {version: \"a\\\"b\" operations: [\"O\" O]}\noperation O {}"; "escaped version and quoted target")]
#[test_case("resource R {operations: [Get] read: Get}\n@readonly operation Get {}"; "same owner")]
#[test_case("resource R {identifiers: {k: String} put: Put create: Create read: Get update: Update delete: Delete list: List}\nstructure Keys {@required @resourceIdentifier(\"k\") key: String}\n@idempotent operation Put {input: Keys}\noperation Create {}\n@readonly operation Get {input: Keys}\noperation Update {input: Keys}\n@idempotent operation Delete {input: Keys}\n@readonly operation List {}"; "all lifecycle roles")]
#[test_case("resource R {properties: {title: String} operations: [O]}\noperation O {output := {@property(name: \"title\") label: String @notProperty other: Integer}}"; "explicit property name")]
#[test_case("resource R {properties: {title: String} operations: [O]}\noperation O {output := {@nestedProperties item: Data}}\nstructure Data {title: String}"; "nested property")]
#[test_case("resource R {identifiers: {k: String} properties: {title: String} list: All}\n@readonly operation All {output := {items: Items}}\nlist Items {member: Item}\nstructure Item {title: String}"; "list element property")]
#[test_case("resource R {identifiers: {id: String} properties: {title: String} list: All}\n@readonly operation All {output := {items: Items}}\nlist Items {member: Item}\nstructure Item {title: String @required @resourceIdentifier(\"other\") alias: String}\nresource Other {identifiers: {other: String} properties: {title: String} read: GetOther}\n@readonly operation GetOther {input: Item}"; "inferred list element shares another resource identifier")]
#[test_case("resource R {identifiers: {id: String} list: All}\n@readonly operation All {output := {items: Items}}\nlist Items {member: Item}\nstructure Item {@required @resourceIdentifier(\"other\") a: String}"; "inferred list element accepts single foreign identifier")]
#[test_case("resource R {identifiers: {id: String} list: All}\n@readonly operation All {output := {items: Items others: Others}}\nlist Items {member: Item}\nlist Others {member: Other}\nstructure Item {@required @resourceIdentifier(\"other\") a: String}\nstructure Other {@required @resourceIdentifier(\"other\") b: String}"; "ambiguous list output scopes explicit identifiers per structure")]
#[test_case("resource R {identifiers: {id: String} properties: {value: String} list: All}\n@readonly operation All {output := {items: Items}}\nlist Items {member: Item}\nstructure Item {value: Integer}"; "inferred list element mismatch")]
#[test_case("resource R {identifiers: {id: String} collectionOperations: [Batch]}\noperation Batch {input := {@required unrelated: String}}"; "collection can omit identifiers with unrelated fields")]
#[test_case("resource R {identifiers: {id: String} properties: {title: String} read: Get list: All}\n@readonly operation Get {input := {@required id: String} output: Item}\n@readonly operation All {output := {@nestedProperties item: Item}}\nstructure Item {title: String}"; "single plain collection marker is advisory")]
#[test_case("resource R {identifiers: {id: String ID: String}}"; "case distinct identifiers")]
#[test_case("resource R {identifiers: {id: Key} operations: [O]}\nstring Key\noperation O {input := {@required id: Key}}"; "custom string implicit identifier")]
#[test_case("resource R {identifiers: {id: Key} operations: [O]}\nenum Key { A }\noperation O {input := {@required @resourceIdentifier(\"id\") alias: Key}}"; "string enum explicit identifier")]
#[test_case("@trait structure Marker {}\n@Marker service S {}\n@Marker resource R {}"; "structure defines a trait for service types")]
#[test_case("resource R {properties: {title: String Title: String} operations: [O]}\noperation O {output := {title: String @property(name: \"Title\") other: String}}"; "case distinct properties")]
#[test_case("resource R {identifiers: {id: String} properties: {title: String} put: O}\n@idempotent operation O {input := {@notProperty @required id: String @required @resourceIdentifier(\"id\") key: String title: String}}"; "explicit identifier with a valid target overrides implicit one")]
#[test_case("resource R {identifiers: {id: String} properties: {title: String} read: Get}\n@mixin structure Key {@required alias: String}\nstructure Input with [Key] {}\napply Input$alias @resourceIdentifier(\"id\")\n@readonly operation Get {input: Input output: Output}\nstructure Output {item: Item}\napply Output$item @nestedProperties\n@mixin structure Fields {@property(name: \"title\") label: String}\nstructure Item with [Fields] {}"; "effective member traits drive resource bindings")]
#[test_case("resource R {identifiers: {id: String} properties: {title: String} list: All}\n@readonly operation All {output := {@required @resourceIdentifier(\"id\") key: String token: String items: Items}}\nlist Items {member: Item}\nstructure Item {title: String}"; "list output identifier preserves element inference")]
#[test_case("service S {operations: [O]}\noperation O {output: Data}\nstructure Data {item: Unit}\nstring Unit"; "implicit unit omitted")]
#[test_case("resource R {identifiers: {id: String} properties: {value: String} list: All}\n@readonly operation All {output := {@nestedProperties items: Items}}\nlist Items {member: Item}\nstructure Item {@required @property(name:\"value\") id: String value: String}"; "element identifier alias does not duplicate property")]
#[test_case("resource R {identifiers: {id: String} properties: {value: String} read: Get}\n@readonly operation Get {input := {@required id: String} output := {@nestedProperties item: Item}}\nstructure Item {value: String @required @resourceIdentifier(\"id\") key: String}"; "nested property can carry valid explicit identifier")]
#[test_case("resource A {resources:[L Shared]}\nresource B {resources:[R Shared]}\nresource L {}\nresource R {}\nresource Shared {resources:[Tail]}\nresource Tail {}"; "independent forks may share a tail")]
fn round_trips_entities(body: &str) {
    let doc = parse_document(&format!("{HEADER}{body}")).unwrap();
    let model = assemble(&[("input", &doc)]).unwrap();
    let json = to_json_ast(&model).unwrap();
    let reloaded = from_json_ast(&json).unwrap();
    assert_eq!(reloaded, model);
    let idl = to_idl(&reloaded).unwrap();
    let doc = parse_document(&idl["ns.smithy"]).unwrap();
    assert_eq!(assemble(&[("output", &doc)]).unwrap(), model);
}

#[test_case(r#""type":"resource","read":{"target":"ns#S"}"#; "lifecycle target")]
#[test_case(r#""type":"service","operations":[{"target":"ns#S","traits":{}}]"#; "decorated reference")]
#[test_case(r#""type":"resource","identifiers":{"x":{"target":"smithy.api#Integer"}}"#; "identifier kind")]
#[test_case(r#""type":"service","rename":{"ns#S":"bad!"}"#; "invalid alias")]
#[test_case(r#""type":"service","rename":{"ns#S":"X","ns#S":"Y"}"#; "duplicate rename")]
#[test_case(r#""type":"resource","resources":[{"target":"ns#S"}]"#; "containment cycle")]
#[test_case(r#""type":"service","operations":["ns#O"]"#; "string reference")]
#[test_case(r#""type":"service","properties":{}"#; "unknown property")]
#[test_case(r#""type":"resource","traits":{"smithy.api#mixin":{}},"identifiers":{"k":{"target":"smithy.api#String"}}"#; "resource mixin field")]
#[test_case(r#""type":"service","mixins":[{"target":"ns#S"}],"traits":{"smithy.api#mixin":{}}"#; "service mixin cycle")]
#[test_case(r#""type":"service","operations":[{"target":"ns#M"}]},"ns#M":{"type":"operation","traits":{"smithy.api#mixin":{}}"#; "operation mixin target")]
fn rejects_invalid_json(fields: &str) {
    let json = format!(r#"{{"smithy":"2.0","shapes":{{"ns#S":{{{fields}}}}}}}"#);
    assert!(from_json_ast(&json).is_err());
}

#[test_case(r#""smithy.api#required":{},"#, "missing"; "unknown identifier")]
#[test_case("", "id"; "optional identifier")]
fn rejects_invalid_explicit_identifier_from_json(required: &str, name: &str) {
    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{
            "ns#R":{{"type":"resource","identifiers":{{"id":{{"target":"smithy.api#String"}}}},
                "collectionOperations":[{{"target":"ns#Batch"}}]}},
            "ns#Batch":{{"type":"operation","input":{{"target":"ns#Input"}}}},
            "ns#Input":{{"type":"structure","members":{{"alias":{{"target":"smithy.api#String",
                "traits":{{{required}"smithy.api#resourceIdentifier":"{name}"}}}}}}}}
        }}}}"#
    );
    let error = from_json_ast(&json).unwrap_err();
    assert!(error.contains(&format!("resource field {name}")), "{error}");
}

#[test_case("operation O {}", r#""type":"operation""#, "O"; "operation identifier")]
#[test_case("operation O {input: Input}\n@input structure Input {}", r#""type":"structure","members":{},"traits":{"smithy.api#input":{}}"#, "Input"; "dedicated input identifier")]
#[test_case("operation O {output: Output}\n@output structure Output {}", r#""type":"structure","members":{},"traits":{"smithy.api#output":{}}"#, "Output"; "dedicated output identifier")]
fn interchange_rejects_non_string_identifier_target(body: &str, fields: &str, target: &str) {
    let source = format!("{HEADER}resource R {{identifiers: {{id: String}}}}\n{body}");
    let doc = parse_document(&source).unwrap();
    let mut model = assemble(&[("api", &doc)]).unwrap();
    let target = format!("ns#{target}");
    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{"ns#R":{{"type":"resource","identifiers":{{"id":{{"target":"{target}"}}}}}},"{target}":{{{fields}}}}}}}"#
    );
    let message = format!("invalid identifiers target {target}");
    assert_eq!(from_json_ast(&json).unwrap_err(), message);
    let ResolvedShape::Resource(resource) = model.shapes.get_mut("ns#R").unwrap() else {
        panic!()
    };
    *resource.identifiers.get_mut("id").unwrap() = target;
    assert_eq!(to_idl(&model).unwrap_err(), message);
    assert_eq!(to_json_ast(&model).unwrap_err(), message);
}

#[test]
fn interchange_rejects_malformed_identifier_trait() {
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: String}} operations: [O]}}\noperation O {{input := {{@required @resourceIdentifier(\"id\") id: String}}}}"
    );
    let doc = parse_document(&source).unwrap();
    let mut model = assemble(&[("api", &doc)]).unwrap();
    let json = to_json_ast(&model).unwrap();
    let invalid = json.replace(
        r#""smithy.api#resourceIdentifier":"id""#,
        r#""smithy.api#resourceIdentifier":42"#,
    );
    let message = "invalid resource field id";
    assert_eq!(from_json_ast(&invalid).unwrap_err(), message);
    *model
        .traits
        .get_mut("ns#OInput$id")
        .unwrap()
        .get_mut("smithy.api#resourceIdentifier")
        .unwrap() = MetadataValue::Number("42".into());
    assert_eq!(to_idl(&model).unwrap_err(), message);
    assert_eq!(to_json_ast(&model).unwrap_err(), message);
}

#[test_case("service"; "service trait definition")]
#[test_case("resource"; "resource trait definition")]
fn rejects_entity_trait_definition(kind: &str) {
    let message = format!("smithy.api#trait cannot apply to {kind} ns#T");
    let definition = format!("{kind} T {{}}");
    let source = format!("{HEADER}@trait {definition}");
    let doc = parse_document(&source).unwrap();
    let error = assemble(&[("api", &doc)]).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(&source[error.span], "@trait");

    let source = format!("{HEADER}{definition}\napply T @smithy.api#trait\n@T string Data");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(report.diagnostics[0].kind.to_string(), message);
    assert_eq!(
        &source[report.diagnostics[0].primary.span.clone()],
        "@smithy.api#trait"
    );
    assert_eq!(
        report.diagnostics[1].kind,
        DiagnosticKind::NotATrait("ns#T".into())
    );

    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{"ns#T":{{"type":"{kind}","traits":{{"smithy.api#trait":{{}}}}}}}}}}"#
    );
    assert_eq!(from_json_ast(&json).unwrap_err(), message);

    let doc = parse_document(&format!("{HEADER}{definition}")).unwrap();
    let mut model = assemble(&[("api", &doc)]).unwrap();
    drop(model.traits.entry("ns#T".into()).or_default().insert(
        "smithy.api#trait".into(),
        MetadataValue::Object(BTreeMap::new()),
    ));
    assert_eq!(model.trait_kind("ns#T"), None);
    assert_eq!(to_idl(&model).unwrap_err(), message);
    assert_eq!(to_json_ast(&model).unwrap_err(), message);
}

#[test]
fn rejects_cross_namespace_private_entity_target() {
    let api = parse_document(&format!("{HEADER}service S {{operations: [data#Hidden]}}")).unwrap();
    let data = parse_document("namespace data\n@private operation Hidden {}").unwrap();
    let report = assemble_with_diagnostics(&[("api", &api), ("data", &data)]);
    assert!(report.model.is_none());
    let finding = &report.diagnostics[0];
    assert_eq!(
        finding.kind,
        DiagnosticKind::PrivateTarget("data#Hidden".into())
    );
    assert_eq!(finding.primary.source, "api");
    assert_eq!(finding.related.as_ref().unwrap().source, "data");

    let json = r#"{"smithy":"2.0","shapes":{
        "ns#S":{"type":"service","operations":[{"target":"data#Hidden"}]},
        "data#Hidden":{"type":"operation","traits":{"smithy.api#private":{}}}
    }}"#;
    let message = "cannot target private shape data#Hidden across namespaces";
    assert_eq!(from_json_ast(json).unwrap_err(), message);

    let api = parse_document(&format!("{HEADER}service S {{}}")).unwrap();
    let mut model = assemble(&[("api", &api), ("data", &data)]).unwrap();
    let ResolvedShape::Service(service) = model.shapes.get_mut("ns#S").unwrap() else {
        panic!()
    };
    assert!(service.operations.insert("data#Hidden".into()));
    assert_eq!(to_idl(&model).unwrap_err(), message);
    assert_eq!(to_json_ast(&model).unwrap_err(), message);
}

#[test]
fn permits_contextual_rename_of_reachable_private_shape() {
    let api = parse_document(&format!(
        "{HEADER}service S {{operations: [data#Get] rename: {{\"data#Hidden\": \"Visible\"}}}}"
    ))
    .unwrap();
    let data = parse_document(
        "namespace data\noperation Get {output: Hidden}\n@private structure Hidden {}",
    )
    .unwrap();
    let model = assemble(&[("api", &api), ("data", &data)]).unwrap();
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
}

#[test]
fn validates_mutated_deep_graph_without_recursing() {
    let mut source = format!("{HEADER}service S {{resources: [R0]}}\n");
    for i in 0..3000 {
        writeln!(source, "resource R{i} {{resources: [R{}]}}", i + 1).unwrap();
    }
    source.push_str("resource R3000 {}");
    let doc = parse_document(&source).unwrap();
    let mut model = assemble(&[("deep", &doc)]).unwrap();
    let Some(ResolvedShape::Resource(last)) = model.shapes.get_mut("ns#R3000") else {
        panic!()
    };
    assert!(last.resources.insert("ns#R0".into()));
    assert!(to_idl(&model).unwrap_err().contains("containment cycle"));
    assert!(
        to_json_ast(&model)
            .unwrap_err()
            .contains("containment cycle")
    );
}

#[test_case("A", "B"; "first shared ancestor forks again")]
#[test_case("B", "A"; "second shared ancestor forks again")]
fn detects_reconvergence_after_independent_paths_join(fork: &str, other: &str) {
    let source = format!(
        "{HEADER}resource {fork} {{resources:[Shared Tail]}}\nresource {other} {{resources:[Shared Leaf]}}\nresource Leaf {{}}\nresource Shared {{resources:[Tail]}}\nresource Tail {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("overlap", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::MultipleBindings("ns#Tail".into())
    );
}

#[test_case(100, 1, false; "forks above one diamond")]
#[test_case(0, 100, false; "chain of diamonds")]
#[test_case(3, 4, false; "forks above multiple diamonds")]
#[test_case(0, 100, true; "service above chain of diamonds")]
#[test_case(0, 1, true; "service and containment share a diamond")]
fn reports_each_duplicate_resource_binding_once(forks: usize, diamonds: usize, service: bool) {
    let mut source = HEADER.to_owned();
    if service {
        source.push_str("service S {resources: [R0]}\n");
    }
    for i in 0..forks + diamonds {
        writeln!(source, "resource R{i} {{resources: [R{} A{i}]}}", i + 1).unwrap();
        if i < forks {
            writeln!(source, "resource A{i} {{}}").unwrap();
        } else {
            writeln!(source, "resource A{i} {{resources: [R{}]}}", i + 1).unwrap();
        }
    }
    writeln!(source, "resource R{} {{}}", forks + diamonds).unwrap();
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("diamonds", &doc)]);
    assert_eq!(report.diagnostics.len(), diamonds);
    for (index, diagnostic) in report.diagnostics.iter().enumerate() {
        let name = format!("R{}", forks + index + 1);
        assert_eq!(
            diagnostic.kind,
            DiagnosticKind::MultipleBindings(format!("ns#{name}"))
        );
        assert_eq!(&source[diagnostic.primary.span.clone()], name);
    }
}

#[test_case("resource A {resources:[B]}\nresource B {}", "ns#B"; "direct and nested resource")]
#[test_case("resource A {resources:[C]}\nresource B {resources:[C]}\nresource C {}", "ns#C"; "distinct service roots share resource")]
fn detects_service_only_resource_diamonds(resources: &str, target: &str) {
    let source = format!("{HEADER}service S {{resources:[A B]}}\n{resources}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("service", &doc)]);
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].kind,
        DiagnosticKind::MultipleBindings(target.into())
    );
}

#[test_case("operations", "id: String"; "instance operation misses inherited identifier")]
#[test_case("collectionOperations", "id: String local: String"; "collection operation misses inherited identifier")]
fn shared_child_reports_one_invalid_operation(role: &'static str, identifiers: &str) {
    let mut source = format!(
        "{HEADER}resource Child {{identifiers: {{{identifiers}}} {role}: [Op]}}\noperation Op {{}}\n"
    );
    for index in 0..100 {
        writeln!(
            source,
            "resource Parent{index} {{identifiers: {{id: String}} resources: [Child]}}"
        )
        .unwrap();
    }
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("parents", &doc)]);
    assert_eq!(report.diagnostics.len(), 1);
    assert_eq!(
        report.diagnostics[0].kind,
        DiagnosticKind::InvalidRelationship {
            property: role,
            target: "ns#Op".into(),
        }
    );
}

#[test_case("A B", 1; "two operation owners")]
#[test_case("A B C", 2; "three operation owners")]
fn repeated_service_closures_report_each_conflicting_owner_once(owners: &str, expected: usize) {
    let mut source = format!("{HEADER}operation Op {{}}\n");
    for owner in owners.split_whitespace() {
        writeln!(source, "resource {owner} {{operations: [Op]}}").unwrap();
    }
    for index in 0..100 {
        writeln!(source, "service S{index} {{resources: [{owners}]}}").unwrap();
    }
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("services", &doc)]);
    assert_eq!(report.diagnostics.len(), expected);
    for diagnostic in report.diagnostics {
        assert_eq!(
            diagnostic.kind,
            DiagnosticKind::MultipleBindings("ns#Op".into())
        );
        assert_eq!(&source[diagnostic.primary.span], "Op");
    }
}

#[test_case("read", "", "missing", true; "read lacks readonly")]
#[test_case("list", "", "missing", true; "list lacks readonly")]
#[test_case("put", "", "missing", true; "put lacks idempotent")]
#[test_case("delete", "", "missing", true; "delete lacks idempotent")]
#[test_case("update", "@readonly", "missing", true; "update forbids readonly")]
#[test_case("create", "@readonly", "missing", true; "create forbids readonly")]
#[test_case("read", "", "", true; "empty identifier does not suppress lifecycle")]
#[test_case("read", "@readonly", "missing", false; "valid read avoids missing identifier cascade")]
#[test_case("put", "@idempotent", "missing", false; "valid put avoids missing identifier cascade")]
#[test_case("list", "@readonly", "missing", false; "valid list avoids inherited identifier cascade")]
fn checks_lifecycle_despite_invalid_identifier(
    role: &'static str,
    traits: &str,
    name: &str,
    invalid_lifecycle: bool,
) {
    let source = format!(
        r#"{HEADER}resource Parent {{identifiers: {{id: String}} resources: [R]}}
resource R {{identifiers: {{id: String local: String}} {role}: Get}}
{traits} operation Get {{
    input: In
}}
structure In {{@required @resourceIdentifier("{name}") alias: String}}"#
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("lifecycle", &doc)]);
    let kinds = binding_diagnostics(
        report.diagnostics,
        name.is_empty().then_some("resourceIdentifier"),
    );
    let field = if name.is_empty() { "alias" } else { name };
    assert!(kinds.contains(&DiagnosticKind::InvalidResourceField(field.into())));
    assert_eq!(
        kinds.contains(&DiagnosticKind::InvalidRelationship {
            property: role,
            target: "ns#Get".into(),
        }),
        invalid_lifecycle,
        "{kinds:?}"
    );
    assert_eq!(kinds.len(), 1 + usize::from(invalid_lifecycle));
}

fn binding_diagnostics(
    diagnostics: Vec<rusty_smithy_interpreter::Diagnostic>,
    malformed: Option<&str>,
) -> Vec<DiagnosticKind> {
    let mut kinds = diagnostics.into_iter().map(|d| d.kind);
    if let Some(marker) = malformed {
        assert!(
            matches!(kinds.next(), Some(DiagnosticKind::InvalidTraitValue { trait_id, .. })
            if trait_id == format!("smithy.api#{marker}"))
        );
    }
    kinds.collect()
}

#[test_case("\"\""; "empty identifier")]
#[test_case("42"; "non-string identifier")]
fn invalid_explicit_name_reports_only_the_member(value: &str) {
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: String}} properties: {{title: String}} read: Get}}
@readonly operation Get {{input: In output: Out}}
structure In {{@required @resourceIdentifier({value}) alias: String}}
structure Out {{title: String}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert_eq!(
        binding_diagnostics(report.diagnostics, Some("resourceIdentifier")),
        [DiagnosticKind::InvalidResourceField("alias".into())]
    );
}

#[test_case("@nestedProperties", r#"@required @resourceIdentifier("missing") alias: String title: String"#, "missing"; "invalid element identifier before property")]
#[test_case("", r#"title: String @required @resourceIdentifier("") alias: String"#, "alias"; "malformed inferred identifier after property")]
#[test_case("@nestedProperties", "extra: String title: String", "extra"; "invalid element property before sibling")]
fn list_element_error_preserves_property_usage(marker: &str, members: &str, error: &str) {
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: String}} properties: {{title: String}} list: All}}
@readonly operation All {{output := {{{marker} items: Items}}}}
list Items {{member: Item}}
structure Item {{{members}}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("list", &doc)]);
    assert_eq!(
        binding_diagnostics(
            report.diagnostics,
            (error == "alias").then_some("resourceIdentifier")
        ),
        [DiagnosticKind::InvalidResourceField(error.into())]
    );
}

#[test_case(r#"@required @resourceIdentifier("") alias: String"#, "title: String", "", &["alias", "other"]; "empty input identifier and valid output")]
#[test_case("@required @resourceIdentifier(42) alias: String title: String", "", "", &["alias", "other"]; "invalid input identifier and valid sibling")]
#[test_case("title: String", r#"@required @resourceIdentifier("missing") alias: String other: String"#, "", &["missing"]; "invalid output identifier and valid sibling")]
#[test_case("", "extra: String title: String", "", &["extra", "other"]; "unknown before property")]
#[test_case("", "title: String extra: String", "", &["extra", "other"]; "unknown after property")]
#[test_case("extra: String", "title: String", "", &["extra", "other"]; "unknown input and valid output")]
#[test_case("", "@nestedProperties data: Data", "structure Data {extra: String title: String}", &["extra", "other"]; "unknown nested sibling")]
#[test_case("", r#"@property(name: "title") first: Integer other: String"#, "", &["title"]; "wrong target before property")]
#[test_case("", r#"title: String @property(name: "title") again: String other: String"#, "", &["title"]; "duplicate before property")]
#[test_case("", "@property(name: 42) bad: String title: String other: String", "", &["bad"]; "malformed alias before properties")]
#[test_case(r#"@required @resourceIdentifier("missing") alias: String"#, "@nestedProperties data: Data", "structure Data {title: String other: String}", &["missing"]; "unknown input identifier and nested output")]
fn preserves_independent_property_usage(input: &str, output: &str, nested: &str, errors: &[&str]) {
    let source = format!(
        "{HEADER}resource R {{properties: {{title: String other: String}} operations: [Op]}}
operation Op {{input: In output: Out}}
structure In {{{input}}}
structure Out {{{output}}}
{nested}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("properties", &doc)]);
    let malformed = match errors.first() {
        Some(&"alias") => Some("resourceIdentifier"),
        Some(&"bad") => Some("property"),
        _ => None,
    };
    let kinds = binding_diagnostics(report.diagnostics, malformed);
    let expected: Vec<_> = errors
        .iter()
        .map(|&name| DiagnosticKind::InvalidResourceField(name.into()))
        .collect();
    assert_eq!(kinds, expected);
}

#[test_case(r#"@notProperty @property(name:"title") label: String"#, "", "", &["title"]; "excluded alias alone leaves property unused")]
#[test_case("", r#"@notProperty @property(name:"title") label: String"#, "", &["title"]; "excluded output alias leaves property unused")]
#[test_case("", r#"@notProperty @property(name:"title") label: String title: String"#, "", &[]; "excluded alias does not duplicate real property")]
#[test_case("", r#"@notProperty @property(name:"bogus") label: String title: String"#, "", &["bogus"]; "excluded alias still requires a declared name")]
#[test_case("", r#"@skip @property(name:"title") label: String"#, "@trait @notProperty structure skip {}", &["title"]; "custom exclusion prevents alias usage")]
#[test_case(r#"@idempotencyToken @property(name:"title") label: String"#, "", "", &["title"]; "token alias is excluded")]
#[test_case("", "@nestedProperties data: Data", "@trait @notProperty structure skip {}\nstructure Data {@skip @property(name:\"title\") label: String}", &["title"]; "nested excluded alias")]
#[test_case(r#"@property(name:"ghost") label: String @nestedProperties data: Data"#, "", "structure Data {title: String}", &["ghost"]; "unknown input alias before nested carrier")]
#[test_case("", r#"@nestedProperties data: Data @property(name:"ghost") label: String"#, "structure Data {title: String}", &["ghost"]; "unknown output alias after nested carrier")]
#[test_case("", r#"@nestedProperties data: Data @property(name:"title") label: Integer"#, "structure Data {}", &["title"]; "envelope alias leaves property unused")]
#[test_case("", r#"@nestedProperties data: Data @property(name:"title") label: Integer"#, "structure Data {title: String}", &[]; "envelope alias checks only the name")]
#[test_case("title: Integer", "@nestedProperties data: In", "", &["title"]; "direct input shared with nested output")]
#[test_case("@nestedProperties data: Out", "title: Integer", "", &["title"]; "nested input shared with direct output")]
#[test_case(r#"@required @resourceIdentifier("missing") alias: String title: Integer"#, "", "", &["missing","title"]; "bad input identifier and target")]
#[test_case("", r#"@required @resourceIdentifier("missing") alias: String title: Integer"#, "", &["missing","title"]; "bad output identifier and target")]
#[test_case(r#"@required @resourceIdentifier("a") x: String @required @resourceIdentifier("b") y: String"#, "@nestedProperties data: Data", "structure Data {title: Integer bad: String worse: String}", &["a","b","title","bad","worse"]; "all identifiers and nested properties")]
#[test_case("", r#"title: Integer @property(name:"title") a: Integer @property(name:"title") b: String"#, "", &["title","title","title"]; "two target errors and one property conflict")]
#[test_case("", "@property(name:42) bad: String @property(name:12) worse: String title: String", "", &["smithy.api#property on ns#Out$bad","smithy.api#property on ns#Out$worse","bad","worse"]; "each malformed property alias")]
#[test_case(r#"@required @resourceIdentifier("") x: String @required @resourceIdentifier("missing") y: String title: Integer"#, "", "", &["smithy.api#resourceIdentifier on ns#In$x","x","missing","title"]; "malformed identifier cannot mask later errors")]
#[test_case("title: Integer", "title: Integer", "", &["title","title"]; "distinct sides keep same named errors")]
#[test_case("@nestedProperties data: Data", "@nestedProperties result: Data", "structure Data {title: Integer}", &["title"]; "shared nested property checked once")]
#[test_case("", "@nestedProperties first: Data @nestedProperties second: Data @nestedProperties third: Data", "structure Data {}", &["second","third","title"]; "each additional marker conflicts")]
fn resource_field_diagnostics(input: &str, output: &str, nested: &str, errors: &[&str]) {
    let source = format!(
        "{HEADER}resource R {{properties: {{title: String}} operations: [Op]}}
operation Op {{input: In output: Out}}
structure In {{{input}}}
structure Out {{{output}}}
{nested}"
    );
    assert_resource_fields(&source, errors);
}

#[test_case("Data", "Envelope"; "direct input excludes identifier")]
#[test_case("Envelope", "Data"; "direct output excludes identifier")]
fn shared_carrier_identifiers(input: &str, output: &str) {
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: String}} properties: {{title: String}} operations: [Op]}}
operation Op {{input: {input} output: {output}}}
structure Envelope {{@required id: String @nestedProperties data: Data}}
structure Data {{@required id: String title: Integer}}"
    );
    assert_resource_fields(&source, &["id", "title"]);
}

#[test_case("collectionOperations: [O]", "ghost", "title: String", &["ghost"]; "collection envelope alias must exist")]
#[test_case("collectionOperations: [O]", "title", "", &["title"]; "collection envelope alias cannot supply property")]
#[test_case("create: O collectionOperations: [O]", "ghost", "title: String", &["ghost"]; "mixed roles check envelope alias once")]
fn collection_envelope_alias(roles: &str, alias: &str, fields: &str, errors: &[&str]) {
    let source = format!(
        r#"{HEADER}resource R {{identifiers: {{id: String}} properties: {{title: String}} {roles}}}
operation O {{output := {{@nestedProperties items: Items @property(name:"{alias}") label: String}}}}
list Items {{member: Item}}
structure Item {{{fields}}}"#
    );
    assert_resource_fields(&source, errors);
}

#[test_case(r#"@required @resourceIdentifier("missing") alias: String title: Integer extra: String"#, &["missing","title","extra"]; "explicit element identifier and properties")]
#[test_case(r#"@notProperty @property(name:"title") label: String"#, &[]; "element alias overrides exclusion")]
#[test_case(r#"@notProperty @property(name:"bad") label: String title: Integer"#, &["bad","title"]; "excluded element alias and bad sibling")]
fn repeated_collection_fields(members: &str, errors: &[&str]) {
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: String}} properties: {{title: String}} list: O collectionOperations: [O]}}
@readonly operation O {{output := {{@nestedProperties items: Items}}}}
list Items {{member: Item}}
structure Item {{{members}}}"
    );
    assert_resource_fields(&source, errors);
}

#[test_case("collectionOperations: [O]", "Data", "Envelope", "@nestedProperties", r#"@property(name:"ghost") bad: String title: String"#, &["ghost"]; "input envelope and explicit output element")]
#[test_case("collectionOperations: [O]", "Envelope", "Data", "@nestedProperties", r#"@required @resourceIdentifier("ghost") bad: String title: String"#, &["ghost"]; "output envelope and explicit input element")]
#[test_case("create: O collectionOperations: [O]", "Envelope", "Data", "@nestedProperties", "title: Integer", &["title"]; "create output and explicit input element")]
#[test_case("list: O", "Data", "Envelope", "", r#"@resourceIdentifier("id") bad: String @property(name:"ghost") label: String title: Integer"#, &["id","ghost","selector smithy.api#resourceIdentifier on ns#Data$bad"]; "input envelope and inferred output element")]
#[test_case("list: O", "Explicit", "Envelope", "", r#"@resourceIdentifier("id") bad: String title: Integer"#, &["id","title","selector smithy.api#resourceIdentifier on ns#Data$bad"]; "explicit and inferred elements")]
#[test_case("create: O collectionOperations: [O]", "Nested", "Envelope", "@nestedProperties", "@required id: String title: Integer", &["id","title"]; "nested structure and explicit element")]
#[test_case("collectionOperations: [O]", "Data", "Envelope", "@nestedProperties", r#"@property(name:"ghost") a: String @property(name:"ghost") b: String title: String"#, &["ghost","ghost","ghost"]; "two invalid aliases and one conflict")]
#[test_case("collectionOperations: [O]", "Data", "Envelope", "@nestedProperties", r#"@notProperty @property(name:"title") label: String"#, &[]; "element alias still supplies property")]
#[test_case("create: O collectionOperations: [O]", "Nested", "Envelope", "@nestedProperties", r#"@required @property(name:"title") id: String @notProperty @property(name:"title") label: String"#, &[]; "disjoint aliases do not conflict across roles")]
#[test_case("collectionOperations: [O]", "Data", "Envelope", "@nestedProperties", r#"@required @resourceIdentifier("ghost") bad: String @property(name:"ghost") label: String title: String"#, &["ghost","ghost"]; "identifier and property independently reject same name")]
fn overlapping_carriers(
    roles: &str,
    input: &str,
    output: &str,
    marker: &str,
    members: &str,
    errors: &[&str],
) {
    let traits = if roles == "list: O" { "@readonly" } else { "" };
    let extra = match input {
        "Explicit" => "structure Explicit {@nestedProperties items: Items}",
        "Nested" => "structure Nested {@nestedProperties data: Data}",
        _ => "",
    };
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: String}} properties: {{title: String}} {roles}}}
{traits} operation O {{input: {input} output: {output}}}
structure Data {{{members}}}
structure Envelope {{{marker} items: Items}}
{extra}
list Items {{member: Data}}"
    );
    assert_resource_fields(&source, errors);
}

#[test_case("@readonly", "create"; "readonly conflicts with create")]
#[test_case("", "list"; "mutating conflicts with list")]
fn shared_lifecycle_carriers(traits: &str, invalid_role: &str) {
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: String}} properties: {{title: String}} create: O list: O collectionOperations: [O]}}
{traits} operation O {{input: Data output: Envelope}}
structure Data {{title: Integer}}
structure Envelope {{@nestedProperties items: Items}}
list Items {{member: Data}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("roles", &doc)]);
    assert_eq!(report.diagnostics.len(), 2);
    assert!(report.diagnostics.iter().any(|d| matches!(&d.kind, DiagnosticKind::InvalidRelationship { property, .. } if *property == invalid_role)));
    assert!(
        report.diagnostics.iter().any(
            |d| matches!(&d.kind, DiagnosticKind::InvalidResourceField(name) if name == "title")
        )
    );
}

#[test_case("input: Data", &["second"]; "shared carrier input")]
#[test_case("output: Data", &["second"]; "shared carrier output")]
#[test_case("input: Data output: Data", &["second"]; "shared carrier structure")]
#[test_case("input: Data output: Other", &["second", "second"]; "independent carrier structures")]
fn ambiguous_carrier_markers(sides: &str, errors: &[&str]) {
    let members = "@nestedProperties first: Items @nestedProperties second: Items";
    let other = if sides.contains("Other") {
        format!("structure Other {{{members}}}")
    } else {
        String::new()
    };
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: String}} create: O collectionOperations: [O]}}
operation O {{{sides}}}
structure Data {{{members}}}
{other}
list Items {{member: Item}}
structure Item {{}}"
    );
    assert_resource_fields(&source, errors);
}

#[test_case("input", true, ""; "collection input element")]
#[test_case("output", true, ""; "collection output element")]
#[test_case("input", true, "title: String"; "collection element and create input")]
#[test_case("output", true, "title: String"; "collection element and create output")]
#[test_case("input", false, "title: String"; "create input sibling")]
#[test_case("output", false, "title: String"; "create output sibling")]
#[test_case("input", false, ""; "create input cannot infer element properties")]
#[test_case("output", false, ""; "create output cannot infer element properties")]
fn create_with_marked_list(side: &str, collection: bool, sibling: &str) {
    let binding = if collection {
        "collectionOperations: [O]"
    } else {
        ""
    };
    let body = format!(
        "resource R {{identifiers: {{id: String}} properties: {{title: String}} create: O {binding}}}
operation O {{ {side} := {{ @nestedProperties items: Items {sibling} }} }}
list Items {{member: Item}}
structure Item {{title: String}}"
    );
    if collection || !sibling.is_empty() {
        round_trips_entities(&body);
    } else {
        assert_resource_fields(&format!("{HEADER}{body}"), &["title"]);
    }
}

#[test_case("read: O operations: [O]", "output: Data", "", &["missing","title"]; "repeated output checks")]
#[test_case("read: O operations: [O]", "input: Data output: Data", "", &["missing","title"]; "shared input and output checks")]
#[test_case("read: O operations: [O]", "output: Data", "resource Other {properties: {title: String} operations: [O]}", &["missing","title","missing","title"]; "separate resource owners")]
#[test_case("operations: [O Other]", "output: Data", "operation Other {output: Data}", &["missing","title","missing","title"]; "separate operations")]
fn shared_operation_fields(roles: &str, sides: &str, other: &str, errors: &[&str]) {
    let source = format!(
        r#"{HEADER}resource R {{properties: {{title: String}} {roles}}}
@readonly operation O {{{sides}}}
structure Data {{@required @resourceIdentifier("missing") alias: String title: Integer}}
{other}"#
    );
    assert_resource_fields(&source, errors);
}

fn assert_resource_fields(source: &str, errors: &[&str]) {
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("resource", &doc)]);
    let mut actual: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| match &d.kind {
            DiagnosticKind::InvalidResourceField(name) => name.clone(),
            DiagnosticKind::InvalidTraitTarget {
                target, trait_id, ..
            } => {
                format!("selector {trait_id} on {target}")
            }
            DiagnosticKind::InvalidTraitValue {
                target, trait_id, ..
            } => {
                format!("{trait_id} on {target}")
            }
            _ => panic!("{d:?}"),
        })
        .collect();
    let mut expected = errors.to_vec();
    expected.sort_unstable();
    actual.sort_unstable();
    assert_eq!(actual, expected);
    assert_eq!(report.model.is_some(), errors.is_empty());
}

#[test_case("read: O operations: [O]", "@readonly", "", &["read"]; "one missing instance identifier")]
#[test_case("list: O collectionOperations: [O]", "@readonly", "@required id: String", &["list"]; "one full collection binding")]
#[test_case("read: O collectionOperations: [O]", "@readonly", "@required id: String", &["collectionOperations"]; "collection still rejects full binding")]
#[test_case("list: O operations: [O]", "@readonly", "", &["operations"]; "instance still requires full binding")]
#[test_case("read: O update: O operations: [O]", "@readonly", "@required id: String", &["update"]; "later lifecycle traits checked independently")]
#[test_case("read: O operations: [O]", "@readonly", "@required id: String", &[]; "valid repeated binding")]
fn repeated_resource_roles(roles: &str, traits: &str, input: &str, errors: &[&str]) {
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: String}} {roles}}}
{traits} operation O {{input := {{{input}}}}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("roles", &doc)]);
    let actual: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| match &d.kind {
            DiagnosticKind::InvalidRelationship { property, .. } => *property,
            _ => panic!("{d:?}"),
        })
        .collect();
    assert_eq!(actual, errors);
}

#[test_case(1500, ""; "linear tail")]
#[test_case(600, "resource Fork {resources: [Left Right]}\nresource Left {}\nresource Right {}\n"; "linear tail and disconnected fork")]
fn independent_resource_roots_round_trip_a_shared_linear_tail(count: usize, fork: &str) {
    let mut source = HEADER.to_owned();
    source.push_str(fork);
    for i in 0..count {
        writeln!(source, "resource Root{i} {{resources: [Tail0]}}").unwrap();
        writeln!(source, "resource Tail{i} {{resources: [Tail{}]}}", i + 1).unwrap();
    }
    writeln!(source, "resource Tail{count} {{}}").unwrap();
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("shared", &doc)]).unwrap();
    let reloaded = from_json_ast(&to_json_ast(&model).unwrap()).unwrap();
    assert_eq!(reloaded, model);
    assert!(to_idl(&reloaded).is_ok());
}
