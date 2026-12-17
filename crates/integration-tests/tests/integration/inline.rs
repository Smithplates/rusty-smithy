//! Inline collection assembly before the public 2.1 gate opens.

use std::collections::BTreeMap;

use rusty_smithy_ast::{
    Document, OperationIo, OperationPropertyKind, ShapeKind, SpannedText, StatementKind, Target,
};
use rusty_smithy_interpreter::{
    DiagnosticKind, MetadataValue, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

const DATA: &str = include_str!("../../fixtures/inline/data.smithy");
const OTHER: &str = include_str!("../../fixtures/inline/other.smithy");
const TYPES: &str = include_str!("../../fixtures/inline/types.smithy");
const KEY: &str = include_str!("../../fixtures/inline/key.smithy");
const DEPTH: &str = include_str!("../../fixtures/inline/depth.smithy");
const OPERATION: &str = include_str!("../../fixtures/inline/operation.smithy");
const SERVICE: &str = include_str!("../../fixtures/inline/service.smithy");
const MIXINS: &str = include_str!("../../fixtures/inline/mixins.smithy");

#[test_case("{Absent: Read}", ":test(> *)", &["Absent", "Read"], true; "rejected value dominates an unresolved key")]
#[test_case("{Read: Absent}", ":test(> *)", &["Read", "Absent"], true; "rejected key dominates an unresolved value")]
#[test_case("{Absent: [Read]}", ":test(> *)", &["Absent", "Read"], true; "nested rejected leaf dominates an unresolved key")]
#[test_case("{Read: [Absent]}", ":test(> *)", &["Read", "Absent"], true; "rejected key dominates a nested unresolved leaf")]
#[test_case("{Absent: [Read]}", ":is(:test(> *), :not(> *))", &["Absent", "Read"], true; "rejected inline target remains possible under negation")]
#[test_case("{String: [Absent]}", ":test(> *)", &["Absent"], false; "only unresolved leaves keep possible evidence")]
#[test_case("{String: [Integer]}", ":test(> map)", &[], false; "resolved collection supplies a map")]
fn declared_operation_evidence_checks_inline_leaves(
    target: &str,
    predicate: &str,
    leaves: &[&str],
    rejected: bool,
) {
    let selector = format!(
        "service:test(-[operation]-> operation[id|name=Missing]) -[operation]-> operation -[input]-> structure > member{predicate}"
    );
    let source = format!(
        r#"$version: "2.0"
namespace example
@trait(selector: "{selector}") structure mark {{}}
service Api {{ operations: [Missing, Read] }}
operation Read {{ input: Input }}
structure Input {{ @mark value: {target} }}
"#
    );
    let document = fixture(&source, &[target]);
    let report = assemble_with_diagnostics(&[("input", &document)]);
    assert!(report.model.is_none());
    let mut expected: Vec<_> = leaves
        .iter()
        .map(|&leaf| {
            let id = format!("example#{leaf}");
            let kind = if leaf == "Read" {
                DiagnosticKind::InvalidMemberTarget(id)
            } else {
                DiagnosticKind::UnknownTarget(id)
            };
            (kind, leaf)
        })
        .collect();
    expected.push((
        DiagnosticKind::UnknownTarget("example#Missing".into()),
        "Missing",
    ));
    if rejected {
        expected.push((
            DiagnosticKind::InvalidTraitTarget {
                target: "example#Input$value".into(),
                trait_id: "example#mark".into(),
                selector,
            },
            "@mark",
        ));
    }
    let findings: Vec<_> = report
        .diagnostics
        .into_iter()
        .map(|error| (error.kind, &source[error.primary.span]))
        .collect();
    assert_eq!(findings, expected);
}

#[test_case(false; "string key first")]
#[test_case(true; "integer key first")]
fn reused_inline_maps_check_their_local_key_kind(reverse: bool) {
    let body = "structure S {field: {Key: String}}";
    let valid = fixture(
        &format!("namespace example\nstring Key\n{body}"),
        &["{Key: String}"],
    );
    let source = format!("namespace example\ninteger Key\n{body}");
    let invalid = fixture(&source, &["{Key: String}"]);
    let mut files = [("valid", &valid), ("invalid", &invalid)];
    assert!(assemble(&files[..1]).is_ok());
    let invalid_alone = assemble(&files[1..]).unwrap_err();
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [key, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        key.kind,
        DiagnosticKind::InvalidMapKey("example#Key".into())
    );
    assert_eq!(key.primary.source, "invalid");
    assert_eq!(&source[key.primary.span.clone()], "Key");
    assert_eq!(
        conflict.kind,
        DiagnosticKind::IncompatibleShape("example#Key".into())
    );
    assert_eq!(assemble(&files).unwrap_err(), invalid_alone);
}

#[test_case("FetchInput", &["names", "key", "groups", "limit"], &MetadataValue::Array(vec![]), "5"; "transitive input defaults")]
#[test_case("FetchOutput", &["names", "key", "count"], &MetadataValue::Null, "0"; "output override retains inherited slot")]
fn mixed_io_matches_java(role: &str, order: &[&str], names: &MetadataValue, number: &str) {
    let doc = fixture(MIXINS, &["[String]", "{Key: [String]}"]);
    let model = assemble(&[("io", &doc)]).unwrap();
    let root = format!("example.io#{role}");
    let fields = model.shapes[&root].members();
    assert_eq!(
        fields.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(),
        order
    );
    let default = |name: &str| &model.traits[&format!("{root}${name}")]["smithy.api#default"];
    assert_eq!(default("names"), names);
    assert_eq!(default("key"), &MetadataValue::String("first".into()));
    assert_eq!(
        default(order.last().unwrap()),
        &MetadataValue::Number(number.into())
    );
    let map = &model.shapes["example.io#More"].members()[2].target;
    assert_eq!(model.shapes[map].members()[1].target, fields[0].target);
    if role == "FetchInput" {
        assert_eq!(default("groups"), &MetadataValue::Object(BTreeMap::new()));
    }
}

#[test]
fn locates_inline_diagnostics_after_inherited_slots() {
    let source = "namespace example\n\
        @mixin structure M { a: String b: String }\n\
        structure S with [M] { invalid: Unit map: {Integer: String} }";
    let doc = fixture(source, &["{Integer: String}"]);
    let report = assemble_with_diagnostics(&[("mixed", &doc)]);
    let [unit, key] = report.diagnostics.as_slice() else {
        panic!("expected two findings: {:?}", report.diagnostics);
    };
    assert!(report.model.is_none());
    assert_eq!(
        unit.kind,
        DiagnosticKind::UnitTarget("example#S$invalid".into())
    );
    assert_eq!(&source[unit.primary.span.clone()], "Unit");
    assert_eq!(
        key.kind,
        DiagnosticKind::InvalidMapKey("smithy.api#Integer".into())
    );
    assert_eq!(&source[key.primary.span.clone()], "Integer");
}

#[test_case(DEPTH, "2", "["; "bare version")]
#[test_case(DATA, "2.1", "\"2.1\""; "explicit preview gate")]
fn public_gate(input: &str, version: &str, expected: &str) {
    let source = input.replace("2.1", version);
    let error = parse_document(&source).unwrap_err();
    assert_eq!(&source[error.span], expected);
}

#[test_case("[data#Key]"; "list leaf")]
#[test_case("{String: [data#Key]}"; "nested map value leaf")]
fn checks_private_inline_collection_leaf(target: &str) {
    let source = format!("namespace api\nstructure S {{id: {target}}}");
    let api = fixture(&source, &[target]);
    let data = parse_document("namespace data\n@private string Key").unwrap();
    let report = assemble_with_diagnostics(&[("api", &api), ("data", &data)]);
    assert!(report.model.is_none());
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        finding.kind,
        DiagnosticKind::UnknownTarget("data#Key".into())
    );
    assert_eq!(finding.primary.source, "api");
    assert_eq!(&source[finding.primary.span.clone()], "data#Key");
}

// Like the index fixtures, mask only preview syntax, retaining byte positions.
// Supply the corresponding public AST directly, without a public parser bypass.
fn fixture(input: &str, targets: &[&str]) -> Document {
    let mut masked = input.replace("2.1\"", "2.0\"");
    let mut replacements = Vec::new();
    for &text in targets {
        let start = masked.find(text).unwrap();
        masked.replace_range(start..start + text.len(), &"X".repeat(text.len()));
        replacements.push((start, text));
    }
    let mut doc = parse_document(&masked).unwrap();
    for statement in &mut doc.statements {
        let StatementKind::Shape(shape) = &mut statement.kind else {
            continue;
        };
        restore_targets(&mut shape.kind, &replacements);
    }
    doc
}

fn restore_targets(kind: &mut ShapeKind, replacements: &[(usize, &str)]) {
    let members = match kind {
        ShapeKind::Simple(_)
        | ShapeKind::Enum { .. }
        | ShapeKind::Service(_)
        | ShapeKind::Resource(_) => return,
        ShapeKind::Operation { properties, .. } => {
            for property in properties {
                if let OperationPropertyKind::Input(OperationIo::Inline(shape))
                | OperationPropertyKind::Output(OperationIo::Inline(shape)) = &mut property.kind
                {
                    restore_targets(&mut shape.kind, replacements);
                }
            }
            return;
        }
        ShapeKind::Structure { members, .. }
        | ShapeKind::Union { members, .. }
        | ShapeKind::List { members, .. }
        | ShapeKind::Map { members, .. } => members,
    };
    for member in members {
        if let Some(&(start, text)) = replacements
            .iter()
            .find(|(at, _)| *at == member.target.span().unwrap().start)
        {
            member.target = fixture_target(start, text);
        }
    }
}

#[test]
fn operation_io_shares_collections_and_preserves_member_traits() {
    let doc = fixture(OPERATION, &["[String]", "{Key: [String]}"]);
    let model = assemble(&[("io", &doc)]).unwrap();
    let input = model.shapes["example.io#ReadInput"].members();
    let map = &model.shapes["example.io#ReadOutput"].members()[0].target;
    let groups = model.shapes[map].members();
    assert_eq!(groups[0].target, "example.io#Key");
    assert_eq!(groups[1].target, input[0].target);
    assert_eq!(
        model.shapes[&input[0].target].members()[0].target,
        "smithy.api#String"
    );
    assert_eq!(input[1].target, "example.io#Key");
    let names = &model.traits["example.io#ReadInput$names"];
    assert_eq!(
        names["smithy.api#documentation"],
        MetadataValue::String("Names".into())
    );
    assert_eq!(names["smithy.api#default"], MetadataValue::Array(vec![]));
    assert_eq!(
        model.traits["example.io#ReadOutput$groups"]["smithy.api#default"],
        MetadataValue::Object(BTreeMap::new())
    );
    assert_eq!(
        model.traits["example.io#ReadInput$key"]["smithy.api#default"],
        MetadataValue::String("a".into())
    );
}

#[test]
fn model_writers_round_trip_synthetic_collections() {
    let doc = fixture(OPERATION, &["[String]", "{Key: [String]}"]);
    let model = assemble(&[("io", &doc)]).unwrap();
    let json = to_json_ast(&model).unwrap();
    assert_eq!(from_json_ast(&json).unwrap(), model);

    let idl = to_idl(&model).unwrap();
    let (name, source) = idl.iter().next().unwrap();
    let doc = parse_document(source).unwrap();
    assert_eq!(assemble(&[(name, &doc)]).unwrap(), model);
}

#[test_case(true; "contextual rename resolves conflict")]
#[test_case(false; "conflict through map and list")]
fn service_closure_follows_inline_targets(renamed: bool) {
    let input = if renamed {
        SERVICE.to_owned()
    } else {
        SERVICE
            .lines()
            .filter(|line| !line.contains("rename:"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    let service = fixture(&input, &["{String: [example.io#Key]}"]);
    let io = fixture(OPERATION, &["[String]", "{Key: [String]}"]);
    let report = assemble_with_diagnostics(&[("store", &service), ("io", &io)]);
    if renamed {
        let model = report.model.unwrap();
        assert_eq!(
            model.traits["example.store#BrowseOutput$groups"]["smithy.api#default"],
            MetadataValue::Object(BTreeMap::new())
        );
        let json = to_json_ast(&model).unwrap();
        assert_eq!(from_json_ast(&json).unwrap(), model);
    } else {
        assert!(report.model.is_none());
        assert!(
            matches!(&report.diagnostics[..], [finding] if matches!(finding.kind, DiagnosticKind::ClosureCollision(..)))
        );
    }
}

#[test_case("Store"; "service")]
#[test_case("Entry"; "resource")]
#[test_case("Read"; "operation")]
#[test_case("ReadInput"; "input")]
#[test_case("ReadOutput"; "output")]
fn rejects_forbidden_inline_leaf(name: &str) {
    let target = format!("[{name}]");
    let input = format!(
        "{}\nservice Store {{}}\nresource Entry {{}}",
        OPERATION.replacen("[String]", &target, 1)
    );
    let doc = fixture(&input, &[&target, "{Key: [String]}"]);
    let report = assemble_with_diagnostics(&[("io", &doc)]);
    assert_eq!(
        report.diagnostics[0].kind,
        DiagnosticKind::InvalidMemberTarget(format!("example.io#{name}"))
    );
    assert_eq!(&input[report.diagnostics[0].primary.span.clone()], name);
}

#[test_case("input", "output"; "input first")]
#[test_case("output", "input"; "output first")]
fn operation_inline_recovery_keeps_property_order(first: &str, second: &str) {
    let first_target = "{Integer: Call}";
    let second_target = "{Boolean: Missing}";
    let input = format!(
        "namespace example\nuse api#Call\noperation Read {{\n\
         {first} := {{\n// café\nfield: {first_target} = \"bad default\"\n}}\n\
         {second} := {{ field: {second_target} }}\n}}"
    );
    let operation = parse_document("namespace api\noperation Call {}").unwrap();
    let doc = fixture(&input, &[first_target, second_target]);
    let report = assemble_with_diagnostics(&[("io", &doc), ("api", &operation)]);
    let [forbidden, unresolved, first_key, second_key] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(
        forbidden.kind,
        DiagnosticKind::InvalidMemberTarget("api#Call".into())
    );
    let import = forbidden.related.as_ref().unwrap();
    assert_eq!(import.source, "io");
    assert_eq!(&input[import.span.clone()], "api#Call");
    assert_eq!(
        unresolved.kind,
        DiagnosticKind::UnknownTarget("example#Missing".into())
    );
    assert_eq!(
        first_key.kind,
        DiagnosticKind::InvalidMapKey("smithy.api#Integer".into())
    );
    assert_eq!(
        second_key.kind,
        DiagnosticKind::InvalidMapKey("smithy.api#Boolean".into())
    );
    assert_eq!(&input[forbidden.primary.span.clone()], "Call");
    assert_eq!(&input[unresolved.primary.span.clone()], "Missing");
    assert_eq!(&input[first_key.primary.span.clone()], "Integer");
    assert_eq!(&input[second_key.primary.span.clone()], "Boolean");
}

#[test_case("[]", "[\"x\"]"; "nonempty list")]
#[test_case("{}", "{a: []}"; "nonempty map")]
fn rejects_invalid_collection_default(empty: &str, invalid: &str) {
    let input = OPERATION.replace(empty, invalid);
    let doc = fixture(&input, &["[String]", "{Key: [String]}"]);
    let error = assemble(&[("io", &doc)]).unwrap_err();
    assert_eq!(&input[error.span], invalid);
}

#[test_case(false, "[String]", "[\"x\"]", true; "list owner first")]
#[test_case(true, "[String]", "[\"x\"]", true; "list owner last")]
#[test_case(false, "{String: String}", "{a: \"x\"}", true; "map owner first")]
#[test_case(true, "{String: String}", "{a: \"x\"}", true; "map owner last")]
#[test_case(false, "[Missing]", "[\"x\"]", false; "rejected list owner first")]
#[test_case(true, "[Missing]", "[\"x\"]", false; "rejected list owner last")]
#[test_case(false, "{String: Missing}", "{a: \"x\"}", false; "rejected map owner first")]
#[test_case(true, "{String: Missing}", "{a: \"x\"}", false; "rejected map owner last")]
fn repeated_member_checks_its_resolved_inline_default(
    reverse: bool,
    target: &str,
    value: &str,
    resolved: bool,
) {
    let input = format!(
        "$version: \"2.1\"\nnamespace example\nstructure S {{ field: {target} = {value}\n}}"
    );
    let owner = fixture(&input, &[target]);
    let other = parse_document("$version: \"2.0\"\nnamespace example\nstructure S {field: String}")
        .unwrap();
    let control = assemble_with_diagnostics(&[("owner", &owner)]);
    let [invalid] = control.diagnostics.as_slice() else {
        panic!("{control:?}");
    };
    let (kind, token) = if resolved {
        (
            DiagnosticKind::InvalidDefaultValue("example#S$field".into()),
            value,
        )
    } else {
        (
            DiagnosticKind::UnknownTarget("example#Missing".into()),
            "Missing",
        )
    };
    assert_eq!(invalid.kind, kind);
    assert_eq!(&input[invalid.primary.span.clone()], token);
    let mut files = [("owner", &owner), ("other", &other)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let (conflicts, defaults): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|d| d.kind == DiagnosticKind::IncompatibleShape("example#S".into()));
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(defaults, control.diagnostics);
}

#[test_case("structure S { field: [Missing] = [\"x\"]\n}", &["[Missing]"], false; "rejected inline list skips its default")]
#[test_case("list L { member: Missing }\nstructure S { field: L = [\"x\"]\n}", &[], true; "resolved named list still checks its default")]
fn checks_defaults_only_on_resolved_collection_targets(
    body: &str,
    targets: &[&str],
    checks_default: bool,
) {
    let input = format!("$version: \"2.1\"\nnamespace example\n{body}");
    let doc = fixture(&input, targets);
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert!(report.model.is_none());
    let mut expected = vec![(
        DiagnosticKind::UnknownTarget("example#Missing".into()),
        "Missing",
    )];
    if checks_default {
        expected.push((
            DiagnosticKind::InvalidDefaultValue("example#S$field".into()),
            "[\"x\"]",
        ));
    }
    let findings: Vec<_> = report
        .diagnostics
        .into_iter()
        .map(|error| (error.kind, &input[error.primary.span]))
        .collect();
    assert_eq!(findings, expected);
}

// Fixtures use exactly one space after a map colon and no other internal gaps.
fn fixture_target(start: usize, text: &str) -> Target {
    let span = start..start + text.len();
    if text.starts_with('$') {
        Target::Elided(span)
    } else if let Some(inner) = text.strip_prefix('[') {
        Target::List {
            span,
            member: Box::new(fixture_target(start + 1, inner.strip_suffix(']').unwrap())),
        }
    } else if let Some(inner) = text.strip_prefix('{') {
        let (key, value) = inner.strip_suffix('}').unwrap().split_once(": ").unwrap();
        Target::Map {
            span,
            key: Box::new(fixture_target(start + 1, key)),
            value: Box::new(fixture_target(start + 3 + key.len(), value)),
        }
    } else {
        let id = SpannedText {
            span,
            value: text.into(),
        };
        if text.contains('#') {
            Target::Absolute(id)
        } else {
            Target::Relative(id)
        }
    }
}

#[test]
fn matches_java_graph_in_both_orders() {
    let data = fixture(
        DATA,
        &[
            "[Name]",
            "[{String: [example.types#Name]}]",
            "[Name]",
            "[Name]",
            "[Name]",
        ],
    );
    let other = fixture(
        OTHER,
        &[
            "[example.types#Name]",
            "[Name]",
            "{smithy.api#String: [example.types#Name]}",
        ],
    );
    let types = fixture(TYPES, &["[Name]"]);
    let mut files = [("data", &data), ("other", &other), ("types", &types)];
    let model = assemble(&files).unwrap();
    files.reverse();
    assert_eq!(model, assemble(&files).unwrap());

    // Normalize generated names by following the Java projection's edges.
    let edge = |id: &str, index: usize| model.shapes[id].members()[index].target.as_str();
    let names = edge("example.data#Record", 0);
    let groups = edge("example.data#Other", 2);
    let outer = edge("example.data#Record", 1);
    let local = edge("example.data#Other", 1);
    let entries = edge("example.types#Directory", 0);
    assert_eq!(model.shapes.len(), 13);
    assert_eq!(model.traits.len(), 5);
    for (id, ns, kind) in [
        (names, "example.data", "list"),
        (groups, "example.data", "map"),
        (outer, "example.data", "list"),
        (local, "example.data", "list"),
        (entries, "example.types", "list"),
    ] {
        assert!(id.starts_with(&format!("{ns}#_Synthetic")));
        assert_eq!(model.shapes[id].keyword(), kind);
        assert_eq!(
            model.traits[id]["smithy.api#synthetic"],
            MetadataValue::Object(BTreeMap::new())
        );
    }
    assert_eq!(edge("example.data#Choice", 0), names);
    assert_eq!(edge("example.data#Other", 0), names);
    assert_eq!(edge("example.data#Rows", 0), names);
    assert_eq!(edge("example.data#Table", 1), names);
    assert_eq!(edge(outer, 0), groups);
    assert_eq!(edge(groups, 0), "smithy.api#String");
    assert_eq!(edge(groups, 1), names);
    assert_eq!(edge(names, 0), "example.types#Name");
    assert_eq!(edge(local, 0), "example.data#Name");
    assert_eq!(edge(entries, 0), "example.types#Name");
}

#[test_case("{a.b#Name: a_b#Name}", "{a_b#Name: a.b#Name}"; "ordered map targets")]
#[test_case("[a.b#Name]", "[a_b#Name]"; "namespace punctuation")]
#[test_case("[a.b#Name]", "[[a.b#Name]]"; "nesting")]
fn distinct_signatures(left: &str, right: &str) {
    let dotted = parse_document("namespace a.b\nstring Name").unwrap();
    let underscored = parse_document("namespace a_b\nstring Name").unwrap();
    let input =
        format!("$version: \"2.1\"\nnamespace example\nstructure Pair {{ a: {left}, b: {right} }}");
    let doc = fixture(&input, &[left, right]);
    let model = assemble(&[
        ("pair", &doc),
        ("dotted", &dotted),
        ("underscore", &underscored),
    ])
    .unwrap();
    let members = model.shapes["example#Pair"].members();
    assert_ne!(members[0].target, members[1].target);
    assert_eq!(model.traits.len(), 2);
}

#[test]
fn unresolved_map_leaves_keep_independent_locations() {
    let text = "{Missing: [Absent]}";
    let input = KEY.replace("{Integer: String}", text);
    let doc = fixture(&input, &[text]);
    let report = assemble_with_diagnostics(&[("keys", &doc)]);
    assert!(report.model.is_none());
    let [key, value] = report.diagnostics.as_slice() else {
        panic!("expected two unknown targets")
    };
    assert_eq!(
        key.kind,
        DiagnosticKind::UnknownTarget("example.data#Missing".into())
    );
    assert_eq!(
        value.kind,
        DiagnosticKind::UnknownTarget("example.data#Absent".into())
    );
    assert_eq!(&input[key.primary.span.clone()], "Missing");
    assert_eq!(&input[value.primary.span.clone()], "Absent");
}

#[test_case("use api#T\n", "T$missing", "api#T$missing", Some("api#T"); "imported missing member")]
#[test_case("", "api#T$missing", "api#T$missing", None; "absolute missing member")]
#[test_case("use api#T\n", "T$member", "api#T$member", Some("api#T"); "imported existing member")]
#[test_case("", "api#T$member", "api#T$member", None; "absolute existing member")]
#[test_case("", "S$field", "example#S$field", None; "local existing member")]
#[test_case("", "String$missing", "smithy.api#String$missing", None; "prelude root")]
fn rejects_member_ids_as_inline_leaves(
    import: &str,
    leaf: &str,
    expected: &str,
    related: Option<&str>,
) {
    let target = format!("[{leaf}]");
    let input = format!("// café\nnamespace example\n{import}structure S {{ field: {target} }}");
    let doc = fixture(&input, &[&target]);
    let types = parse_document("namespace api\nlist T { member: String }").unwrap();
    let files = [("input", &doc), ("api", &types)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected one diagnostic: {:?}", report.diagnostics);
    };
    assert_eq!(error.kind, DiagnosticKind::UnknownTarget(expected.into()));
    assert_eq!(error.primary.source, "input");
    assert_eq!(&input[error.primary.span.clone()], leaf);
    assert_eq!(
        error.related.as_ref().map(|range| {
            assert_eq!(range.source, "input");
            &input[range.span.clone()]
        }),
        related
    );
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.message, error.kind.to_string());
    assert_eq!(strict.span, error.primary.span);
}

#[test_case("{Integer: Missing}", "Integer"; "invalid key with unresolved value")]
#[test_case("{[String]: Missing}", "[String]"; "collection key with unresolved value")]
fn unresolved_value_keeps_map_key_validation(text: &str, key: &str) {
    let input = KEY.replace("{Integer: String}", text);
    let doc = fixture(&input, &[text]);
    let report = assemble_with_diagnostics(&[("keys", &doc)]);
    assert!(report.model.is_none());
    let [unresolved, invalid] = report.diagnostics.as_slice() else {
        panic!(
            "expected resolution and map key errors: {:?}",
            report.diagnostics
        );
    };
    assert_eq!(
        unresolved.kind,
        DiagnosticKind::UnknownTarget("example.data#Missing".into())
    );
    assert!(matches!(invalid.kind, DiagnosticKind::InvalidMapKey(_)));
    assert_eq!(&input[unresolved.primary.span.clone()], "Missing");
    assert_eq!(&input[invalid.primary.span.clone()], key);
}

#[test_case("map M { key: O, value: String }", &[]; "named map")]
#[test_case("structure S { field: {O: String} }", &["{O: String}"]; "inline map")]
#[test_case("structure S { field: {O: String} }\nstring _Syntheticmap_texample_hO_tsmithy_dapi_hString", &["{O: String}"]; "rejected map does not reserve an ID")]
fn rejected_operation_key_suppresses_map_key_validation(body: &str, targets: &[&str]) {
    let input = format!("// café\n$version: \"2.1\"\nnamespace example\noperation O {{}}\n{body}");
    let doc = fixture(&input, targets);
    let files = [("input", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [resolution] = report.diagnostics.as_slice() else {
        panic!(
            "expected only the resolution error: {:?}",
            report.diagnostics
        );
    };
    assert_eq!(
        resolution.kind,
        DiagnosticKind::InvalidMemberTarget("example#O".into())
    );
    assert_eq!(&input[resolution.primary.span.clone()], "O");
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.message, resolution.kind.to_string());
    assert_eq!(strict.span, resolution.primary.span);
}

#[test]
fn unresolved_inline_key_cannot_target_a_generated_shape() {
    let map = "{_Syntheticlist_tsmithy_dapi_hString: String}";
    let input = format!("namespace example\nstructure S {{ list: [String], map: {map} }}");
    let doc = fixture(&input, &["[String]", map]);
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected only resolution error: {:?}", report.diagnostics);
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::UnknownTarget("example#_Syntheticlist_tsmithy_dapi_hString".into())
    );
}

#[test_case("structure S { field: {[Missing]: String} }", "{[Missing]: String}", "Missing", &DiagnosticKind::UnknownTarget("example#Missing".into()), "[Missing]", "list"; "inline map with failed list key")]
#[test_case("map M { key: [Missing], value: String }", "[Missing]", "Missing", &DiagnosticKind::UnknownTarget("example#Missing".into()), "[Missing]", "list"; "named map with failed list key")]
#[test_case("map M { key: {String: [Missing]}, value: String }", "{String: [Missing]}", "Missing", &DiagnosticKind::UnknownTarget("example#Missing".into()), "{String: [Missing]}", "map"; "named map with nested failed map key")]
#[test_case("structure S { field: [{[required]: String}] }", "[{[required]: String}]", "required", &DiagnosticKind::TraitTarget("smithy.api#required".into()), "[required]", "list"; "nested map with forbidden leaf in key")]
#[test_case("structure S { field: [[{[String]: String}]] }", "[[{[String]: String}]]", "[String]", &DiagnosticKind::InlineDepthExceeded, "[String]", "list"; "nested map with depth-limited key")]
fn failed_inline_keys_keep_their_collection_kind(
    body: &str,
    target: &str,
    failed: &str,
    failure: &DiagnosticKind,
    key: &str,
    kind: &str,
) {
    let input = format!("// café\n$version: \"2.1\"\nnamespace example\n{body}");
    let doc = fixture(&input, &[target]);
    let files = [("input", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [resolution, invalid] = report.diagnostics.as_slice() else {
        panic!(
            "expected resolution and map key errors: {:?}",
            report.diagnostics
        );
    };
    assert_eq!(&resolution.kind, failure);
    assert_eq!(&input[resolution.primary.span.clone()], failed);
    assert_eq!(invalid.kind, DiagnosticKind::InvalidMapKey(kind.into()));
    assert_eq!(&input[invalid.primary.span.clone()], key);
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.message, failure.to_string());
    assert_eq!(strict.span, resolution.primary.span);
}

#[test_case("map M { key: Integer, value: [Unit] }", "Integer", false; "named map key before nested value")]
#[test_case("structure S { field: {Integer: [Unit]} }", "Integer", false; "inline map key before nested value")]
#[test_case("map M { key: Integer, value: [Unit] }", "Integer", true; "member order with equal spans")]
#[test_case("map M { key: [Unit], value: String }", "[Unit]", false; "owning member before its children")]
fn aggregate_findings_follow_member_order(body: &str, key: &str, same_span: bool) {
    let input = format!("// café\nnamespace example\n{body}");
    let mut doc = fixture(
        &input,
        &[if body.starts_with("map") {
            "[Unit]"
        } else {
            "{Integer: [Unit]}"
        }],
    );
    if same_span {
        let StatementKind::Shape(shape) = &mut doc.statements[1].kind else {
            panic!("expected a shape");
        };
        let ShapeKind::Map { members, .. } = &mut shape.kind else {
            panic!("expected a map");
        };
        let span = members[0].target.span().unwrap().clone();
        let Target::List { member, .. } = &mut members[1].target else {
            panic!("expected an inline list");
        };
        let Target::Relative(unit) = member.as_mut() else {
            panic!("expected a relative target");
        };
        unit.span = span;
    }
    let files = [("input", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [first, second] = report.diagnostics.as_slice() else {
        panic!("expected two aggregate errors: {:?}", report.diagnostics);
    };
    assert!(matches!(first.kind, DiagnosticKind::InvalidMapKey(_)));
    assert!(matches!(second.kind, DiagnosticKind::UnitTarget(_)));
    assert_eq!(&input[first.primary.span.clone()], key);
    assert_eq!(
        &input[second.primary.span.clone()],
        if same_span { key } else { "Unit" }
    );
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.message, first.kind.to_string());
    assert_eq!(strict.span, first.primary.span);
}

#[test]
fn duplicate_shape_keeps_inline_diagnostics_in_declaration_order() {
    let input =
        "namespace example\nmap M { key: Integer, value: String }\nstructure M { field: [Unit] }";
    let doc = fixture(input, &["[Unit]"]);
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert!(report.model.is_none());
    let [duplicate, key, unit] = report.diagnostics.as_slice() else {
        panic!(
            "expected duplicate and aggregate errors: {:?}",
            report.diagnostics
        );
    };
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateShape("example#M".into())
    );
    assert_eq!(
        key.kind,
        DiagnosticKind::InvalidMapKey("smithy.api#Integer".into())
    );
    assert!(matches!(unit.kind, DiagnosticKind::UnitTarget(_)));
    assert_eq!(&input[unit.primary.span.clone()], "Unit");
}

#[test_case(KEY, "{Integer: String}", "Integer", &DiagnosticKind::InvalidMapKey("smithy.api#Integer".into()); "java map key")]
#[test_case(DEPTH, "[{String: [[String]]}]", "[String]", &DiagnosticKind::InlineDepthExceeded; "depth four AST")]
fn invalid_fixture(input: &str, text: &str, marked: &str, expected: &DiagnosticKind) {
    let doc = fixture(input, &[text]);
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(report.diagnostics.len(), 1);
    let error = &report.diagnostics[0];
    assert_eq!(&error.kind, expected);
    assert_eq!(&input[error.primary.span.clone()], marked);
}

#[test_case("[Missing]", "Missing", "unknown target"; "unknown leaf")]
#[test_case("[$id]", "$id", "cannot elide"; "elision requires a named member")]
#[test_case("[required]", "required", "trait definition"; "trait leaf")]
#[test_case("[Unit]", "Unit", "only union"; "unit leaf")]
#[test_case("{[Name]: Name}", "[Name]", "map key"; "collection key")]
#[test_case("[Loop]", "[Loop]", "recursion"; "collection cycle")]
fn validates_generated_members(text: &str, marked: &str, reason: &str) {
    let input = format!(
        "$version: \"2.1\"\nnamespace example\nstring Name\nlist Loop {{ member: {text} }}"
    );
    let doc = fixture(&input, &[text]);
    let error = assemble(&[("test", &doc)]).unwrap_err();
    assert!(error.message.contains(reason), "{error:?}");
    assert_eq!(&input[error.span], marked);
}

#[test_case("[String]", true; "same synthetic target")]
#[test_case("[Integer]", false; "different synthetic targets")]
fn compares_inherited_inline_targets(other: &str, valid: bool) {
    let source = format!(
        "$version: \"2.1\"\nnamespace example\n@mixin structure A {{items: [String]}}\n@mixin structure B {{items: {other}}}\noperation Read {{output := with [A B] {{$items}}}}"
    );
    let doc = fixture(&source, &["[String]", other]);
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    assert_eq!(report.model.is_some(), valid, "{report:?}");
    if let Some(model) = report.model {
        assert_eq!(
            model.shapes["example#ReadOutput"].members(),
            model.shapes["example#A"].members()
        );
    } else {
        let [finding] = report.diagnostics.as_slice() else {
            panic!("{report:?}")
        };
        assert!(matches!(
            finding.kind,
            DiagnosticKind::ConflictingElision { .. }
        ));
        assert_eq!(&source[finding.primary.span.clone()], "$items");
    }
}

#[test_case(""; "shape")]
#[test_case("$member"; "member")]
fn synthetic_targets_are_outside_apply_scope(suffix: &str) {
    let doc = fixture(TYPES, &["[Name]"]);
    let model = assemble(&[("types", &doc)]).unwrap();
    let id = &model.shapes["example.types#Directory"].members()[0].target;
    let target = format!("{id}{suffix}");
    let input = format!("$version: \"2.0\"\nnamespace example\napply {target} @sensitive");
    let apply = parse_document(&input).unwrap();
    let report = assemble_with_diagnostics(&[("types", &doc), ("apply", &apply)]);
    assert!(report.model.is_none());
    assert_eq!(
        report.diagnostics[0].kind,
        DiagnosticKind::UnknownApplyTarget(target)
    );
}

#[test_case("example.types", "_Syntheticlist_texample_dtypes_hName", false; "exact collision")]
#[test_case("example.types", "_syntheticlist_texample_dtypes_hname", false; "case-only shape name")]
#[test_case("Example.Types", "_Syntheticlist_texample_dtypes_hName", true; "case-only namespace with reversed files")]
fn declaration_collision_reports_both_origins(namespace: &str, name: &str, reverse: bool) {
    let doc = fixture(TYPES, &["[Name]"]);
    let input = format!("namespace {namespace}\nstring {name}");
    let collision = parse_document(&input).unwrap();
    let mut files = [("types", &doc), ("collision", &collision)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected one collision: {:?}", report.diagnostics);
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::DuplicateShape("example.types#_Syntheticlist_texample_dtypes_hName".into())
    );
    assert_eq!(error.primary.source, "types");
    assert_eq!(&TYPES[error.primary.span.clone()], "[Name]");
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "collision");
    assert_eq!(&input[related.span.clone()], name);
}

#[test_case("example.types", "_SyntheticUser"; "prefix alone is legal")]
#[test_case("example.other", "_Syntheticlist_texample_dtypes_hName"; "distinct namespace")]
fn unrelated_declarations_do_not_block_synthetic_ids(namespace: &str, name: &str) {
    let doc = fixture(TYPES, &["[Name]"]);
    let other = parse_document(&format!("namespace {namespace}\nstring {name}")).unwrap();
    let model = assemble(&[("types", &doc), ("other", &other)]).unwrap();
    let target = &model.shapes["example.types#Directory"].members()[0].target;
    assert_eq!(
        model.shapes[target].members()[0].target,
        "example.types#Name"
    );
    assert!(model.shapes.contains_key(&format!("{namespace}#{name}")));
}

#[test]
fn generated_case_collision_reports_both_inline_origins() {
    let first = "namespace example\nstructure A { field: [String] }";
    let second = "namespace Example\nstructure B { field: [smithy.api#String] }";
    let a = fixture(first, &["[String]"]);
    let b = fixture(second, &["[smithy.api#String]"]);
    let report = assemble_with_diagnostics(&[("first", &a), ("second", &b)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected one collision: {:?}", report.diagnostics);
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::DuplicateShape("Example#_Syntheticlist_tsmithy_dapi_hString".into())
    );
    assert_eq!(error.primary.source, "second");
    assert_eq!(&second[error.primary.span.clone()], "[smithy.api#String]");
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "first");
    assert_eq!(&first[related.span.clone()], "[String]");
}

#[test]
fn rejected_inline_map_keeps_parent_and_own_key_diagnostics() {
    let text = "{Integer: String}";
    let input = format!("namespace example\nmap M {{ key: {text}, value: String }}");
    let doc = fixture(&input, &[text]);
    let collision = parse_document(
        "namespace example\nstring _syntheticmap_tsmithy_dapi_hinteger_tsmithy_dapi_hstring",
    )
    .unwrap();
    let report = assemble_with_diagnostics(&[("input", &doc), ("collision", &collision)]);
    assert!(report.model.is_none());
    let [duplicate, outer, inner] = report.diagnostics.as_slice() else {
        panic!(
            "expected collision and both map key errors: {:?}",
            report.diagnostics
        );
    };
    assert!(matches!(duplicate.kind, DiagnosticKind::DuplicateShape(_)));
    assert_eq!(outer.kind, DiagnosticKind::InvalidMapKey("map".into()));
    assert_eq!(&input[outer.primary.span.clone()], text);
    assert_eq!(
        inner.kind,
        DiagnosticKind::InvalidMapKey("smithy.api#Integer".into())
    );
    assert_eq!(&input[inner.primary.span.clone()], "Integer");
}

#[test]
fn inline_leaf_references_remain_case_sensitive() {
    let input = "namespace example\nstring Name\nstructure S { field: [name] }";
    let doc = fixture(input, &["[name]"]);
    let report = assemble_with_diagnostics(&[("input", &doc)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected one resolution error: {:?}", report.diagnostics);
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::UnknownTarget("example#name".into())
    );
    assert_eq!(&input[error.primary.span.clone()], "name");
}

#[test_case(false; "imported first")]
#[test_case(true; "absolute first")]
fn reconciles_nested_collections_after_resolution(reverse: bool) {
    let imported = fixture(
        "$version: \"2.1\"\nnamespace example\nuse b#T\nstructure S { x: {String: [T]} }",
        &["{String: [T]}"],
    );
    let absolute = fixture(
        "$version: \"2.1\"\nnamespace example\nstructure S { x: {smithy.api#String: [b#T]} }",
        &["{smithy.api#String: [b#T]}"],
    );
    let types = parse_document("$version: \"2.0\"\nnamespace b\nstring T").unwrap();
    let mut files = [
        ("imported", &imported),
        ("absolute", &absolute),
        ("types", &types),
    ];
    if reverse {
        files.reverse();
    }
    let model = assemble(&files).unwrap();
    assert_eq!(model.shapes.len(), 4);
    let map = &model.shapes["example#S"].members()[0].target;
    let list = &model.shapes[map].members()[1].target;
    assert_eq!(model.shapes[list].members()[0].target, "b#T");
}

#[test_case(false, "[example#X]", false; "qualified last")]
#[test_case(true, "[example#X]", false; "qualified first")]
#[test_case(false, "[Y]", true; "different leaf last")]
#[test_case(true, "[Y]", true; "different leaf first")]
#[test_case(false, "[[X]]", true; "extra list last")]
#[test_case(true, "[[X]]", true; "extra list first")]
fn compares_rejected_inline_targets(reverse: bool, other: &str, conflict: bool) {
    let file = |target: &str| {
        fixture(
            &format!("$version: \"2.1\"\nnamespace example\nstructure S {{ x: {target} }}"),
            &[target],
        )
    };
    let a = file("[X]");
    let b = file(other);
    let mut files = [("a", &a), ("b", &b)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert_eq!(
        report.diagnostics.len(),
        2 + usize::from(conflict),
        "{report:?}"
    );
    assert!(
        report.diagnostics[..2]
            .iter()
            .all(|d| matches!(d.kind, DiagnosticKind::UnknownTarget(_)))
    );
    if conflict {
        assert_eq!(
            report.diagnostics[2].kind,
            DiagnosticKind::IncompatibleShape("example#S".into())
        );
    }
}

#[test_case("[T]"; "list")]
#[test_case("{String: [T]}"; "nested map")]
fn rejects_distinct_synthetic_targets(target: &str) {
    let file = |ns| {
        fixture(
            &format!(
                "$version: \"2.1\"\nnamespace example\nuse {ns}#T\nstructure S {{ x: {target} }}"
            ),
            &[target],
        )
    };
    let a = file("a");
    let b = file("b");
    let left = parse_document("$version: \"2.0\"\nnamespace a\nstring T").unwrap();
    let right = parse_document("$version: \"2.0\"\nnamespace b\nstring T").unwrap();
    let report =
        assemble_with_diagnostics(&[("a", &a), ("b", &b), ("left", &left), ("right", &right)]);
    assert_eq!(
        report.diagnostics[0].kind,
        DiagnosticKind::IncompatibleShape("example#S".into())
    );
}
