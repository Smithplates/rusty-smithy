//! Effective inheritance through the public model API.

use rusty_smithy_ast::StatementKind;
use rusty_smithy_interpreter::{
    DiagnosticKind as Kind, MetadataValue as Value, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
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

#[test_case("", 1; "inherited operation error")]
#[test_case("errors: [Problem]", 2; "explicit equal operation error")]
fn writes_only_introduced_errors(local: &str, occurrences: usize) {
    let source = format!(
        "{HEADER}@error(\"client\") structure Problem {{}}\n\
         @mixin operation Common {{ errors: [Problem] }}\n\
         operation Get with [Common] {{ {local} }}"
    );
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("api", &doc)]).unwrap();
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
