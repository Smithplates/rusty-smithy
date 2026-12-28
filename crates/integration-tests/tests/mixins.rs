//! Effective inheritance through the public model API.

use std::collections::BTreeMap;
use std::convert::Infallible;

use rusty_smithy_ast::{SimpleType, StatementKind};
use rusty_smithy_build as _;
use rusty_smithy_build_executable as _;
use rusty_smithy_interpreter::{
    DiagnosticKind as Kind, IntroducedBindings, MetadataValue as Value, Model, ModelVisitor,
    OperationRef, ResolvedOperation, ResolvedService, ResolvedShape, UNIT, assemble,
    assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use rusty_smithy_smithplates as _;
use serde_json as _;
use tempfile as _;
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

#[test_case("structure T with [Empty] {}", &Kind::NotATrait("example#T".into()); "mixed non trait")]
#[test_case("@trait @mixin structure T {}", &Kind::MixinTrait("example#T".into()); "trait mixin")]
#[test_case("@trait @mixin structure T with [Empty] {}", &Kind::MixinTrait("example#T".into()); "mixed trait mixin")]
fn invalid_local_trait_blocks_marker(definition: &str, expected: &Kind) {
    let doc = parse_document(&format!(
        "{HEADER}@mixin structure Empty {{}}\n{definition}\n\
         @mixin(localTraits: [T]) @T structure M {{ @required x: S }}\nstructure S with [M] {{}}"
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    let [marker, application] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert!(
        matches!(&marker.kind, Kind::InvalidMixinTrait { target, .. } if target == "example#M")
    );
    assert_eq!(&application.kind, expected);
}

#[test_case("@trait", ""; "inherited trait")]
#[test_case("", "apply Base @trait"; "inherited cross file apply")]
#[test_case("", "apply T @trait"; "direct cross file apply")]
fn effective_local_trait_enables_marker(annotation: &str, apply: &str) {
    let doc = parse_document(&format!(
        "{HEADER}{annotation} @mixin structure Base {{}}\nstructure T with [Base] {{}}\n\
         @mixin(localTraits: [T]) @T structure M {{ x: String }}\nstructure S with [M] {{}}"
    ))
    .unwrap();
    let other = parse_document(&format!("{HEADER}{apply}")).unwrap();
    let model = assemble(&[("model", &doc), ("other", &other)]).unwrap();
    assert!(model.is_trait("example#T"));
    assert_eq!(model.shapes["example#S"].members()[0].name, "x");
    assert!(!model.traits.contains_key("example#S"));
}

#[test_case("Broken$x", 0, true; "lost inherited privacy restores a consumer member")]
#[test_case("Broken$x", 70, true; "long acyclic chain restores a consumer member")]
#[test_case("consumer#C$y", 0, false; "circular inherited privacy terminates conservatively")]
fn dependent_privacy_rechecks_member_visibility(initial: &str, depth: usize, restored: bool) {
    use std::fmt::Write;
    let mut chain = String::new();
    let mut reference = initial.to_owned();
    for i in 0..depth {
        writeln!(
            chain,
            "@mixin(localTraits: [documentation]) @documentation({reference}) structure Link{i} {{ x: String }}\n\
             structure Step{i} with [Link{i}] {{}}"
        ).unwrap();
        reference = format!("Step{i}$x");
    }
    let provider = parse_document(&format!(
        "{HEADER}structure Plain {{ x: String }}\nstructure Broken with [Plain] {{}}\n{chain}\
         @private @mixin(localTraits: [documentation]) @documentation({reference}) structure Base {{}}\n\
         @mixin structure M with [Base] {{ y: String }}"
    )).unwrap();
    let consumer = parse_document(
        "namespace consumer\nstructure C with [example#M] {}\n@default(C$y) string N",
    )
    .unwrap();
    let report = assemble_with_diagnostics(&[("provider", &provider), ("consumer", &consumer)]);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .any(|d| d.primary.source == "consumer"
                && d.kind == Kind::UnknownTraitValueTarget("consumer#C$y".into())),
        !restored,
        "{report:?}"
    );
}

#[test_case("structure A { x: String }", false; "dependent marker loses its local trait")]
#[test_case("@mixin structure A { x: String }", true; "valid local trait retains dependent marker")]
fn dependent_marker_uses_final_member_names(base: &str, known: bool) {
    let source = format!(
        "{HEADER}{base}\nstructure B with [A] {{}}\n\
         @mixin(localTraits: [documentation]) @documentation(B$x) structure M {{ y: String }}\n\
         structure C with [M] {{}}\n@default(C$y) string N\nstructure S {{ z: N }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .any(|d| d.kind == Kind::UnknownTraitValueTarget("example#C$y".into())),
        !known
    );
    assert_eq!(
        report
            .diagnostics
            .iter()
            .any(|d| d.kind == Kind::DefaultMismatch("example#S$z".into())),
        known
    );
}

#[test_case("@mixin @T string M"; "early lookup from a mixin")]
#[test_case("@mixin string M"; "no early lookup")]
fn rejected_members_do_not_mark_trait_definitions(marker: &str) {
    let source = format!(
        "{HEADER}@T string Early\nstructure A {{ x: String }}\nstructure B with [A] {{}}\n\
         @trait(selector: B$x) structure T {{}}\n{marker}\nstructure Use {{ field: T }}"
    );
    let doc = parse_document(&source).unwrap();
    let files = [("model", &doc)];
    let report = assemble_with_diagnostics(&files);
    let first = &report.diagnostics[0];
    assert_eq!(first.kind, Kind::NotATrait("example#T".into()));
    assert_eq!(assemble(&files).unwrap_err().span, first.primary.span);
    assert!(
        !report
            .diagnostics
            .iter()
            .any(|d| matches!(d.kind, Kind::TraitTarget(_)))
    );
}

#[test_case("structure B with [A] {}", "B$x", "", false; "invalid marker removes member")]
#[test_case("@mixin structure Mid with [A] {}\nstructure B with [Mid] {}", "B$x", "", false; "invalid transitive parent")]
#[test_case("structure B with [A] {}\n@mixin string Base", "B$x", "with [Base]", false; "early root reference")]
#[test_case("structure B with [A, Good] {}", "B$x", "", true; "valid sibling supplies member")]
#[test_case("structure B with [A] {}", "\"example#B$x\"", "", true; "quoted id is ordinary text")]
fn default_requires_effective_member(body: &str, value: &str, marker: &str, known: bool) {
    let source = format!(
        "{HEADER}@mixin(localTraits: \"bad\") structure A {{ x: String }}\n\
         @mixin structure Good {{ x: String }}\n{body}\n\
         @default({value}) string N {marker}\nstructure S {{ y: N }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    let [invalid, other] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert!(matches!(invalid.kind, Kind::InvalidMixinTrait { .. }));
    assert_eq!(
        other.kind,
        if known {
            Kind::DefaultMismatch("example#S$y".into())
        } else {
            Kind::UnknownTraitValueTarget("example#B$x".into())
        }
    );
}

#[test_case("structure S with [M] { @required next: T }", &[]; "local edge")]
#[test_case("@mixin structure N { next: T }\nstructure S with [M, N] { @required next: T }", &[]; "ambiguous parents with local edge")]
#[test_case("@mixin structure N { @required next: T }\nstructure S with [N, M] {}", &[]; "ambiguous parents without local edge")]
#[test_case("@mixin structure Mid with [M] { @required next: T }\nstructure S with [Mid] {}", &[]; "transitive local edge")]
#[test_case("structure S with [M] { next: Integer = \"bad\"\n }", &[]; "rejected local default")]
#[test_case("structure S with [M] { next: Integer = 1\n }\napply S$next @default(2)", &[Kind::InvalidDefaultValue("example#S$next".into())]; "independent apply checks inherited type")]
#[test_case("structure S with [M] { @required next: T, @required other: S }", &[Kind::InvalidRecursion("example#S".into())]; "independent local cycle")]
#[test_case("@mixin structure N { other: S }\nstructure S with [M, N] { @required next: T, @required other: S }", &[Kind::InvalidRecursion("example#S".into())]; "same target override remains required")]
#[test_case("@mixin structure N { next: T, @required other: S }\nstructure S with [M, N] {}", &[Kind::InvalidRecursion("example#S".into())]; "independent inherited cycle after parent conflict")]
#[test_case("structure S with [M] { @required next: T }\nstructure Other { @required x: Other }", &[Kind::InvalidRecursion("example#Other".into())]; "independent shape cycle")]
fn conflicting_member_recovery(body: &str, expected: &[Kind]) {
    let source = format!(
        "{HEADER}@mixin structure M {{ next: String }}\n{body}\nstructure T {{ @required next: S }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    let (conflict, rest) = report.diagnostics.split_first().unwrap();
    let owner = if body.contains("Mid") { "Mid" } else { "S" };
    assert_eq!(
        conflict.kind,
        Kind::MixinConflict(format!("example#{owner}$next"))
    );
    assert_eq!(
        rest.iter().map(|d| d.kind.clone()).collect::<Vec<_>>(),
        expected
    );
}

#[test_case("@mixin list M { member: String }\nlist S with [M] { member: S }", "member"; "list cycle")]
#[test_case("@mixin map M { key: String, value: String }\nmap S with [M] { key: Integer }", "key"; "map key type")]
#[test_case("@mixin structure M { next: S }\nstructure S with [M] { @required next: String }", "next"; "local annotation cannot require recovered edge")]
fn conflicting_member_has_no_secondary_error(body: &str, member: &str) {
    let doc = parse_document(&format!("{HEADER}{body}")).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert_eq!(
        error.kind,
        Kind::MixinConflict(format!("example#S${member}"))
    );
}

#[test_case("@mixin(localTraits: [Missing]) structure M { @required next: S }", ""; "annotation")]
#[test_case("structure M { @required next: S }", "apply M @mixin(localTraits: [Missing])"; "external apply")]
fn unresolved_marker_recovery(body: &str, apply: &str) {
    let source = format!(
        "{HEADER}{body}\nstructure S with [M] {{}}\nstructure Unmarked {{}}\nstructure Other with [Unmarked] {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let external = format!("{HEADER}{apply}");
    let application = parse_document(&external).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc), ("external", &application)]);
    let [unknown, unmarked] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics)
    };
    assert_eq!(
        unknown.kind,
        Kind::UnknownTraitValueTarget("example#Missing".into())
    );
    let text = if unknown.primary.source == "external" {
        &external
    } else {
        &source
    };
    assert_eq!(&text[unknown.primary.span.clone()], "Missing");
    assert_eq!(unmarked.kind, Kind::NotAMixin("example#Unmarked".into()));
}

#[test_case("@mixin(localTraits: [Missing])", "@mixin"; "valid apply after failed annotation")]
#[test_case("@mixin", "@mixin(localTraits: [Missing])"; "failed apply after valid annotation")]
fn resolved_marker_still_supplies_members(annotation: &str, apply: &str) {
    let source = format!(
        "{HEADER}{annotation} structure M {{ @required next: S }}\n\
         structure S with [M] {{}}\napply M {apply}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    let [first, second, cycle] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    let (unknown, conflict) = if annotation == "@mixin" {
        (second, first)
    } else {
        (first, second)
    };
    assert_eq!(
        conflict.kind,
        Kind::TraitConflict {
            target: "example#M".into(),
            trait_id: "smithy.api#mixin".into(),
        }
    );
    assert_eq!(
        unknown.kind,
        Kind::UnknownTraitValueTarget("example#Missing".into())
    );
    assert_eq!(cycle.kind, Kind::InvalidRecursion("example#S".into()));
}

#[test_case(false, ""; "complete marker declaration first")]
#[test_case(true, ""; "complete marker apply first")]
#[test_case(false, "Missing, "; "partial marker declaration first")]
#[test_case(true, "Missing, "; "partial marker apply first")]
fn conflicting_marker_checks_direct_application(apply_first: bool, gap: &str) {
    let declaration = parse_document(&format!("{HEADER}@mixin structure M {{}}")).unwrap();
    let annotation = format!("@mixin(localTraits: [{gap}\"smithy.api#documentation\"])");
    let source = format!("{HEADER}apply M {annotation}");
    let apply = parse_document(&source).unwrap();
    let mut files = [("declaration", &declaration), ("apply", &apply)];
    if apply_first {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    let findings = &report.diagnostics;
    assert_eq!(
        findings.len(),
        2 + usize::from(!gap.is_empty()),
        "{findings:?}"
    );
    let conflict = Kind::TraitConflict {
        target: "example#M".into(),
        trait_id: "smithy.api#mixin".into(),
    };
    let conflict = findings.iter().find(|d| d.kind == conflict).unwrap();
    assert_eq!(conflict.primary.source, files[1].0);
    assert_eq!(conflict.related.as_ref().unwrap().source, files[0].0);
    let invalid = Kind::InvalidMixinTrait {
        target: "example#M".into(),
        reason: "localTraits entry smithy.api#documentation must be applied directly to the mixin"
            .into(),
    };
    let invalid = findings.iter().find(|d| d.kind == invalid).unwrap();
    assert_eq!(invalid.primary.source, "apply");
    assert_eq!(&source[invalid.primary.span.clone()], annotation);
    if !gap.is_empty() {
        assert!(
            findings
                .iter()
                .any(|d| d.kind == Kind::UnknownTraitValueTarget("example#Missing".into()))
        );
    }
}

#[test_case("structure C with [base#Good, rejected#Bad] {}"; "rejected later parent")]
#[test_case("@mixin structure Mid with [base#Good, rejected#Bad] {}\nstructure C with [Mid] {}"; "rejected transitive parent")]
fn not_a_trait_points_to_accepted_mixin_member(body: &str) {
    let consumer =
        parse_document(&format!("{HEADER}@C$field structure Referent {{}}\n{body}")).unwrap();
    let good_source = "namespace base\n@mixin structure Good { field: String }";
    let good = parse_document(good_source).unwrap();
    let bad = parse_document("namespace rejected\nstructure Bad { field: String }").unwrap();
    let report =
        assemble_with_diagnostics(&[("consumer", &consumer), ("good", &good), ("bad", &bad)]);
    let [not_trait, not_mixin] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(not_trait.kind, Kind::NotATrait("example#C$field".into()));
    let related = not_trait.related.as_ref().unwrap();
    assert_eq!(related.source, "good");
    assert_eq!(&good_source[related.span.clone()], "field");
    assert_eq!(not_mixin.kind, Kind::NotAMixin("rejected#Bad".into()));
}

#[test_case("string N with [A, B]", false; "failed later parent")]
#[test_case("@mixin string Mid with [A, B]\nstring N with [A, Mid]", false; "failed transitive parent")]
#[test_case("@default(Missing) string N with [A]", false; "failed local annotation")]
#[test_case("string N with [A]\napply N @default(Missing)", false; "failed local apply")]
#[test_case("string N with [B, A]", true; "known later parent")]
#[test_case("@default(\"ok\") string N with [A, B]", true; "known local annotation")]
#[test_case("string N with [A, B]\napply N @default(\"ok\")", true; "known local apply")]
#[test_case("@mixin(localTraits: [default]) @default(Missing) string Local\nstring N with [A, Local]", true; "excluded failure leaves earlier winner")]
fn root_default_recovery(definition: &str, mismatch: bool) {
    let parent = if definition.contains('B') {
        "@mixin @default(Missing) string B\n"
    } else {
        ""
    };
    let source = format!(
        "{HEADER}@mixin @default(\"ok\") string A\n{parent}{definition}\n\
         structure S {{ @default(\"example#Missing\") v: N }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    let (unknown, rest) = report.diagnostics.split_first().unwrap();
    assert_eq!(
        unknown.kind,
        Kind::UnknownTraitValueTarget("example#Missing".into())
    );
    assert_eq!(&source[unknown.primary.span.clone()], "Missing");
    assert_eq!(rest.len(), usize::from(mismatch), "{rest:?}");
    if let Some(error) = rest.first() {
        assert_eq!(error.kind, Kind::DefaultMismatch("example#S$v".into()));
    }
}

#[test_case("structure S with [M] { @required next: Missing }", false; "rejected local annotation")]
#[test_case("@mixin structure Mid with [M] { @required next: Missing }\nstructure S with [Mid] {}", false; "recovered parent edge")]
#[test_case("structure S with [M] { next: Missing }\napply S$next @required", true; "standalone apply")]
#[test_case("structure S with [M] { @required next: S }", true; "valid local annotation")]
fn local_member_recovery(definition: &str, recursive: bool) {
    let source = format!("{HEADER}@mixin structure M {{ next: S }}\n{definition}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    let mut expected = Vec::new();
    if definition.contains("Missing") {
        expected.push(Kind::UnknownTarget("example#Missing".into()));
    }
    if recursive {
        expected.push(Kind::InvalidRecursion("example#S".into()));
    }
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        expected
    );
}

#[test_case("v: Missing = \"bad\"\n", "", &[]; "rejected assignment")]
#[test_case("@default(\"bad\") v: Missing", "apply S$v @default(2)", &[Kind::DefaultMismatch("example#S$v".into())]; "independent apply replaces rejected annotation")]
#[test_case("v: Missing = 2\n", "apply S$v @default(Unknown)", &[Kind::UnknownTraitValueTarget("example#Unknown".into())]; "failed apply blocks inherited value")]
fn recovered_member_defaults(local: &str, apply: &str, expected: &[Kind]) {
    let source = format!(
        "{HEADER}@default(1) integer N\n@mixin structure M {{ v: N = 1\n }}\n\
         structure S with [M] {{ {local} }}\n{apply}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    let (unknown, rest) = report.diagnostics.split_first().unwrap();
    assert_eq!(unknown.kind, Kind::UnknownTarget("example#Missing".into()));
    assert_eq!(
        rest.iter().map(|d| d.kind.clone()).collect::<Vec<_>>(),
        expected
    );
}

#[test_case(true; "apply before declaration")]
#[test_case(false; "apply after declaration")]
fn independent_apply_survives_failed_redeclaration(first: bool) {
    let source = format!(
        "{HEADER}@default(1) integer N\n@mixin structure M {{ v: N = 1\n }}\n\
         structure S with [M] {{ v: Missing = Unknown\n }}"
    );
    let doc = parse_document(&source).unwrap();
    let apply = "namespace example\napply S$v @default(2)";
    let application = parse_document(apply).unwrap();
    let mut files = [("model", &doc), ("apply", &application)];
    if first {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [target, value, mismatch] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(target.kind, Kind::UnknownTarget("example#Missing".into()));
    assert_eq!(
        value.kind,
        Kind::UnknownTraitValueTarget("example#Unknown".into())
    );
    assert_eq!(mismatch.kind, Kind::DefaultMismatch("example#S$v".into()));
    assert_eq!(mismatch.primary.source, "apply");
    assert_eq!(&apply[mismatch.primary.span.clone()], "@default(2)");
}

#[test]
fn rejected_default_cannot_mask_inherited_mismatch() {
    let source = format!(
        "{HEADER}@default(1) integer N\n@mixin structure M {{ v: N }}\n\
         structure S with [M] {{ v: Missing = Unknown\n }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    let kinds: Vec<_> = report.diagnostics.into_iter().map(|d| d.kind).collect();
    assert_eq!(
        kinds,
        [
            Kind::UnknownTarget("example#Missing".into()),
            Kind::UnknownTraitValueTarget("example#Unknown".into()),
            Kind::DefaultMismatch("example#M$v".into()),
            Kind::DefaultMismatch("example#S$v".into()),
        ]
    );
}

#[test_case("M", "", "", &[]; "transitive unresolved default")]
#[test_case("Wrong, M", "", "", &["Wrong"]; "later unresolved default wins")]
#[test_case("M, Bare", "", "", &["Bare"]; "absent default preserves unresolved candidate")]
#[test_case("M, Wrong", "", "", &["Wrong", "Mid", "S"]; "later resolved default wins")]
#[test_case("M", "apply Mid$v @default(\"wrong\")\n", "", &["Mid", "S"]; "resolved apply overrides unresolved parent")]
#[test_case("M", "", "v: N = \"wrong\"\n", &["S"]; "resolved local assignment overrides unresolved parent")]
#[test_case("Wrong", "apply Mid$v @default(Missing)\n", "", &["Wrong"]; "unresolved apply overrides resolved parent")]
fn inherited_defaults_follow_member_precedence(
    parents: &str,
    apply: &str,
    local: &str,
    mismatches: &[&str],
) {
    let failed = if parents.contains('M') {
        "@mixin structure M { v: N = Missing\n}\n"
    } else {
        ""
    };
    let wrong = if parents.contains("Wrong") {
        "@mixin structure Wrong { v: N = \"wrong\"\n}\n"
    } else {
        ""
    };
    let bare = if parents.contains("Bare") {
        "@mixin structure Bare { v: N }\n"
    } else {
        ""
    };
    let source = format!(
        "{HEADER}@default(\"example#Missing\") string N\n\
         {failed}{wrong}{bare}\
         @mixin structure Mid with [{parents}] {{}}\n{apply}structure S with [Mid] {{ {local} }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    assert!(report.model.is_none());
    let (unknown, defaults) = report.diagnostics.split_first().unwrap();
    assert_eq!(
        unknown.kind,
        Kind::UnknownTraitValueTarget("example#Missing".into())
    );
    assert_eq!(&source[unknown.primary.span.clone()], "Missing");
    assert_eq!(
        defaults.iter().map(|d| d.kind.clone()).collect::<Vec<_>>(),
        mismatches
            .iter()
            .map(|id| Kind::DefaultMismatch(format!("example#{id}$v")))
            .collect::<Vec<_>>()
    );
}

#[test_case("Good, Bad", "", ""; "rejected later parent")]
#[test_case("Bad, Good", "", ""; "rejected first parent")]
#[test_case("Good, Mid", "", ""; "transitively rejected parent")]
#[test_case("Bad, Good", "@required", ""; "valid parent still makes edge required")]
#[test_case("Good, Bad", "", "apply S$next @required"; "local apply still makes edge required")]
fn rejected_parent_member_traits_do_not_leak(parents: &str, required: &str, apply: &str) {
    let source = format!(
        "{HEADER}@mixin structure Good {{ {required} next: S }}\n\
         @mixin structure Bad {{ @required next: Missing }}\n\
         @mixin structure Mid with [Bad] {{}}\nstructure S with [{parents}] {{}}\n{apply}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    assert!(report.model.is_none());
    let (unknown, rest) = report.diagnostics.split_first().unwrap();
    assert_eq!(unknown.kind, Kind::UnknownTarget("example#Missing".into()));
    assert_eq!(&source[unknown.primary.span.clone()], "Missing");
    if required.is_empty() && apply.is_empty() {
        assert!(rest.is_empty(), "{rest:?}");
    } else {
        assert_eq!(rest.len(), 1, "{rest:?}");
        assert_eq!(rest[0].kind, Kind::InvalidRecursion("example#S".into()));
    }
}

#[test]
fn rejected_parent_member_keeps_its_slot_without_its_default() {
    let source = format!(
        "{HEADER}@default(1) integer N\n\
         @mixin structure Bad {{ first: Missing = \"wrong\"\n }}\n\
         @mixin structure Good {{ second: N, first: N }}\n\
         structure S with [Bad, Good] {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        [
            Kind::UnknownTarget("example#Missing".into()),
            Kind::DefaultMismatch("example#Good$second".into()),
            Kind::DefaultMismatch("example#Good$first".into()),
            Kind::DefaultMismatch("example#S$first".into()),
            Kind::DefaultMismatch("example#S$second".into()),
        ]
    );
}

#[test_case(false; "effective model")]
#[test_case(true; "conflicting member")]
fn json_owned_expansion_keeps_public_results(conflict: bool) {
    let json = r#"{"smithy":"2.0","metadata":{"owner":"example"},"shapes":{
        "example#Unrelated":{"type":"string","traits":{"smithy.api#documentation":"kept"}},
        "example#M":{"type":"structure","traits":{"smithy.api#mixin":{}},
            "members":{"x":{"target":"smithy.api#String","traits":{"smithy.api#required":{}}}}},
        "example#S":{"type":"structure","mixins":[{"target":"example#M"}],$MEMBERS}
    }}"#;
    let members = if conflict {
        r#""members":{"x":{"target":"smithy.api#Integer"}}"#
    } else {
        r#""members":{}"#
    };
    let result = from_json_ast(&json.replace("$MEMBERS", members));
    if conflict {
        assert_eq!(
            result.unwrap_err(),
            Kind::MixinConflict("example#S$x".into()).to_string()
        );
    } else {
        let doc = parse_document(
            "metadata owner = \"example\"\nnamespace example\n\
             @documentation(\"kept\") string Unrelated\n\
             @mixin structure M { @required x: String }\nstructure S with [M] {}",
        )
        .unwrap();
        assert_eq!(result.unwrap(), assemble(&[("model", &doc)]).unwrap());
    }
}

#[test_case("", "Bad", "x: Integer = \"wrong\"\n", "", "\"wrong\""; "known local target after rejected parent")]
#[test_case("@mixin structure Good { x: Integer }\n", "Bad, Good", "", "\napply S$x @default(\"wrong\")", "@default(\"wrong\")"; "known later parent target after rejected parent")]
fn rejected_mixin_target_keeps_known_member_type(
    good: &str,
    parents: &str,
    members: &str,
    apply: &str,
    expected_span: &str,
) {
    let source = format!(
        "{HEADER}@mixin structure Bad {{ x: Missing }}\n\
         {good}structure S with [{parents}] {{ {members}}}{apply}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    assert!(report.model.is_none());
    let [unknown, invalid] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(unknown.kind, Kind::UnknownTarget("example#Missing".into()));
    assert_eq!(&source[unknown.primary.span.clone()], "Missing");
    assert_eq!(
        invalid.kind,
        Kind::InvalidDefaultValue("example#S$x".into())
    );
    assert_eq!(&source[invalid.primary.span.clone()], expected_span);
}

#[test_case("other"; "later resolved inherited target visible")]
#[test_case("example"; "later resolved inherited target private")]
fn recovered_mixin_target_respects_visibility(namespace: &str) {
    let parents = parse_document(
        "namespace other\n@private string Hidden\n\
         @mixin structure Bad { x: Missing }\n@mixin structure Good { x: Hidden }",
    )
    .unwrap();
    let source = format!("namespace {namespace}\nstructure S with [other#Bad, other#Good] {{}}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("parents", &parents), ("model", &doc)]);
    assert!(report.model.is_none());
    let (unknown, rest) = report.diagnostics.split_first().unwrap();
    assert_eq!(unknown.kind, Kind::UnknownTarget("other#Missing".into()));
    if namespace == "other" {
        assert!(rest.is_empty(), "{rest:?}");
    } else {
        let [private] = rest else {
            panic!("{rest:?}");
        };
        assert_eq!(
            private.kind,
            Kind::PrivateInheritedTarget {
                member: "example#S$x".into(),
                target: "other#Hidden".into(),
            }
        );
        assert_eq!(&source[private.primary.span.clone()], "other#Good");
    }
}

#[test_case("Bad, First, Second", "", "Second"; "conflicting later parent")]
#[test_case("Bad, First", "x: String", "First"; "conflicting local override")]
fn recovered_mixin_target_still_checks_conflicts(parents: &str, members: &str, conflict: &str) {
    let source = format!(
        "{HEADER}@mixin structure Bad {{ x: Missing }}\n\
         @mixin structure First {{ x: Integer }}\n@mixin structure Second {{ x: String }}\n\
         structure S with [{parents}] {{ {members} }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    let [unknown, mismatch] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(unknown.kind, Kind::UnknownTarget("example#Missing".into()));
    assert_eq!(mismatch.kind, Kind::MixinConflict("example#S$x".into()));
    assert_eq!(&source[mismatch.primary.span.clone()], conflict);
}

#[test_case("", "String"; "unmixed control")]
#[test_case(" with [M]", "String"; "duplicate inherited override")]
#[test_case(" with [M]", "Integer"; "duplicate inherited override with different target")]
#[test_case(" with [Empty]", "String"; "duplicate new member on mixed shape")]
fn edited_ast_duplicate_local_member_is_rejected(mixins: &str, target: &str) {
    let source = format!(
        "{HEADER}@mixin structure M {{ x: String }}\n@mixin structure Empty {{}}\n\
         structure S{mixins} {{ x: String, duplicate: {target} }}"
    );
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements.last_mut().unwrap().kind else {
        panic!("expected a shape");
    };
    let rusty_smithy_ast::ShapeKind::Structure { members, .. } = &mut shape.kind else {
        panic!("expected a structure");
    };
    members[1].name.value = "x".into();
    let files = [("edited", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [duplicate] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(
        duplicate.kind,
        Kind::MemberCaseConflict("example#S$x".into(), "example#S$x".into())
    );
    assert_eq!(duplicate.primary.source, "edited");
    assert_eq!(&source[duplicate.primary.span.clone()], "duplicate");
    assert_eq!(assemble(&files).unwrap_err().span, duplicate.primary.span);
}

#[test_case("example#Missing", "smithy.api#Unit", &["example#E", "example#E"], Kind::UnknownTarget("example#Missing".into()); "missing input before duplicate")]
#[test_case("smithy.api#Unit", "example#Missing", &["example#E", "example#E"], Kind::UnknownTarget("example#Missing".into()); "missing output before duplicate")]
#[test_case("smithy.api#Unit", "smithy.api#Unit", &["example#E", "example#Missing", "example#E"], Kind::UnknownTarget("example#Missing".into()); "missing error before duplicate")]
#[test_case("smithy.api#Unit", "smithy.api#Unit", &["example#E", "example#E", "example#Missing"], Kind::DuplicateOperationError { operation: "example#O".into(), target: "example#E".into() }; "duplicate before missing error")]
fn validates_constructed_operation_relationships_in_order(
    input: &str,
    output: &str,
    errors: &[&str],
    expected: Kind,
) {
    let doc = parse_document(&format!(
        "{HEADER}@error(\"client\") structure E {{}}\noperation O {{}}"
    ))
    .unwrap();
    let mut model = assemble(&[("model", &doc)]).unwrap();
    let ResolvedShape::Operation(operation) = model.shapes.get_mut("example#O").unwrap() else {
        panic!("expected operation");
    };
    operation.input = input.into();
    operation.output = output.into();
    operation.errors = errors.iter().map(|&id| id.into()).collect();
    assert_eq!(model.validate_operation_targets(), Err(expected));
}

#[test_case(false, false; "IDL effective errors")]
#[test_case(true, false; "JSON effective errors")]
#[test_case(false, true; "IDL introduced errors")]
#[test_case(true, true; "JSON introduced errors")]
fn writers_reject_duplicate_constructed_operation_errors(json: bool, introduced: bool) {
    let parents = if introduced { " with [Base]" } else { "" };
    let doc = parse_document(&format!(
        "{HEADER}@error(\"client\") structure E {{}}\n@mixin operation Base {{ errors: [E] }}\n\
         operation O{parents} {{ errors: [E] }}"
    ))
    .unwrap();
    let mut model = assemble(&[("model", &doc)]).unwrap();
    let errors = if introduced {
        let IntroducedBindings::Operation(errors) =
            model.introduced_bindings.get_mut("example#O").unwrap()
        else {
            panic!("expected introduced operation errors");
        };
        errors
    } else {
        let ResolvedShape::Operation(operation) = model.shapes.get_mut("example#O").unwrap() else {
            panic!("expected operation");
        };
        &mut operation.errors
    };
    errors.push("example#E".into());
    let error = if json {
        to_json_ast(&model).unwrap_err()
    } else {
        to_idl(&model).unwrap_err()
    };
    assert_eq!(error, "duplicate error example#E on operation example#O");
}

#[test_case("structure M { @required x: S }\nstructure S with [M] {}", ""; "malformed marker supplies no recursive member")]
#[test_case("operation M { errors: [Hidden] }\n@private @error(\"client\") structure Hidden {}", "namespace consumer\noperation O with [example#M] {}"; "malformed marker supplies no private operation error")]
fn malformed_mixin_supplies_no_structural_inheritance(body: &str, consumer: &str) {
    let marker = "@mixin(localTraits: \"bad\")";
    let source = format!("{HEADER}{marker}\n{body}");
    let doc = parse_document(&source).unwrap();
    let child = parse_document(consumer).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc), ("consumer", &child)]);
    assert!(report.model.is_none());
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert!(
        matches!(&finding.kind, Kind::InvalidMixinTrait { target, .. } if target == "example#M")
    );
    assert_eq!(finding.primary.source, "model");
    assert_eq!(&source[finding.primary.span.clone()], marker);
}

#[test_case(false; "rejected error alone")]
#[test_case(true; "valid private error still checked when inherited")]
fn rejected_operation_error_is_not_inherited(include_valid: bool) {
    let local_error = if include_valid { "Local" } else { "" };
    let source = format!(
        "{HEADER}@private @error(\"client\") structure Local {{}}\n\
         @mixin operation M {{ errors: [other#Hidden {local_error}] }}"
    );
    let base = parse_document(&source).unwrap();
    let other =
        parse_document("namespace other\n@private @error(\"client\") structure Hidden {}").unwrap();
    let consumer = parse_document("namespace consumer\noperation O with [example#M] {}").unwrap();
    let report =
        assemble_with_diagnostics(&[("base", &base), ("other", &other), ("consumer", &consumer)]);
    assert!(report.model.is_none());
    let mut findings = report.diagnostics.iter();
    let original = findings.next().unwrap();
    assert_eq!(original.kind, Kind::UnknownTarget("other#Hidden".into()));
    assert_eq!(original.primary.source, "base");
    assert_eq!(&source[original.primary.span.clone()], "other#Hidden");
    if include_valid {
        assert_eq!(
            findings.next().unwrap().kind,
            Kind::PrivateInheritedOperationError {
                operation: "consumer#O".into(),
                target: "example#Local".into(),
            }
        );
    }
    assert_eq!(findings.next(), None);
}

#[test_case("example#M"; "continue within one parent")]
#[test_case("example#M, example#Repeat"; "deduplicate rejected targets across parents")]
fn reports_each_private_inherited_operation_error(parents: &str) {
    let provider = parse_document(&format!(
        "{HEADER}@private @error(\"client\") structure HiddenA {{}}\n\
         @error(\"client\") structure Visible {{}}\n\
         @private @error(\"client\") structure HiddenB {{}}\n\
         @mixin operation M {{ errors: [HiddenA, Visible, HiddenB] }}\n\
         @mixin operation Repeat {{ errors: [HiddenB, HiddenA] }}"
    ))
    .unwrap();
    let source = format!("namespace consumer\noperation O with [{parents}] {{}}");
    let consumer = parse_document(&source).unwrap();
    let files = [("provider", &provider), ("consumer", &consumer)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [first, second] = report.diagnostics.as_slice() else {
        panic!("expected both private errors: {:?}", report.diagnostics);
    };
    for (finding, target) in [(first, "example#HiddenA"), (second, "example#HiddenB")] {
        assert_eq!(
            finding.kind,
            Kind::PrivateInheritedOperationError {
                operation: "consumer#O".into(),
                target: target.into(),
            }
        );
        assert_eq!(finding.primary.source, "consumer");
        assert_eq!(&source[finding.primary.span.clone()], "example#M");
        assert_eq!(finding.related.as_ref().unwrap().source, "provider");
    }
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.span, first.primary.span);
    assert_eq!(strict.message, first.kind.to_string());
}

#[test_case("structure S with [M, Missing] { x: N }"; "local member would inherit a default")]
#[test_case("@mixin structure Broken with [M, Missing] { x: N }\nstructure S with [Broken] { x: N }"; "failed expansion propagates to consumers")]
fn incomplete_mixins_do_not_create_default_mismatches(body: &str) {
    let source = format!(
        "{HEADER}@default(1) integer N\n@mixin structure M {{ x: N = 1\n}}\n\
         {body}\nstructure Independent {{ y: N }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    assert!(report.model.is_none());
    let [missing, independent] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(missing.kind, Kind::UnknownTarget("example#Missing".into()));
    assert_eq!(&source[missing.primary.span.clone()], "Missing");
    assert_eq!(
        independent.kind,
        Kind::DefaultMismatch("example#Independent$y".into())
    );
    assert_eq!(&source[independent.primary.span.clone()], "y");
}

#[test_case(
    "@mixin intEnum A { X = 1\n}\n@mixin intEnum Bad with [A, Missing] { X }\nintEnum C with [Bad] {}",
    &Kind::UnknownTarget("example#Missing".into()); "integer slot after failed expansion"
)]
#[test_case(
    "@mixin enum A { X = \"wire\"\n}\n@mixin enum Bad with [A, Missing] { X }\nenum C with [Bad] { Y = \"X\"\n}",
    &Kind::UnknownTarget("example#Missing".into()); "string inference after failed expansion"
)]
#[test_case(
    "@mixin enum A { X = \"wire\"\n}\nenum C with [A] { X = Missing\nY = \"wire\"\n}",
    &Kind::UnknownTraitValueTarget("example#Missing".into()); "failed local override"
)]
#[test_case(
    "@mixin enum A { X }\n@mixin enum Bad { X = Missing\n}\nenum C with [A, Bad] { Y = \"X\"\n}",
    &Kind::UnknownTraitValueTarget("example#Missing".into()); "failed later parent override"
)]
#[test_case(
    "@mixin intEnum A { X = 1\n}\n@mixin intEnum Bad with [A] { X = Missing\n}\nintEnum C with [Bad] { Y = 1\n}",
    &Kind::UnknownTraitValueTarget("example#Missing".into()); "failed override inherited transitively"
)]
fn provisional_enum_value_has_no_secondary_diagnostic(body: &str, kind: &Kind) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    assert!(report.model.is_none());
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(&finding.kind, kind);
    assert_eq!(&source[finding.primary.span.clone()], "Missing");
}

#[test_case(
    "enum C with [Missing] { X = \"same\"\nY = \"same\"\n}",
    &Kind::UnknownTarget("example#Missing".into()), "\"same\"", "\"same\""; "known local values on incomplete enum"
)]
#[test_case(
    "@mixin enum Bad { X = Missing\n}\n@mixin enum Good { X = \"same\"\n}\nenum C with [Bad, Good] { Y = \"same\"\n}",
    &Kind::UnknownTraitValueTarget("example#Missing".into()), "\"same\"", "\"same\""; "later parent supplies a known value"
)]
#[test_case(
    "@mixin enum Bad { X = Missing\n}\nenum C with [Bad] { X = \"same\"\nY = \"same\"\n}",
    &Kind::UnknownTraitValueTarget("example#Missing".into()), "\"same\"", "\"same\""; "local override supplies a known value"
)]
fn provable_enum_duplicates_survive_inheritance_errors(
    body: &str,
    cause: &Kind,
    primary: &str,
    related: &str,
) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    let [failure, duplicate] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(&failure.kind, cause);
    assert_eq!(
        duplicate.kind,
        Kind::DuplicateEnumValue("example#C$Y".into())
    );
    assert_eq!(&source[duplicate.primary.span.clone()], primary);
    assert_eq!(
        &source[duplicate.related.as_ref().unwrap().span.clone()],
        related
    );
}

#[test_case("@default(\"wrong\") integer N with [Missing]", "example#N", "@default(\"wrong\")"; "root annotation")]
#[test_case("structure S with [Missing] { x: Integer = \"wrong\"\n}", "example#S$x", "\"wrong\""; "member assignment")]
#[test_case("structure S with [Missing] { x: Integer }\napply S$x @default(\"wrong\")", "example#S$x", "@default(\"wrong\")"; "member apply")]
fn incomplete_mixins_keep_invalid_local_defaults(body: &str, id: &str, span: &str) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    assert!(report.model.is_none());
    let [missing, invalid] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(missing.kind, Kind::UnknownTarget("example#Missing".into()));
    assert_eq!(&source[missing.primary.span.clone()], "Missing");
    assert_eq!(invalid.kind, Kind::InvalidDefaultValue(id.into()));
    assert_eq!(invalid.primary.source, "model");
    assert_eq!(&source[invalid.primary.span.clone()], span);
}

#[test_case("list L with [Missing] {}", &[]; "missing list member")]
#[test_case("map M with [Missing] { key: Integer }", &[(Kind::InvalidMapKey("smithy.api#Integer".into()), "Integer")]; "missing map value with invalid local key")]
#[test_case("enum E with [Missing] {}", &[]; "empty enum")]
#[test_case("union U with [Missing] {}", &[]; "empty union")]
#[test_case("union U with [Missing] { next: V }\nunion V { next: U }\nunion Loop { next: Loop }", &[(Kind::InvalidRecursion("example#Loop".into()), "Loop")]; "union may inherit a terminating alternative")]
fn incomplete_mixins_keep_only_provable_aggregate_findings(body: &str, expected: &[(Kind, &str)]) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    assert!(report.model.is_none());
    let (missing, findings) = report.diagnostics.split_first().unwrap();
    assert_eq!(missing.kind, Kind::UnknownTarget("example#Missing".into()));
    assert_eq!(&source[missing.primary.span.clone()], "Missing");
    assert_eq!(findings.len(), expected.len(), "{findings:?}");
    for (finding, (kind, span)) in findings.iter().zip(expected) {
        assert_eq!(&finding.kind, kind);
        assert_eq!(finding.primary.source, "model");
        assert_eq!(&source[finding.primary.span.clone()], *span);
    }
}

#[test_case("@mixin @default(1) integer M\ninteger N with [M, Missing]", ""; "root default may be overridden by the missing mixin")]
#[test_case("@mixin enum M { Present }\nenum N with [M, Missing] { Local }", " = \"Present\"\n"; "enum default may match an inherited value")]
fn defaults_do_not_assume_targets_have_expanded(definition: &str, default: &str) {
    let source = format!("{HEADER}{definition}\nstructure S {{ x: N{default} }}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    assert!(report.model.is_none());
    let [missing] = report.diagnostics.as_slice() else {
        panic!("{:?}", report.diagnostics);
    };
    assert_eq!(missing.kind, Kind::UnknownTarget("example#Missing".into()));
    assert_eq!(&source[missing.primary.span.clone()], "Missing");
}

#[test_case("string S with [ , ]", "]", "expected mixin ID"; "empty mixin list")]
#[test_case("string S with {A}", "{", "expected [ after with"; "mixin opener")]
#[test_case("string S with [A, 1]", "1", "expected mixin ID"; "invalid mixin entry")]
#[test_case("operation O { errors: {E} }", "{", "expected [ before operation errors"; "errors opener")]
#[test_case("operation O { errors: [E, 1] }", "1", "expected operation target"; "invalid error entry")]
fn bracketed_references_keep_their_syntax_diagnostics(body: &str, token: &str, message: &str) {
    let source = format!("{HEADER}{body}");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(&source[error.span], token);
}

#[test]
fn bracketed_references_keep_order_and_scalar_span() {
    let source = format!(
        "{HEADER}@mixin string A\n@mixin string B\nstring S with [ A,\n example#B, ]\n\
         @error(\"client\") structure E {{}}\n@error(\"server\") structure F {{}}\n\
         operation O {{ errors: [ E,\n example#F, ] }}\noperation Empty {{ errors: [] }}"
    );
    let doc = parse_document(&source).unwrap();
    assert_eq!(
        &source[doc.statements[4].span.clone()],
        "string S with [ A,\n example#B, ]"
    );
    let model = assemble(&[("model", &doc)]).unwrap();
    let ResolvedShape::Operation(operation) = &model.shapes["example#O"] else {
        panic!("expected operation");
    };
    assert_eq!(operation.errors, ["example#E", "example#F"]);
}

#[test_case(false, "example", false; "member crosses namespace")]
#[test_case(true, "example", false; "operation error crosses namespace")]
#[test_case(false, "other", false; "member in defining namespace")]
#[test_case(true, "other", false; "operation error in defining namespace")]
#[test_case(false, "example", true; "local privacy does not reach member target")]
#[test_case(true, "example", true; "local privacy does not reach operation error")]
fn direct_targets_respect_effective_privacy(operation: bool, namespace: &str, local: bool) {
    let marker = if local {
        "(localTraits: [private])"
    } else {
        ""
    };
    let base = parse_document(&format!(
        "namespace other\n@mixin{marker} @private @error(\"client\") structure Marker {{}}\n\
         structure Hidden with [Marker] {{}}"
    ))
    .unwrap();
    let (body, fields) = if operation {
        (
            "operation Use { errors: [Hidden] }",
            r#""type":"operation","errors":[{"target":"other#Hidden"}]"#,
        )
    } else {
        (
            "structure Use { field: Hidden }",
            r#""type":"structure","members":{"field":{"target":"other#Hidden"}}"#,
        )
    };
    let import = if namespace == "other" {
        ""
    } else {
        "use other#Hidden\n"
    };
    let source = format!("namespace {namespace}\n{import}{body}");
    let doc = parse_document(&source).unwrap();
    let config = if local {
        r#"{"localTraits":["smithy.api#private"]}"#
    } else {
        "{}"
    };
    let json = format!(
        r#"{{"smithy":"2","shapes":{{
            "{namespace}#Use":{{{fields}}},
            "other#Hidden":{{"type":"structure","mixins":[{{"target":"other#Marker"}}]}},
            "other#Marker":{{"type":"structure","traits":{{
                "smithy.api#mixin":{config},"smithy.api#private":{{}},"smithy.api#error":"client"}}}}
        }}}}"#
    );
    let report = assemble_with_diagnostics(&[("consumer", &doc), ("types", &base)]);
    if local || namespace == "other" {
        assert_eq!(report.model.unwrap(), from_json_ast(&json).unwrap());
    } else {
        assert!(report.model.is_none());
        let [diagnostic] = report.diagnostics.as_slice() else {
            panic!("expected one finding: {:?}", report.diagnostics);
        };
        assert_eq!(diagnostic.kind, Kind::UnknownTarget("other#Hidden".into()));
        assert_eq!(&source[diagnostic.primary.span.clone()], "Hidden");
        assert_eq!(
            &source[diagnostic.related.as_ref().unwrap().span.clone()],
            "other#Hidden"
        );
        assert!(
            from_json_ast(&json)
                .unwrap_err()
                .starts_with("unknown target other#Hidden")
        );
    }
}

#[test_case("@mixin @default(1) integer N\n@mixin structure M { x: N }", "N", &Kind::MixinTarget("example#N".into()); "default through intermediate mixin")]
#[test_case("@mixin structure M { @required x: GetInput }\noperation Get { input := { @required back: S } }", "GetInput", &Kind::InvalidMemberTarget("example#GetInput".into()); "cycle through intermediate mixin")]
#[test_case("@mixin structure M { x: Missing }\nstructure Local with [M] { x: String }", "Missing", &Kind::UnknownTarget("example#Missing".into()); "rejected edge has no conflicting target")]
fn inherited_rejected_edges_keep_only_the_original_diagnostic(
    body: &str,
    token: &str,
    kind: &Kind,
) {
    let source = format!(
        "{HEADER}{body}\n@mixin structure Middle with [M] {{}}\nstructure S with [Middle] {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("model", &doc)]);
    assert!(report.model.is_none());
    let [diagnostic] = report.diagnostics.as_slice() else {
        panic!("expected one finding: {:?}", report.diagnostics);
    };
    assert_eq!(&diagnostic.kind, kind);
    assert_eq!(&source[diagnostic.primary.span.clone()], token);
}

#[test_case(false; "idl entry")]
#[test_case(true; "json entry")]
fn operation_errors_keep_first_seen_mixin_order(json: bool) {
    let model = if json {
        from_json_ast(r#"{"smithy":"2","shapes":{
            "example#A":{"type":"structure","traits":{"smithy.api#error":"client"}},
            "example#B":{"type":"structure","traits":{"smithy.api#error":"client"}},
            "example#M":{"type":"structure","traits":{"smithy.api#error":"client"}},
            "example#Z":{"type":"structure","traits":{"smithy.api#error":"client"}},
            "example#First":{"type":"operation","traits":{"smithy.api#mixin":{}},
                "errors":[{"target":"example#Z"},{"target":"example#M"}]},
            "example#Second":{"type":"operation","traits":{"smithy.api#mixin":{}},
                "errors":[{"target":"example#B"},{"target":"example#Z"}]},
            "example#Get":{"type":"operation","mixins":[{"target":"example#First"},{"target":"example#Second"}],
                "errors":[{"target":"example#A"},{"target":"example#Z"}]}
        }}"#).unwrap()
    } else {
        let doc = parse_document(&format!(
            "{HEADER}@error(\"client\") structure A {{}}\n@error(\"client\") structure B {{}}\n\
             @error(\"client\") structure M {{}}\n@error(\"client\") structure Z {{}}\n\
             @mixin operation First {{ errors: [Z, M] }}\n\
             @mixin operation Second {{ errors: [B, Z] }}\n\
             operation Get with [First, Second] {{ errors: [A, Z] }}"
        ))
        .unwrap();
        assemble(&[("source", &doc)]).unwrap()
    };
    let output = to_json_ast(&model).unwrap();
    let ResolvedShape::Operation(get) = &model.shapes["example#Get"] else {
        panic!("expected operation Get")
    };
    assert_eq!(
        get.errors,
        ["example#Z", "example#M", "example#B", "example#A"]
    );
    assert!(output.contains(r#""errors":[{"target":"example#A"},{"target":"example#Z"}]"#));
    assert_eq!(from_json_ast(&output).unwrap(), model);
    let idl = to_idl(&model).unwrap();
    let doc = parse_document(&idl["example.smithy"]).unwrap();
    assert_eq!(assemble(&[("roundtrip", &doc)]).unwrap(), model);
}

#[test_case(1; "single branch")]
#[test_case(64; "shared errors across many branches")]
fn operation_error_fan_in_keeps_one_ordered_copy(branches: usize) {
    use std::fmt::Write as _;

    let mut source = format!("{HEADER}@error(\"client\") structure Local {{}}\n");
    for i in 0..64 {
        writeln!(source, "@error(\"client\") structure E{i} {{}}").unwrap();
    }
    let errors: Vec<_> = (0..64).rev().map(|i| format!("E{i}")).collect();
    writeln!(
        source,
        "@mixin operation Base {{ errors: [{}] }}",
        errors.join(", ")
    )
    .unwrap();
    let parents: Vec<_> = (0..branches).map(|i| format!("P{i}")).collect();
    for parent in &parents {
        writeln!(source, "@mixin operation {parent} with [Base] {{}}").unwrap();
    }
    writeln!(
        source,
        "operation Get with [{}] {{ errors: [E0, Local] }}",
        parents.join(", ")
    )
    .unwrap();
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("model", &doc)]).unwrap();
    let ResolvedShape::Operation(operation) = &model.shapes["example#Get"] else {
        panic!("expected operation");
    };
    let expected: Vec<_> = errors
        .iter()
        .map(String::as_str)
        .chain(["Local"])
        .map(|id| format!("example#{id}"))
        .collect();
    assert_eq!(operation.errors, expected);
}

#[test_case(false; "inline marker after earlier errors")]
#[test_case(true; "external marker in later file with same source name")]
fn malformed_mixin_markers_follow_file_diagnostic_order(external: bool) {
    let marker = "@mixin(localTraits: \"x\")";
    let mut source = format!("{HEADER}use other#Missing\nstructure S {{ x: Missing }}\n");
    if !external {
        source.push_str(marker);
    }
    source.push_str("\nstring M");
    let first = parse_document(&source).unwrap();
    let apply = format!("{HEADER}apply M {marker}");
    let second = parse_document(&apply).unwrap();
    let all = [("input", &first), ("input", &second)];
    let files = if external { &all[..] } else { &all[..1] };
    let report = assemble_with_diagnostics(files);
    let [import, target, config] = report.diagnostics.as_slice() else {
        panic!("expected three findings: {:?}", report.diagnostics);
    };
    assert_eq!(import.kind, Kind::UnknownImport("other#Missing".into()));
    assert_eq!(target.kind, Kind::UnknownTarget("other#Missing".into()));
    assert!(matches!(config.kind, Kind::InvalidMixinTrait { .. }));
    let marker_source = if external { &apply } else { &source };
    assert_eq!(&marker_source[config.primary.span.clone()], marker);
    assert_eq!(assemble(files).unwrap_err().span, import.primary.span);
}

#[test_case("@mixin", "@documentation(\"later\")", None; "plain marker")]
#[test_case("@mixin(localTraits: [])", "@documentation(\"later\")", None; "empty local traits")]
#[test_case("@mixin(localTraits: [documentation]) @documentation(\"here\")", "", None; "local trait in same file")]
#[test_case("@mixin(localTraits: [documentation])", "@documentation(\"later\")", None; "local trait applied later")]
#[test_case("@mixin(localTraits: [documentation])", "", Some("localTraits entry smithy.api#documentation must be applied directly to the mixin"); "local trait absent")]
#[test_case("@mixin(localTraits: \"bad\")", "", Some("expected localTraits to be an array"); "malformed local traits")]
fn unused_mixin_marker_checks_preserve_file_order(marker: &str, apply: &str, reason: Option<&str>) {
    let source = format!("{HEADER}{marker}\nstring M");
    let first = parse_document(&source).unwrap();
    let later_source = if apply.is_empty() {
        format!("{HEADER}structure Bad {{ x: Missing }}")
    } else {
        format!("{HEADER}structure Bad {{ x: Missing }}\napply M {apply}")
    };
    let later = parse_document(&later_source).unwrap();
    let files = [("marker", &first), ("later", &later)];
    let report = assemble_with_diagnostics(&files);
    let mut findings = report.diagnostics.iter();
    if let Some(reason) = reason {
        let finding = findings.next().unwrap();
        assert_eq!(
            finding.kind,
            Kind::InvalidMixinTrait {
                target: "example#M".into(),
                reason: reason.into(),
            }
        );
        assert_eq!(finding.primary.source, "marker");
        assert_eq!(&source[finding.primary.span.clone()], marker);
    }
    let missing = findings.next().unwrap();
    assert_eq!(missing.kind, Kind::UnknownTarget("example#Missing".into()));
    assert_eq!(missing.primary.source, "later");
    assert_eq!(&later_source[missing.primary.span.clone()], "Missing");
    assert_eq!(findings.next(), None);
    let strict = assemble(&files).unwrap_err();
    let first = &report.diagnostics[0];
    assert_eq!(strict.source, first.primary.source);
    assert_eq!(strict.span, first.primary.span);
    assert_eq!(strict.message, first.kind.to_string());
}

#[test_case("[]", true; "empty mixin list matches omitted field")]
#[test_case("[{}]", false; "malformed reference still rejected")]
fn empty_json_mixin_list_has_no_edges(field: &str, valid: bool) {
    let json = format!(
        r#"{{"smithy":"2","shapes":{{"example#S":{{"type":"string","mixins":{field}}}}}}}"#
    );
    if valid {
        let absent = json.replace(r#","mixins":[]"#, "");
        assert_eq!(
            from_json_ast(&json).unwrap(),
            from_json_ast(&absent).unwrap()
        );
    } else {
        assert!(from_json_ast(&json).unwrap_err().contains("target"));
    }
}

#[test_case("", r#""mixins":[{"target":"example#M"}],"#; "empty target with mixin")]
#[test_case("", ""; "empty target without mixin")]
#[test_case("String", r#""mixins":[{"target":"example#M"}],"#; "relative target with mixin")]
#[test_case("example#M$x", r#""mixins":[{"target":"example#M"}],"#; "member qualified target with mixin")]
fn json_rejects_non_root_member_targets(target: &str, mixins: &str) {
    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{
            "example#M":{{"type":"structure","traits":{{"smithy.api#mixin":{{}}}},
                          "members":{{"x":{{"target":"smithy.api#String"}}}}}},
            "example#S":{{"type":"structure",{mixins}"members":{{"x":{{"target":"{target}"}}}}}}
        }}}}"#
    );
    assert_eq!(
        from_json_ast(&json).unwrap_err(),
        format!(
            "shape \"example#S\": member \"x\": expected absolute root shape ID for target, got {target:?}"
        )
    );
}

#[test_case("list", "member: String", r#""member":{"target":"smithy.api#String"}"#; "list")]
#[test_case("map", "key: String value: Integer", r#""key":{"target":"smithy.api#String"},"value":{"target":"smithy.api#Integer"}"#; "map")]
fn json_expands_collection_mixins(kind: &str, members: &str, fields: &str) {
    let source = format!("{HEADER}@mixin {kind} M {{ {members} }}\n{kind} S with [M] {{}}");
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("collections", &doc)]).unwrap();
    let json = format!(
        r#"{{"smithy":"2","shapes":{{
            "example#S":{{"type":"{kind}","mixins":[{{"target":"example#M"}}]}},
            "example#M":{{"type":"{kind}","traits":{{"smithy.api#mixin":{{}}}},{fields}}}
        }}}}"#
    );
    assert_eq!(from_json_ast(&json).unwrap(), model);
    assert!(
        from_json_ast(&json.replace(r#""mixins":"#, r#""unexpected":"#))
            .unwrap_err()
            .contains(r#"unknown field "unexpected""#)
    );
}

#[test_case("example"; "cross namespace")]
#[test_case("other"; "same namespace")]
fn checks_inherited_operation_error_visibility(namespace: &str) {
    let base = parse_document(
        "namespace other\n@mixin @private @error(\"client\") structure ErrorTraits {}\n\
         structure Hidden with [ErrorTraits] {}\n\
         @mixin operation Common { errors: [Hidden] }\n\
         @mixin operation Also { errors: [Hidden] }",
    )
    .unwrap();
    let source =
        format!("namespace {namespace}\noperation Get with [other#Common other#Also] {{}}");
    let child = parse_document(&source).unwrap();
    let files = [("child", &child), ("base", &base)];
    let consumer = format!("{namespace}#Get");
    let json = format!(
        r#"{{"smithy":"2","shapes":{{
            "other#ErrorTraits":{{"type":"structure","traits":{{
                "smithy.api#mixin":{{}},"smithy.api#private":{{}},"smithy.api#error":"client"}}}},
            "other#Hidden":{{"type":"structure","mixins":[{{"target":"other#ErrorTraits"}}]}},
            "other#Common":{{"type":"operation","traits":{{"smithy.api#mixin":{{}}}},
                             "errors":[{{"target":"other#Hidden"}}]}},
            "other#Also":{{"type":"operation","traits":{{"smithy.api#mixin":{{}}}},
                           "errors":[{{"target":"other#Hidden"}}]}},
            "{consumer}":{{"type":"operation","mixins":[{{"target":"other#Common"}},{{"target":"other#Also"}}]}}
        }}}}"#
    );
    let decoded = from_json_ast(&json);
    let report = assemble_with_diagnostics(&files);
    if namespace == "other" {
        let model = report.model.unwrap();
        assert_eq!(decoded.unwrap(), model);
        let ResolvedShape::Operation(operation) = &model.shapes[&consumer] else {
            panic!("expected operation");
        };
        assert_eq!(operation.errors, ["other#Hidden"]);
    } else {
        assert!(report.model.is_none());
        let [diagnostic] = report.diagnostics.as_slice() else {
            panic!("expected one finding: {:?}", report.diagnostics);
        };
        assert_eq!(&source[diagnostic.primary.span.clone()], "other#Common");
        assert_eq!(diagnostic.related.as_ref().unwrap().source, "base");
        assert_eq!(
            diagnostic.kind,
            Kind::PrivateInheritedOperationError {
                operation: consumer,
                target: "other#Hidden".into(),
            }
        );
        assert_eq!(assemble(&files).unwrap_err().span, diagnostic.primary.span);
        assert_eq!(decoded.unwrap_err(), diagnostic.kind.to_string());
    }
}

#[test_case("document", "", "[1]", Some("[1]"); "equal document arrays coalesce")]
#[test_case("document", "", "[2]", None; "unequal document arrays conflict")]
#[test_case("list", "{ member: Integer }", "[2]", Some("[1,2]"); "list values concatenate")]
fn merges_repeated_member_traits_by_definition(
    kind: &str,
    body: &str,
    applied: &str,
    expected: Option<&str>,
) {
    let source = format!(
        "{HEADER}structure S {{ @Marker([1]) x: String }}\n\
         apply S$x @Marker({applied})\n@trait {kind} Marker {body}"
    );
    let doc = parse_document(&source).unwrap();
    let assembled = assemble_with_diagnostics(&[("traits", &doc)]);
    let list_member = if kind == "list" {
        r#","member":{"target":"smithy.api#Integer"}"#
    } else {
        ""
    };
    let json = format!(
        r#"{{"smithy":"2","shapes":{{
            "example#S":{{"type":"structure","members":{{
                "x":{{"target":"smithy.api#String","traits":{{"example#Marker":[1]}}}}}}}},
            "example#S$x":{{"type":"apply","traits":{{"example#Marker":{applied}}}}},
            "example#Marker":{{"type":"{kind}","traits":{{"smithy.api#trait":{{}}}}{list_member}}}
        }}}}"#
    );
    let decoded = from_json_ast(&json);
    if let Some(expected) = expected {
        let model = decoded.unwrap();
        assert_eq!(model, assembled.model.unwrap());
        assert!(
            to_json_ast(&model)
                .unwrap()
                .contains(&format!(r#""example#Marker":{expected}"#))
        );
    } else {
        let kind = Kind::TraitConflict {
            target: "example#S$x".into(),
            trait_id: "example#Marker".into(),
        };
        assert!(assembled.model.is_none());
        assert_eq!(assembled.diagnostics.len(), 1);
        assert_eq!(assembled.diagnostics[0].kind, kind);
        assert!(decoded.unwrap_err().contains(&kind.to_string()));
    }
}

#[test_case("input", "Input"; "input")]
#[test_case("output", "Output"; "output")]
fn reports_one_inline_io_import_collision(property: &str, suffix: &str) {
    let imported = format!("other#Get{suffix}");
    let source = format!(
        "{HEADER}use {imported}\n@mixin structure M {{}}\n\
         operation Get {{ {property} := with [M] {{}} }}"
    );
    let doc = parse_document(&source).unwrap();
    let other = parse_document(&format!("namespace other\nstructure Get{suffix} {{}}")).unwrap();
    let report = assemble_with_diagnostics(&[("consumer", &doc), ("other", &other)]);
    assert!(report.model.is_none());
    let [diagnostic] = report.diagnostics.as_slice() else {
        panic!("expected one finding: {:?}", report.diagnostics);
    };
    assert_eq!(
        diagnostic.kind,
        Kind::ImportCollision(format!("example#Get{suffix}"), imported.clone())
    );
    assert_eq!(&source[diagnostic.primary.span.clone()], property);
    assert_eq!(
        &source[diagnostic.related.as_ref().unwrap().span.clone()],
        imported
    );
}

#[test_case("example#S$x", Value::Object(BTreeMap::new()), "@mixin can only be applied to root shapes"; "member marker")]
#[test_case("example#S", Value::String("invalid".into()), "expected an object"; "non-object marker")]
#[test_case("example#S", Value::Object(BTreeMap::from([("localTraits".into(), Value::Array(vec![Value::String("smithy.api#tags".into())]))])), "localTraits entry smithy.api#tags must be applied directly to the mixin"; "unapplied local trait")]
fn writers_reject_invalid_mixin_markers(target: &str, value: Value, reason: &str) {
    let doc = parse_document(&format!("{HEADER}structure S {{ x: String }}")).unwrap();
    let mut model = assemble(&[("writer", &doc)]).unwrap();
    drop(
        model
            .traits
            .entry(target.into())
            .or_default()
            .insert("smithy.api#mixin".into(), value),
    );
    let expected = Kind::InvalidMixinTrait {
        target: target.into(),
        reason: reason.into(),
    }
    .to_string();
    assert_eq!(to_json_ast(&model).unwrap_err(), expected);
    assert_eq!(to_idl(&model).unwrap_err(), expected);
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
            let Some(ResolvedShape::Service(child)) = model.shapes.get_mut("example#Child") else {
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

#[test_case("missing"; "missing empty operation provenance")]
#[test_case("stale"; "stale operation provenance")]
#[test_case("wrong kind"; "service provenance on operation")]
#[test_case("absent shape"; "operation provenance without shape")]
fn rejects_inconsistent_operation_bindings(change: &str) {
    let source = format!(
        "{HEADER}@error(\"client\") structure E {{}}\n@error(\"client\") structure Other {{}}\n\
         @mixin operation Base {{ errors: [E] }}\noperation O with [Base] {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let mut model = assemble(&[("api", &doc)]).unwrap();
    let id = "example#O";
    match change {
        "missing" => model.introduced_bindings.clear(),
        "stale" => {
            drop(model.introduced_bindings.insert(
                id.into(),
                IntroducedBindings::Operation(vec!["example#Other".into()]),
            ));
        }
        "wrong kind" => {
            drop(model.introduced_bindings.insert(
                id.into(),
                IntroducedBindings::Service(ResolvedService::default()),
            ));
        }
        "absent shape" => drop(model.shapes.remove(id)),
        _ => unreachable!(),
    }
    let expected = Kind::MixinConflict(id.into());
    assert_eq!(model.validate_mixins(), Err(expected.clone()));
    let edges = model.mixins.clone();
    assert_eq!(model.expand_mixins(&edges), Err(expected.clone()));
    assert_eq!(model.clone().into_expanded_mixins(&edges), Err(expected));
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
    let ResolvedShape::Operation(get) = &model.shapes["example#Get"] else {
        panic!("expected operation")
    };
    assert_eq!(get.errors, ["example#Problem"]);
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
#[test_case("structure Input {}\n@mixin operation M { input: Input }", Kind::InvalidOperationTarget { property: "input", target: "example#Input".into() }; "operation mixin input")]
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

#[test_case("", "smithy.api#String", "example#A"; "empty first parent target")]
#[test_case("smithy.api#String", "", "example#B"; "empty later parent target")]
fn rejects_empty_json_mixin_targets(first: &str, second: &str, owner: &str) {
    let json = format!(
        r#"{{
          "smithy": "2.0",
          "shapes": {{
            "example#A": {{"type":"structure","traits":{{"smithy.api#mixin":{{}}}},
                           "members":{{"id":{{"target":"{first}"}}}}}},
            "example#B": {{"type":"structure","traits":{{"smithy.api#mixin":{{}}}},
                           "members":{{"id":{{"target":"{second}"}}}}}},
            "example#S": {{"type":"structure","mixins":[{{"target":"example#A"}},{{"target":"example#B"}}]}}
          }}
        }}"#
    );
    assert_eq!(
        from_json_ast(&json).unwrap_err(),
        format!(
            "shape {owner:?}: member \"id\": expected absolute root shape ID for target, got \"\""
        )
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

#[test]
fn reports_every_missing_mixed_enum_value_at_its_local_name() {
    use std::fmt::Write as _;

    let mut source = format!("{HEADER}@mixin intEnum M {{ BASE = 1\n}}\nintEnum E with [M] {{\n");
    for index in 0..4096 {
        writeln!(source, "V{index}").unwrap();
    }
    source.push('}');
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed-enum", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(report.diagnostics.len(), 4096);
    for (index, diagnostic) in report.diagnostics.iter().enumerate() {
        assert!(matches!(
            &diagnostic.kind,
            Kind::InvalidEnumValue(id, _) if id == &format!("example#E$V{index}")
        ));
        assert_eq!(diagnostic.primary.source, "mixed-enum");
        assert_eq!(
            &source[diagnostic.primary.span.clone()],
            format!("V{index}")
        );
    }
}

#[test_case(r#""smithy.api#documentation""#, "expected localTraits to be an array"; "scalar")]
#[test_case("null", "expected localTraits to be an array"; "null list")]
#[test_case("[false]", "entries must be strings"; "non-string entry")]
#[test_case(r#"["documentation"]"#, "must be an absolute trait ID"; "quoted relative ID")]
#[test_case(r#"["bad..ns#Trait"]"#, "must be an absolute trait ID"; "invalid namespace")]
#[test_case(r#"["example#M$x"]"#, "must be an absolute trait ID"; "member ID")]
#[test_case(r#"["example#Absent"]"#, "must be applied directly"; "unknown trait")]
#[test_case(r#"["smithy.api#String"]"#, "must be applied directly"; "data shape")]
#[test_case(r#"["smithy.api#tags"]"#, "must be applied directly"; "unapplied trait")]
fn rejects_malformed_local_traits(local: &str, reason: &str) {
    let annotation = format!("@mixin(localTraits: {local})");
    let source =
        format!("{HEADER}{annotation} @documentation(\"local\") string M\nstring S with [M]");
    let doc = parse_document(&source).unwrap();
    let files = [("mixin", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [diagnostic] = report.diagnostics.as_slice() else {
        panic!("expected one finding: {:?}", report.diagnostics);
    };
    assert!(matches!(
        &diagnostic.kind,
        Kind::InvalidMixinTrait { target, reason: detail }
            if target == "example#M" && detail.contains(reason)
    ));
    assert_eq!(&source[diagnostic.primary.span.clone()], annotation);
    assert_eq!(assemble(&files).unwrap_err().span, diagnostic.primary.span);
    let error = from_json_ast(&local_traits_json(local)).unwrap_err();
    assert_eq!(error, diagnostic.kind.to_string());
}

#[test_case("documentation", r#""smithy.api#documentation""#; "bare reference")]
#[test_case(r#""smithy.api#documentation""#, r#""smithy.api#documentation""#; "quoted absolute ID")]
fn filters_valid_local_traits(idl: &str, json: &str) {
    let source = format!(
        "{HEADER}@mixin(localTraits: [{idl}]) @documentation(\"local\") string M\nstring S with [M]"
    );
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("mixin", &doc)]).unwrap();
    assert!(model.traits["example#M"].contains_key("smithy.api#documentation"));
    assert!(!model.traits.contains_key("example#S"));
    assert_eq!(
        model,
        from_json_ast(&local_traits_json(&format!("[{json}]"))).unwrap()
    );
}

fn local_traits_json(local: &str) -> String {
    format!(
        r#"{{"smithy":"2","shapes":{{
            "example#M":{{"type":"string","traits":{{
                "smithy.api#mixin":{{"localTraits":{local}}},"smithy.api#documentation":"local"}}}},
            "example#S":{{"type":"string","mixins":[{{"target":"example#M"}}]}}
        }}}}"#
    )
}

#[test_case("", "structure S with [First, Later] {}", "later", "later member"; "later parent wins for shape and member")]
#[test_case(
    "",
    "@documentation(\"local\") structure S with [First, Later] {}\napply S$x @documentation(\"local member\")",
    "local", "local member";
    "local traits win for shape and member"
)]
#[test_case("(localTraits: [documentation])", "structure S with [First, Later] {}", "first", "later member"; "localTraits filters shapes only")]
fn chooses_effective_mixin_documentation(
    config: &str,
    consumer: &str,
    shape_doc: &str,
    member_doc: &str,
) {
    let source = format!(
        "{HEADER}@mixin @documentation(\"first\") structure First {{
            @documentation(\"first member\") x: String
        }}
        @mixin{config} @documentation(\"later\") structure Later {{
            @documentation(\"later member\") x: String
        }}
        {consumer}"
    );
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("traits", &doc)]).unwrap();
    for (id, expected) in [("example#S", shape_doc), ("example#S$x", member_doc)] {
        assert_eq!(
            model.traits[id]["smithy.api#documentation"],
            Value::String(expected.into())
        );
    }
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
    let [cycle, absent, missing] = report.diagnostics.as_slice() else {
        panic!(
            "expected cycle and missing mixins: {:?}",
            report.diagnostics
        );
    };
    assert_eq!(cycle.kind, Kind::MixinCycle("example#Loop".into()));
    assert_eq!(&source[cycle.primary.span.clone()], "Loop");
    assert_eq!(absent.kind, Kind::UnknownTarget("example#Absent".into()));
    assert_eq!(&source[absent.primary.span.clone()], "Absent");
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

#[test_case("smithy.api", "smithy.api", "LocalMixinTrait"; "same namespace prelude private target")]
#[test_case("smithy.api", "example", "LocalMixinTrait"; "cross namespace prelude private target")]
#[test_case("other", "other", "Hidden"; "same namespace effective private target")]
#[test_case("other", "example", "Hidden"; "cross namespace effective private target")]
fn checks_inherited_member_visibility(namespace: &str, consumer: &str, target: &str) {
    let target_id = format!("{namespace}#{target}");
    let parent_id = format!("{namespace}#M");
    let consumer_id = format!("{consumer}#S");
    let base = format!("namespace {namespace}\n@mixin structure M {{ x: {target_id} }}");
    let private_target =
        "namespace other\n@mixin @private string Private\nstring Hidden with [Private]";
    let source = format!("namespace {consumer}\nstructure S with [{parent_id}] {{}}");
    let parent = parse_document(&base).unwrap();
    let child = parse_document(&source).unwrap();
    let hidden = parse_document(private_target).unwrap();
    let files = [("child", &child), ("parent", &parent), ("private", &hidden)];
    let json = format!(
        r#"{{"smithy":"2","shapes":{{
            "other#Private":{{"type":"string","traits":{{"smithy.api#mixin":{{}},"smithy.api#private":{{}}}}}},
            "other#Hidden":{{"type":"string","mixins":[{{"target":"other#Private"}}]}},
            "{parent_id}":{{"type":"structure","traits":{{"smithy.api#mixin":{{}}}},
                          "members":{{"x":{{"target":"{target_id}"}}}}}},
            "{consumer_id}":{{"type":"structure","mixins":[{{"target":"{parent_id}"}}]}}
        }}}}"#
    );
    let decoded = from_json_ast(&json);
    let report = assemble_with_diagnostics(&files);
    if namespace == consumer {
        let model = assemble(&files).unwrap();
        assert_eq!(report.model.unwrap(), model);
        assert_eq!(decoded.unwrap(), model);
        assert_eq!(model.shapes[&consumer_id].members()[0].target, target_id);
        assert!(to_idl(&model).is_ok());
        assert!(to_json_ast(&model).is_ok());
    } else {
        assert!(report.model.is_none());
        let [diagnostic] = report.diagnostics.as_slice() else {
            panic!("expected one finding: {:?}", report.diagnostics);
        };
        assert_eq!(
            diagnostic.kind,
            Kind::PrivateInheritedTarget {
                member: format!("{consumer_id}$x"),
                target: target_id,
            }
        );
        assert_eq!(diagnostic.primary.source, "child");
        assert_eq!(&source[diagnostic.primary.span.clone()], parent_id);
        assert_eq!(assemble(&files).unwrap_err().span, diagnostic.primary.span);
        assert_eq!(decoded.unwrap_err(), diagnostic.kind.to_string());
    }
}

#[test_case("@mixin ", "", r#","traits":{"smithy.api#mixin":{}}"#, ""; "annotation on mixin member")]
#[test_case("", "\napply M$x @mixin", "", r#","example#M$x":{"type":"apply","traits":{"smithy.api#mixin":{}}}"#; "apply on mixin member")]
fn rejects_mixin_marker_on_members(annotation: &str, apply: &str, traits: &str, entry: &str) {
    let source = format!(
        "{HEADER}@mixin structure M {{ {annotation}x: String }}\nstructure S with [M] {{}}{apply}"
    );
    let doc = parse_document(&source).unwrap();
    let files = [("member-marker", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [diagnostic] = report.diagnostics.as_slice() else {
        panic!("expected one finding: {:?}", report.diagnostics);
    };
    assert!(matches!(
        &diagnostic.kind,
        Kind::InvalidMixinTrait { target, .. } if target == "example#M$x"
    ));
    assert_eq!(
        diagnostic.primary.span.start,
        source.rfind("@mixin").unwrap()
    );
    assert_eq!(assemble(&files).unwrap_err().span, diagnostic.primary.span);
    let json = format!(
        r#"{{"smithy":"2","shapes":{{
            "example#M":{{"type":"structure","traits":{{"smithy.api#mixin":{{}}}},
                         "members":{{"x":{{"target":"smithy.api#String"{traits}}}}}}},
            "example#S":{{"type":"structure","mixins":[{{"target":"example#M"}}]}}{entry}
        }}}}"#
    );
    assert_eq!(
        from_json_ast(&json).unwrap_err(),
        diagnostic.kind.to_string()
    );
}

#[test_case("Missing", &Kind::UnknownTarget("example#Missing".into()); "missing edge after repeats")]
#[test_case("example#S", &Kind::MixinCycle("example#S".into()); "cycle edge after repeats")]
fn locates_mixin_edges_after_repeats(edge: &str, expected: &Kind) {
    let source = format!(
        "{HEADER}@mixin structure M {{ x: String }}\n@mixin structure S with [M example#M {edge}] {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("repeated", &doc)]);
    let [diagnostic] = report.diagnostics.as_slice() else {
        panic!("expected one finding: {:?}", report.diagnostics);
    };
    assert_eq!(&diagnostic.kind, expected);
    assert_eq!(&source[diagnostic.primary.span.clone()], edge);
}

#[test]
fn indexes_members_of_repeated_parent() {
    use std::fmt::Write as _;

    let mut source = format!("{HEADER}@mixin structure M {{\n");
    for index in 0..4000 {
        writeln!(source, "x{index}: String").unwrap();
    }
    write!(
        source,
        "}}\nstructure S with [{}] {{}}\napply S$x3999 @required",
        "M example#M ".repeat(2000)
    )
    .unwrap();
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("repeated", &doc)]).unwrap();
    assert_eq!(
        model.shapes["example#S"].members(),
        model.shapes["example#M"].members()
    );
    assert!(model.traits["example#S$x3999"].contains_key("smithy.api#required"));
}

#[test]
fn failed_public_expansion_can_be_retried() {
    let source = format!(
        "{HEADER}@mixin @documentation(\"a\") structure A {{ @documentation(\"a\") x: String }}\n\
         @mixin @documentation(\"b\") structure B {{ @documentation(\"b\") x: String }}\n\
         structure S {{}}\n@documentation(\"local\") structure T {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let mut fresh = assemble(&[("retry", &doc)]).unwrap();
    let mut retry = fresh.clone();
    let invalid = BTreeMap::from([
        ("example#S".into(), vec!["example#A".into()]),
        (
            "example#T".into(),
            vec!["example#A".into(), "example#Missing".into()],
        ),
    ]);
    assert_eq!(
        retry.expand_mixins(&invalid),
        Err(Kind::UnknownTarget("example#Missing".into()))
    );
    assert_eq!(retry, fresh);
    let valid = BTreeMap::from([
        ("example#S".into(), vec!["example#B".into()]),
        ("example#T".into(), vec!["example#B".into()]),
    ]);
    retry.expand_mixins(&valid).unwrap();
    fresh.expand_mixins(&valid).unwrap();
    assert_eq!(retry, fresh);
    for (target, expected) in [("S", "b"), ("S$x", "b"), ("T", "local")] {
        assert_eq!(
            retry.traits[&format!("example#{target}")]["smithy.api#documentation"],
            Value::String(expected.into())
        );
    }
}

#[test_case(true; "mutable expansion is atomic")]
#[test_case(false; "consuming expansion rejects duplicates")]
fn first_mixin_expansion_rejects_duplicate_operation_errors(mutable: bool) {
    let doc = parse_document(&format!(
        "{HEADER}@error(\"client\") structure E {{}}\n\
         @mixin operation Base {{ errors: [E] }}\n\
         operation A {{}}\noperation O {{ errors: [E] }}"
    ))
    .unwrap();
    let mut model = assemble(&[("api", &doc)]).unwrap();
    let ResolvedShape::Operation(operation) = model.shapes.get_mut("example#O").unwrap() else {
        panic!("expected operation");
    };
    operation.errors.push("example#E".into());
    let parents = BTreeMap::from([
        ("example#A".into(), vec!["example#Base".into()]),
        ("example#O".into(), vec!["example#Base".into()]),
    ]);
    let expected = Kind::DuplicateOperationError {
        operation: "example#O".into(),
        target: "example#E".into(),
    };
    if mutable {
        let original = model.clone();
        assert_eq!(model.expand_mixins(&parents), Err(expected));
        assert_eq!(model, original);
    } else {
        assert_eq!(model.into_expanded_mixins(&parents).unwrap_err(), expected);
    }
}

#[test_case("example#NewIo", "example#Response"; "edit input")]
#[test_case("example#Request", "example#NewIo"; "edit output")]
#[test_case("example#NewIo", "example#NewIo"; "edit input and output")]
#[test_case(UNIT, UNIT; "edit input and output to Unit")]
fn preserves_mixed_operation_io_edits(input: &str, output: &str) {
    #[derive(Default)]
    struct OperationVisitor<'a>(Option<OperationRef<'a>>);

    impl<'a> ModelVisitor<'a> for OperationVisitor<'a> {
        type Error = Infallible;

        fn visit_metadata(&mut self, _: &str, _: &Value) -> Result<(), Self::Error> {
            Ok(())
        }

        fn visit_simple(&mut self, _: &str, _: SimpleType) -> Result<(), Self::Error> {
            Ok(())
        }

        fn visit_operation_bindings(
            &mut self,
            id: &'a str,
            operation: OperationRef<'a>,
            _: &ResolvedOperation,
        ) -> Result<(), Self::Error> {
            if id == "example#O" {
                self.0 = Some(operation);
            }
            Ok(())
        }
    }

    let source = format!(
        "{HEADER}@error(\"client\") structure Old {{}}\n@error(\"server\") structure Local {{}}\n\
         @mixin operation Base {{ errors: [Old] }}\n\
         structure Request {{}}\nstructure Response {{}}\nstructure NewIo {{}}\n\
         operation O with [Base] {{ input: Request, output: Response, errors: [Local] }}"
    );
    let doc = parse_document(&source).unwrap();
    let mut model = assemble(&[("api", &doc)]).unwrap();
    let ResolvedShape::Operation(operation) = model.shapes.get_mut("example#O").unwrap() else {
        panic!("expected operation");
    };
    operation.input = input.into();
    operation.output = output.into();
    assert_eq!(operation.errors, ["example#Old", "example#Local"]);
    model.validate_mixins().unwrap();

    let mut visitor = OperationVisitor::default();
    model.visit(&mut visitor).unwrap();
    let operation = visitor.0.unwrap();
    assert_eq!((operation.input, operation.output), (input, output));
    assert_eq!(operation.errors, ["example#Old", "example#Local"]);
    model.visit_introduced_bindings(&mut visitor).unwrap();
    let operation = visitor.0.unwrap();
    assert_eq!((operation.input, operation.output), (input, output));
    assert_eq!(operation.errors, ["example#Local"]);

    let parents = model.mixins.clone();
    let mut replay = model.clone();
    replay.expand_mixins(&parents).unwrap();
    assert_eq!(replay, model);
    assert_eq!(replay.into_expanded_mixins(&parents).unwrap(), model);
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    let files = to_idl(&model).unwrap();
    let reload = parse_document(&files["example.smithy"]).unwrap();
    assert_eq!(assemble(&[("reload", &reload)]).unwrap(), model);
}

#[test_case(false, Some("Base"), "one", "example#Old", "example#A"; "mutable same graph")]
#[test_case(true, Some("Base"), "one", "example#Old", "example#A"; "consuming same graph")]
#[test_case(false, Some("Other"), "two", "example#New", "example#B"; "mutable replaced parent")]
#[test_case(true, Some("Other"), "two", "example#New", "example#B"; "consuming replaced parent")]
#[test_case(false, None, "one", "example#Old", "example#A"; "mutable empty graph")]
#[test_case(true, None, "one", "example#Old", "example#A"; "consuming empty graph")]
fn reexpands_introduced_service_bindings(
    consume: bool,
    parent: Option<&str>,
    version: &str,
    inherited_error: &str,
    inherited_operation: &str,
) {
    let doc = parse_document(&format!(
        "{HEADER}@mixin service Base {{ version: \"one\", operations: [A] }}\n\
         @mixin service Other {{ version: \"two\", operations: [B] }}\n\
         service Child with [Base] {{}}\n\
         operation A {{}}\noperation B {{}}\n\
         @error(\"client\") structure Old {{}}\n\
         @error(\"client\") structure New {{}}\n\
         @error(\"client\") structure Local {{}}\n\
         @mixin operation BaseOp {{ errors: [Old] }}\n\
         @mixin operation OtherOp {{ errors: [New] }}\n\
         operation Get with [BaseOp] {{ errors: [Local] }}"
    ))
    .unwrap();
    let mut model = assemble(&[("api", &doc)]).unwrap();
    let parents = parent.map_or_else(BTreeMap::new, |name| {
        BTreeMap::from([
            ("example#Child".into(), vec![format!("example#{name}")]),
            ("example#Get".into(), vec![format!("example#{name}Op")]),
        ])
    });
    expand_again(&mut model, &parents, consume).unwrap();
    let ResolvedShape::Operation(get) = &model.shapes["example#Get"] else {
        panic!("expected operation");
    };
    assert_eq!(get.errors, [inherited_error, "example#Local"]);
    let ResolvedShape::Service(child) = &model.shapes["example#Child"] else {
        panic!("expected service");
    };
    assert_eq!(child.version.as_deref(), Some(version));
    assert_eq!(child.operations, [inherited_operation.into()].into());
    if parent.is_some() {
        let IntroducedBindings::Service(local) = &model.introduced_bindings["example#Child"] else {
            panic!("expected introduced service bindings");
        };
        assert_eq!(local, &ResolvedService::default());
        let IntroducedBindings::Operation(local) = &model.introduced_bindings["example#Get"] else {
            panic!("expected introduced operation bindings");
        };
        assert_eq!(local, &["example#Local"]);
    } else {
        assert!(model.introduced_bindings.is_empty());
    }
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    let output = to_idl(&model).unwrap();
    let reload = parse_document(&output["example.smithy"]).unwrap();
    assert_eq!(assemble(&[("reload", &reload)]).unwrap(), model);
}

#[test]
fn failed_reexpansion_preserves_introduced_service_bindings() {
    let doc = parse_document(&format!(
        "{HEADER}@mixin service Base {{ version: \"one\" }}\n\
         @mixin service Other {{ version: \"two\" }}\n\
         service Child with [Base] {{}}\nservice Last {{}}"
    ))
    .unwrap();
    let original = assemble(&[("api", &doc)]).unwrap();
    let mut model = original.clone();
    let invalid = BTreeMap::from([
        ("example#Child".into(), vec!["example#Other".into()]),
        ("example#Last".into(), vec!["example#Missing".into()]),
    ]);
    let expected = Kind::UnknownTarget("example#Missing".into());
    assert_eq!(model.expand_mixins(&invalid), Err(expected.clone()));
    assert_eq!(model, original);
    assert_eq!(
        original.clone().into_expanded_mixins(&invalid),
        Err(expected)
    );
    model.expand_mixins(&original.mixins).unwrap();
    assert_eq!(model, original);
}

fn expand_again(
    model: &mut Model,
    parents: &BTreeMap<String, Vec<String>>,
    consume: bool,
) -> Result<(), Kind> {
    if consume {
        *model = model.clone().into_expanded_mixins(parents)?;
        Ok(())
    } else {
        model.expand_mixins(parents)
    }
}

const IMPLICIT_ENUM_MIXINS: &str = r#"{"smithy":"2.0","shapes":{
    "example#Old":{"type":"enum","traits":{"smithy.api#mixin":{}},
                   "members":{"A":{"target":"smithy.api#Unit"}}},
    "example#New":{"type":"enum","traits":{"smithy.api#mixin":{}},
                   "members":{"A":{"target":"smithy.api#Unit","traits":{"smithy.api#enumValue":"new"}}}},
    "example#Middle":{"type":"enum","mixins":[{"target":"example#Old"}],"traits":{"smithy.api#mixin":{}}},
    "example#Child":{"type":"enum","mixins":[{"target":"example#Middle"}]},
    "example#Override":{"type":"enum","mixins":[{"target":"example#Middle"}]},
    "example#Override$A":{"type":"apply","traits":{"smithy.api#enumValue":"fixed"}}
}}"#;

#[test]
fn json_expansion_keeps_inferred_enum_values_out_of_sparse_applies() {
    let model = from_json_ast(IMPLICIT_ENUM_MIXINS).unwrap();
    let json = to_json_ast(&model).unwrap();
    let idl = &to_idl(&model).unwrap()["example.smithy"];
    for target in ["example#Middle$A", "example#Child$A"] {
        assert!(!json.contains(&format!("\"{target}\"")), "{json}");
        assert!(!idl.contains(&format!("apply {target} ")), "{idl}");
    }
    assert_eq!(from_json_ast(&json).unwrap(), model);
    let implicit = r#""example#Old":{"type":"enum","members":{"A":{"target":"smithy.api#Unit"}"#;
    assert!(json.contains(implicit), "{json}");
    let edited = json.replace(
        implicit,
        r#""example#Old":{"type":"enum","members":{"A":{"target":"smithy.api#Unit","traits":{"smithy.api#enumValue":"edited"}}"#,
    );
    let reloaded = from_json_ast(&edited).unwrap();
    assert_eq!(
        reloaded.traits["example#Child$A"]["smithy.api#enumValue"],
        Value::String("edited".into())
    );
}

#[test_case(false; "mutable")]
#[test_case(true; "consuming")]
fn reexpansion_replaces_inherited_implicit_enum_values(consume: bool) {
    let mut model = from_json_ast(IMPLICIT_ENUM_MIXINS).unwrap();
    let mut parents = model.mixins.clone();
    drop(parents.insert("example#Middle".into(), vec!["example#New".into()]));
    expand_again(&mut model, &parents, consume).unwrap();
    for (target, expected) in [
        ("example#Middle$A", "new"),
        ("example#Child$A", "new"),
        ("example#Override$A", "fixed"),
    ] {
        assert_eq!(
            model.traits[target]["smithy.api#enumValue"],
            Value::String(expected.into()),
            "{target}"
        );
    }
    model.validate_mixins().unwrap();
}

#[test_case(false, "source"; "mutable assembled")]
#[test_case(true, "source"; "consuming assembled")]
#[test_case(false, "json"; "mutable sparse JSON")]
#[test_case(true, "json"; "consuming sparse JSON")]
#[test_case(false, "idl"; "mutable sparse IDL")]
#[test_case(true, "idl"; "consuming sparse IDL")]
fn reexpansion_distinguishes_local_inferred_and_assigned_enum_values(consume: bool, origin: &str) {
    let source = format!(
        "{HEADER}@mixin enum New {{ A = \"new\"\n TAIL }}\n\
         @mixin enum Later {{ A = \"later\"\n TAIL\n LOCAL = \"local\"\n}}\n\
         enum Child {{ @documentation(\"keep\") A\n LOCAL }}\n\
         enum Explicit {{ A = \"A\"\n}}"
    );
    let doc = parse_document(&source).unwrap();
    let before = assemble(&[("before", &doc)]).unwrap();
    let mut model = match origin {
        "json" => from_json_ast(&to_json_ast(&before).unwrap()).unwrap(),
        "idl" => {
            let files = to_idl(&before).unwrap();
            let doc = parse_document(&files["example.smithy"]).unwrap();
            assemble(&[("idl", &doc)]).unwrap()
        }
        _ => before.clone(),
    };
    assert_eq!(model, before);
    let expanded_source = source
        .replace("enum Child {", "enum Child with [New] {")
        .replace("enum Explicit {", "enum Explicit with [New] {");
    let doc = parse_document(&expanded_source).unwrap();
    let expected = assemble(&[("fresh", &doc)]).unwrap();
    expand_again(&mut model, &expected.mixins, consume).unwrap();
    assert_eq!(model, expected);
    assert_eq!(
        model.traits["example#Child$A"]["smithy.api#enumValue"],
        Value::String("new".into())
    );
    assert_eq!(
        model.traits["example#Explicit$A"]["smithy.api#enumValue"],
        Value::String("A".into())
    );
    model.validate_mixins().unwrap();

    let later_source = expanded_source.replace("with [New]", "with [Later]");
    let doc = parse_document(&later_source).unwrap();
    let later = assemble(&[("later", &doc)]).unwrap();
    expand_again(&mut model, &later.mixins, consume).unwrap();
    assert_eq!(model, later);
}

#[test_case(false, "source"; "mutable second replay")]
#[test_case(true, "source"; "consuming second replay")]
#[test_case(false, "json"; "mutable second replay after sparse JSON")]
#[test_case(true, "json"; "consuming second replay after sparse JSON")]
#[test_case(false, "idl"; "mutable second replay after sparse IDL")]
#[test_case(true, "idl"; "consuming second replay after sparse IDL")]
fn reexpansion_restores_overlapping_declarations(consume: bool, origin: &str) {
    let build = |enums: &str, fields: &str| {
        let doc = parse_document(&format!(
            "{HEADER}@mixin enum Old {{ A = \"parent\"\n}}\n@mixin enum New {{ B }}\n\
             enum Child {enums} {{ A }}\nenum Explicit {enums} {{ A = \"A\"\n}}\n\
             @mixin structure Fields {{ @required x: String, z: Boolean }}\n\
             @mixin structure Other {{ b: String }}\n\
             structure Record {fields} {{ z: Boolean, y: Integer, @documentation(\"keep\") x: String }}"
        ))
        .unwrap();
        assemble(&[("source", &doc)]).unwrap()
    };
    let mut model = build("", "");
    let first = build("with [Old]", "with [Fields]");
    expand_again(&mut model, &first.mixins, consume).unwrap();
    assert_eq!(model, first);
    model = match origin {
        "json" => from_json_ast(&to_json_ast(&model).unwrap()).unwrap(),
        "idl" => {
            let files = to_idl(&model).unwrap();
            let doc = parse_document(&files["example.smithy"]).unwrap();
            assemble(&[("idl", &doc)]).unwrap()
        }
        _ => model,
    };
    assert_eq!(model, first);
    let expected = build("with [New]", "with [Other]");
    expand_again(&mut model, &expected.mixins, consume).unwrap();
    assert_eq!(model, expected);
    assert!(model.is_inferred_enum_value("example#Child$A"));
    assert!(!model.is_inferred_enum_value("example#Explicit$A"));
    model.validate_mixins().unwrap();
}

#[test_case(false, ""; "mutable resource identifier")]
#[test_case(true, ""; "consuming resource identifier")]
#[test_case(false, "@required"; "mutable resource override")]
#[test_case(true, "@required"; "consuming resource override")]
fn reexpansion_preserves_resource_elisions(consume: bool, annotation: &str) {
    let build = |parent: &str| {
        let doc = parse_document(&format!(
            "{HEADER}string Key\nresource R {{ identifiers: {{ id: String, key: Key }} }}\n\
             @mixin structure Old {{ @documentation(\"old\") id: String, key: Key, extra: Boolean }}\n\
             @mixin structure Empty {{}}\n\
             @mixin structure Other {{ key: Key, id: String }}\n\
             structure Child for R with [{parent}] {{ before: String, $key, {annotation} $id, after: Boolean }}"
        ))
        .unwrap();
        assemble(&[("source", &doc)]).unwrap()
    };
    let mut model = build("Old");
    let empty = build("Empty");
    expand_again(&mut model, &empty.mixins, consume).unwrap();
    assert_eq!(model, empty);
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), empty);

    let other = build("Other");
    expand_again(&mut model, &other.mixins, consume).unwrap();
    assert_eq!(model, other);
    assert_eq!(to_json_ast(&model).unwrap(), to_json_ast(&other).unwrap());
    assert_eq!(to_idl(&model).unwrap(), to_idl(&other).unwrap());
    expand_again(&mut model, &empty.mixins, consume).unwrap();
    assert_eq!(model, empty);
}

#[test_case(false, ""; "mutable mixin only")]
#[test_case(true, ""; "consuming mixin only")]
#[test_case(false, "@required"; "mutable orphaned override")]
#[test_case(true, "@required"; "consuming orphaned override")]
fn resource_binding_does_not_supply_unrelated_elisions(consume: bool, annotation: &str) {
    let doc = parse_document(&format!(
        "{HEADER}resource R {{ identifiers: {{ id: String }} }}\n\
         @mixin structure Old {{ id: String, extra: Boolean }}\n@mixin structure Empty {{}}\n\
         structure Child for R with [Old] {{ $id, {annotation} $extra }}"
    ))
    .unwrap();
    let mut model = assemble(&[("source", &doc)]).unwrap();
    let parents = BTreeMap::from([("example#Child".into(), vec!["example#Empty".into()])]);
    let result = expand_again(&mut model, &parents, consume);
    if annotation.is_empty() {
        result.unwrap();
        let [member] = model.shapes["example#Child"].members() else {
            panic!("expected only the resource identifier");
        };
        assert_eq!(member.name, "id");
    } else {
        assert_eq!(
            result,
            Err(Kind::MixinConflict("example#Child$extra".into()))
        );
    }
}

#[test_case(false; "mutable")]
#[test_case(true; "consuming")]
fn reexpansion_checks_the_original_local_target(consume: bool) {
    let build = |local: &str| {
        let doc = parse_document(&format!(
            "{HEADER}@mixin structure Base {{ x: String }}\n\
             @mixin structure Other {{ x: Integer }}\n\
             structure Child with [Base] {{ {local} }}"
        ))
        .unwrap();
        assemble(&[("source", &doc)]).unwrap()
    };
    let mut model = build("x: String");
    let mut sparse = build("");
    assert_eq!(model, sparse);
    let parents = BTreeMap::from([("example#Child".into(), vec!["example#Other".into()])]);
    expand_again(&mut sparse, &parents, consume).unwrap();
    assert_eq!(
        expand_again(&mut model, &parents, consume),
        Err(Kind::MixinConflict("example#Child$x".into()))
    );
    expand_again(&mut model, &BTreeMap::new(), consume).unwrap();
    assert!(model.overlapping_declarations.is_empty());
    assert_eq!(
        model.shapes["example#Child"].members()[0].target,
        "smithy.api#String"
    );
}

#[test_case(false; "conflicting local target")]
#[test_case(true; "duplicate local declaration")]
fn rejects_invalid_overlapping_declarations(duplicate: bool) {
    let doc = parse_document(&format!(
        "{HEADER}@mixin structure Base {{ x: String }}\nstructure Child with [Base] {{ x: String }}"
    ))
    .unwrap();
    let mut model = assemble(&[("source", &doc)]).unwrap();
    let local = model
        .overlapping_declarations
        .get_mut("example#Child")
        .unwrap();
    if duplicate {
        local.push(local[0].clone());
    } else {
        local[0].target = "smithy.api#Integer".into();
    }
    assert_eq!(
        model.validate_mixins(),
        Err(Kind::MixinConflict("example#Child$x".into()))
    );
    assert!(to_idl(&model).is_err());
    assert!(to_json_ast(&model).is_err());
}

#[test_case(false, "assembled"; "mutable assembled")]
#[test_case(true, "assembled"; "consuming assembled")]
#[test_case(false, "json"; "mutable JSON reload")]
#[test_case(true, "json"; "consuming JSON reload")]
#[test_case(false, "idl"; "mutable IDL reload")]
#[test_case(true, "idl"; "consuming IDL reload")]
fn reexpansion_preserves_provenance(consume: bool, origin: &str) {
    let doc = parse_document(&format!(
        "{HEADER}@mixin @documentation(\"base\") structure Base {{ @required x: String, y: String }}\n\
         structure Child with [Base] {{ local: String }}\napply Child$x @required"
    ))
    .unwrap();
    let original = assemble(&[("original", &doc)]).unwrap();
    let mut model = match origin {
        "json" => from_json_ast(&to_json_ast(&original).unwrap()).unwrap(),
        "idl" => {
            let files = to_idl(&original).unwrap();
            let text = &files["example.smithy"];
            let doc = parse_document(text).unwrap();
            assemble(&[("roundtrip", &doc)]).unwrap()
        }
        _ => original.clone(),
    };
    expand_again(&mut model, &original.mixins, consume).unwrap();
    assert_eq!(model, original);
    assert!(model.is_inherited_member("example#Child", "x"));
    assert!(model.is_inherited_member("example#Child", "y"));
    assert_eq!(model.introduced_traits("example#Child$x").count(), 1);
    model.validate_mixins().unwrap();
}

#[test_case(false; "mutable")]
#[test_case(true; "consuming")]
fn reexpansion_replaces_members_and_applications(consume: bool) {
    let source = format!(
        "{HEADER}@mixin @documentation(\"old\") structure Old {{
             plain: String, @documentation(\"gone\") removed: String,
             @documentation(\"old\") changed: String, @required explicit: String
         }}\n\
         @mixin @documentation(\"new\") structure New {{
             added: String, @documentation(\"new\") changed: Integer, explicit: String
         }}\n\
         @mixin @documentation(\"fixed\") string Root\n\
         @mixin @documentation(\"different\") string Next\n\
         @documentation(\"fixed\") string Scalar with [Root]\n\
         structure Child with [Old] {{ local: Boolean }}\napply Child$explicit @required"
    );
    let doc = parse_document(&source).unwrap();
    let mut model = assemble(&[("old", &doc)]).unwrap();
    let expected_source = source
        .replace("with [Old]", "with [New]")
        .replace("with [Root]", "with [Next]");
    let expected_doc = parse_document(&expected_source).unwrap();
    let expected = assemble(&[("new", &expected_doc)]).unwrap();
    expand_again(&mut model, &expected.mixins, consume).unwrap();
    assert_eq!(model, expected);
}

#[test_case(false, false; "mutable absent")]
#[test_case(true, false; "consuming absent")]
#[test_case(false, true; "mutable empty list")]
#[test_case(true, true; "consuming empty list")]
fn reexpansion_flattens_only_removed_consumers(consume: bool, explicit_empty: bool) {
    let doc = parse_document(&format!(
        "{HEADER}@mixin @documentation(\"old\") structure Old {{ @required x: String }}\n\
         @mixin @documentation(\"new\") structure New {{ y: String }}\n\
         @mixin structure Middle with [Old] {{}}\nstructure Child with [Middle] {{}}\n\
         structure Retained with [Middle] {{}}"
    ))
    .unwrap();
    let mut model = assemble(&[("original", &doc)]).unwrap();
    let raw = BTreeMap::from([
        ("example#Middle".into(), vec!["example#New".into()]),
        ("example#Retained".into(), vec!["example#Middle".into()]),
    ]);
    let mut parents = raw.clone();
    if explicit_empty {
        drop(parents.insert("example#Child".into(), vec![]));
    }
    expand_again(&mut model, &parents, consume).unwrap();
    assert_eq!(model.mixins, raw);
    assert_eq!(model.shapes["example#Child"].members()[0].name, "x");
    assert!(!model.is_inherited_member("example#Child", "x"));
    for target in ["example#Child", "example#Child$x"] {
        assert_eq!(model.introduced_traits(target).count(), 1);
    }
    assert_eq!(model.shapes["example#Retained"].members()[0].name, "y");
    assert!(model.is_inherited_member("example#Retained", "y"));
    assert_eq!(
        model.traits["example#Retained"]["smithy.api#documentation"],
        Value::String("new".into())
    );

    let parents = if explicit_empty {
        raw.into_keys().map(|id| (id, vec![])).collect()
    } else {
        BTreeMap::new()
    };
    let effective = model.clone();
    expand_again(&mut model, &parents, consume).unwrap();
    assert!(model.mixins.is_empty());
    assert!(model.inherited.is_empty());
    assert_eq!(model.shapes, effective.shapes);
    assert_eq!(model.traits, effective.traits);
}

#[test_case(false, false; "mutable orphan")]
#[test_case(true, false; "consuming orphan")]
#[test_case(false, true; "mutable malformed provenance")]
#[test_case(true, true; "consuming malformed provenance")]
fn reexpansion_rejects_invalid_replay(consume: bool, malformed: bool) {
    let doc = parse_document(&format!(
        "{HEADER}@mixin structure Base {{ @required x: String }}\n@mixin structure Empty {{}}\n\
         structure Child with [Base] {{}}\napply Child$x @required"
    ))
    .unwrap();
    let mut model = assemble(&[("original", &doc)]).unwrap();
    let mut parents = BTreeMap::new();
    if malformed {
        assert!(
            model
                .inherited
                .get_mut("example#Child$x")
                .unwrap()
                .insert("smithy.api#documentation".into())
        );
    } else {
        drop(parents.insert("example#Child".into(), vec!["example#Empty".into()]));
    }
    let original = model.clone();
    assert_eq!(
        expand_again(&mut model, &parents, consume),
        Err(Kind::MixinConflict("example#Child$x".into()))
    );
    assert_eq!(model, original);
}
