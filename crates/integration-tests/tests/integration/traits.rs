use std::{collections::BTreeMap, ops::Range};

use rusty_smithy_ast::{NodeKind, ShapeKind, StatementKind};
use rusty_smithy_interpreter::{
    DiagnosticKind, MetadataValue as Value, Severity, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

const SOURCE: &str = include_str!("../../fixtures/traits/annotations.smithy");
const HEADER: &str = "$version: \"2.0\"\nnamespace example.traits\n";
const NO_DOCUMENTATION: [Range<usize>; 0] = [];

#[test]
fn groups_declared_conflicts_by_target_and_preserves_direction() {
    let source = include_str!("../../fixtures/traits/conflicts.smithy");
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("conflicts", &doc)]);
    assert!(report.model.is_none());
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .map(|finding| {
            let DiagnosticKind::ConflictingTraits { target, pairs } = &finding.kind else {
                panic!("{finding:?}")
            };
            assert_eq!(finding.severity(), Severity::Error);
            (
                target.as_str(),
                pairs
                    .iter()
                    .map(|(left, right)| (left.as_str(), right.as_str()))
                    .collect::<Vec<_>>(),
            )
        })
        .collect();
    assert_eq!(
        findings,
        [
            (
                "example.traits#Get",
                vec![
                    ("smithy.api#idempotent", "smithy.api#readonly"),
                    ("smithy.api#readonly", "smithy.api#idempotent")
                ]
            ),
            (
                "example.traits#Record$name",
                vec![("smithy.api#recommended", "smithy.api#required")]
            ),
            (
                "example.traits#Value",
                vec![
                    ("example.traits#first", "example.traits#second"),
                    ("example.traits#first", "example.traits#third")
                ]
            ),
        ]
    );
}

#[test_case(r#"@resourceIdentifier("id") @property(name: "title")"#, ""; "declared together")]
#[test_case(r#"@resourceIdentifier("id")"#, r#"apply In$key @property(name: "title")"#; "applied property")]
#[test_case(r#"@property(name: "title")"#, r#"apply In$key @resourceIdentifier("id")"#; "applied identifier")]
fn bound_identifiers_retain_property_conflicts(markers: &str, apply: &str) {
    let source = format!(
        "{HEADER}resource R {{identifiers: {{id: String}} properties: {{title: String}} read: Get}}
@readonly operation Get {{input: In output: Out}}
structure In {{@required {markers} key: String}}
structure Out {{title: String}}
{apply}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("resource", &doc)]);
    assert!(report.model.is_none());
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        finding.kind,
        DiagnosticKind::ConflictingTraits {
            target: "example.traits#In$key".into(),
            pairs: vec![(
                "smithy.api#property".into(),
                "smithy.api#resourceIdentifier".into()
            )],
        }
    );
}

#[test_case("@required", "@recommended"; "original required")]
#[test_case("@recommended", "@required"; "original recommended")]
fn conflicts_retain_cross_file_origins(original: &str, applied: &str) {
    let a = format!("{HEADER}structure S {{ {original} x: String }}");
    let b = format!("{HEADER}apply S$x {applied}");
    let declaration = parse_document(&a).unwrap();
    let application = parse_document(&b).unwrap();
    let report = assemble_with_diagnostics(&[("a", &declaration), ("b", &application)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    let related = finding.related.as_ref().unwrap();
    assert_eq!(finding.primary.source, "b");
    assert_eq!(&b[finding.primary.span.clone()], applied);
    assert_eq!(related.source, "a");
    assert_eq!(&a[related.span.clone()], original);
}

#[test_case("enum E { @custom A }", "", "@custom", "A"; "inferred member name")]
#[test_case("@mixin enum Base { A }", "enum E with [Base] {}\napply E$A @custom", "@custom", "A"; "inferred mixin member name")]
#[test_case("@mixin enum Explicit { A = \"x\"\n}\n@mixin enum Inferred { A }", "enum E with [Explicit, Inferred] { B = \"x\"\n}\napply E$A @custom", "@custom", "A"; "later inferred value overrides explicit value")]
#[test_case("@mixin enum Base { A }\n@mixin enum String { A = \"shadow\"\n}\n@mixin enum Later with [String] { B }", "enum E with [Base, Later] {}\napply E$A @custom", "@custom", "\"shadow\""; "local enum mixin shadows prelude String")]
#[test_case("enum E { @custom A = \"x\"\n}", "", "\"x\"", "@custom"; "explicit assignment")]
#[test_case("enum E { @enumValue(\"x\") @custom A }", "", "@custom", "@enumValue(\"x\")"; "explicit annotation")]
#[test_case("enum E { @custom A }", "apply E$A @enumValue(\"x\")", "@enumValue(\"x\")", "@custom"; "external application")]
fn enum_value_conflict_origins(definition: &str, extra: &str, primary: &str, related: &str) {
    let base =
        format!("{HEADER}@trait(conflicts: [enumValue]) structure custom {{}}\n{definition}");
    let child = format!("{HEADER}{extra}");
    let base_doc = parse_document(&base).unwrap();
    let child_doc = parse_document(&child).unwrap();
    let report = assemble_with_diagnostics(&[("base", &base_doc), ("child", &child_doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(matches!(
        &finding.kind,
        DiagnosticKind::ConflictingTraits { target, .. } if target == "example.traits#E$A"
    ));
    let (file, source) = if extra.is_empty() {
        ("base", &base)
    } else {
        ("child", &child)
    };
    assert_eq!(finding.primary.source, file);
    assert_eq!(&source[finding.primary.span.clone()], primary);
    let other = finding.related.as_ref().unwrap();
    assert_eq!(other.source, "base");
    assert_eq!(&base[other.span.clone()], related);
}

#[test_case("enum E with [Bad] { @custom A }", DiagnosticKind::MixinKind, "Bad", "A }"; "local member")]
#[test_case("@mixin enum Base { A }\nenum E with [Base Bad] {}\napply E$A @custom", DiagnosticKind::MixinKind, "Bad", "A }"; "valid sibling supplies member")]
#[test_case("@mixin enum Base { A }\nenum E with [Missing, Base] {}\napply E$A @custom", DiagnosticKind::UnknownTarget, "Missing", "A }"; "settled inferred value after missing parent")]
#[test_case("@mixin enum Base { A = \"x\"\n}\nenum E with [Missing, Base] {}\napply E$A @custom", DiagnosticKind::UnknownTarget, "Missing", "\"x\""; "settled explicit value after missing parent")]
#[test_case("@mixin enum Explicit { A = \"x\"\n}\n@mixin enum Inferred { A }\nenum E with [Explicit, Missing, Inferred] {}\napply E$A @custom", DiagnosticKind::UnknownTarget, "Missing", "A }"; "settled inferred override after missing parent")]
fn rejected_mixin_preserves_enum_conflict(
    body: &str,
    expected: fn(String) -> DiagnosticKind,
    rejected: &str,
    winner: &str,
) {
    let source = format!(
        "{HEADER}@trait(conflicts: [enumValue]) structure custom {{}}\n@mixin structure Bad {{}}\n{body}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("enum", &doc)]);
    let [bad, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(bad.kind, expected(format!("example.traits#{rejected}")));
    assert_eq!(
        conflict.kind,
        DiagnosticKind::ConflictingTraits {
            target: "example.traits#E$A".into(),
            pairs: vec![(
                "example.traits#custom".into(),
                "smithy.api#enumValue".into()
            )],
        }
    );
    assert_eq!(&source[conflict.primary.span.clone()], "@custom");
    let start = source.find(winner).unwrap();
    let length = winner.strip_suffix(" }").unwrap_or(winner).len();
    assert_eq!(
        conflict.related.as_ref().unwrap().span,
        start..start + length
    );
}

#[test_case("enum E { @custom A = Missing\n}", DiagnosticKind::UnknownTraitValueTarget, "example.traits#Missing"; "unresolved assignment")]
#[test_case("enum E with [Missing] { @custom A }", DiagnosticKind::UnknownTarget, "example.traits#Missing"; "unresolved parent")]
#[test_case("@mixin enum Base { A }\nenum E with [Base, Missing] {}\napply E$A @custom", DiagnosticKind::UnknownTarget, "example.traits#Missing"; "unresolved later parent")]
#[test_case("@mixin enum Base with [Missing] { A }\nenum E with [Base] {}\napply E$A @custom", DiagnosticKind::UnknownTarget, "example.traits#Missing"; "unresolved ancestor")]
#[test_case("@mixin enum Base { A }\n@mixin enum Other with [Missing] { B }\n@mixin enum Later with [Other] { C }\nenum E with [Base, Later] {}\napply E$A @custom", DiagnosticKind::UnknownTarget, "example.traits#Missing"; "unresolved ancestor might supply absent member")]
#[test_case("@mixin enum Base { A }\n@mixin enum Later with [smithy.api#Absent] { B }\nenum E with [Base, Later] {}\napply E$A @custom", DiagnosticKind::UnknownTarget, "smithy.api#Absent"; "unknown ID in prelude namespace might supply absent member")]
fn uncertain_enum_value_suppresses_inferred_conflict(
    body: &str,
    expected: fn(String) -> DiagnosticKind,
    missing: &str,
) {
    let source = format!("{HEADER}@trait(conflicts: [enumValue]) structure custom {{}}\n{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("enum", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(error.kind, expected(missing.into()));
}

#[test_case("", "@mixin enum Other with [Bad] { B }", &[DiagnosticKind::MixinKind("example.traits#Bad".into())]; "wrong kind ancestor cannot supply member")]
#[test_case("", "@mixin enum Middle with [Bad] { B }\n@mixin enum Other with [Middle] { C }", &[DiagnosticKind::MixinKind("example.traits#Bad".into())]; "wrong kind ancestor stays rejected transitively")]
#[test_case("", "@mixin enum Other with [String] { B }", &[DiagnosticKind::UnknownTarget("smithy.api#String".into())]; "known prelude ancestor cannot supply member")]
#[test_case("@private @mixin enum Hidden with [Missing] { C }", "@mixin enum Other with [shared#Hidden] { B }", &[
    DiagnosticKind::UnknownTarget("shared#Missing".into()),
    DiagnosticKind::PrivateMixin("shared#Hidden".into()),
]; "private ancestor cannot pass on uncertainty")]
#[test_case("@private @mixin(localTraits: [Missing]) enum Hidden { C }", "@mixin enum Other with [shared#Hidden] { B }", &[
    DiagnosticKind::UnknownTraitValueTarget("shared#Missing".into()),
    DiagnosticKind::PrivateMixin("shared#Hidden".into()),
]; "private ancestor with unresolved marker cannot supply member")]
fn rejected_ancestors_preserve_enum_conflict(
    shared: &str,
    body: &str,
    expected: &[DiagnosticKind],
) {
    let shared = parse_document(&format!("$version: \"2.0\"\nnamespace shared\n{shared}")).unwrap();
    let source = format!(
        "{HEADER}@trait(conflicts: [enumValue]) structure custom {{}}\n\
         @mixin structure Bad {{}}\n@mixin enum Base {{ A }}\n\
         {body}\nenum E with [Base, Other] {{}}\napply E$A @custom"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("shared", &shared), ("enum", &doc)]);
    let [rejected @ .., conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(
        rejected.iter().map(|finding| &finding.kind).eq(expected),
        "{report:?}"
    );
    assert!(matches!(
        &conflict.kind,
        DiagnosticKind::ConflictingTraits { target, .. } if target == "example.traits#E$A"
    ));
    assert_eq!(&source[conflict.primary.span.clone()], "@custom");
    let start = source.find("A }").unwrap();
    assert_eq!(conflict.related.as_ref().unwrap().span, start..start + 1);
}

#[test_case(r#""valid""#, false; "retained list with partial application")]
#[test_case("false", true; "invalid retained element is checked once")]
fn partial_list_preserves_retained_conflict_origin(item: &str, invalid: bool) {
    let retained = format!("@values([{item}])");
    let source = format!(
        "{HEADER}@trait(conflicts: [values]) structure custom {{}}\n\
         @trait list values {{ member: String }}\n\
         @custom {retained} string S\n\
         apply S @values([Missing])"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("list", &doc)]);
    let [missing, values @ .., conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        missing.kind,
        DiagnosticKind::UnknownTraitValueTarget("example.traits#Missing".into())
    );
    assert_eq!(values.len(), usize::from(invalid), "{report:?}");
    if let [value] = values {
        assert!(matches!(
            &value.kind,
            DiagnosticKind::InvalidTraitValue { target, trait_id, reason }
                if target == "example.traits#S"
                    && trait_id == "example.traits#values"
                    && reason.contains("expected string")
        ));
        assert_eq!(&source[value.primary.span.clone()], retained);
    }
    assert_eq!(
        conflict.kind,
        DiagnosticKind::ConflictingTraits {
            target: "example.traits#S".into(),
            pairs: vec![(
                "example.traits#custom".into(),
                "example.traits#values".into()
            )],
        }
    );
    assert_eq!(&source[conflict.primary.span.clone()], retained);
    assert_eq!(
        &source[conflict.related.as_ref().unwrap().span.clone()],
        "@custom"
    );
}

#[test]
fn detects_incompatibility_after_inheritance() {
    let source = format!(
        "{HEADER}@mixin @readonly operation Base {{}}\n@idempotent operation Update with [Base] {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed", &doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(matches!(
        &finding.kind,
        DiagnosticKind::ConflictingTraits { target, .. } if target == "example.traits#Update"
    ));
    assert_eq!(&source[finding.primary.span.clone()], "@idempotent");
    assert_eq!(
        &source[finding.related.as_ref().unwrap().span.clone()],
        "@readonly"
    );
}

#[test_case("Earlier Later", "", "@required()"; "later parent wins")]
#[test_case("Later Earlier", "", "@required"; "reversed parents")]
#[test_case("Earlier Later", "apply Child$x @required( )", "@required( )"; "local apply wins")]
fn member_conflicts_use_winning_origins(parents: &str, local: &str, required: &str) {
    let base = format!(
        "{HEADER}@mixin structure Earlier {{ @required x: String }}\n\
         @mixin structure Later {{ @required() x: String }}\n\
         @mixin structure Other {{ @recommended x: String }}"
    );
    let child = format!("{HEADER}structure Child with [{parents} Other] {{}}\n{local}");
    let base_doc = parse_document(&base).unwrap();
    let child_doc = parse_document(&child).unwrap();
    let report = assemble_with_diagnostics(&[("base", &base_doc), ("child", &child_doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(matches!(
        &finding.kind,
        DiagnosticKind::ConflictingTraits { target, .. } if target == "example.traits#Child$x"
    ));
    let related = finding.related.as_ref().unwrap();
    if local.is_empty() {
        assert_eq!(finding.primary.source, "base");
        assert_eq!(&base[finding.primary.span.clone()], "@recommended");
        assert_eq!(&base[related.span.clone()], required);
    } else {
        assert_eq!(finding.primary.source, "child");
        assert_eq!(&child[finding.primary.span.clone()], required);
        assert_eq!(&base[related.span.clone()], "@recommended");
    }
    assert_eq!(related.source, "base");
}

#[test]
fn shape_conflict_skips_local_only_traits_in_a_transitive_mixin() {
    let source = format!(
        "{HEADER}@mixin @readonly operation Earlier {{}}\n\
         @mixin(localTraits: [readonly]) @readonly operation Later {{}}\n\
         @mixin operation Middle with [Earlier Later] {{}}\n\
         @idempotent operation Child with [Middle] {{}}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed", &doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(matches!(
        &finding.kind,
        DiagnosticKind::ConflictingTraits { target, .. } if target == "example.traits#Child"
    ));
    assert_eq!(
        finding.related.as_ref().unwrap().span.start,
        source.find("@readonly").unwrap()
    );
}

#[test_case("errors: [Both]"; "error relationship")]
#[test_case("input: Both"; "named input relationship")]
fn named_operation_errors_preserve_marker_conflicts(relationship: &str) {
    let source =
        format!("{HEADER}@input @output structure Both {{}}\noperation Op {{ {relationship} }}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let [relationship, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(matches!(
        &relationship.kind,
        DiagnosticKind::InvalidOperationTarget { target, .. } if target == "example.traits#Both"
    ));
    assert_eq!(
        conflict.kind,
        DiagnosticKind::ConflictingTraits {
            target: "example.traits#Both".into(),
            pairs: vec![
                ("smithy.api#input".into(), "smithy.api#output".into()),
                ("smithy.api#output".into(), "smithy.api#input".into()),
            ],
        }
    );
}

#[test_case("input"; "synthesized input")]
#[test_case("output"; "synthesized output")]
fn invalid_inline_io_suppresses_only_its_synthesized_marker_pairs(role: &str) {
    let opposite = if role == "input" { "output" } else { "input" };
    let source =
        format!("{HEADER}operation Op {{ {role} := @{opposite} @error(\"client\") {{}} }}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let [relationship, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    let DiagnosticKind::InvalidOperationTarget { property, target } = &relationship.kind else {
        panic!("{relationship:?}");
    };
    assert_eq!(*property, role);
    assert_eq!(
        conflict.kind,
        DiagnosticKind::ConflictingTraits {
            target: target.clone(),
            pairs: vec![(format!("smithy.api#{opposite}"), "smithy.api#error".into())],
        }
    );
    assert_eq!(&source[conflict.primary.span.clone()], "@error(\"client\")");
    assert_eq!(
        &source[conflict.related.as_ref().unwrap().span.clone()],
        format!("@{opposite}")
    );
}

#[test_case("input", "Input", "output", true, false; "input annotation")]
#[test_case("output", "Output", "input", true, false; "output annotation")]
#[test_case("input", "Input", "output", false, false; "input apply after operation")]
#[test_case("output", "Output", "input", false, true; "output apply before operation")]
fn explicit_inline_io_preserves_marker_conflicts(
    role: &str,
    suffix: &str,
    opposite: &str,
    local: bool,
    apply_first: bool,
) {
    let marker = format!("@{role}");
    let explicit = if local { marker.as_str() } else { "" };
    let source = format!("{HEADER}operation Op {{ {role} := @{opposite} {explicit} {{}} }}");
    let application = format!("{HEADER}apply Op{suffix} {marker}");
    let doc = parse_document(&source).unwrap();
    let applied = parse_document(&application).unwrap();
    let mut files = vec![("api", &doc)];
    if !local {
        files.insert(usize::from(!apply_first), ("apply", &applied));
    }
    let report = assemble_with_diagnostics(&files);
    let [relationship, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    let target = format!("example.traits#Op{suffix}");
    assert_eq!(
        relationship.kind,
        DiagnosticKind::InvalidOperationTarget {
            property: if role == "input" { "input" } else { "output" },
            target: target.clone(),
        }
    );
    assert_eq!(
        conflict.kind,
        DiagnosticKind::ConflictingTraits {
            target,
            pairs: vec![
                ("smithy.api#input".into(), "smithy.api#output".into()),
                ("smithy.api#output".into(), "smithy.api#input".into()),
            ],
        }
    );
    let related = conflict.related.as_ref().unwrap();
    let (explicit, other) = if apply_first {
        (related, &conflict.primary)
    } else {
        (&conflict.primary, related)
    };
    assert_eq!(other.source, "api");
    assert_eq!(&source[other.span.clone()], format!("@{opposite}"));
    assert_eq!(explicit.source, if local { "api" } else { "apply" });
    let annotated = if local { &source } else { &application };
    assert_eq!(&annotated[explicit.span.clone()], marker);
}

#[test_case("input", "Input", "output", "@mixin", "structure", true; "inherited input")]
#[test_case("output", "Output", "input", "@mixin", "structure", true; "inherited output")]
#[test_case("input", "Input", "output", "@mixin(localTraits: [input])", "structure", false; "local only marker")]
#[test_case("input", "Input", "output", "@mixin", "operation", false; "rejected parent")]
fn inherited_inline_io_preserves_marker_conflicts(
    role: &str,
    suffix: &str,
    opposite: &str,
    mixin: &str,
    kind: &str,
    inherited: bool,
) {
    let source = format!(
        "{HEADER}{mixin} @{role} {kind} Marker {{}}\n\
         operation Op {{ {role} := @{opposite} with [Marker] {{}} }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let target = format!("example.traits#Op{suffix}");
    let [relationship, remaining @ ..] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(
        &relationship.kind,
        DiagnosticKind::InvalidOperationTarget { property, target: id }
            if *property == role && id == &target
    ));
    if inherited {
        let [conflict] = remaining else {
            panic!("{report:?}")
        };
        assert_eq!(
            conflict.kind,
            DiagnosticKind::ConflictingTraits {
                target,
                pairs: vec![
                    ("smithy.api#input".into(), "smithy.api#output".into()),
                    ("smithy.api#output".into(), "smithy.api#input".into()),
                ],
            }
        );
        assert_eq!(
            &source[conflict.primary.span.clone()],
            format!("@{opposite}")
        );
        let related = conflict.related.as_ref().unwrap();
        assert_eq!(&source[related.span.clone()], format!("@{role}"));
    } else if kind == "operation" {
        let [rejected, selector] = remaining else {
            panic!("{report:?}")
        };
        assert_eq!(
            rejected.kind,
            DiagnosticKind::MixinKind("example.traits#Marker".into())
        );
        assert!(
            matches!(&selector.kind, DiagnosticKind::InvalidTraitTarget {target, trait_id, ..}
            if target == "example.traits#Marker" && trait_id == "smithy.api#input")
        );
    } else {
        assert!(remaining.is_empty(), "{report:?}");
    }
}

#[test]
fn inherited_inline_marker_with_unknown_field_preserves_conflict_origins() {
    let source = format!(
        "{HEADER}@mixin @input(extra: true) structure Marker {{}}\n\
         operation Op {{ input := @output with [Marker] {{}} }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let [relationship, warning, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    let target = "example.traits#OpInput".to_owned();
    assert_eq!(
        relationship.kind,
        DiagnosticKind::InvalidOperationTarget {
            property: "input",
            target: target.clone(),
        }
    );
    assert_eq!(
        warning.kind,
        DiagnosticKind::UnknownTraitField(
            "example.traits#Marker".into(),
            "smithy.api#input".into(),
            "$.extra".into(),
        )
    );
    assert_eq!(warning.severity(), Severity::Warning);
    assert_eq!(
        conflict.kind,
        DiagnosticKind::ConflictingTraits {
            target,
            pairs: vec![
                ("smithy.api#input".into(), "smithy.api#output".into()),
                ("smithy.api#output".into(), "smithy.api#input".into()),
            ],
        }
    );
    assert_eq!(&source[conflict.primary.span.clone()], "@output");
    let related = conflict.related.as_ref().unwrap();
    assert_eq!(&source[related.span.clone()], "@input(extra: true)");
}

#[test_case("input", "Input", "output"; "invalid inherited input")]
#[test_case("output", "Output", "input"; "invalid inherited output")]
fn invalid_inherited_inline_marker_keeps_synthetic_origin(
    role: &str,
    suffix: &str,
    opposite: &str,
) {
    let source = format!(
        "{HEADER}@trait(conflicts: [{role}]) structure custom {{}}\n\
         @mixin @{role}(\"bad\") structure Marker {{}}\n\
         operation Op {{ {role} := @{opposite} @custom with [Marker] {{}} }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let [relationship, invalid, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    let target = format!("example.traits#Op{suffix}");
    assert!(matches!(
        &relationship.kind,
        DiagnosticKind::InvalidOperationTarget { property, target: id }
            if *property == role && id == &target
    ));
    assert!(matches!(
        &invalid.kind,
        DiagnosticKind::InvalidTraitValue { target, trait_id, .. }
            if target == "example.traits#Marker" && trait_id == &format!("smithy.api#{role}")
    ));
    assert_eq!(
        conflict.kind,
        DiagnosticKind::ConflictingTraits {
            target,
            pairs: vec![("example.traits#custom".into(), format!("smithy.api#{role}"))],
        }
    );
    assert_eq!(&source[conflict.primary.span.clone()], "@custom");
    let related = conflict.related.as_ref().unwrap();
    assert_eq!(&source[related.span.clone()], role);
    assert_eq!(
        related.span.start,
        source.find(&format!("{role} :=")).unwrap()
    );
}

#[test]
fn inherited_synthetic_inline_marker_keeps_local_synthetic_origin() {
    let source = format!(
        "{HEADER}@trait(conflicts: [input]) structure custom {{}}\n\
         operation Base {{ input := @mixin {{}} }}\n\
         operation Op {{ input := @output @custom with [BaseInput] {{}} }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let [base, child, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    for (finding, shape) in [(base, "BaseInput"), (child, "OpInput")] {
        assert_eq!(
            finding.kind,
            DiagnosticKind::InvalidOperationTarget {
                property: "input",
                target: format!("example.traits#{shape}"),
            }
        );
    }
    assert_eq!(
        conflict.kind,
        DiagnosticKind::ConflictingTraits {
            target: "example.traits#OpInput".into(),
            pairs: vec![("example.traits#custom".into(), "smithy.api#input".into())],
        }
    );
    assert_eq!(&source[conflict.primary.span.clone()], "@custom");
    assert_eq!(conflict.related.as_ref().unwrap().span, child.primary.span);
}

#[test_case("union", "other: String", false; "rejected inherited member")]
#[test_case("structure", "", true; "resolved inherited member")]
#[test_case("union", "x: String", true; "local member despite rejected edge")]
fn conflicts_require_resolved_members(kind: &str, members: &str, exists: bool) {
    let source = format!(
        "{HEADER}@mixin structure Base {{ x: String }}\n\
         {kind} Child with [Base] {{ {members} }}\n\
         apply Child$x {{ @required @recommended }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed", &doc)]);
    let mut findings = report.diagnostics.iter();
    if !exists {
        assert_eq!(
            findings.next().unwrap().kind,
            DiagnosticKind::UnknownApplyTarget("example.traits#Child$x".into())
        );
    }
    if kind == "union" {
        assert_eq!(
            findings.next().unwrap().kind,
            DiagnosticKind::MixinKind("example.traits#Base".into())
        );
    }
    if exists {
        assert_eq!(
            findings.next().unwrap().kind,
            DiagnosticKind::ConflictingTraits {
                target: "example.traits#Child$x".into(),
                pairs: vec![(
                    "smithy.api#recommended".into(),
                    "smithy.api#required".into()
                )],
            }
        );
        if kind == "union" {
            let mut check_marker = |marker: &str| {
                let finding = findings.next().unwrap();
                assert_eq!(
                    finding.kind,
                    DiagnosticKind::InvalidTraitTarget {
                        target: "example.traits#Child$x".into(),
                        trait_id: format!("smithy.api#{marker}"),
                        selector: "structure > member".into(),
                    }
                );
                assert_eq!(&source[finding.primary.span.clone()], format!("@{marker}"));
            };
            check_marker("recommended");
            check_marker("required");
        }
    }
    assert_eq!(findings.next(), None);
}

#[test_case("@mixin operation Bad {}", "Bad Good"; "wrong kind before valid parent")]
#[test_case("structure Bad { @required() x: String }", "Good Bad"; "unmarked parent after valid parent")]
#[test_case("", "Bad Good"; "missing parent before valid parent")]
fn rejected_mixin_edges_preserve_member_inheritance(bad: &str, parents: &str) {
    let source = format!(
        "{HEADER}{bad}\n\
         @mixin structure Good {{ @required x: String }}\n\
         structure Child with [{parents}] {{ @recommended x: String }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed", &doc)]);
    let [edge, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    let bad_id = "example.traits#Bad".into();
    let expected = if bad.is_empty() {
        DiagnosticKind::UnknownTarget(bad_id)
    } else if bad.starts_with("@mixin") {
        DiagnosticKind::MixinKind(bad_id)
    } else {
        DiagnosticKind::NotAMixin(bad_id)
    };
    assert_eq!(edge.kind, expected);
    assert_eq!(&source[edge.primary.span.clone()], "Bad");
    assert!(matches!(
        &conflict.kind,
        DiagnosticKind::ConflictingTraits { target, .. } if target == "example.traits#Child$x"
    ));
    assert_eq!(&source[conflict.primary.span.clone()], "@recommended");
    assert_eq!(
        &source[conflict.related.as_ref().unwrap().span.clone()],
        "@required"
    );
}

#[test_case("", "Early Bad Good", "", "Child"; "sibling collision")]
#[test_case("", "Bad Good", "@recommended clash: String", "Child"; "local collision")]
#[test_case(
    "@mixin structure Middle with [Early Bad Good] {}",
    "Middle", "", "Middle"; "transitive collision"
)]
fn member_collisions_preserve_independent_trait_origins(
    middle: &str,
    parents: &str,
    local: &str,
    owner: &str,
) {
    let source = format!(
        "{HEADER}@trait(conflicts: [b]) structure a {{}}\n\
         @trait structure b {{}}\n\
         @mixin structure Early {{ @recommended clash: String }}\n\
         @mixin @a @output structure Bad {{ @required other: String, @required clash: Integer }}\n\
         @mixin structure Good {{ @required kept: String }}\n\
         {middle}\n\
         @b structure Child with [{parents}] {{ @recommended kept: String, {local} }}\n\
         apply Child$other @recommended\n\
         operation Op {{ input: Child }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed", &doc)]);
    let [operation, edge, root, conflict, other] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        operation.kind,
        DiagnosticKind::InvalidOperationTarget {
            property: "input",
            target: "example.traits#Child".into(),
        }
    );
    assert_eq!(
        edge.kind,
        DiagnosticKind::MixinConflict(format!("example.traits#{owner}$clash"))
    );
    assert_eq!(&source[edge.primary.span.clone()], "Bad");
    assert_eq!(
        root.kind,
        DiagnosticKind::ConflictingTraits {
            target: "example.traits#Child".into(),
            pairs: vec![("example.traits#a".into(), "example.traits#b".into())],
        }
    );
    assert_eq!(&source[root.primary.span.clone()], "@b");
    assert_eq!(&source[root.related.as_ref().unwrap().span.clone()], "@a");
    assert!(matches!(
        &other.kind,
        DiagnosticKind::ConflictingTraits { target, .. } if target == "example.traits#Child$other"
    ));
    assert_eq!(
        other.primary.span.start,
        source.rfind("@recommended").unwrap()
    );
    assert_eq!(
        other.related.as_ref().unwrap().span.start,
        source.find("@required other").unwrap()
    );
    assert!(matches!(
        &conflict.kind,
        DiagnosticKind::ConflictingTraits { target, .. } if target == "example.traits#Child$kept"
    ));
    assert_eq!(&source[conflict.primary.span.clone()], "@recommended");
    assert_eq!(
        conflict.related.as_ref().unwrap().span.start,
        source.find("@required kept").unwrap()
    );
}

#[test_case("[A B] {}", false; "ambiguous inherited target")]
#[test_case("[A] { x: Integer }", true; "resolved inherited target with rejected override")]
fn member_conflicts_require_resolved_targets(child: &str, has_resolved_x: bool) {
    let source = format!(
        "{HEADER}@mixin structure A {{ x: String, @required sibling: String }}\n\
         @mixin structure B {{ x: Integer }}\n\
         structure Child with {child}\n\
         apply Child$x {{ @required @recommended }}\n\
         apply Child$sibling @recommended"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed", &doc)]);
    let pair = (
        "smithy.api#recommended".into(),
        "smithy.api#required".into(),
    );
    let mut expected = vec![
        DiagnosticKind::MixinConflict("example.traits#Child$x".into()),
        DiagnosticKind::ConflictingTraits {
            target: "example.traits#Child$sibling".into(),
            pairs: vec![pair.clone()],
        },
    ];
    if has_resolved_x {
        expected.push(DiagnosticKind::ConflictingTraits {
            target: "example.traits#Child$x".into(),
            pairs: vec![pair],
        });
    }
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|finding| finding.kind)
            .collect::<Vec<_>>(),
        expected
    );
}

#[test_case("Second", "example.traits#Second"; "distinct rejected target IDs")]
#[test_case("example.traits#First", "example.traits#First"; "same rejected target ID")]
fn rejected_targets_leave_shape_conflicts_intact(child_target: &str, canonical: &str) {
    let source = format!(
        "{HEADER}@trait(conflicts: [b]) structure a {{}}\n\
         @trait structure b {{}}\n\
         operation First {{}}\n\
         operation Second {{}}\n\
         @mixin @a structure Parent {{ x: First }}\n\
         @b structure Child with [Parent] {{ x: {child_target} }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed", &doc)]);
    let [first, second, edge] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        first.kind,
        DiagnosticKind::InvalidMemberTarget("example.traits#First".into())
    );
    assert_eq!(
        second.kind,
        DiagnosticKind::InvalidMemberTarget(canonical.into())
    );
    assert_eq!(
        edge.kind,
        DiagnosticKind::ConflictingTraits {
            target: "example.traits#Child".into(),
            pairs: vec![("example.traits#a".into(), "example.traits#b".into())],
        }
    );
}

#[test_case("Loop", ""; "self cycle before valid sibling")]
#[test_case("Other", "@mixin structure Other with [Loop] {}"; "multi-node cycle before valid sibling")]
fn cyclic_mixin_parents_preserve_valid_siblings(loop_parent: &str, other: &str) {
    let source = format!(
        "{HEADER}@mixin structure Loop with [{loop_parent}] {{ @recommended leaked: String }}\n\
         {other}\n\
         @mixin structure Good {{ @required x: String }}\n\
         @mixin structure Middle with [Loop Good] {{}}\n\
         structure Child with [Middle] {{ @recommended x: String, @required leaked: String }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed", &doc)]);
    let [cycle, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        cycle.kind,
        DiagnosticKind::MixinCycle("example.traits#Loop".into())
    );
    assert_eq!(
        conflict.kind,
        DiagnosticKind::ConflictingTraits {
            target: "example.traits#Child$x".into(),
            pairs: vec![(
                "smithy.api#recommended".into(),
                "smithy.api#required".into()
            )],
        }
    );
    assert_eq!(&source[conflict.primary.span.clone()], "@recommended");
    assert_eq!(
        conflict.related.as_ref().unwrap().span.start,
        source.find("@required x").unwrap()
    );
}

#[test_case("Loop", ""; "self cycle")]
#[test_case("Other", "@mixin structure Other with [Loop] {}"; "multi-node cycle")]
fn cyclic_mixin_owners_keep_valid_parents_and_diagnostics(loop_parent: &str, other: &str) {
    let source = format!(
        "{HEADER}@mixin structure Good {{ @required x: String }}\n\
         @mixin structure Loop with [{loop_parent} Good Missing] {{}}\n\
         {other}\n\
         apply Loop$x @recommended"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed", &doc)]);
    let [cycle, missing, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        cycle.kind,
        DiagnosticKind::MixinCycle("example.traits#Loop".into())
    );
    assert_eq!(
        missing.kind,
        DiagnosticKind::UnknownTarget("example.traits#Missing".into())
    );
    assert_eq!(&source[missing.primary.span.clone()], "Missing");
    assert_eq!(
        conflict.kind,
        DiagnosticKind::ConflictingTraits {
            target: "example.traits#Loop$x".into(),
            pairs: vec![(
                "smithy.api#recommended".into(),
                "smithy.api#required".into()
            )],
        }
    );
    assert_eq!(&source[conflict.primary.span.clone()], "@recommended");
    assert_eq!(
        &source[conflict.related.as_ref().unwrap().span.clone()],
        "@required"
    );
}

#[test_case("", "structure b {}", &DiagnosticKind::NotATrait("example.traits#b".into()); "rejected application")]
#[test_case("", "@trait @mixin structure b {}", &DiagnosticKind::MixinTrait("example.traits#b".into()); "rejected mixin on matched side")]
#[test_case("@mixin", "@trait structure b {}", &DiagnosticKind::MixinTrait("example.traits#a".into()); "rejected mixin on declaring side")]
#[test_case("", "@trait structure b {}", &DiagnosticKind::ConflictingTraits {
    target: "example.traits#Item".into(),
    pairs: vec![("example.traits#a".into(), "example.traits#b".into())],
}; "valid conflicting application")]
#[test_case("", "@trait @mixin structure Base {}\nstructure b with [Base] {}", &DiagnosticKind::ConflictingTraits {
    target: "example.traits#Item".into(),
    pairs: vec![("example.traits#a".into(), "example.traits#b".into())],
}; "valid derived trait application")]
fn conflicts_require_trait_definitions(declaring: &str, matched: &str, expected: &DiagnosticKind) {
    let source = format!(
        "{HEADER}{declaring} @trait(conflicts: [b]) structure a {{}}\n\
         {matched}\n\
         @a @b string Item"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed", &doc)]);
    let [diagnostic] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(&diagnostic.kind, expected);
}

#[test_case(""; "probe applications")]
#[test_case("@documentation(\"test\") @sensitive"; "probe declarations")]
fn conflict_pairs_preserve_duplicates_self_and_eligibility(extra_traits: &str) {
    let source = format!(
        "{HEADER}@trait(conflicts: [b, a, b, bad, \"example.traits#Absent\"]) structure a {{}}\n\
         @trait structure b {{}}\n\
         structure bad {{}}\n\
         @a @b @bad {extra_traits} string Item"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let [invalid, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        invalid.kind,
        DiagnosticKind::NotATrait("example.traits#bad".into())
    );
    assert_eq!(
        conflict.kind,
        DiagnosticKind::ConflictingTraits {
            target: "example.traits#Item".into(),
            pairs: vec![
                ("example.traits#a".into(), "example.traits#a".into()),
                ("example.traits#a".into(), "example.traits#b".into()),
                ("example.traits#a".into(), "example.traits#b".into()),
            ],
        }
    );
    assert_eq!(&source[conflict.primary.span.clone()], "@b");
    assert_eq!(
        &source[conflict.related.as_ref().unwrap().span.clone()],
        "@a"
    );
}

#[test_case("a", "@a", "@a", None, &["a"]; "self conflict only")]
#[test_case("a, b, c", "@b @c @a", "@a", Some("@b"), &["a", "b", "c"]; "first distinct pair in sorted order")]
fn conflict_spans_prefer_distinct_sites(
    conflicts: &str,
    annotations: &str,
    primary: &str,
    related: Option<&str>,
    matched: &[&str],
) {
    let source = format!(
        "{HEADER}@trait(conflicts: [{conflicts}]) structure a {{}}\n\
         @trait structure b {{}}\n@trait structure c {{}}\n{annotations} string Item"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let [finding] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        finding.kind,
        DiagnosticKind::ConflictingTraits {
            target: "example.traits#Item".into(),
            pairs: matched
                .iter()
                .map(|id| ("example.traits#a".into(), format!("example.traits#{id}")))
                .collect(),
        }
    );
    assert_eq!(&source[finding.primary.span.clone()], primary);
    assert_eq!(
        finding
            .related
            .as_ref()
            .map(|site| &source[site.span.clone()]),
        related
    );
}

#[test_case("absent", Some("absent"); "unknown relative syntactic ID")]
#[test_case("example.traits#absent", Some("example.traits#absent"); "unknown absolute syntactic ID")]
#[test_case(r#""example.traits#absent""#, None; "unknown quoted ID")]
fn unknown_conflict_ids_preserve_known_declarations(id: &str, missing: Option<&str>) {
    let source = format!(
        "{HEADER}@trait(conflicts: [{id}, b]) structure a {{}}\n\
         @trait structure b {{}}\n\
         @a @b string Item"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("api", &doc)]);
    let [earlier @ .., conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        conflict.kind,
        DiagnosticKind::ConflictingTraits {
            target: "example.traits#Item".into(),
            pairs: vec![("example.traits#a".into(), "example.traits#b".into())],
        }
    );
    if let Some(missing) = missing {
        let [diagnostic] = earlier else {
            panic!("{report:?}")
        };
        assert_eq!(
            diagnostic.kind,
            DiagnosticKind::UnknownTraitValueTarget("example.traits#absent".into())
        );
        assert_eq!(&source[diagnostic.primary.span.clone()], missing);
    } else {
        assert!(earlier.is_empty(), "{report:?}");
    }
}

#[test_case(r#""b""#, true; "quoted relative ID")]
#[test_case(r#""example.traits#bad-name""#, true; "malformed absolute ID")]
#[test_case(r#""example.traits#absent""#, false; "unknown absolute ID")]
fn validates_declared_conflict_ids_in_idl_and_json(id: &str, invalid: bool) {
    let declaration = format!("@trait(conflicts: [{id}])");
    let source = format!(
        "{HEADER}{declaration} structure a {{}}\n@trait structure b {{}}\n@a @b string Item"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed", &doc)]);
    let json = format!(
        r#"{{"smithy":"2","shapes":{{"example.traits#a":{{"type":"structure","traits":{{
            "smithy.api#trait":{{"conflicts":[{id}]}}
        }}}}}}}}"#
    );
    let decoded = from_json_ast(&json);
    if invalid {
        let [diagnostic] = report.diagnostics.as_slice() else {
            panic!("{report:?}")
        };
        assert!(matches!(
            &diagnostic.kind,
            DiagnosticKind::InvalidTraitValue { target, trait_id, reason }
                if target == "example.traits#a" && trait_id == "smithy.api#trait"
                    && reason.starts_with("$.conflicts[0]: expected absolute shape ID")
        ));
        assert_eq!(&source[diagnostic.primary.span.clone()], declaration);
        assert_eq!(decoded.unwrap_err(), diagnostic.kind.to_string());
    } else {
        assert!(report.model.is_some(), "{report:?}");
        assert!(decoded.is_ok(), "{decoded:?}");
    }
}

#[test_case("String"; "eligible edge carries privacy")]
#[test_case("Integer"; "rejected override preserves privacy")]
fn inherited_privacy_blocks_downstream_member_conflicts(target: &str) {
    let mixins = format!(
        "$version: \"2.0\"\nnamespace shared\n\
         @private @mixin structure Base {{ x: {target} }}\n\
         @mixin structure Middle with [Base] {{ @required x: String }}"
    );
    let child =
        format!("{HEADER}structure Child with [shared#Middle] {{ @recommended x: String }}");
    let bases = parse_document(&mixins).unwrap();
    let consumer = parse_document(&child).unwrap();
    let report = assemble_with_diagnostics(&[("mixins", &bases), ("child", &consumer)]);
    let mut findings = report.diagnostics.iter();
    if target != "String" {
        assert_eq!(
            findings.next().unwrap().kind,
            DiagnosticKind::MixinConflict("shared#Middle$x".into())
        );
    }
    let edge = findings.next().unwrap();
    assert_eq!(
        edge.kind,
        DiagnosticKind::PrivateMixin("shared#Middle".into())
    );
    assert_eq!(&child[edge.primary.span.clone()], "shared#Middle");
    assert_eq!(findings.next(), None);
}

#[test_case("", ""; "rejected parent contributes no conflict")]
#[test_case(" @a", ""; "local conflict survives rejected parent")]
#[test_case("", " Good"; "eligible parent survives rejected parent")]
fn conflicts_ignore_rejected_mixin_edges(local: &str, eligible: &str) {
    let source = format!(
        "{HEADER}@trait(conflicts: [b]) structure a {{}}\n\
         @trait structure b {{}}\n\
         @mixin @a operation Bad {{}}\n\
         @mixin @a string Good\n\
         @b{local} string Child with [Bad{eligible}]"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed", &doc)]);
    let (mixin, rest) = report.diagnostics.split_first().unwrap();
    assert_eq!(
        mixin.kind,
        DiagnosticKind::MixinKind("example.traits#Bad".into())
    );
    if local.is_empty() && eligible.is_empty() {
        assert_eq!(rest, []);
    } else {
        let [conflict] = rest else {
            panic!("{report:?}")
        };
        assert!(matches!(
            &conflict.kind,
            DiagnosticKind::ConflictingTraits { target, .. } if target == "example.traits#Child"
        ));
    }
}

#[test]
fn rejects_conflicting_json_traits() {
    let json = r#"{"smithy":"2","shapes":{"example#Invalid":{"type":"structure","traits":{"smithy.api#input":{},"smithy.api#output":{}}}}}"#;
    let error = from_json_ast(json).unwrap_err();
    assert!(
        error.contains("conflicting traits on example#Invalid"),
        "{error}"
    );
}

#[test]
fn rejects_inherited_conflicts_in_json() {
    let json = r#"{"smithy":"2","shapes":{
        "example#Base":{"type":"operation","traits":{"smithy.api#mixin":{},"smithy.api#readonly":{}}},
        "example#Update":{"type":"operation","mixins":[{"target":"example#Base"}],"traits":{"smithy.api#idempotent":{}}}
    }}"#;
    let error = from_json_ast(json).unwrap_err();
    assert!(
        error.contains("conflicting traits on example#Update"),
        "{error}"
    );
}

#[test]
fn json_mixin_expansion_fails_before_inherited_member_conflicts() {
    let json = r#"{"smithy":"2","shapes":{
        "example#Bad":{"type":"operation","traits":{"smithy.api#mixin":{}}},
        "example#Good":{"type":"structure","traits":{"smithy.api#mixin":{}},"members":{
            "x":{"target":"smithy.api#String","traits":{"smithy.api#required":{}}}
        }},
        "example#Child":{"type":"structure","mixins":[{"target":"example#Bad"},{"target":"example#Good"}],
            "members":{"x":{"target":"smithy.api#String","traits":{"smithy.api#recommended":{}}}}}
    }}"#;
    let error = from_json_ast(json).unwrap_err();
    assert_eq!(
        error,
        DiagnosticKind::MixinKind("example#Bad".into()).to_string()
    );
}

#[test]
fn json_mixin_collision_fails_before_trait_conflicts() {
    let json = r#"{"smithy":"2","shapes":{
        "example#Bad":{"type":"structure","traits":{"smithy.api#mixin":{},"smithy.api#output":{}},
            "members":{"x":{"target":"smithy.api#Integer"}}},
        "example#Child":{"type":"structure","mixins":[{"target":"example#Bad"}],
            "traits":{"smithy.api#input":{}},"members":{"x":{"target":"smithy.api#String"}}}
    }}"#;
    assert_eq!(
        from_json_ast(json).unwrap_err(),
        DiagnosticKind::MixinConflict("example#Child$x".into()).to_string()
    );
}

#[test]
fn json_mixin_cycle_fails_before_inherited_member_conflicts() {
    let json = r#"{"smithy":"2","shapes":{
        "example#Loop":{"type":"structure","traits":{"smithy.api#mixin":{}},
            "mixins":[{"target":"example#Loop"}]},
        "example#Good":{"type":"structure","traits":{"smithy.api#mixin":{}},
            "members":{"x":{"target":"smithy.api#String","traits":{"smithy.api#required":{}}}}},
        "example#Child":{"type":"structure","mixins":[{"target":"example#Loop"},{"target":"example#Good"}],
            "members":{"x":{"target":"smithy.api#String","traits":{"smithy.api#recommended":{}}}}}
    }}"#;
    assert_eq!(
        from_json_ast(json).unwrap_err(),
        DiagnosticKind::MixinCycle("example#Loop".into()).to_string()
    );
}

#[test]
fn checks_wide_annotated_members_in_absolute_id_order() {
    use std::collections::BTreeMap;
    use std::fmt::Write as _;

    let mut source = format!("{HEADER}structure Wide {{");
    for i in (0..2_000).rev() {
        writeln!(source, "@documentation(\"test\") field{i:04}: String").unwrap();
    }
    source.push('}');
    let doc = parse_document(&source).unwrap();
    let mut model = assemble(&[("wide", &doc)]).unwrap();
    assert_eq!(model.validate_trait_conflicts(), Ok(()));

    for name in ["field1999", "field0001", "absent"] {
        model
            .traits
            .entry(format!("example.traits#Wide${name}"))
            .or_default()
            .extend([
                ("smithy.api#required".into(), Value::Object(BTreeMap::new())),
                (
                    "smithy.api#recommended".into(),
                    Value::Object(BTreeMap::new()),
                ),
            ]);
    }
    assert_eq!(
        model.validate_trait_conflicts(),
        Err(DiagnosticKind::ConflictingTraits {
            target: "example.traits#Wide$field0001".into(),
            pairs: vec![(
                "smithy.api#recommended".into(),
                "smithy.api#required".into()
            )],
        })
    );
}

#[test]
fn attaches_documentation_before_explicit_traits() {
    let doc = parse_document(SOURCE).unwrap();
    assert_eq!(doc.dangling_documentation, NO_DOCUMENTATION);
    let [_, _, _, _, _, declaration, _, _] = doc.statements.as_slice() else {
        panic!("expected three raw documentation lines");
    };
    let StatementKind::Shape(shape) = &declaration.kind else {
        panic!("expected Record")
    };
    let docs = shape.annotations.documentation.as_ref().unwrap();
    assert_eq!(docs.value, "Café\n\n  details");
    assert_eq!(&SOURCE[docs.span.clone()], "/// Café\n///\n///   details");
    let [deprecated] = shape.annotations.traits.as_slice() else {
        panic!("expected deprecated")
    };
    assert_eq!(&SOURCE[deprecated.span.clone()], "@deprecated()");
    assert_eq!(declaration.span.start, deprecated.span.start);
    assert_eq!(deprecated.value, None);
    let ShapeKind::Structure {
        members,
        documentation,
    } = &shape.kind
    else {
        panic!("expected structure")
    };
    let [member] = members.as_slice() else {
        panic!("expected name")
    };
    assert_eq!(&SOURCE[member.span.clone()], "@required name: String");
    let label = member.annotations.documentation.as_ref().unwrap();
    assert_eq!(label.value, "Label");
    assert_eq!(label.span, documentation[0].span);
    assert_eq!(member.annotations.traits[0].id.value, "required");
    assert_eq!(member.annotations.traits[0].value, None);
}

#[test]
fn preserves_singular_and_block_apply_in_order() {
    let doc = parse_document(SOURCE).unwrap();
    let [.., single, block] = doc.statements.as_slice() else {
        panic!("expected apply")
    };
    let StatementKind::Apply {
        target,
        traits,
        is_block: false,
    } = &single.kind
    else {
        panic!("expected single")
    };
    assert_eq!(
        &SOURCE[single.span.clone()],
        r#"apply Record @tags(["top"])"#
    );
    assert_eq!(target.value, "Record");
    assert_eq!(traits[0].id.value, "tags");
    let NodeKind::Array(tags) = &traits[0].value.as_ref().unwrap().kind else {
        panic!("expected tags")
    };
    assert_eq!(tags[0].kind, NodeKind::String("top".into()));
    let StatementKind::Apply {
        target,
        traits,
        is_block: true,
    } = &block.kind
    else {
        panic!("expected block")
    };
    assert_eq!(
        &SOURCE[block.span.clone()],
        SOURCE[single.span.end..].trim()
    );
    assert_eq!(target.value, "example.traits#Record$name");
    assert_eq!(&SOURCE[target.span.clone()], target.value);
    let [length, deprecated] = traits.as_slice() else {
        panic!("expected two traits")
    };
    assert_eq!(&SOURCE[deprecated.span.clone()], "@deprecated");
    assert_eq!(&SOURCE[length.id.span.clone()], "smithy.api#length");
    let value = length.value.as_ref().unwrap();
    assert_eq!(&SOURCE[value.span.clone()], r#"min: 1, "max": 20"#);
    let NodeKind::Object(entries) = &value.kind else {
        panic!("expected shorthand")
    };
    let [(min, one), (max, twenty)] = entries.as_slice() else {
        panic!("expected length bounds")
    };
    assert_eq!(min.value, "min");
    assert_eq!(one.kind, NodeKind::Number("1".into()));
    assert_eq!(&SOURCE[max.span.clone()], "\"max\"");
    assert_eq!(max.value, "max");
    assert_eq!(&SOURCE[twenty.span.clone()], "20");
}

#[test_case("apply S /// café\r\n@deprecated", &["/// café"]; "single")]
#[test_case("apply S /// café\r\n{ @deprecated /// after trait\r\n}", &["/// café", "/// after trait"]; "block")]
#[test_case("apply S @deprecated(/// before key\r\nmessage /// before colon\r\n: \"test\" /// after value\r\n)", &[
    "/// before key", "/// before colon", "/// after value"
]; "shorthand argument")]
fn preserves_inline_apply_documentation(body: &str, expected: &[&str]) {
    let source = format!("{HEADER}string S\n{body}\nstring T");
    let doc = parse_document(&source).unwrap();
    let [_, _, _, apply, comments @ .., next] = doc.statements.as_slice() else {
        panic!("expected apply, raw documentation and following shape");
    };
    assert!(matches!(apply.kind, StatementKind::Apply { .. }));
    assert_eq!(&source[apply.span.clone()], body);
    let raw: Vec<_> = comments
        .iter()
        .map(|comment| {
            let StatementKind::Documentation(text) = &comment.kind else {
                panic!("expected raw documentation");
            };
            let start = source.find(text).unwrap();
            assert_eq!(comment.span, start..start + text.len());
            text.as_str()
        })
        .collect();
    assert_eq!(raw, expected);
    assert_eq!(doc.dangling_documentation, NO_DOCUMENTATION);
    let StatementKind::Shape(shape) = &next.kind else {
        panic!("expected T");
    };
    assert_eq!(shape.annotations.documentation, None);
}

#[test]
fn preserves_nested_documentation_in_member_traits() {
    let source = format!(
        "{HEADER}structure S {{\n @t([{{/// before entry\n x: [\n /// café\n 1]}}])\n a: String\n b: String\n}}"
    );
    let doc = parse_document(&source).unwrap();
    let [_, _, declaration] = doc.statements.as_slice() else {
        panic!("expected S");
    };
    let StatementKind::Shape(shape) = &declaration.kind else {
        panic!("expected structure");
    };
    let ShapeKind::Structure {
        members,
        documentation,
    } = &shape.kind
    else {
        panic!("expected structure");
    };
    let [entry, value] = documentation.as_slice() else {
        panic!("expected both raw comments");
    };
    assert_eq!(entry.value, "/// before entry");
    assert_eq!(value.value, "/// café");
    for comment in documentation {
        let start = source.find(&comment.value).unwrap();
        assert_eq!(comment.span, start..start + comment.value.len());
    }
    assert_eq!(
        doc.dangling_documentation.as_slice(),
        std::slice::from_ref(&value.span)
    );
    assert!(
        members
            .iter()
            .all(|member| member.annotations.documentation.is_none())
    );
}

#[test_case("@t", None; "omitted")]
#[test_case("@t( , )", None; "empty")]
#[test_case("@t(null)", Some(&NodeKind::Null); "explicit null")]
#[test_case("@t(false)", Some(&NodeKind::Boolean(false)); "boolean")]
#[test_case("@t(truey)", Some(&NodeKind::ShapeId("truey".into())); "keyword prefix in positional ID")]
#[test_case("@t(a.b#C$d)", Some(&NodeKind::ShapeId("a.b#C$d".into())); "member ID")]
#[test_case("@t(\"C$d\")", Some(&NodeKind::String("C$d".into())); "quoted member")]
#[test_case("@t({})", Some(&NodeKind::Object(vec![])); "explicit object")]
fn preserves_argument(annotation: &str, expected: Option<&NodeKind>) {
    let source = format!("{HEADER}{annotation} string S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let t = &shape.annotations.traits[0];
    assert_eq!(&source[t.span.clone()], annotation);
    assert_eq!(t.value.as_ref().map(|node| &node.kind), expected);
}

#[test]
fn permits_adjacent_shorthand_pairs_and_comments_before_colon() {
    let source = format!("{HEADER}@t(\"x\" // key\n: []y: {{}})@t string S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let [first, second] = shape.annotations.traits.as_slice() else {
        panic!("expected duplicate traits")
    };
    assert_eq!(first.id.value, second.id.value);
    let NodeKind::Object(entries) = &first.value.as_ref().unwrap().kind else {
        panic!("expected shorthand")
    };
    assert_eq!(entries.len(), 2);
}

#[test_case("1e:", &NodeKind::Number("1".into()), "1", "e"; "bare exponent marker as key")]
#[test_case("1E2:", &NodeKind::Number("1".into()), "1", "E2"; "unsigned exponent as key")]
#[test_case("-1.5E2, // key\n:", &NodeKind::Number("-1.5".into()), "-1.5", "E2"; "trivia before exponent key colon")]
#[test_case("1E2next:", &NodeKind::Number("1E2".into()), "1E2", "next"; "prefer viable exponent")]
#[test_case("1e+2 next:", &NodeKind::Number("1e+2".into()), "1e+2", "next"; "signed exponent")]
#[test_case("truey:", &NodeKind::Boolean(true), "true", "y"; "true before adjacent key")]
#[test_case("false_y, // key\n:", &NodeKind::Boolean(false), "false", "_y"; "false before adjacent key and trivia")]
#[test_case("nully:", &NodeKind::Null, "null", "y"; "null before adjacent key")]
#[test_case("Ab:", &NodeKind::ShapeId("A".into()), "A", "b"; "relative ID before adjacent key")]
#[test_case("p.q#Ab:", &NodeKind::ShapeId("p.q#A".into()), "p.q#A", "b"; "absolute ID before adjacent key")]
#[test_case("A$mb:", &NodeKind::ShapeId("A$m".into()), "A$m", "b"; "relative member before adjacent key")]
#[test_case("p#A$mb:", &NodeKind::ShapeId("p#A$m".into()), "p#A$m", "b"; "absolute member before adjacent key")]
#[test_case("__1b:", &NodeKind::ShapeId("__1".into()), "__1", "b"; "underscore ID prefix needs a digit or letter")]
#[test_case("A_1, // key\n:", &NodeKind::ShapeId("A".into()), "A", "_1"; "underscore key before digit and trivia")]
#[test_case("Ab__:", &NodeKind::ShapeId("A".into()), "A", "b__"; "underscore only key suffixes are invalid")]
#[test_case("false$mb:", &NodeKind::ShapeId("false$m".into()), "false$m", "b"; "keyword root of member ID")]
#[test_case("Ab b:", &NodeKind::ShapeId("Ab".into()), "Ab", "b"; "whole ID before separate key")]
#[test_case("truey y:", &NodeKind::ShapeId("truey".into()), "truey", "y"; "whole ID without colon")]
#[test_case("truey#S y:", &NodeKind::ShapeId("truey#S".into()), "truey#S", "y"; "whole qualified ID")]
fn parses_shorthand_key_boundaries(pair: &str, kind: &NodeKind, text: &str, key: &str) {
    let source = format!("{HEADER}@t(x:{pair}false) string S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S");
    };
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand");
    };
    let [(first, value), (second, flag)] = entries.as_slice() else {
        panic!("expected two pairs");
    };
    assert_eq!(first.value, "x");
    assert_eq!(&value.kind, kind);
    assert_eq!(&source[value.span.clone()], text);
    assert_eq!(second.value, key);
    assert_eq!(&source[second.span.clone()], key);
    assert_eq!(flag.kind, NodeKind::Boolean(false));
}

#[test_case("\n", "", "false", &NodeKind::Boolean(false); "LF")]
#[test_case("\r\n", " \t", "false", &NodeKind::Boolean(false); "CRLF with opening whitespace")]
#[test_case("\n", "", "\"\"\"\nfoo: // text\"\"\"", &NodeKind::String("foo: // text".into()); "comment-like block before shape statement")]
#[test_case("\n", "", "\"\"\"\nfoo: [// text\"\"\"", &NodeKind::String("foo: [// text".into()); "unmatched bracket and comment in block")]
#[test_case("\n", "", "\"\"\"\nfoo: \"text\"\"\"", &NodeKind::String("foo: \"text".into()); "unmatched quote in block")]
#[test_case("\n", "", "\"\"\"\n) !\n\"\"\"", &NodeKind::String(") !\n".into()); "provisional close before invalid token")]
#[test_case("\n", "", "\"\"\"\n) @other string !\n\"\"\"", &NodeKind::String(") @other string !\n".into()); "provisional close before incomplete annotated shape")]
#[test_case("\n", "", "\"\"\"\n) string T !\n\"\"\"", &NodeKind::String(") string T !\n".into()); "provisional close before invalid statement end")]
fn parses_adjacent_empty_string_and_multiline_key(
    line_break: &str,
    space: &str,
    raw: &str,
    expected: &NodeKind,
) {
    let key = format!("{space}{line_break}y");
    let quoted_key = format!("\"{key}\"");
    let source = format!("{HEADER}@t(x:\"\"{quoted_key}:{raw})\nstring S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S");
    };
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand");
    };
    let [(first, value), (second, flag)] = entries.as_slice() else {
        panic!("expected two pairs");
    };
    assert_eq!(first.value, "x");
    assert_eq!(value.kind, NodeKind::String(String::new()));
    assert_eq!(&source[value.span.clone()], "\"\"");
    assert_eq!(second.value, key.replace("\r\n", "\n"));
    assert_eq!(&source[second.span.clone()], quoted_key);
    assert_eq!(&flag.kind, expected);
}

#[test_case("0 z:", ""; "later block")]
#[test_case("0 z:[[", "]]"; "later nested array block")]
#[test_case("[", "]"; "array block in adjacent pair")]
fn retries_multiline_key_before_block(before: &str, after: &str) {
    let source =
        format!("{HEADER}@t(x:\"\"\"\ny\":{before}\"\"\"\nfoo: !\n\"\"\"{after}) string S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand")
    };
    assert_eq!(entries[0].1.string_value(), Some(""));
    assert_eq!(entries[1].0.value, "\ny");
    let mut value = &entries.last().unwrap().1;
    for _ in after.chars() {
        let NodeKind::Array(values) = &value.kind else {
            panic!("expected array")
        };
        value = &values[0];
    }
    assert_eq!(value.string_value(), Some("foo: !\n"));
}

#[test]
fn splits_multiline_keys_on_both_sides_of_complete_block() {
    let source = format!(
        "{HEADER}@t(a:\"\"\"\nb\":0 c:\"\"\"\nfoo: !\n\"\"\"\n\
         d:\"\"\"\ne\":1\n\"\"\"\n\
         f:\"\"\"\ng\":2 h:\"\"\"\nbar: !\n\"\"\") string S"
    );
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand")
    };
    let keys: Vec<_> = entries.iter().map(|(key, _)| key.value.as_str()).collect();
    assert_eq!(keys, ["a", "\nb", "c", "d", "f", "\ng", "h"]);
    assert_eq!(entries[3].1.string_value(), Some("e\":1\n"));
}

#[test_case(7, "d"; "seven unrelated alternatives")]
#[test_case(80, "\"\\u0064\""; "decoded duplicate beyond retry budget")]
fn retries_block_that_exposed_original_key(count: usize, duplicate: &str) {
    use std::fmt::Write as _;

    let mut source = format!("{HEADER}@t(x:\"\"\"\ny\":0 z:\"\"\"\nd:0 // \"\"\"\n");
    for i in 0..count {
        writeln!(
            source,
            "a{i}:\"\"\"\nb{i}\":0 c{i}:\"\"\"\nd{i}:0 // \"\"\""
        )
        .unwrap();
    }
    write!(source, "{duplicate}:1) string S").unwrap();
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand")
    };
    assert_eq!(entries.len(), 4 + 2 * count);
    assert_eq!(entries[0].1.string_value(), Some(""));
    assert_eq!(entries[2].1.string_value(), Some("d:0 //"));
    assert_eq!(entries.last().unwrap().0.value, "d");
}

#[test]
fn retries_second_duplicate_when_first_block_cannot_split() {
    let source = format!(
        "{HEADER}/// attached\n@t(a:\"\"\"\nb\":!\n\"\"\" d:0 x:\"\"\"\ny\":0 z:\"\"\"\nd:1 // \"\"\"\n) string S"
    );
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[3].kind else {
        panic!("expected S")
    };
    assert_eq!(
        shape.annotations.documentation.as_ref().unwrap().value,
        "attached"
    );
    assert_eq!(doc.dangling_documentation, Vec::<Range<usize>>::new());
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand")
    };
    assert_eq!(entries[0].1.string_value(), Some("b\":!\n"));
    assert_eq!(entries[2].1.string_value(), Some(""));
    assert_eq!(entries[4].1.string_value(), Some("d:1 //"));
}

#[test_case("apply S ", ""; "single apply")]
#[test_case("apply S { ", " }"; "apply block")]
#[test_case("structure S { ", " member: String }"; "structure member")]
fn checks_enclosing_trait_boundary(prefix: &str, suffix: &str) {
    let source = format!("{HEADER}{prefix}@t(x:\"\"\"\ny\":\"\"\"\n) !\n\"\"\"){suffix}");
    let doc = parse_document(&source).unwrap();
    let traits = match &doc.statements[2].kind {
        StatementKind::Apply { traits, .. } => traits,
        StatementKind::Shape(shape) => {
            let ShapeKind::Structure { members, .. } = &shape.kind else {
                panic!("expected structure")
            };
            &members[0].annotations.traits
        }
        _ => panic!("expected apply or structure"),
    };
    let NodeKind::Object(entries) = &traits[0].value.as_ref().unwrap().kind else {
        panic!("expected shorthand")
    };
    assert_eq!(entries[1].1.string_value(), Some(") !\n"));
}

#[test_case("!"; "invalid next statement")]
#[test_case("string T\n!"; "complete statement before invalid token")]
#[test_case("/// not documentation\nstring T"; "apparent documented declaration")]
fn retries_block_after_provisional_statement(content: &str) {
    let source = format!("{HEADER}apply S @t(x:\"\"\"\ny\":\"\"\"\n)\n{content}\n\"\"\")");
    let doc = parse_document(&source).unwrap();
    let [_, _, statement] = doc.statements.as_slice() else {
        panic!("unexpected statements: {:?}", doc.statements);
    };
    let StatementKind::Apply { traits, .. } = &statement.kind else {
        panic!("expected apply");
    };
    let NodeKind::Object(entries) = &traits[0].value.as_ref().unwrap().kind else {
        panic!("expected shorthand");
    };
    assert_eq!(
        entries[1].1.string_value(),
        Some(format!(")\n{content}\n").as_str())
    );
    assert_eq!(doc.dangling_documentation, Vec::<Range<usize>>::new());
}

#[test]
fn shorthand_retry_discards_provisional_documentation() {
    let source =
        format!("{HEADER}@t(x:\"\"\"\ny\":\"\"\"\nfoo:\n/// literal\n[// text\"\"\")\nstring S");
    let doc = parse_document(&source).unwrap();
    assert_eq!(doc.dangling_documentation, Vec::<Range<usize>>::new());
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S");
    };
    assert!(shape.annotations.documentation.is_none());
}

#[test]
fn complete_shorthand_blocks_with_key_like_content() {
    let source = format!("{HEADER}@t(x:\"\"\"\ny\":\n\"\"\"\nz:\"\"\"\nfoo: !\n\"\"\") string S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S")
    };
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand")
    };
    let [(first, a), (second, b)] = entries.as_slice() else {
        panic!("expected two pairs")
    };
    assert_eq!(first.value, "x");
    assert_eq!(a.kind, NodeKind::String("y\":\n".into()));
    assert_eq!(second.value, "z");
    assert_eq!(b.kind, NodeKind::String("foo: !\n".into()));
}

#[test_case("false", "", 1; "end of trait")]
#[test_case("false", "\nz:\"\"\"w\":0", 3; "adjacent empty string and key after block")]
#[test_case("", "\nz:\"\"\"w\":0", 3; "trailing colon before adjacent empty string and key")]
#[test_case("!", "\n// \"\"\")\nz:0", 2; "triple quotes inside trailing comment")]
#[test_case("!", "\nz: // \"\"\")\n\"ok\"", 2; "comment before later value")]
#[test_case("!", "\nz:[// \"\"\")\n\"ok\"]", 2; "comment before later array value")]
#[test_case("", "\nz: // \"\"\")\n\"ok\"", 2; "trailing colon and comment before value")]
#[test_case("!", "\nz // \"\"\")\n:0", 2; "comment before colon")]
#[test_case("", "\n\"z\" // \"\"\")\n:0", 2; "comment after quoted key")]
#[test_case("", "\nz:{k // \"\"\")\n:0}", 2; "comment after nested key")]
#[test_case("!", "\nz:\"\"\"w:foo\":0", 3; "colon inside following quoted key")]
#[test_case("!", "\nz:[\"\"\")\"]", 2; "adjacent array strings inside later pair")]
#[test_case("", "\nz:[\"\"\")\"]", 2; "adjacent array strings after trailing colon")]
fn prefers_complete_shorthand_text_block(content: &str, suffix: &str, count: usize) {
    let block = format!("\"\"\"\ny\":{content}\n\"\"\"");
    let source = format!("{HEADER}@t(x:{block}{suffix}) string S");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S");
    };
    let NodeKind::Object(entries) = &shape.annotations.traits[0].value.as_ref().unwrap().kind
    else {
        panic!("expected shorthand");
    };
    assert_eq!(entries.len(), count);
    let (key, value) = &entries[0];
    assert_eq!(key.value, "x");
    assert_eq!(value.kind, NodeKind::String(format!("y\":{content}\n")));
    assert_eq!(&source[value.span.clone()], block);
}

#[test_case("@t(x:", "1e", ")"; "incomplete shorthand exponent")]
#[test_case("@t(x:", "1e+", ":true)"; "incomplete signed exponent")]
#[test_case("@t(x:", "01E2", ":true)"; "leading zero")]
#[test_case("@t(x:[", "1e", ":true])"; "nested array exponent")]
#[test_case("@t({x:1E2", ":", "true})"; "explicit object requires separator")]
#[test_case("@t(x:true1", ":", "false)"; "invalid keyword suffix")]
#[test_case("@t({x:truey", ":", "false})"; "explicit object does not split keyword")]
#[test_case("@t({x:Ab", ":", "false})"; "explicit object does not split ID")]
#[test_case("@t(x:{a:p#A$mb", ":", "false})"; "object nested in shorthand does not split member ID")]
#[test_case("@t(x:Abc", ":", "false)"; "ambiguous ID split")]
#[test_case("@t(x:A__1", ":", "false)"; "ambiguous underscore key splits")]
#[test_case("@t(x:p#A$trueb", ":", "false)"; "member name has no keyword precedence")]
#[test_case("@t(x:A1", ":", "false)"; "ID has no valid key split")]
#[test_case("@t(x:", "\"\"\"\ny\" false)", ""; "multiline key requires colon")]
#[test_case("@t({x:", "\"\"\"\ny\":false})", ""; "explicit object does not split quotes")]
#[test_case("@t(x:", "\"\"\"\ny\":false\u{0}\"\"\"", ")"; "closed invalid text block does not split")]
fn rejects_invalid_value_boundaries(before: &str, bad: &str, after: &str) {
    let prefix = format!("{HEADER}{before}");
    let error = parse_document(&format!("{prefix}{bad}{after}")).unwrap_err();
    assert_eq!(error.span, prefix.len()..prefix.len() + bad.len());
}

#[test]
fn counts_shorthand_toward_node_depth() {
    let prefix = format!("{HEADER}@t(x: {}", "[".repeat(63));
    let suffix = format!("{}) string S", "]".repeat(63));
    assert!(parse_document(&format!("{prefix}null{suffix}")).is_ok());
    let error = parse_document(&format!("{prefix}[]{suffix}")).unwrap_err();
    assert_eq!(error.span, prefix.len()..prefix.len() + 1);
}

#[test]
fn ignores_inline_and_separates_non_adjacent_groups() {
    let source = format!(
        "{HEADER}string S /// inline\r\n/// old\r\n\r\n  /// current\r\n\t///\tmore\r\n@t\r\n/// late\r\nstructure T {{ /// inline\r\n a: S }}"
    );
    let doc = parse_document(&source).unwrap();
    let [.., declaration, late_comment] = doc.statements.as_slice() else {
        panic!("expected T and its prefix trivia");
    };
    let StatementKind::Shape(shape) = &declaration.kind else {
        panic!("expected T")
    };
    assert_eq!(
        &source[declaration.span.clone()],
        "@t\r\n/// late\r\nstructure T { /// inline\r\n a: S }"
    );
    assert_eq!(
        late_comment.kind,
        StatementKind::Documentation("/// late".into())
    );
    assert!(
        doc.statements
            .is_sorted_by_key(|statement| statement.span.start)
    );
    assert_eq!(
        shape.annotations.documentation.as_ref().unwrap().value,
        "current\n\tmore"
    );
    let ShapeKind::Structure { members, .. } = &shape.kind else {
        panic!("expected structure")
    };
    assert!(members[0].annotations.documentation.is_none());
    let [old, late] = doc.dangling_documentation.as_slice() else {
        panic!("expected two groups")
    };
    assert_eq!(&source[old.clone()], "/// old");
    assert_eq!(&source[late.clone()], "/// late");
    assert_eq!(late_comment.span, *late);
}

#[test_case(",/// docs,\nstring S", "/// docs,", "docs,"; "comma before comment")]
#[test_case("/// docs\n,string S", "/// docs", "docs"; "comma before shape")]
#[test_case("/// first\r\n \t,/// ,second\r\n,string S", "/// first\r\n \t,/// ,second", "first\n,second"; "comma before continuation")]
fn attaches_documentation_across_comma_whitespace(body: &str, raw: &str, expected: &str) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    assert_eq!(doc.dangling_documentation, NO_DOCUMENTATION);
    let StatementKind::Shape(shape) = &doc.statements.last().unwrap().kind else {
        panic!("expected S");
    };
    let docs = shape.annotations.documentation.as_ref().unwrap();
    assert_eq!(docs.value, expected);
    assert_eq!(&source[docs.span.clone()], raw);
}

#[test_case("\n"; "LF")]
#[test_case("\r\n"; "CRLF")]
fn retains_one_dangling_group_before_members(newline: &str) {
    let orphan = format!("/// café{newline}\t/// orphan");
    let source = format!(
        "{HEADER}structure S {{{newline}\t{orphan}{newline} \t{newline} a: String{newline} b: String{newline}}}"
    );

    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected S");
    };
    let ShapeKind::Structure { members, .. } = &shape.kind else {
        panic!("expected structure");
    };
    assert_eq!(members.len(), 2);
    assert!(
        members
            .iter()
            .all(|member| member.annotations.documentation.is_none())
    );
    let report = assemble_with_diagnostics(&[("test", &doc)]);
    assert!(report.model.is_some());
    let [warning] = report.diagnostics.as_slice() else {
        panic!("expected a single dangling group");
    };
    assert_eq!(warning.kind, DiagnosticKind::DanglingDocumentation);
    let start = source.find(&orphan).unwrap();
    assert_eq!(warning.primary.span, start..start + orphan.len());
}

#[test]
fn reports_unattached_member_and_shape_documentation() {
    let source = include_str!("../../fixtures/traits/dangling.smithy");
    let doc = parse_document(source).unwrap();
    let report = assemble_with_diagnostics(&[("dangling", &doc)]);
    assert!(report.model.is_some());
    let [member, shape] = report.diagnostics.as_slice() else {
        panic!("expected warnings")
    };
    assert_eq!(member.kind, DiagnosticKind::DanglingDocumentation);
    assert_eq!(shape.severity(), Severity::Warning);
    assert_eq!(&source[member.primary.span.clone()], "/// No member");
    assert_eq!(&source[shape.primary.span.clone()], "/// No shape");
}

#[test_case("@t string S", "t", DiagnosticKind::UnknownTrait("example.traits#t".into()); "shape")]
#[test_case("structure S { @t name: String }", "t", DiagnosticKind::UnknownTrait("example.traits#t".into()); "member")]
#[test_case("apply S @tags", "S", DiagnosticKind::UnknownApplyTarget("example.traits#S".into()); "single")]
#[test_case("structure S {}\napply S$name { @required }", "S$name", DiagnosticKind::UnknownApplyTarget("example.traits#S$name".into()); "block")]
#[test_case("apply String @tags", "String", DiagnosticKind::ImmutablePrelude("smithy.api#String".into()); "immutable prelude")]
#[test_case("@String string S", "String", DiagnosticKind::NotATrait("smithy.api#String".into()); "prelude data")]
#[test_case("apply smithy.api#TraitDiffRule @tags", "smithy.api#TraitDiffRule", DiagnosticKind::UnknownApplyTarget("smithy.api#TraitDiffRule".into()); "private prelude apply outside defining namespace")]
#[test_case("@smithy.api#TraitDiffRule string S", "smithy.api#TraitDiffRule", DiagnosticKind::UnknownTrait("smithy.api#TraitDiffRule".into()); "private prelude trait outside defining namespace")]
#[test_case("@S string S", "S", DiagnosticKind::NotATrait("example.traits#S".into()); "user data")]
#[test_case("@trait structure T {}\nstructure S { x: T }", "T", DiagnosticKind::TraitTarget("example.traits#T".into()); "trait as data")]
#[test_case("@trait list T { member: String }\nmap M { key: T value: String }", "T", DiagnosticKind::TraitTarget("example.traits#T".into()); "list trait as map key")]
#[test_case("union U { a: String }\napply U$b @deprecated", "U$b", DiagnosticKind::UnknownApplyTarget("example.traits#U$b".into()); "missing union alternative")]
#[test_case("@tags([Ghost]) string S", "Ghost", DiagnosticKind::UnknownTraitValueTarget("example.traits#Ghost".into()); "unknown trait argument")]
fn rejects_invalid_applications(body: &str, expected: &str, kind: DiagnosticKind) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let files = [("test", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    assert_eq!(
        report
            .diagnostics
            .into_iter()
            .map(|d| d.kind)
            .collect::<Vec<_>>(),
        [kind]
    );
    assert_eq!(&source[assemble(&files).unwrap_err().span], expected);
}

#[test_case("tags", "[]", ""; "list")]
#[test_case("notes", "[]", "@trait list notes { member: String }"; "custom list")]
#[test_case("attrs", "{}", "@trait map attrs { key: String value: String }"; "custom map")]
#[test_case("note", "{}", "structure note {}\napply note @trait"; "structure")]
#[test_case("marker", "null", "@trait document marker"; "document")]
fn omitted_trait_matches_explicit_value(id: &str, value: &str, declaration: &str) {
    let source = format!(
        "{HEADER}@{id}\nstring A\n@{id}()\nstring B\n@{id}({value})\nstring C\n{declaration}"
    );
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("input", &doc)]).unwrap();
    assert_eq!(
        model.traits["example.traits#A"],
        model.traits["example.traits#C"]
    );
    assert_eq!(
        model.traits["example.traits#B"],
        model.traits["example.traits#C"]
    );
}

#[test]
fn applies_before_definition_and_resolves_argument_in_applying_file() {
    let caller = parse_document("$version: \"2.0\"\nnamespace client\nuse example.traits#S\napply S$field @example.traits#marker(S$field)").unwrap();
    let definitions = parse_document(&format!(
        "{HEADER}@trait document marker\nstructure S {{ field: String }}"
    ))
    .unwrap();
    let model = assemble(&[("caller", &caller), ("definitions", &definitions)]).unwrap();
    assert_eq!(
        model.traits["example.traits#S$field"]["example.traits#marker"],
        Value::String("example.traits#S$field".into())
    );
}

#[test_case("use defs#S\n", "S"; "imported root")]
#[test_case("", "defs#S"; "absolute root")]
fn applies_to_the_named_member_of_a_forward_declaration(import: &str, root: &str) {
    let caller = parse_document(&format!(
        "{HEADER}{import}apply {root}$second @required\n\
         apply Local$second @documentation(\"local\")\n\
         structure Local {{ second: String }}"
    ))
    .unwrap();
    let defs =
        parse_document("namespace defs\nstructure S { first: String, second: String }").unwrap();
    let model = assemble(&[("caller", &caller), ("defs", &defs)]).unwrap();
    assert_eq!(
        model.traits.keys().map(String::as_str).collect::<Vec<_>>(),
        ["defs#S$second", "example.traits#Local$second"]
    );
    assert!(model.traits["defs#S$second"].contains_key("smithy.api#required"));
    assert_eq!(
        model.traits["example.traits#Local$second"]["smithy.api#documentation"],
        Value::String("local".into())
    );
}

#[test]
fn resolves_imported_root_and_member_in_trait_arguments() {
    let caller = parse_document(&format!(
        "{HEADER}use defs#Data\n@trait document note\n@note([Data, Data$field]) string S"
    ))
    .unwrap();
    let defs = parse_document("namespace defs\nstructure Data { field: String }").unwrap();
    let model = assemble(&[("caller", &caller), ("defs", &defs)]).unwrap();
    assert_eq!(
        model.traits["example.traits#S"]["example.traits#note"],
        Value::Array(vec![
            Value::String("defs#Data".into()),
            Value::String("defs#Data$field".into()),
        ])
    );
}

#[test_case("/// café"; "documentation comment")]
#[test_case("@documentation(\"first\")"; "explicit documentation")]
fn conflicting_documentation_reports_both_sources(annotation: &str) {
    let first = format!("{HEADER}{annotation}\nstring S");
    let second = format!("{HEADER}apply S @documentation(\"other\")");
    let a = parse_document(&first).unwrap();
    let b = parse_document(&second).unwrap();
    let files = [("a", &a), ("b", &b)];
    let report = assemble_with_diagnostics(&files);
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected conflict")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::TraitConflict {
            target: "example.traits#S".into(),
            trait_id: "smithy.api#documentation".into()
        }
    );
    let original = error.related.as_ref().unwrap();
    assert_eq!(original.source, "a");
    assert_eq!(&first[original.span.clone()], annotation);
    assert_eq!(error.primary.source, "b");
    assert_eq!(
        &second[error.primary.span.clone()],
        "@documentation(\"other\")"
    );
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.source, error.primary.source);
    assert_eq!(strict.span, error.primary.span);
    assert_eq!(
        strict.message,
        format!(
            "conflicting trait smithy.api#documentation on example.traits#S; first defined in a at bytes {}..{}",
            original.span.start, original.span.end
        )
    );
}

#[test_case("example.traits#marker", "[1.0]", "[1e0]", &Value::Array(vec![Value::Number("1.0".into())]); "equal document arrays coalesce")]
#[test_case("smithy.api#tags", "[\"a\"]", "[\"b\", \"a\"]", &Value::Array(vec![Value::String("a".into()), Value::String("b".into()), Value::String("a".into())]); "list arrays concatenate in input order")]
fn merges_repeated_trait_values(id: &str, first: &str, second: &str, expected: &Value) {
    let declaration = parse_document(&format!(
        "{HEADER}@trait document marker\n@{id}({first}) string S"
    ))
    .unwrap();
    let application = parse_document(&format!("{HEADER}apply S @{id}({second})")).unwrap();
    let model = assemble(&[("declaration", &declaration), ("application", &application)]).unwrap();
    assert_eq!(&model.traits["example.traits#S"][id], expected);
}

#[test_case("string T", "T", None; "ordinary target")]
#[test_case("operation Read { input := {} }", "ReadInput", Some("smithy.api#input"); "inline input")]
fn coalesces_large_repeated_applications(declaration: &str, target: &str, marker: Option<&str>) {
    let declaration = parse_document(&format!("{HEADER}{declaration}")).unwrap();
    let text = "x".repeat(4 * 1024 * 1024);
    let application = parse_document(&format!(
        r#"{HEADER}apply {target} @documentation("{text}")"#
    ))
    .unwrap();
    // Reuse one parsed document so the test stresses assembly rather than parsing.
    let sources: Vec<_> = (0..64).map(|index| format!("apply-{index}")).collect();
    let mut files: Vec<_> = sources
        .iter()
        .map(|source| (source.as_str(), &application))
        .collect();
    files.push(("declaration", &declaration));
    let model = assemble(&files).unwrap();
    let traits = &model.traits[&format!("example.traits#{target}")];
    assert_eq!(traits["smithy.api#documentation"], Value::String(text));
    assert_eq!(traits.len(), 1 + usize::from(marker.is_some()));
    if let Some(marker) = marker {
        assert_eq!(traits[marker], Value::Object(BTreeMap::new()));
    }
}

#[test]
fn unequal_document_arrays_conflict_across_files() {
    let first = format!("{HEADER}@trait document marker\n@marker([1]) string S");
    let second = format!("{HEADER}apply S @marker([2])");
    let declaration = parse_document(&first).unwrap();
    let application = parse_document(&second).unwrap();
    let report = assemble_with_diagnostics(&[("first", &declaration), ("second", &application)]);
    assert!(report.model.is_none());
    let [conflict] = report.diagnostics.as_slice() else {
        panic!("expected one trait conflict");
    };
    assert_eq!(
        conflict.kind,
        DiagnosticKind::TraitConflict {
            target: "example.traits#S".into(),
            trait_id: "example.traits#marker".into(),
        }
    );
    assert_eq!(conflict.primary.source, "second");
    assert_eq!(&second[conflict.primary.span.clone()], "@marker([2])");
    let original = conflict.related.as_ref().unwrap();
    assert_eq!(original.source, "first");
    assert_eq!(&first[original.span.clone()], "@marker([1])");
}

#[test_case("smithy.api#tags", r#"["inline"]"#, r#"["external"]"#, r#"["external","inline"]"#; "list concatenates in document order")]
#[test_case("example.traits#note", "[1.0]", "[1e0]", "[1e0]"; "equal document arrays retain first spelling")]
#[test_case("smithy.api#documentation", r#""text""#, r#""text""#, r#""text""#; "equal scalar values coalesce")]
fn merges_external_json_member_traits(id: &str, inline: &str, external: &str, effective: &str) {
    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{
            "example.traits#S$m":{{"type":"apply","traits":{{"{id}":{external}}}}},
            "example.traits#S":{{"type":"structure","members":{{
                "m":{{"target":"smithy.api#String","traits":{{"{id}":{inline}}}}}
            }}}},
            "example.traits#note":{{"type":"document","traits":{{"smithy.api#trait":{{}}}}}}
        }}}}"#
    );
    let model = from_json_ast(&json).unwrap();
    let source = format!(
        "{HEADER}@trait document note\napply S$m @{id}({external})\nstructure S {{ @{id}({inline}) m: String }}"
    );
    let doc = parse_document(&source).unwrap();
    assert_eq!(assemble(&[("input", &doc)]).unwrap(), model);
    let output = to_json_ast(&model).unwrap();
    assert!(output.contains(&format!(r#""{id}":{effective}"#)));
    assert!(!output.contains("example.traits#S$m"));
    assert_eq!(from_json_ast(&output).unwrap(), model);
    let files = to_idl(&model).unwrap();
    let doc = parse_document(&files["example.traits.smithy"]).unwrap();
    assert_eq!(assemble(&[("output", &doc)]).unwrap(), model);
}

#[test_case("ns#S$m", r#""traits":{"ns#note":[2]}"#, "conflicting trait ns#note"; "unequal document arrays conflict")]
#[test_case("ns#S$m", r#""traits":{"smithy.api#required":{},"smithy.api#\u0072equired":{}}"#, "duplicate key"; "duplicate external trait")]
#[test_case("ns#S$m", r#""members":{}"#, "unknown field \"members\""; "apply only accepts traits")]
#[test_case("ns#S$missing", r#""traits":{}"#, "unknown trait target ns#S$missing"; "empty apply to missing member")]
#[test_case("S$m", r#""traits":{"smithy.api#required":{}}"#, "unknown trait target S$m"; "relative target")]
#[test_case("ns#S$m", r#""traits":{"ns#S":{}}"#, "invalid trait ID ns#S"; "non trait application")]
fn rejects_invalid_external_json_traits(target: &str, field: &str, expected: &str) {
    let json = format!(
        r#"{{"smithy":"2.0","shapes":{{
            "ns#S":{{"type":"structure","members":{{
                "m":{{"target":"smithy.api#String","traits":{{"ns#note":[1]}}}}
            }}}},
            "ns#note":{{"type":"document","traits":{{"smithy.api#trait":{{}}}}}},
            "{target}":{{"type":"apply",{field}}}
        }}}}"#
    );
    let error = from_json_ast(&json).unwrap_err();
    assert!(error.contains(expected), "{error}");
}

#[test]
fn ignores_empty_external_json_trait_set_for_existing_member() {
    let json = r#"{"smithy":"2.0","shapes":{
        "ns#S":{"type":"structure","members":{"m":{"target":"smithy.api#String"}}},
        "ns#S$m":{"type":"apply","traits":{}}
    }}"#;
    let model = from_json_ast(json).unwrap();
    assert!(model.traits.is_empty());
    assert!(!to_json_ast(&model).unwrap().contains("ns#S$m"));
}

#[test_case("example.traits", "Data", "string Data", "example.traits#Data"; "duplicate well formed data")]
#[test_case("smithy.api", "String", "", "smithy.api#String"; "reserved prelude data")]
fn only_indexed_declarations_contribute_trait_markers(
    namespace: &str,
    name: &str,
    declaration: &str,
    id: &str,
) {
    let valid =
        parse_document(&format!("{HEADER}{declaration}\nstructure S {{ m: {id} }}")).unwrap();
    let duplicate = format!("$version: \"2.0\"\nnamespace {namespace}\n@trait string {name}");
    let rejected = parse_document(&duplicate).unwrap();
    let files = [("valid", &valid), ("rejected", &rejected)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    if !declaration.is_empty() {
        let [error] = report.diagnostics.as_slice() else {
            panic!("{report:?}")
        };
        assert_eq!(error.kind, DiagnosticKind::TraitTarget(id.into()));
        assert_eq!(error.primary.source, "valid");
        return;
    }
    assert_eq!(
        report
            .diagnostics
            .iter()
            .map(|d| &d.kind)
            .collect::<Vec<_>>(),
        [&DiagnosticKind::DuplicateShape(id.into())]
    );
    let diagnostic = &report.diagnostics[0];
    let error = assemble(&files).unwrap_err();
    assert_eq!(error.source, diagnostic.primary.source);
    assert_eq!(&duplicate[error.span], name);
    assert_eq!(
        diagnostic
            .related
            .as_ref()
            .map(|range| range.source.as_str()),
        (!declaration.is_empty()).then_some("valid")
    );
}

#[test]
fn repeated_members_and_explicit_apply_both_contribute_traits() {
    let valid = parse_document(&format!(
        "{HEADER}structure S {{ @documentation(\"accepted\") m: String }}"
    ))
    .unwrap();
    let source = format!(
        "{HEADER}apply S$m @documentation(\"external\")\n\
         structure S {{ @documentation(\"rejected\") m: String }}"
    );
    let rejected = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("valid", &valid), ("rejected", &rejected)]);
    let [conflict, repeated] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(repeated.kind, conflict.kind);
    assert_eq!(
        &source[repeated.primary.span.clone()],
        "@documentation(\"rejected\")"
    );
    assert_eq!(
        conflict.kind,
        DiagnosticKind::TraitConflict {
            target: "example.traits#S$m".into(),
            trait_id: "smithy.api#documentation".into(),
        }
    );
    assert_eq!(conflict.primary.source, "rejected");
    assert_eq!(
        &source[conflict.primary.span.clone()],
        "@documentation(\"external\")"
    );
    assert_eq!(conflict.related.as_ref().unwrap().source, "valid");
}

#[test_case("structure S { accepted: String }"; "accepted structure lacks member")]
#[test_case("string S"; "accepted simple shape has no members")]
fn external_apply_cannot_find_a_member_of_a_rejected_declaration(accepted: &str) {
    let source = format!("{HEADER}use defs#S\napply S$onlyRejected @required");
    let caller = parse_document(&source).unwrap();
    let defs = parse_document(&format!(
        "namespace defs\n{accepted}\nstructure Other {{ onlyRejected: String }}"
    ))
    .unwrap();
    let rejected = parse_document("namespace defs\nstructure S { onlyRejected: String }").unwrap();
    let report = assemble_with_diagnostics(&[
        ("caller", &caller),
        ("defs", &defs),
        ("rejected", &rejected),
    ]);
    assert!(report.model.is_none());
    let [unknown, duplicate] = report.diagnostics.as_slice() else {
        panic!("expected a duplicate shape and unknown apply target");
    };
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::IncompatibleShape("defs#S".into())
    );
    assert_eq!(duplicate.primary.source, "rejected");
    assert_eq!(duplicate.related.as_ref().unwrap().source, "defs");
    assert_eq!(
        unknown.kind,
        DiagnosticKind::UnknownApplyTarget("defs#S$onlyRejected".into())
    );
    assert_eq!(unknown.primary.source, "caller");
    assert_eq!(&source[unknown.primary.span.clone()], "S$onlyRejected");
    let import = unknown.related.as_ref().unwrap();
    assert_eq!(import.source, "caller");
    assert_eq!(&source[import.span.clone()], "defs#S");
}

#[test_case("string Data", "Data", "example.traits#Data", ("caller", "Data"); "local non trait points to declaration")]
#[test_case("", "defs#Data", "defs#Data", ("defs", "Data"); "absolute non trait points to cross-file declaration")]
#[test_case("use defs#Data", "Data", "defs#Data", ("caller", "defs#Data"); "imported non trait points to import")]
#[test_case("structure S { field: String }", "S$field", "example.traits#S$field", ("caller", "field"); "local member points to member name")]
#[test_case("", "defs#S$m", "defs#S$m", ("defs", "m"); "absolute member points to cross-file member name")]
#[test_case("use defs#S", "S$m", "defs#S$m", ("caller", "defs#S"); "imported member points to import")]
fn incompatible_non_traits_report_each_use_without_conflicts(
    prefix: &str,
    reference: &str,
    id: &str,
    (related_source, related_text): (&str, &str),
) {
    let source = format!("{HEADER}{prefix}\n@{reference}(1) @{reference}(2) string T");
    let defs_source = "$version: \"2.0\"\nnamespace defs\nstring Data\nstructure S { m: String }";
    let caller = parse_document(&source).unwrap();
    let defs = parse_document(defs_source).unwrap();
    let files = [("caller", &caller), ("defs", &defs)];
    let related_start = if related_source == "caller" {
        source.find(related_text)
    } else {
        defs_source.rfind(related_text)
    }
    .unwrap();
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let actual: Vec<_> = report
        .diagnostics
        .iter()
        .map(|d| {
            assert_eq!(d.kind, DiagnosticKind::NotATrait(id.into()));
            assert_eq!(d.primary.source, "caller");
            let related = d.related.as_ref().expect("non-trait provenance");
            assert_eq!(related.source, related_source);
            assert_eq!(
                related.span,
                related_start..related_start + related_text.len()
            );
            d.primary.span.clone()
        })
        .collect();
    let expected: Vec<_> = source
        .match_indices(&format!("@{reference}"))
        .map(|(start, text)| start + 1..start + text.len())
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(assemble(&files).unwrap_err().span, expected[0]);
}

#[test_case("use smithy.api#trait\napply Data @trait"; "imported marker")]
#[test_case("string trait\napply Data @smithy.api#trait"; "absolute marker bypasses local shadow")]
fn later_marker_resolves_in_its_own_file(body: &str) {
    let caller = parse_document(&format!("{HEADER}@Data(\"ok\") string S\nstring Data")).unwrap();
    let marker =
        parse_document(&format!("namespace other\nuse example.traits#Data\n{body}")).unwrap();
    let model = assemble(&[("caller", &caller), ("marker", &marker)]).unwrap();
    assert!(model.is_trait("example.traits#Data"));
}

#[test_case("apply Data @trait(selector: Missing)", &DiagnosticKind::UnknownTraitValueTarget("other#Missing".into()); "unresolved marker argument")]
#[test_case("string trait\napply Data @trait", &DiagnosticKind::NotATrait("other#trait".into()); "shadowed marker")]
fn ineffective_later_marker_preserves_file_diagnostic_order(body: &str, last: &DiagnosticKind) {
    let caller = parse_document(&format!(
        "{HEADER}use missing#X\n@Data string S\nstring Data"
    ))
    .unwrap();
    let marker =
        parse_document(&format!("namespace other\nuse example.traits#Data\n{body}")).unwrap();
    let files = [("caller", &caller), ("marker", &marker)];
    let report = assemble_with_diagnostics(&files);
    let [import, usage, marker_error] = report.diagnostics.as_slice() else {
        panic!("unexpected diagnostics: {:?}", report.diagnostics);
    };
    assert_eq!(
        import.kind,
        DiagnosticKind::UnknownImport("missing#X".into())
    );
    assert_eq!(
        usage.kind,
        DiagnosticKind::NotATrait("example.traits#Data".into())
    );
    assert_eq!(&marker_error.kind, last);
    let strict = assemble(&files).unwrap_err();
    assert_eq!(strict.source, "caller");
    assert_eq!(strict.span, import.primary.span);
}

#[test_case("1.0", false; "later marker enables equal applications")]
#[test_case("2", true; "later marker enables real conflicts")]
fn later_external_trait_marker_enables_merge(value: &str, conflicts: bool) {
    let first = format!("{HEADER}apply S @Data(1e0)\nstring S\nbigDecimal Data");
    let last = format!("{HEADER}apply S @Data({value})\napply Data @trait");
    let caller = parse_document(&first).unwrap();
    let marker = parse_document(&last).unwrap();
    let report = assemble_with_diagnostics(&[("caller", &caller), ("marker", &marker)]);
    if conflicts {
        assert!(report.model.is_none());
        let [d] = report.diagnostics.as_slice() else {
            panic!("expected one conflict: {:?}", report.diagnostics)
        };
        assert_eq!(
            d.kind,
            DiagnosticKind::TraitConflict {
                target: "example.traits#S".into(),
                trait_id: "example.traits#Data".into(),
            }
        );
        assert_eq!(d.primary.source, "marker");
        assert_eq!(&last[d.primary.span.clone()], format!("@Data({value})"));
        let original = d.related.as_ref().unwrap();
        assert_eq!(original.source, "caller");
        assert_eq!(&first[original.span.clone()], "@Data(1e0)");
    } else {
        assert_eq!(report.diagnostics, []);
        assert_eq!(
            report.model.unwrap().traits["example.traits#S"]["example.traits#Data"],
            Value::Number("1e0".into())
        );
    }
}

#[test_case("", "TraitDiffRule", "smithy.api#TraitDiffRule"; "relative")]
#[test_case("", "smithy.api#TraitDiffRule$change", "smithy.api#TraitDiffRule$change"; "absolute member")]
#[test_case("use smithy.api#TraitDiffRule\n", "TraitDiffRule", "smithy.api#TraitDiffRule"; "imported root")]
#[test_case("use smithy.api#TraitDiffRule\n", "TraitDiffRule$change", "smithy.api#TraitDiffRule$change"; "imported member")]
fn resolves_private_prelude_trait_arguments_in_defining_namespace(
    import: &str,
    reference: &str,
    expected: &str,
) {
    let source =
        format!("namespace smithy.api\n{import}@trait document note\n@note({reference}) string S");
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("test", &doc)]).unwrap();
    assert_eq!(
        model.traits["smithy.api#S"]["smithy.api#note"],
        Value::String(expected.into())
    );
}

#[test_case("apply TraitDiffRule @documentation(\"extra\")", "TraitDiffRule", &DiagnosticKind::ImmutablePrelude("smithy.api#TraitDiffRule".into()); "apply to shape")]
#[test_case("apply TraitDiffRule$change @documentation(\"extra\")", "TraitDiffRule$change", &DiagnosticKind::ImmutablePrelude("smithy.api#TraitDiffRule$change".into()); "apply to member")]
#[test_case("@TraitDiffRule string S", "TraitDiffRule", &DiagnosticKind::NotATrait("smithy.api#TraitDiffRule".into()); "use as trait")]
#[test_case("apply TraitDiffRule$missing @documentation(\"extra\")", "TraitDiffRule$missing", &DiagnosticKind::UnknownApplyTarget("smithy.api#TraitDiffRule$missing".into()); "apply to missing member")]
fn diagnoses_imported_private_prelude_applications(
    body: &str,
    reference: &str,
    expected: &DiagnosticKind,
) {
    let import = "smithy.api#TraitDiffRule";
    let source = format!("namespace smithy.api\nuse {import}\n{body}");
    let doc = parse_document(&source).unwrap();
    let files = [("test", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("expected a single application diagnostic");
    };
    assert_eq!(&error.kind, expected);
    assert_eq!(error.primary.source, "test");
    assert_eq!(&source[error.primary.span.clone()], reference);
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "test");
    assert_eq!(&source[related.span.clone()], import);
    let first = assemble(&files).unwrap_err();
    assert_eq!(first, error.clone().into());
}

#[test_case(
    "defs#Data", "@Data", "Data", &[DiagnosticKind::NotATrait("defs#Data".into())];
    "imported user data is not a trait"
)]
#[test_case(
    "defs#Missing", "@note(Missing)", "Missing", &[
        DiagnosticKind::UnknownImport("defs#Missing".into()),
        DiagnosticKind::UnknownTraitValueTarget("defs#Missing".into()),
    ];
    "unresolved imported argument"
)]
#[test_case(
    "defs#Missing", "@note(Missing$field)", "Missing$field", &[
        DiagnosticKind::UnknownImport("defs#Missing".into()),
        DiagnosticKind::UnknownTraitValueTarget("defs#Missing$field".into()),
    ];
    "qualified argument with unresolved import"
)]
#[test_case(
    "defs#Data", "@note(Data$field)", "Data$field", &[
        DiagnosticKind::UnknownTraitValueTarget("defs#Data$field".into()),
    ];
    "missing member of resolved import"
)]
#[test_case(
    "smithy.api#TraitDiffRule", "@note(TraitDiffRule)", "TraitDiffRule", &[
        DiagnosticKind::UnknownImport("smithy.api#TraitDiffRule".into()),
        DiagnosticKind::UnknownTraitValueTarget("smithy.api#TraitDiffRule".into()),
    ];
    "private prelude argument outside defining namespace"
)]
fn preserves_trait_reference_import_spans(
    import: &str,
    annotation: &str,
    reference: &str,
    expected: &[DiagnosticKind],
) {
    let source = format!("{HEADER}use {import}\n@trait document note\n{annotation} string S");
    let caller = parse_document(&source).unwrap();
    let defs = parse_document("namespace defs\nstring Data").unwrap();
    let report = assemble_with_diagnostics(&[("caller", &caller), ("defs", &defs)]);
    assert!(report.model.is_none());
    assert!(report.diagnostics.iter().map(|d| &d.kind).eq(expected));
    let error = report.diagnostics.last().unwrap();
    assert_eq!(error.primary.source, "caller");
    assert_eq!(&source[error.primary.span.clone()], reference);
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "caller");
    assert_eq!(&source[related.span.clone()], import);
    if let [missing_import, _] = report.diagnostics.as_slice() {
        assert_eq!(&missing_import.primary, related);
    }
}

#[test_case("@t string S\n/// trailing", &[
    (DiagnosticKind::UnknownTrait("example.traits#t".into()), "t"),
    (DiagnosticKind::DanglingDocumentation, "/// trailing"),
]; "annotation before trailing warning")]
#[test_case("structure S {\n a: Missing\n /// orphan\n\n @t b: String\n}\napply S @t", &[
    (DiagnosticKind::UnknownTarget("example.traits#Missing".into()), "Missing"),
    (DiagnosticKind::DanglingDocumentation, "/// orphan"),
    (DiagnosticKind::UnknownTrait("example.traits#t".into()), "t"),
    (DiagnosticKind::UnknownTrait("example.traits#t".into()), "t"),
]; "target before later member and apply")]
#[test_case("structure S { x: Missing }\n/// trailing", &[
    (DiagnosticKind::UnknownTarget("example.traits#Missing".into()), "Missing"),
    (DiagnosticKind::DanglingDocumentation, "/// trailing"),
]; "target before trailing documentation")]
#[test_case("string Data\n@Data @Missing string S", &[
    (DiagnosticKind::NotATrait("example.traits#Data".into()), "Data"),
    (DiagnosticKind::UnknownTrait("example.traits#Missing".into()), "Missing"),
]; "deferred user trait before unknown trait")]
#[test_case("structure S {\n @t\n /// late\n a: Missing\n}", &[
    (DiagnosticKind::UnknownTrait("example.traits#t".into()), "t"),
    (DiagnosticKind::DanglingDocumentation, "/// late"),
    (DiagnosticKind::UnknownTarget("example.traits#Missing".into()), "Missing"),
]; "member prefix warning before target")]
#[test_case("/// orphan\n\nuse other#Missing\n@t string S\nstring S", &[
    (DiagnosticKind::DuplicateShape("example.traits#S".into()), "S"),
    (DiagnosticKind::UnknownImport("other#Missing".into()), "other#Missing"),
    (DiagnosticKind::DanglingDocumentation, "/// orphan"),
    (DiagnosticKind::UnknownTrait("example.traits#t".into()), "t"),
]; "declaration and import precedence")]
fn reports_trait_diagnostics_in_syntax_order(body: &str, expected: &[(DiagnosticKind, &str)]) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let files = [("test", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let actual: Vec<_> = report
        .diagnostics
        .iter()
        .map(|diagnostic| {
            (
                diagnostic.kind.clone(),
                &source[diagnostic.primary.span.clone()],
            )
        })
        .collect();
    assert_eq!(actual, expected);
    assert_eq!(
        assemble(&files).unwrap_err().span,
        report.diagnostics[0].primary.span
    );
}

#[test]
fn reports_first_file_target_before_second_file_import() {
    let first = format!("{HEADER}structure S {{ x: Missing }}");
    let a = parse_document(&first).unwrap();
    let b = parse_document("namespace other\nuse other#Missing").unwrap();
    let files = [("a", &a), ("b", &b)];
    let report = assemble_with_diagnostics(&files);
    let [target, import] = report.diagnostics.as_slice() else {
        panic!("expected target then import");
    };
    assert_eq!(target.primary.source, "a");
    assert_eq!(
        target.kind,
        DiagnosticKind::UnknownTarget("example.traits#Missing".into())
    );
    assert_eq!(import.primary.source, "b");
    assert_eq!(
        import.kind,
        DiagnosticKind::UnknownImport("other#Missing".into())
    );
    assert_eq!(assemble(&files).unwrap_err().span, target.primary.span);
}

#[test]
fn stops_at_first_target_before_lowering_later_tag_arrays() {
    let first = format!("{HEADER}structure S {{ m: Missing }}");
    let target = parse_document(&first).unwrap();
    let tags = "\"tag\",".repeat(16_384);
    let application = parse_document(&format!("{HEADER}apply S @tags([{tags}])")).unwrap();
    let names: Vec<_> = (0..64).map(|index| format!("tags-{index}")).collect();
    let files: Vec<_> = std::iter::once(("first", &target))
        .chain(names.iter().map(|name| (name.as_str(), &application)))
        .collect();
    let error = assemble(&files).unwrap_err();
    assert_eq!(error.source, "first");
    assert_eq!(&first[error.span], "Missing");
}

#[test_case("mixin", ""; "unused mixin without operations")]
#[test_case("mixin", "operation Read { input: Request }\nstructure Request {}"; "unused mixin with an operation")]
#[test_case("input", ""; "unused input")]
#[test_case("output", ""; "unused output")]
#[test_case("trait", ""; "unused trait definition")]
#[test_case("private", ""; "unused private")]
#[test_case("error", ""; "unused error")]
fn stops_at_first_target_before_lowering_relationship_arrays(marker: &str, operation: &str) {
    let local_traits = "\"smithy.api#documentation\",".repeat(16_384);
    let application = format!("@{marker}(localTraits: [{local_traits}])");
    check_unused_relationships(operation, &application);
}

#[test_case("trait"; "unused trait annotations")]
#[test_case("input"; "unused input annotations")]
fn stops_before_resolving_unused_annotation_blocks(marker: &str) {
    let annotations = format!("@{marker}\n").repeat(16_384);
    check_unused_relationships("", &format!("{{\n{annotations}}}"));
}

fn check_unused_relationships(operation: &str, annotations: &str) {
    let first = format!("{HEADER}structure S {{ m: Missing }}");
    let target = parse_document(&first).unwrap();
    let application = parse_document(&format!("{HEADER}apply T {annotations}")).unwrap();
    let declaration = parse_document(&format!("{HEADER}structure T {{}}\n{operation}")).unwrap();
    // Reuse the parsed application to stress lowering independently of parsing.
    let mut files = vec![("first", &target), ("declaration", &declaration)];
    files.extend(std::iter::repeat_n(("apply", &application), 64));
    let error = assemble(&files).unwrap_err();
    assert_eq!(error.source, "first");
    assert_eq!(&first[error.span], "Missing");
}

#[test_case("input", false; "unresolvable input is absent")]
#[test_case("output", true; "later resolvable output is visible")]
#[test_case("trait", true; "later resolvable trait is visible")]
fn relationship_presence_requires_resolvable_trait_values(marker: &str, has_later_marker: bool) {
    let first = format!("{HEADER}structure S {{ m: T }}\nstructure T {{}}");
    let middle = format!("{HEADER}apply T @{marker}(extra: [Missing])");
    let last = if has_later_marker {
        format!("{HEADER}apply T @{marker}")
    } else {
        HEADER.into()
    };
    let first = parse_document(&first).unwrap();
    let middle = parse_document(&middle).unwrap();
    let last = parse_document(&last).unwrap();
    let files = [("first", &first), ("middle", &middle), ("last", &last)];
    let report = assemble_with_diagnostics(&files);
    let kinds: Vec<_> = report.diagnostics.iter().map(|d| d.kind.clone()).collect();
    let unresolved = DiagnosticKind::UnknownTraitValueTarget("example.traits#Missing".into());
    let mut expected = match marker {
        "output" => vec![
            DiagnosticKind::InvalidMemberTarget("example.traits#T".into()),
            unresolved,
        ],
        "trait" => vec![
            DiagnosticKind::TraitTarget("example.traits#T".into()),
            unresolved,
        ],
        _ => vec![unresolved],
    };
    let trait_id = format!("smithy.api#{marker}");
    if has_later_marker {
        expected.push(DiagnosticKind::TraitConflict {
            target: "example.traits#T".into(),
            trait_id: trait_id.clone(),
        });
    }
    expected.push(DiagnosticKind::UnknownTraitField(
        "example.traits#T".into(),
        trait_id,
        "$.extra".into(),
    ));
    assert_eq!(kinds, expected);
    assert_eq!(
        assemble(&files).unwrap_err(),
        report.diagnostics[0].clone().into()
    );
}

#[test_case("@mixin(localTraits: [\"smithy.api#documentation\"])", true; "equal values coalesce")]
#[test_case("@mixin", false; "different values retain the first location")]
fn deferred_mixin_preserves_cross_file_application_order(annotation: &str, valid: bool) {
    let source = format!("{HEADER}apply T @mixin(localTraits: [\"smithy.api#documentation\"])");
    let application = parse_document(&source).unwrap();
    let definition_source =
        format!("{HEADER}@documentation(\"local\") {annotation} structure T {{}}");
    let definition = parse_document(&definition_source).unwrap();
    let files = [("apply", &application), ("definition", &definition)];
    if valid {
        let model = assemble(&files).unwrap();
        assert_eq!(
            model.traits["example.traits#T"]["smithy.api#mixin"],
            Value::Object(BTreeMap::from([(
                "localTraits".into(),
                Value::Array(vec![Value::String("smithy.api#documentation".into())]),
            )]))
        );
    } else {
        let report = assemble_with_diagnostics(&files);
        let [finding] = report.diagnostics.as_slice() else {
            panic!("{report:?}");
        };
        assert_eq!(
            finding.kind,
            DiagnosticKind::TraitConflict {
                target: "example.traits#T".into(),
                trait_id: "smithy.api#mixin".into(),
            }
        );
        assert_eq!(finding.primary.source, "definition");
        assert_eq!(&definition_source[finding.primary.span.clone()], annotation);
        let related = finding.related.as_ref().unwrap();
        assert_eq!(related.source, "apply");
        assert_eq!(
            &source[related.span.clone()],
            &source[source.find('@').unwrap()..]
        );
        assert_eq!(assemble(&files).unwrap_err(), finding.clone().into());
    }
}

#[test]
fn rejects_duplicate_decoded_argument() {
    let source = include_str!("../../fixtures/traits/duplicate.smithy");
    let error = parse_document(source).unwrap_err();
    assert_eq!(error.message, "duplicate object key");
    assert_eq!(&source[error.span], r#""m\u0069n""#);
}

#[test_case(r#"@t("\q" // key
:0)"#, r#""\q""#, "expected identifier or quoted key"; "shorthand key")]
#[test_case(r#"@t("\q")"#, r#""\q""#, "invalid string literal"; "positional string")]
#[test_case("@t(a#B:0)", ":", "expected ) after trait value"; "qualified ID is not a key")]
#[test_case("@t(x:1e, /// : café\r\n \"unterminated", "1e", "expected node value"; "invalid exponent before unrelated quote")]
fn preserves_trait_argument_errors(annotation: &str, bad: &str, message: &str) {
    let source = format!("{HEADER}{annotation} string S");
    let error = parse_document(&source).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(&source[error.span], bad);
}

#[test_case("@t(1, ", "2", ") string S"; "two positional")]
#[test_case("@t(x: true, ", "1", ") string S"; "mixed arguments")]
#[test_case("@t(x:", ")", " string S"; "missing value")]
#[test_case("@t(42", "", ""; "missing close")]
#[test_case("@t ", "(", ") string S"; "space before parentheses")]
#[test_case("@", " ", "t string S"; "space after at")]
#[test_case("@t ", "apply", " S @t"; "annotated apply")]
#[test_case("apply S", "@", "t"; "missing target separator")]
#[test_case("apply S$", " ", "@t"; "missing member name")]
#[test_case("apply S @a ", "@", "b"; "second singular trait")]
#[test_case("apply S { ", "string", " T }"; "declaration in block")]
#[test_case("structure S { @t ", "}", ""; "missing member")]
#[test_case("@tstring ", "S", ""; "trait ID consumes shape keyword")]
#[test_case("structure S { @ta", ":", " String }"; "trait ID consumes member name")]
#[test_case("apply S @t\n", "use", " a#T"; "late import")]
fn rejects_invalid_traits(before: &str, bad: &str, after: &str) {
    let prefix = format!("{HEADER}{before}");
    let error = parse_document(&format!("{prefix}{bad}{after}")).unwrap_err();
    assert_eq!(error.span, prefix.len()..prefix.len() + bad.len());
}

#[test_case("@t()string S"; "shape after closing paren")]
#[test_case("structure S { @t()a: String }"; "member after closing paren")]
fn accepts_traits_without_whitespace_at_token_boundaries(body: &str) {
    assert!(parse_document(&format!("{HEADER}{body}")).is_ok());
}

#[test]
fn requires_namespace_before_apply() {
    assert_eq!(parse_document("apply S @t").unwrap_err().span, 0..5);
}
