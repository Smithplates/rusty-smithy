//! Effective inheritance through the public model API.

use rusty_smithy_ast::StatementKind;
use rusty_smithy_interpreter::{
    DiagnosticKind as Kind, MetadataValue as Value, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use serde_json as _;
use test_case::test_case;

const HEADER: &str = "$version: \"2.0\"\nnamespace example\n";

#[test_case("structure:test(-[mixin]-> [id|name=Left])"; "direct parent")]
#[test_case("structure:test(> [id|name=Right])"; "unlabeled traversal")]
#[test_case("[id|name=Right] <-[mixin]-"; "reverse traversal")]
#[test_case("structure:test(~> [id|name=Base])"; "transitive parent")]
#[test_case("structure:not(-[mixin]-> [id|name=Base])"; "no transitive shortcut")]
#[test_case("structure:test(> member:not(-[mixin]->))"; "effective member has no mixin edge")]
fn retains_mixin_edges_across_interchange(selector: &str) {
    let source = format!(
        "{HEADER}@trait(selector: \"{selector}\") structure mark {{}}\n\
         @mixin structure Base {{ x: String }}\n\
         @mixin structure Left with [Base] {{}}\n\
         @mixin structure Right with [Base] {{}}\n\
         @mark structure S with [Right Left Right] {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let original = assemble(&[("source", &doc)]).unwrap();
    let mut model = original.clone();
    for _ in 0..2 {
        let json = to_json_ast(&model).unwrap();
        assert!(
            json.contains(r#""mixins":[{"target":"example#Right"},{"target":"example#Left"}]"#)
        );
        model = from_json_ast(&json).unwrap();
        assert_eq!(model, original);
        let files = to_idl(&model).unwrap();
        let text = files.values().next().unwrap();
        assert!(text.contains("structure S with [example#Right, example#Left]"));
        let doc = parse_document(text).unwrap();
        model = assemble(&[("roundtrip", &doc)]).unwrap();
        assert_eq!(model, original);
    }
}

#[test]
fn preserves_explicit_override_equal_to_inherited_value() {
    let source = format!(
        "{HEADER}@mixin structure Base {{ @required x: String }}\n\
         structure Child with [Base] {{}}\napply Child$x @required"
    );
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("test", &doc)]).unwrap();
    let json = to_json_ast(&model).unwrap();
    assert!(
        json.contains(r#""example#Child$x":{"type":"apply","traits":{"smithy.api#required":{}}}"#)
    );
    assert_eq!(from_json_ast(&json).unwrap(), model);
}

#[test_case("trait"; "changed inherited value")]
#[test_case("edge"; "removed mixin relationship")]
#[test_case("parent"; "unknown mixin")]
fn rejects_inconsistent_mixin_transform(change: &str) {
    let doc = parse_document(&format!(
        "{HEADER}@mixin @documentation(\"base\") string Base\nstring Child with [Base]"
    ))
    .unwrap();
    let mut model = assemble(&[("test", &doc)]).unwrap();
    match change {
        "trait" => {
            let traits = model.traits.get_mut("example#Child").unwrap();
            *traits.get_mut("smithy.api#documentation").unwrap() = Value::String("edited".into());
        }
        "edge" => model.mixins.clear(),
        "parent" => model.mixins.get_mut("example#Child").unwrap()[0] = "example#Absent".into(),
        _ => unreachable!(),
    }
    assert!(to_json_ast(&model).is_err());
    assert!(to_idl(&model).is_err());
}

#[test_case("", None, 1; "inherited operation error")]
#[test_case("errors: [Problem]", None, 2; "explicit equal operation error")]
#[test_case("", Some("errors: [Problem]"), 2; "last declaration restates inherited error")]
#[test_case("errors: [Problem]", Some(""), 1; "last declaration inherits error")]
fn writes_only_introduced_errors(local: &str, repeated: Option<&str>, occurrences: usize) {
    let source = format!(
        "{HEADER}@error(\"client\") structure Problem {{}}\n\
         @mixin operation Common {{ errors: [Problem] }}\n\
         operation Get with [Common] {{ {local} }}"
    );
    let doc = parse_document(&source).unwrap();
    let repeat = repeated.map(|errors| {
        parse_document(&format!(
            "{HEADER}operation Get with [Common] {{ {errors} }}"
        ))
        .unwrap()
    });
    let mut files = vec![("api", &doc)];
    if let Some(other) = &repeat {
        files.push(("repeat", other));
    }
    let model = assemble(&files).unwrap();
    let json = to_json_ast(&model).unwrap();
    assert_eq!(json.matches(r#""errors":["#).count(), occurrences);
    assert_eq!(from_json_ast(&json).unwrap(), model);
    let files = to_idl(&model).unwrap();
    assert_eq!(
        files["example.smithy"].matches("errors:").count(),
        occurrences
    );
    let doc = parse_document(&files["example.smithy"]).unwrap();
    assert_eq!(assemble(&[("api", &doc)]).unwrap(), model);
}

#[test_case("missing"; "missing introduced bindings")]
#[test_case("stale"; "changed inherited version")]
#[test_case("orphan"; "orphaned introduced bindings")]
fn rejects_inconsistent_service_bindings(change: &str) {
    let source = format!(
        "{HEADER}@mixin service Base {{ version: \"one\" }}\nservice Child with [Base] {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let mut model = assemble(&[("api", &doc)]).unwrap();
    match change {
        "missing" => model.introduced_bindings.clear(),
        "stale" => {
            let Some(rusty_smithy_interpreter::ResolvedShape::Service(child)) =
                model.shapes.get_mut("example#Child")
            else {
                panic!()
            };
            child.version = Some("two".into());
        }
        "orphan" => model.mixins.clear(),
        _ => unreachable!(),
    }
    assert!(to_json_ast(&model).is_err());
    assert!(to_idl(&model).is_err());
}

#[test]
fn operation_inherits_errors_and_inline_input_members() {
    let source = format!(
        "{HEADER}@mixin @error(\"client\") structure Failure {{}}\nstructure Problem with [Failure] {{}}\n@mixin operation Common {{ errors: [Problem] }}\n@mixin structure Fields {{ name: String }}\noperation Get with [Common] {{ input := with [Fields] {{}} }}"
    );
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("api", &doc)]).unwrap();
    let rusty_smithy_interpreter::ResolvedShape::Operation(get) = &model.shapes["example#Get"]
    else {
        panic!("expected operation")
    };
    assert!(get.errors.contains("example#Problem"));
    assert_eq!(model.shapes[&get.input].members()[0].name, "name");
}

#[test_case("A B", "X"; "later implicit value")]
#[test_case("B A", "x"; "later explicit value")]
fn enum_parent_order(parents: &str, expected: &str) {
    let source = format!(
        "{HEADER}@mixin enum A {{ X = \"x\"\n}}\n@mixin enum B {{ X }}\nenum C with [{parents}] {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("test", &doc)]).unwrap();
    assert_eq!(
        model.traits["example#C$X"]["smithy.api#enumValue"],
        Value::String(expected.into())
    );
}

#[test_case(true; "consumer before base")]
#[test_case(false; "base before consumer")]
fn effective_diamond_matches_java_and_round_trips(reverse: bool) {
    let base = parse_document(include_str!("../fixtures/mixins/base.smithy")).unwrap();
    let record = parse_document(include_str!("../fixtures/mixins/record.smithy")).unwrap();
    let mut files = [("base", &base), ("record", &record)];
    if reverse {
        files.reverse();
    }
    let model = assemble(&files).unwrap();
    let java = from_json_ast(include_str!("../fixtures/mixins/expected/model.json")).unwrap();
    assert_eq!(model, java);
    assert!(!model.traits["example.record#Record"].contains_key("smithy.api#documentation"));
    let documents = to_idl(&model).unwrap();
    let parsed: Vec<_> = documents
        .iter()
        .map(|(name, source)| (name.as_str(), parse_document(source).unwrap()))
        .collect();
    let files: Vec<_> = parsed.iter().map(|(name, doc)| (*name, doc)).collect();
    assert_eq!(assemble(&files).unwrap(), java);
}

#[test]
fn preserves_spelling_and_resolves_in_consumer_scope() {
    let source = format!("{HEADER}use other#M\nstring S with [M, other#N]");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements.last().unwrap().kind else {
        panic!("expected shape")
    };
    assert_eq!(&source[shape.mixins[0].span.clone()], "M");
    assert_eq!(&source[shape.mixins[1].span.clone()], "other#N");
    let bases = parse_document(
        "$version: \"2.0\"\nnamespace other\n@mixin @sensitive string M\n@mixin string N",
    )
    .unwrap();
    let model = assemble(&[("consumer", &doc), ("base", &bases)]).unwrap();
    assert!(model.traits["example#S"].contains_key("smithy.api#sensitive"));
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
}

#[test_case("structure S with [Absent] {}", Kind::UnknownTarget("example#Absent".into()); "missing mixin")]
#[test_case("@mixin structure M { @required next: S }\nstructure S with [M] {}", Kind::InvalidRecursion("example#S".into()); "inherited required cycle")]
#[test_case("@mixin structure M {}\noperation Get { output: M }", Kind::InvalidOperationTarget { property: "output", target: "example#M".into() }; "mixin as output")]
#[test_case("@mixin @input structure M {}\nstructure Request with [M] {}\noperation Get { output: Request }", Kind::InvalidOperationTarget { property: "output", target: "example#Request".into() }; "inherited input as output")]
#[test_case("@mixin enum M { A = \"v\"\n}\nenum S with [M] { B = \"v\"\n}", Kind::DuplicateEnumValue("example#S$B".into()); "duplicate inherited string value")]
#[test_case("@mixin intEnum M { A = 1\n}\nintEnum S with [M] { B = 1\n}", Kind::DuplicateEnumValue("example#S$B".into()); "duplicate inherited integer value")]
#[test_case("@mixin @default(1) integer M\ninteger N with [M]\nstructure S { n: N }", Kind::DefaultMismatch("example#S$n".into()); "inherited root default")]
#[test_case("@mixin structure M { a: Integer }\n@default(1) integer N\nstructure S with [M] { n: N }", Kind::DefaultMismatch("example#S$n".into()); "missing default after inherited slot")]
#[test_case("structure Input {}\n@mixin operation M { input: Input }", Kind::MixinIo("example#M".into()); "operation mixin input")]
#[test_case("structure M {}\nstructure S with [M] {}", Kind::NotAMixin("example#M".into()); "ordinary shape")]
#[test_case("@mixin string M\ninteger S with [M]", Kind::MixinKind("example#M".into()); "different scalar")]
#[test_case("@mixin structure M {}\nunion S with [M] {a: String}", Kind::MixinKind("example#M".into()); "different aggregate")]
#[test_case("@mixin structure M with [M] {}", Kind::MixinCycle("example#M".into()); "self cycle")]
#[test_case("@mixin structure A with [B] {}\n@mixin structure B with [A] {}", Kind::MixinCycle("example#A".into()); "two node cycle")]
#[test_case("@mixin structure M { x: String }\nstructure S with [M] { x: Integer }", Kind::MixinConflict("example#S$x".into()); "local conflict")]
#[test_case("@mixin structure M { x: String }\n@mixin structure N { x: Integer }\nstructure S with [M N] {}", Kind::MixinConflict("example#S$x".into()); "parent conflict")]
#[test_case("@mixin structure M {}\nstructure S { x: M }", Kind::MixinTarget("example#M".into()); "data target")]
fn rejects_invalid_inheritance(body: &str, expected: Kind) {
    let doc = parse_document(&format!("{HEADER}{body}")).unwrap();
    let report = assemble_with_diagnostics(&[("test", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        [expected]
    );
}

const JSON_MIXIN: &str = r#""traits":{"smithy.api#mixin":{}}"#;
const JSON_PARENT: &str = r#""mixins":[{"target":"example#A"}]"#;

#[test_case("smithy.api#String", "", JSON_PARENT, "", "example#B$id"; "empty local target")]
#[test_case("", "smithy.api#String", JSON_MIXIN, r#", "mixins":[{"target":"example#A"},{"target":"example#B"}]"#, "example#S$id"; "empty first parent target")]
#[test_case("smithy.api#String", "", JSON_MIXIN, r#", "mixins":[{"target":"example#A"},{"target":"example#B"}]"#, "example#S$id"; "empty later parent target")]
fn rejects_empty_json_mixin_targets(
    first: &str,
    second: &str,
    second_relationship: &str,
    consumer_relationship: &str,
    member: &str,
) {
    let json = format!(
        r#"{{
          "smithy": "2.0",
          "shapes": {{
            "example#A": {{"type":"structure","traits":{{"smithy.api#mixin":{{}}}},
                           "members":{{"id":{{"target":"{first}"}}}}}},
            "example#B": {{"type":"structure",{second_relationship},
                           "members":{{"id":{{"target":"{second}"}}}}}},
            "example#S": {{"type":"structure"{consumer_relationship}}}
          }}
        }}"#
    );
    assert_eq!(
        from_json_ast(&json).unwrap_err(),
        Kind::MixinConflict(member.into()).to_string()
    );
}

#[test]
fn incompatible_mixin_keeps_data_target_eligible() {
    let source = format!(
        "{HEADER}@mixin @input structure A {{}}\nlist L with [A] {{ member: String }}\nstructure S {{ values: L }}"
    );
    let doc = parse_document(&source).unwrap();
    let files = [("test", &doc)];
    let report = assemble_with_diagnostics(&files);
    let [diagnostic] = report.diagnostics.as_slice() else {
        panic!("expected one finding: {:?}", report.diagnostics);
    };
    assert_eq!(diagnostic.kind, Kind::MixinKind("example#A".into()));
    assert_eq!(
        diagnostic.primary.span.start,
        source.find("[A]").unwrap() + 1
    );
    assert_eq!(assemble(&files).unwrap_err().span, diagnostic.primary.span);
}

#[test]
fn expands_enum_with_many_implicit_local_values() {
    use std::fmt::Write as _;

    let mut source = format!("{HEADER}@mixin enum M {{ BASE }}\nenum E with [M] {{\n");
    for index in 0..20_000 {
        writeln!(source, "V{index}").unwrap();
    }
    source.push('}');
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("test", &doc)]).unwrap();
    let members = model.shapes["example#E"].members();
    assert_eq!(members.len(), 20_001);
    assert_eq!(members[0].name, "BASE");
    assert_eq!(
        model.traits["example#E$V19999"]["smithy.api#enumValue"],
        Value::String("V19999".into())
    );
}

#[test_case("enum", "\"first\"", ""; "all string members inherited")]
#[test_case("intEnum", "42", ""; "all integer members inherited")]
#[test_case("enum", "\"first\"", "A B"; "redeclared string keeps inherited value")]
#[test_case("intEnum", "42", "A B = 2\n"; "redeclared integer keeps inherited value")]
fn effective_enum_defaults(keyword: &str, value: &str, local: &str) {
    let doc = parse_document(&format!("{HEADER}@mixin {keyword} M {{ A = {value}\n}}\n@default({value}) {keyword} E with [M] {{ {local} }}")).unwrap();
    let model = assemble(&[("test", &doc)]).unwrap();
    assert_eq!(model.shapes["example#E"].members()[0].name, "A");
    assert_eq!(
        model.traits["example#E$A"]["smithy.api#enumValue"],
        model.traits["example#E"]["smithy.api#default"]
    );
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
}

#[test_case("list", "member: String", "member"; "list")]
#[test_case("map", "key: String value: Integer", "key"; "map")]
#[test_case("union", "choice: String", "choice"; "union")]
#[test_case("structure", "child: S", "child"; "ordinary recursion")]
fn validates_members_after_expansion(keyword: &str, members: &str, first: &str) {
    let doc = parse_document(&format!(
        "{HEADER}@mixin {keyword} M {{ {members} }}\n{keyword} S with [M] {{}}"
    ))
    .unwrap();
    let model = assemble(&[("test", &doc)]).unwrap();
    assert_eq!(model.shapes["example#S"].members()[0].name, first);
    assert_eq!(model.shapes["example#S"], model.shapes["example#M"]);
}

#[test_case("L R", "xabz", "right"; "rightmost wins")]
#[test_case("L R example#L", "xabz", "right"; "repeated resolved parent")]
#[test_case("R L", "xbaz", "left"; "reversed")]
fn diamond_fixes_first_slot_and_inherits_later_traits(parents: &str, expected: &str, tag: &str) {
    let base = parse_document(&format!("{HEADER}@mixin structure Base {{ @required x: String }}\n@mixin @tags([\"left\"]) structure L with [Base] {{ a: String }}\n@mixin @tags([\"right\"]) structure R with [Base] {{ b: String }}")).unwrap();
    let child = parse_document(&format!("$version: \"2.0\"\nmetadata ref = example#S$x\nnamespace example\nstructure S with [{parents}] {{ z: Integer x: smithy.api#String }}\napply S$a @required")).unwrap();
    let model = assemble(&[("child", &child), ("base", &base)]).unwrap();
    assert_eq!(
        model.shapes["example#S"]
            .members()
            .iter()
            .map(|m| m.name.as_str())
            .collect::<String>(),
        expected
    );
    assert_eq!(
        model.traits["example#S"]["smithy.api#tags"],
        Value::Array(vec![Value::String(tag.into())])
    );
    assert!(!model.traits["example#S"].contains_key("smithy.api#mixin"));
    assert!(model.traits["example#S$x"].contains_key("smithy.api#required"));
    assert!(model.traits["example#S$a"].contains_key("smithy.api#required"));
}

#[test_case("A B", "", "X"; "two inherited spellings")]
#[test_case("A", "X: String", "X"; "local spelling conflicts with inherited")]
fn idl_rejects_case_colliding_members(parents: &str, members: &str, primary: &str) {
    let source = format!(
        "{HEADER}@mixin structure A {{ x: String }}\n@mixin structure B {{ X: String }}\nstructure S with [{parents}] {{ {members} }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("test", &doc)]);
    assert!(report.model.is_none());
    let [diagnostic] = report.diagnostics.as_slice() else {
        panic!("expected one finding: {:?}", report.diagnostics);
    };
    assert_eq!(
        diagnostic.kind,
        Kind::MemberCaseConflict("example#S$X".into(), "example#S$x".into())
    );
    assert_eq!(&source[diagnostic.primary.span.clone()], primary);
}

#[test_case(r#"[{"target":"example#A"},{"target":"example#B"}]"#, "{}"; "two inherited spellings")]
#[test_case(r#"[{"target":"example#A"}]"#, r#"{"X":{"target":"smithy.api#String"}}"#; "local spelling conflicts with inherited")]
fn json_rejects_case_colliding_members(parents: &str, members: &str) {
    let json = format!(
        r#"{{"smithy":"2","shapes":{{
            "example#A":{{"type":"structure","traits":{{"smithy.api#mixin":{{}}}},"members":{{"x":{{"target":"smithy.api#String"}}}}}},
            "example#B":{{"type":"structure","traits":{{"smithy.api#mixin":{{}}}},"members":{{"X":{{"target":"smithy.api#String"}}}}}},
            "example#S":{{"type":"structure","mixins":{parents},"members":{members}}}
        }}}}"#
    );
    let error = from_json_ast(&json).unwrap_err();
    assert_eq!(
        error,
        Kind::MemberCaseConflict("example#S$X".into(), "example#S$x".into()).to_string()
    );
}

#[test_case("Mark", true; "inherited trait definition")]
#[test_case("Base", false; "direct mixin trait")]
fn validates_effective_trait_definitions(applied: &str, valid: bool) {
    let source = format!(
        "{HEADER}@trait @mixin structure Base {{}}\nstructure Mark with [Base] {{}}\n@{applied} string Target"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("test", &doc)]);
    let trait_id = format!("example#{applied}");
    let json = format!(
        r#"{{"smithy":"2","shapes":{{
            "example#Base":{{"type":"structure","traits":{{"smithy.api#mixin":{{}},"smithy.api#trait":{{}}}}}},
            "example#Mark":{{"type":"structure","mixins":[{{"target":"example#Base"}}]}},
            "example#Target":{{"type":"string","traits":{{"{trait_id}":{{}}}}}}
        }}}}"#
    );
    let decoded = from_json_ast(&json);
    if valid {
        let model = report.model.unwrap();
        assert_eq!(model, decoded.unwrap());
        assert!(model.traits["example#Target"].contains_key(&trait_id));
    } else {
        assert!(report.model.is_none());
        let [diagnostic] = report.diagnostics.as_slice() else {
            panic!("expected one finding: {:?}", report.diagnostics);
        };
        assert_eq!(diagnostic.kind, Kind::MixinTrait(trait_id));
        assert_eq!(&source[diagnostic.primary.span.clone()], applied);
        assert_eq!(decoded.unwrap_err(), diagnostic.kind.to_string());
    }
}

#[test_case("other", "Base", true; "same namespace local private")]
#[test_case("example", "Base", false; "cross namespace local private")]
#[test_case("example", "Derived", false; "cross namespace inherited private")]
#[test_case("example", "Public", true; "cross namespace after filtering private")]
fn checks_effective_mixin_visibility(namespace: &str, parent: &str, valid: bool) {
    let base = "$version: \"2.0\"\nnamespace other\n\
        @private @mixin(localTraits: [private]) string Base\n\
        @private @mixin string Shared\n\
        @mixin string Derived with [Shared]\n\
        @mixin string Public with [Base]";
    let base = parse_document(base).unwrap();
    let source = format!("namespace {namespace}\nstring S with [other#{parent}]");
    let consumer = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("consumer", &consumer), ("base", &base)]);
    let consumer_id = format!("{namespace}#S");
    let parent_id = format!("other#{parent}");
    let json = format!(
        r#"{{"smithy":"2","shapes":{{
            "other#Base":{{"type":"string","traits":{{"smithy.api#private":{{}},"smithy.api#mixin":{{"localTraits":["smithy.api#private"]}}}}}},
            "other#Shared":{{"type":"string","traits":{{"smithy.api#private":{{}},"smithy.api#mixin":{{}}}}}},
            "other#Derived":{{"type":"string","traits":{{"smithy.api#mixin":{{}}}},"mixins":[{{"target":"other#Shared"}}]}},
            "other#Public":{{"type":"string","traits":{{"smithy.api#mixin":{{}}}},"mixins":[{{"target":"other#Base"}}]}},
            "{consumer_id}":{{"type":"string","mixins":[{{"target":"{parent_id}"}}]}}
        }}}}"#
    );
    let decoded = from_json_ast(&json);
    if valid {
        let model = report.model.unwrap();
        assert_eq!(model, decoded.unwrap());
        assert!(!model.traits.contains_key(&consumer_id));
    } else {
        assert!(report.model.is_none());
        let [diagnostic] = report.diagnostics.as_slice() else {
            panic!("expected one finding: {:?}", report.diagnostics);
        };
        assert_eq!(&source[diagnostic.primary.span.clone()], parent_id);
        assert_eq!(diagnostic.related.as_ref().unwrap().source, "base");
        assert_eq!(diagnostic.kind, Kind::PrivateMixin(parent_id));
        assert_eq!(decoded.unwrap_err(), diagnostic.kind.to_string());
    }
}

#[test]
fn cycle_keeps_independent_mixin_diagnostics() {
    let source = format!(
        "{HEADER}@mixin structure Loop with [Loop] {{}}\n\
        structure Dependent with [Loop Absent] {{}}\n\
        @mixin structure M {{ x: String }}\n\
        structure S with [M] {{}}\n\
        apply S$x @required\n\
        structure T with [Missing] {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let files = [("test", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [cycle, missing] = report.diagnostics.as_slice() else {
        panic!("expected cycle and missing mixin: {:?}", report.diagnostics);
    };
    assert_eq!(cycle.kind, Kind::MixinCycle("example#Loop".into()));
    assert_eq!(&source[cycle.primary.span.clone()], "Loop");
    assert_eq!(missing.kind, Kind::UnknownTarget("example#Missing".into()));
    assert_eq!(&source[missing.primary.span.clone()], "Missing");
    assert_eq!(assemble(&files).unwrap_err().span, cycle.primary.span);
}

#[test_case(r#""smithy.api#tags":["one"]"#, r#""smithy.api#tags":["two"]"#, "tags", false, Ok(Value::Array(vec![Value::String("one".into()), Value::String("two".into())])); "array concatenation")]
#[test_case(r#""smithy.api#tags":["one"]"#, r#""smithy.api#tags":["two"]"#, "tags", true, Ok(Value::Array(vec![Value::String("two".into()), Value::String("one".into())])); "array concatenation apply first")]
#[test_case(r#""smithy.api#documentation":"same""#, r#""smithy.api#documentation":"same""#, "documentation", false, Ok(Value::String("same".into())); "equal value coalesces")]
#[test_case(r#""smithy.api#documentation":"one""#, r#""smithy.api#documentation":"two""#, "documentation", false, Err("conflicting trait smithy.api#documentation on example#S$x"); "conflicting value")]
#[test_case(r#""smithy.api#tags":["one"],"smithy.api#tags":["one"]"#, r#""smithy.api#tags":["two"]"#, "tags", false, Err("duplicate key"); "duplicate trait key")]
fn json_merges_explicit_member_traits(
    inline: &str,
    apply: &str,
    trait_name: &str,
    apply_first: bool,
    expected: Result<Value, &str>,
) {
    let base = r#""example#Base":{"type":"structure","traits":{"smithy.api#mixin":{}},"members":{
        "x":{"target":"smithy.api#String","traits":{"smithy.api#tags":["base"],"smithy.api#documentation":"base"}}}}"#;
    let shape = format!(
        r#""example#S":{{"type":"structure","mixins":[{{"target":"example#Base"}}],"members":{{
            "x":{{"target":"smithy.api#String","traits":{{{inline}}}}}}}}}"#
    );
    let applied = format!(r#""example#S$x":{{"type":"apply","traits":{{{apply}}}}}"#);
    let entries = if apply_first {
        [base, &applied, &shape]
    } else {
        [base, &shape, &applied]
    };
    let json = format!(r#"{{"smithy":"2","shapes":{{{}}}}}"#, entries.join(","));
    let result = from_json_ast(&json);
    match expected {
        Ok(value) => {
            let model = result.unwrap();
            assert_eq!(
                model.traits["example#S$x"][&format!("smithy.api#{trait_name}")],
                value
            );
        }
        Err(reason) => {
            let error = result.unwrap_err();
            assert!(error.contains(reason), "{error}");
        }
    }
}

#[test_case(r#","traits":{}"#, "x", true; "inherited target with empty traits")]
#[test_case("", "x", true; "inherited target with omitted traits")]
#[test_case(r#","traits":{}"#, "missing", false; "unknown target with empty traits")]
#[test_case("", "missing", false; "unknown target with omitted traits")]
fn json_validates_empty_applications_after_expansion(traits: &str, member: &str, exists: bool) {
    let json = format!(
        r#"{{"smithy":"2","shapes":{{
            "example#S${member}":{{"type":"apply"{traits}}},
            "example#S":{{"type":"structure","mixins":[{{"target":"example#M"}}]}},
            "example#M":{{"type":"structure","traits":{{"smithy.api#mixin":{{}}}},
                          "members":{{"x":{{"target":"smithy.api#String"}}}}}}
        }}}}"#
    );
    let result = from_json_ast(&json);
    if exists {
        let model = result.unwrap();
        assert_eq!(model.shapes["example#S"].members()[0].name, "x");
        assert!(!model.traits.contains_key("example#S$x"));
    } else {
        assert_eq!(
            result.unwrap_err(),
            "unknown trait target example#S$missing"
        );
    }
}
