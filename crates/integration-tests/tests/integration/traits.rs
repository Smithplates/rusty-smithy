use std::ops::Range;

use rusty_smithy_ast::{NodeKind, ShapeKind, StatementKind};
use rusty_smithy_interpreter::{
    DiagnosticKind, MetadataValue as Value, Severity, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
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
        let [rejected] = remaining else {
            panic!("{report:?}")
        };
        assert_eq!(
            rejected.kind,
            DiagnosticKind::MixinKind("example.traits#Marker".into())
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
#[test_case("", "Bad Good", "clash: String", "Child"; "local collision")]
#[test_case(
    "@mixin structure Middle with [Early Bad Good] {}",
    "Middle", "", "Middle"; "transitive collision"
)]
fn rejected_mixin_collisions_keep_only_eligible_traits(
    middle: &str,
    parents: &str,
    local: &str,
    owner: &str,
) {
    let source = format!(
        "{HEADER}@trait(conflicts: [b]) structure a {{}}\n\
         @trait structure b {{}}\n\
         @mixin structure Early {{ clash: String }}\n\
         @mixin @a @output structure Bad {{ @required leaked: String, clash: Integer }}\n\
         @mixin structure Good {{ @required kept: String }}\n\
         {middle}\n\
         @b structure Child with [{parents}] {{ @recommended kept: String, {local} }}\n\
         apply Child$leaked @recommended\n\
         operation Op {{ input: Child }}"
    );
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("mixed", &doc)]);
    let [edge, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        edge.kind,
        DiagnosticKind::MixinConflict(format!("example.traits#{owner}$clash"))
    );
    assert_eq!(&source[edge.primary.span.clone()], "Bad");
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

#[test_case("Second", true; "distinct rejected target IDs")]
#[test_case("example.traits#First", false; "same rejected target ID")]
fn mixin_members_compare_canonical_target_ids(child_target: &str, collision: bool) {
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
        DiagnosticKind::InvalidMemberTarget(if collision {
            "example.traits#Second".into()
        } else {
            child_target.into()
        })
    );
    assert_eq!(
        edge.kind,
        if collision {
            DiagnosticKind::MixinConflict("example.traits#Child$x".into())
        } else {
            DiagnosticKind::ConflictingTraits {
                target: "example.traits#Child".into(),
                pairs: vec![("example.traits#a".into(), "example.traits#b".into())],
            }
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
    assert_eq!(&source[conflict.primary.span.clone()], "@a");
    assert!(conflict.related.is_none());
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
    let decoded = rusty_smithy_serialization::from_json_ast(&json);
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
#[test_case("Integer"; "colliding edge carries no privacy")]
fn only_eligible_edges_carry_privacy_to_downstream_mixins(target: &str) {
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
    if target == "String" {
        let [edge] = report.diagnostics.as_slice() else {
            panic!("{report:?}")
        };
        assert_eq!(
            edge.kind,
            DiagnosticKind::PrivateMixin("shared#Middle".into())
        );
    } else {
        let [edge, conflict] = report.diagnostics.as_slice() else {
            panic!("{report:?}")
        };
        assert_eq!(
            edge.kind,
            DiagnosticKind::MixinConflict("shared#Middle$x".into())
        );
        assert!(matches!(
            &conflict.kind,
            DiagnosticKind::ConflictingTraits { target, .. } if target == "example.traits#Child$x"
        ));
        assert_eq!(&child[conflict.primary.span.clone()], "@recommended");
        assert_eq!(
            &mixins[conflict.related.as_ref().unwrap().span.clone()],
            "@required"
        );
    }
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
    let error = rusty_smithy_serialization::from_json_ast(json).unwrap_err();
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
    let error = rusty_smithy_serialization::from_json_ast(json).unwrap_err();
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
    let error = rusty_smithy_serialization::from_json_ast(json).unwrap_err();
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
        rusty_smithy_serialization::from_json_ast(json).unwrap_err(),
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
        rusty_smithy_serialization::from_json_ast(json).unwrap_err(),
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

#[test_case("1e:", "1", "e"; "bare exponent marker as key")]
#[test_case("1E2:", "1", "E2"; "unsigned exponent as key")]
#[test_case("-1.5E2, // key\n:", "-1.5", "E2"; "trivia before key colon")]
#[test_case("1E2next:", "1E2", "next"; "prefer viable exponent")]
#[test_case("1e+2 next:", "1e+2", "next"; "signed exponent")]
fn parses_exponents_at_shorthand_key_boundaries(pair: &str, number: &str, key: &str) {
    let source = format!("{HEADER}@t(x:{pair}true) string S");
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
    assert_eq!(value.kind, NodeKind::Number(number.into()));
    assert_eq!(&source[value.span.clone()], number);
    assert_eq!(second.value, key);
    assert_eq!(&source[second.span.clone()], key);
    assert_eq!(flag.kind, NodeKind::Boolean(true));
}

#[test_case("@t(x:", "1e", ")"; "incomplete shorthand exponent")]
#[test_case("@t(x:", "1e+", ":true)"; "incomplete signed exponent")]
#[test_case("@t(x:", "01E2", ":true)"; "leading zero")]
#[test_case("@t(x:[", "1e", ":true])"; "nested array exponent")]
#[test_case("@t({x:1E2", ":", "true})"; "explicit object requires separator")]
fn rejects_malformed_numbers_and_non_shorthand_boundaries(before: &str, bad: &str, after: &str) {
    let prefix = format!("{HEADER}{before}");
    let error = parse_document(&format!("{prefix}{bad}{after} string S")).unwrap_err();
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

#[test_case("tags", "[]"; "list")]
#[test_case("notes", "[]"; "custom list")]
#[test_case("attrs", "{}"; "custom map")]
#[test_case("note", "{}"; "structure")]
#[test_case("marker", "null"; "document")]
fn omitted_trait_matches_explicit_value(id: &str, value: &str) {
    let source = format!(
        "{HEADER}@{id}\nstring A\n@{id}()\nstring B\n@{id}({value})\nstring C\n\
         structure note {{}}\napply note @trait\n@trait document marker\n\
         @trait list notes {{ member: String }}\n@trait map attrs {{ key: String value: String }}"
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

#[test]
fn conflicting_documentation_reports_both_sources() {
    let first = format!("{HEADER}/// café\nstring S");
    let second = format!("{HEADER}apply S @documentation(\"other\")");
    let a = parse_document(&first).unwrap();
    let b = parse_document(&second).unwrap();
    let report = assemble_with_diagnostics(&[("a", &a), ("b", &b)]);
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
    assert_eq!(&first[original.span.clone()], "/// café");
    assert_eq!(error.primary.source, "b");
    assert_eq!(
        &second[error.primary.span.clone()],
        "@documentation(\"other\")"
    );
}

#[test_case("@t string S\n/// trailing", &[
    (DiagnosticKind::UnknownTrait("example.traits#t".into()), "t"),
    (DiagnosticKind::DanglingDocumentation, "/// trailing"),
]; "annotation before trailing warning")]
#[test_case("structure S {\n a: Missing\n /// orphan\n\n @t b: String\n}\napply S @t", &[
    (DiagnosticKind::DanglingDocumentation, "/// orphan"),
    (DiagnosticKind::UnknownTrait("example.traits#t".into()), "t"),
    (DiagnosticKind::UnknownTrait("example.traits#t".into()), "t"),
    (DiagnosticKind::UnknownTarget("example.traits#Missing".into()), "Missing"),
]; "member and apply before target validation")]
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
fn rejects_duplicate_decoded_argument() {
    let source = include_str!("../../fixtures/traits/duplicate.smithy");
    let error = parse_document(source).unwrap_err();
    assert_eq!(error.message, "duplicate object key");
    assert_eq!(&source[error.span], r#""m\u0069n""#);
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
#[test_case("apply S @t\n", "use", " a#T"; "late import")]
fn rejects_invalid_traits(before: &str, bad: &str, after: &str) {
    let prefix = format!("{HEADER}{before}");
    let error = parse_document(&format!("{prefix}{bad}{after}")).unwrap_err();
    assert_eq!(error.span, prefix.len()..prefix.len() + bad.len());
}

#[test]
fn requires_namespace_before_apply() {
    assert_eq!(parse_document("apply S @t").unwrap_err().span, 0..5);
}
