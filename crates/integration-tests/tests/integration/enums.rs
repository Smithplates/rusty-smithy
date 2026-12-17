use std::ops::Range;

use rusty_smithy_ast::{Node, NodeKind, ShapeKind, SpannedText, StatementKind, Target};
use rusty_smithy_interpreter::{
    DiagnosticKind, ENUM_VALUE, MetadataValue, ResolvedShape, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

const SOURCE: &str = include_str!("../../fixtures/enums/values.smithy");
const JAVA: &str = include_str!("../../fixtures/enums/model.json");
const HEADER: &str = "$version: \"2.0\"\nnamespace ns\n";

#[test]
fn matches_java_and_round_trips_member_order_and_traits() {
    let document = parse_document(SOURCE).unwrap();
    let model = assemble(&[("values.smithy", &document)]).unwrap();
    assert_eq!(to_json_ast(&model).unwrap(), JAVA);
    assert_eq!(from_json_ast(JAVA).unwrap(), model);
    let files = to_idl(&model).unwrap();
    let source = &files["example.enums.smithy"];
    assert!(source.contains("    RED\n"));
    assert!(source.contains("    BLUE = \"ocean\"\n"));
    let round_trip = parse_document(source).unwrap();
    assert_eq!(assemble(&[("output", &round_trip)]).unwrap(), model);
}

#[test]
fn rejects_integer_enum_map_key() {
    let source = SOURCE.replace("key: Color", "key: Offset");
    let doc = parse_document(&source).unwrap();
    let error = assemble(&[("map", &doc)]).unwrap_err();
    assert!(error.message.contains("map key"));
    assert_eq!(&source[error.span], "Offset");
}

#[test]
fn distinguishes_assignment_from_annotations_and_preserves_spelling() {
    let source =
        format!("{HEADER}intEnum N {{ @deprecated NegZero = -0, // comment\n @enumValue(1) ONE }}");
    let doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &doc.statements[2].kind else {
        panic!("expected shape")
    };
    let ShapeKind::Enum { members, .. } = &shape.kind else {
        panic!("expected enum")
    };
    assert_eq!(&source[members[0].span.clone()], "@deprecated NegZero = -0");
    let Target::EnumValue(Some(value)) = &members[0].target else {
        panic!("expected assignment")
    };
    assert_eq!(value.kind, NodeKind::Number("-0".into()));
    assert_eq!(members[1].target, Target::EnumValue(None));
    let model = assemble(&[("example", &doc)]).unwrap();
    assert_eq!(
        model.traits["ns#N$NegZero"][ENUM_VALUE],
        MetadataValue::Number("-0".into())
    );
}

#[test_case(true; "apply before declaration")]
#[test_case(false; "apply after declaration")]
fn applies_value_across_files(first: bool) {
    let defs = parse_document(&format!(
        "{HEADER}intEnum N {{ ZERO }}\nstructure Use {{ n: N }}"
    ))
    .unwrap();
    let apps = parse_document("$version: \"2.0\"\nmetadata ref = ns#N$ZERO\nnamespace other\nuse ns#N\napply N$ZERO @enumValue(0)").unwrap();
    let mut files = [("defs", &defs), ("apps", &apps)];
    if first {
        files.reverse();
    }
    let model = assemble(&files).unwrap();
    assert_eq!(
        model.traits["ns#N$ZERO"][ENUM_VALUE],
        MetadataValue::Number("0".into())
    );
    assert_eq!(
        model.metadata["ref"],
        MetadataValue::String("ns#N$ZERO".into())
    );
}

#[test_case("enum E { A = \"B\"\n}"; "rejected assignment")]
#[test_case("enum E { @enumValue(\"B\") A }"; "rejected annotation")]
#[test_case("intEnum E { C }"; "rejected missing integer")]
fn repeated_shape_keeps_rejected_enum_wires_separate(rejected: &str) {
    let first = format!("{HEADER}enum E {{ A B = \"B\"\n}}");
    let second = format!("{HEADER}{rejected}");
    let accepted = parse_document(&first).unwrap();
    let rejected = parse_document(&second).unwrap();
    let report = assemble_with_diagnostics(&[("first", &accepted), ("second", &rejected)]);
    assert!(report.model.is_none());
    let [extra @ .., error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    if second.contains("intEnum") {
        let [missing] = extra else {
            panic!("{report:?}");
        };
        assert_eq!(
            missing.kind,
            DiagnosticKind::InvalidEnumValue("ns#E$C".into(), "signed 32-bit integer")
        );
        assert_eq!(missing.primary.source, "second");
        assert_eq!(&second[missing.primary.span.clone()], "C");
    } else {
        assert!(extra.is_empty(), "{report:?}");
    }
    assert_eq!(error.kind, DiagnosticKind::IncompatibleShape("ns#E".into()));
    assert_eq!(error.primary.source, "second");
    assert_eq!(&second[error.primary.span.clone()], "E");
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "first");
    assert_eq!(&first[related.span.clone()], "E");
}

#[test_case(false, "A = \"B\"\n"; "incompatible assignment larger first")]
#[test_case(true, "A = \"B\"\n"; "incompatible assignment smaller first")]
#[test_case(false, "@enumValue(\"B\") A"; "incompatible annotation larger first")]
#[test_case(true, "@enumValue(\"B\") A"; "incompatible annotation smaller first")]
fn incompatible_enums_do_not_combine_wires(reverse: bool, smaller: &str) {
    let larger = parse_document(&format!("{HEADER}enum E {{ A B }}")).unwrap();
    let smaller = parse_document(&format!("{HEADER}enum E {{ {smaller} }}")).unwrap();
    let mut files = [("larger", &larger), ("smaller", &smaller)];
    assert!(assemble(&files[..1]).is_ok());
    assert!(assemble(&files[1..]).is_ok());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        conflict.kind,
        DiagnosticKind::IncompatibleShape("ns#E".into())
    );
    assert_eq!(conflict.primary.source, files[1].0);
    assert_eq!(conflict.related.as_ref().unwrap().source, files[0].0);
}

#[test_case(false; "compatible first wire first")]
#[test_case(true; "compatible second wire first")]
fn compatible_enums_check_the_merged_wires(reverse: bool) {
    let first_source = format!("{HEADER}enum E {{ A = \"wire\"\n B }}");
    let second_source = format!("{HEADER}enum E {{ A B = \"wire\"\n }}");
    let first = parse_document(&first_source).unwrap();
    let second = parse_document(&second_source).unwrap();
    let mut files = [("first", &first), ("second", &second)];
    assert!(assemble(&files[..1]).is_ok());
    assert!(assemble(&files[1..]).is_ok());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [duplicate] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateEnumValue("ns#E$B".into())
    );
    assert_eq!(duplicate.primary.source, "second");
    assert_eq!(&second_source[duplicate.primary.span.clone()], "\"wire\"");
    let related = duplicate.related.as_ref().unwrap();
    assert_eq!(related.source, "first");
    assert_eq!(&first_source[related.span.clone()], "\"wire\"");
}

#[test_case(false; "invalid occurrence first")]
#[test_case(true; "invalid occurrence last")]
fn incompatible_enums_preserve_independent_duplicate_wires(reverse: bool) {
    let invalid = parse_document(&format!(
        "{HEADER}enum E {{ A = \"wire\"\n B = \"wire\"\n }}"
    ))
    .unwrap();
    let smaller = parse_document(&format!("{HEADER}enum E {{ A }}")).unwrap();
    let control = assemble_with_diagnostics(&[("invalid", &invalid)]);
    let [duplicate] = control.diagnostics.as_slice() else {
        panic!("{control:?}");
    };
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateEnumValue("ns#E$B".into())
    );
    assert!(assemble(&[("smaller", &smaller)]).is_ok());
    let mut files = [("invalid", &invalid), ("smaller", &smaller)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [finding, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(finding, duplicate);
    assert_eq!(
        conflict.kind,
        DiagnosticKind::IncompatibleShape("ns#E".into())
    );
}

#[test_case(false; "incompatible wire applications first")]
#[test_case(true; "incompatible wire applications last")]
fn incompatible_enums_preserve_local_wire_trait_conflicts(reverse: bool) {
    let invalid = parse_document(&format!(
        "{HEADER}enum E {{ A = \"wire\"\n }}\napply E$A @enumValue(\"other\")"
    ))
    .unwrap();
    let larger = parse_document(&format!("{HEADER}enum E {{ A B }}")).unwrap();
    let control = assemble_with_diagnostics(&[("invalid", &invalid)]);
    let [trait_conflict] = control.diagnostics.as_slice() else {
        panic!("{control:?}");
    };
    assert_eq!(
        trait_conflict.kind,
        DiagnosticKind::TraitConflict {
            target: "ns#E$A".into(),
            trait_id: "smithy.api#enumValue".into(),
        }
    );
    let mut files = [("invalid", &invalid), ("larger", &larger)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [local, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(local, trait_conflict);
    assert_eq!(
        conflict.kind,
        DiagnosticKind::IncompatibleShape("ns#E".into())
    );
}

#[test_case(false, false; "direct larger provider first")]
#[test_case(true, false; "direct smaller provider first")]
#[test_case(false, true; "transitive larger provider first")]
#[test_case(true, true; "transitive smaller provider first")]
fn unique_enum_uses_selected_provider_wires(reverse: bool, transitive: bool) {
    let larger =
        parse_document(&format!("{HEADER}@mixin enum Base {{ A = \"wire\"\n B }}")).unwrap();
    let (bridge, parent) = if transitive {
        ("@mixin enum Bridge with [Base] {}\n", "Bridge")
    } else {
        ("", "Base")
    };
    let consumer = parse_document(&format!(
        "{HEADER}@mixin enum Base {{ A }}\n{bridge}@default(\"A\") enum E with [{parent}] {{ C = \"wire\"\n }}"
    ))
    .unwrap();
    assert!(assemble(&[("consumer", &consumer)]).is_ok());
    let mut files = [("larger", &larger), ("consumer", &consumer)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [diagnostic] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        diagnostic.kind,
        DiagnosticKind::IncompatibleShape("ns#Base".into())
    );
}

#[test_case(false; "inherited duplicate first")]
#[test_case(true; "inherited duplicate last")]
fn inherited_duplicate_enum_wire_links_to_provider_assignment(reverse: bool) {
    let base_source = format!("{HEADER}@mixin enum Base {{ A = \"wire\"\n }}");
    let annotated_source = format!("{HEADER}enum E with [Base] {{ B = \"wire\"\n }}");
    let base = parse_document(&base_source).unwrap();
    let annotated = parse_document(&annotated_source).unwrap();
    let other = parse_document(&format!("{HEADER}enum E {{ A }}")).unwrap();
    let mut files = [
        ("base", &base),
        ("annotated", &annotated),
        ("other", &other),
    ];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [duplicate, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        conflict.kind,
        DiagnosticKind::IncompatibleShape("ns#E".into())
    );
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateEnumValue("ns#E$B".into())
    );
    assert_eq!(duplicate.primary.source, "annotated");
    assert_eq!(
        &annotated_source[duplicate.primary.span.clone()],
        "\"wire\""
    );
    let related = duplicate.related.as_ref().unwrap();
    assert_eq!(related.source, "base");
    assert_eq!(&base_source[related.span.clone()], "\"wire\"");
}

#[test_case([0, 1, 2]; "incompatible enum first")]
#[test_case([2, 1, 0]; "incompatible enum last")]
#[test_case([1, 0, 2]; "incompatible enum between compatible repeats")]
#[test_case([0, 2, 1]; "incompatible enum first with reversed repeats")]
fn compatible_enum_wires_merge_independently_of_first_definition(order: [usize; 3]) {
    let incompatible = parse_document(&format!("{HEADER}enum E {{ A }}")).unwrap();
    let first_source = format!("{HEADER}enum E {{ A = \"wire\"\n B }}");
    let second_source = format!("{HEADER}enum E {{ A B = \"wire\"\n }}");
    let first = parse_document(&first_source).unwrap();
    let second = parse_document(&second_source).unwrap();
    let files = [
        ("incompatible", &incompatible),
        ("a", &first),
        ("b", &second),
    ];
    let report = assemble_with_diagnostics(&order.map(|index| files[index]));
    let (conflicts, local): (Vec<_>, Vec<_>) =
        report.diagnostics.into_iter().partition(|diagnostic| {
            diagnostic.kind == DiagnosticKind::IncompatibleShape("ns#E".into())
        });
    assert_eq!(
        conflicts.len(),
        if order[0] == 0 { 2 } else { 1 },
        "{conflicts:?}"
    );
    let [duplicate] = local.as_slice() else {
        panic!("{local:?}");
    };
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateEnumValue("ns#E$B".into())
    );
    assert_eq!(duplicate.primary.source, "b");
    assert_eq!(&second_source[duplicate.primary.span.clone()], "\"wire\"");
    let related = duplicate.related.as_ref().unwrap();
    assert_eq!(related.source, "a");
    assert_eq!(&first_source[related.span.clone()], "\"wire\"");
}

#[test_case(false, false; "local apply with smaller enum first")]
#[test_case(true, false; "local apply with larger enum first")]
#[test_case(false, true; "shared apply with smaller enum first")]
#[test_case(true, true; "shared apply before larger enum")]
fn enum_wire_apply_uses_effective_member_ids(reverse: bool, shared: bool) {
    let smaller = parse_document(&format!("{HEADER}enum E {{ A }}")).unwrap();
    let application = r#"apply E$B @enumValue("A")"#;
    let local = if shared { "" } else { application };
    let larger = parse_document(&format!("{HEADER}enum E {{ A B }}\n{local}")).unwrap();
    let applied = parse_document(&format!("{HEADER}{application}")).unwrap();
    let mut files = vec![("smaller", &smaller), ("larger", &larger)];
    if shared {
        files.push(("applied", &applied));
    }
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [duplicate, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        conflict.kind,
        DiagnosticKind::IncompatibleShape("ns#E".into())
    );
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateEnumValue("ns#E$B".into())
    );
    assert_eq!(
        duplicate.primary.source,
        if shared { "applied" } else { "larger" }
    );
    assert_eq!(duplicate.related.as_ref().unwrap().source, "larger");
}

#[test_case(false; "smaller apply first")]
#[test_case(true; "smaller apply last")]
fn enum_wire_apply_cannot_use_another_occurrences_member(reverse: bool) {
    let smaller = parse_document(&format!(
        "{HEADER}enum E {{ A }}\napply E$B @enumValue(\"A\")"
    ))
    .unwrap();
    let larger = parse_document(&format!("{HEADER}enum E {{ A B }}")).unwrap();
    let mut files = [("smaller", &smaller), ("larger", &larger)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [unknown, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        unknown.kind,
        DiagnosticKind::UnknownApplyTarget("ns#E$B".into())
    );
    assert_eq!(unknown.primary.source, "smaller");
    assert_eq!(
        conflict.kind,
        DiagnosticKind::IncompatibleShape("ns#E".into())
    );
}

#[test_case(false; "compatible local wire then shared wire")]
#[test_case(true; "compatible shared wire then local wire")]
fn compatible_enum_repeats_merge_complementary_applied_wires(reverse: bool) {
    let first = parse_document(&format!("{HEADER}enum E {{ A = \"wire\"\n B }}")).unwrap();
    let second = parse_document(&format!("{HEADER}enum E {{ A B }}")).unwrap();
    let applied = parse_document(&format!("{HEADER}apply E$B @enumValue(\"wire\")")).unwrap();
    let mut files = [
        ("first", &first),
        ("second", &second),
        ("applied", &applied),
    ];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [duplicate] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateEnumValue("ns#E$B".into())
    );
    assert_eq!(duplicate.primary.source, "applied");
    assert_eq!(duplicate.related.as_ref().unwrap().source, "first");
}

#[test_case([0, 1, 2]; "smaller first and shared wire last")]
#[test_case([0, 2, 1]; "smaller first and shared wire before assignment")]
#[test_case([1, 0, 2]; "larger first and shared wire last")]
#[test_case([2, 1, 0]; "shared wire before larger first")]
fn shared_enum_wire_conflicts_include_both_origins(order: [usize; 3]) {
    let smaller = parse_document(&format!("{HEADER}enum E {{ A }}")).unwrap();
    let assigned_source = format!("{HEADER}enum E {{ @enumValue(\"foo\") A B }}");
    let applied_source = format!("{HEADER}apply E$A @enumValue(\"bar\")");
    let assigned = parse_document(&assigned_source).unwrap();
    let applied = parse_document(&applied_source).unwrap();
    let files = [
        ("smaller", &smaller),
        ("assigned", &assigned),
        ("applied", &applied),
    ];
    let report = assemble_with_diagnostics(&order.map(|index| files[index]));
    let [trait_conflict, shape_conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        shape_conflict.kind,
        DiagnosticKind::IncompatibleShape("ns#E".into())
    );
    assert_eq!(
        trait_conflict.kind,
        DiagnosticKind::TraitConflict {
            target: "ns#E$A".into(),
            trait_id: "smithy.api#enumValue".into(),
        }
    );
    let related = trait_conflict.related.as_ref().unwrap();
    let (assigned, applied) =
        if order.iter().position(|&i| i == 1) < order.iter().position(|&i| i == 2) {
            (related, &trait_conflict.primary)
        } else {
            (&trait_conflict.primary, related)
        };
    assert_eq!(assigned.source, "assigned");
    assert_eq!(
        &assigned_source[assigned.span.clone()],
        "@enumValue(\"foo\")"
    );
    assert_eq!(applied.source, "applied");
    assert_eq!(&applied_source[applied.span.clone()], "@enumValue(\"bar\")");
}

#[test_case(false; "shared wire applied last")]
#[test_case(true; "shared wire applied first")]
fn shared_enum_wire_reports_conflicts_in_each_group(reverse: bool) {
    let first = parse_document(&format!("{HEADER}enum E {{ @enumValue(\"one\") A }}")).unwrap();
    let second = parse_document(&format!("{HEADER}enum E {{ @enumValue(\"two\") A B }}")).unwrap();
    let applied = parse_document(&format!("{HEADER}apply E$A @enumValue(\"shared\")")).unwrap();
    let mut files = [
        ("first", &first),
        ("second", &second),
        ("applied", &applied),
    ];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [conflict_a, conflict_b, shape_conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        shape_conflict.kind,
        DiagnosticKind::IncompatibleShape("ns#E".into())
    );
    let mut assignments = Vec::new();
    for diagnostic in [conflict_a, conflict_b] {
        assert_eq!(
            diagnostic.kind,
            DiagnosticKind::TraitConflict {
                target: "ns#E$A".into(),
                trait_id: "smithy.api#enumValue".into(),
            }
        );
        let related = diagnostic.related.as_ref().unwrap();
        let (shared, assigned) = if reverse {
            (related, &diagnostic.primary)
        } else {
            (&diagnostic.primary, related)
        };
        assert_eq!(shared.source, "applied");
        assignments.push(assigned.source.as_str());
    }
    assignments.sort_unstable();
    assert_eq!(assignments, ["first", "second"]);
}

#[test_case(false; "inherited occurrence first")]
#[test_case(true; "inherited occurrence last")]
fn duplicate_with_inferred_wire_links_to_transitive_provider(reverse: bool) {
    let base_source = format!("{HEADER}@mixin enum Base {{ A }}");
    let base = parse_document(&base_source).unwrap();
    let bridge = parse_document(&format!("{HEADER}@mixin enum Bridge with [Base] {{}}")).unwrap();
    let consumer =
        parse_document(&format!("{HEADER}enum E with [Bridge] {{ B = \"A\"\n }}")).unwrap();
    let competing = parse_document(&format!("{HEADER}enum E {{ A }}")).unwrap();
    let mut files = [
        ("base", &base),
        ("bridge", &bridge),
        ("consumer", &consumer),
        ("competing", &competing),
    ];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [duplicate, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        conflict.kind,
        DiagnosticKind::IncompatibleShape("ns#E".into())
    );
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateEnumValue("ns#E$B".into())
    );
    assert_eq!(duplicate.primary.source, "consumer");
    let related = duplicate.related.as_ref().unwrap();
    assert_eq!(related.source, "base");
    assert_eq!(&base_source[related.span.clone()], "A");
}

#[test_case("enum E { A B }"; "inferred value")]
#[test_case("enum E { A = \"first\"\nB = \"second\"\n}"; "rejected assignment")]
#[test_case("intEnum E { A = 1\n@enumValue(2) B }"; "rejected annotation")]
fn repeated_enum_member_id_does_not_contribute_values(body: &str) {
    let source = format!("{HEADER}{body}");
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements[2].kind else {
        panic!("expected shape");
    };
    let ShapeKind::Enum { members, .. } = &mut shape.kind else {
        panic!("expected enum");
    };
    members[1].name.value = "A".into();

    let files = [("edited", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::MemberCaseConflict("ns#E$A".into(), "ns#E$A".into())
    );
    assert_eq!(error.primary.source, "edited");
    assert_eq!(&source[error.primary.span.clone()], "B");
    assert!(error.related.is_none());
    assert_eq!(assemble(&files).unwrap_err(), error.clone().into());
}

#[test_case("enum E { A A }", "duplicate member name", None; "string name")]
#[test_case("intEnum E { A = 1\nA = 2\n}", "duplicate member name", None; "integer name")]
#[test_case("enum E {}", "expected enum member", Some(37..38); "empty enum")]
#[test_case("enum E { A = #hex \"aa\"\n}", "tagged string literals require Smithy 2.1", None; "assignment respects tag gate")]
#[test_case("intEnum E {}", "expected enum member", Some(40..41); "empty int enum")]
#[test_case("enum E { A = \"x\" }", "expected a line break", None; "assignment before brace")]
#[test_case("intEnum E { A = 1, B = 2\n}", "expected a line break", None; "comma without break")]
fn rejects_syntax(body: &str, message: &str, expected_span: Option<Range<usize>>) {
    let error = parse_document(&format!("{HEADER}{body}")).unwrap_err();
    assert_eq!(error.message, message);
    if let Some(span) = expected_span {
        assert_eq!(error.span, span);
    }
}

#[test_case("enum E { A = 0\n}", "nonempty string"; "integer in string enum")]
#[test_case("enum E { A a }", "case-insensitive"; "case collision")]
#[test_case("enum E { A }\napply E$A @default(\"x\")", "default cannot apply"; "applied member default")]
#[test_case("enum E { A = \"\"\n}", "nonempty string"; "empty string")]
#[test_case("enum E { @enumValue(null) A }", "nonempty string"; "null annotation")]
#[test_case("enum E { A = true\n}", "nonempty string"; "boolean")]
#[test_case("intEnum E { A }", "signed 32-bit"; "absent integer")]
#[test_case("intEnum E { A = \"1\"\n}", "signed 32-bit"; "quoted integer")]
#[test_case("intEnum E { A = 1.0\n}", "signed 32-bit"; "decimal")]
#[test_case("intEnum E { A = 1e2\n}", "signed 32-bit"; "exponent")]
#[test_case("intEnum E { A = 2147483648\n}", "signed 32-bit"; "above maximum")]
#[test_case("intEnum E { A = 18446744073709551616\n}", "signed 32-bit"; "beyond Java long")]
#[test_case("intEnum E { @enumValue(-2147483649) A }", "signed 32-bit"; "below minimum")]
#[test_case("enum E { @enumValue(\"a\") A = \"b\"\n}", "conflicting trait"; "conflicting explicit values")]
fn rejects_invalid_values(body: &str, reason: &str) {
    let doc = parse_document(&format!("{HEADER}{body}")).unwrap();
    let error = assemble(&[("invalid", &doc)]).unwrap_err();
    assert!(error.message.contains(reason), "{error}");
}

#[test_case("enum E { A = Missing\nB = \"A\"\n}"; "assignment")]
#[test_case("enum E { @enumValue(Missing) A B = \"A\"\n}"; "annotation")]
#[test_case("enum E { A B = \"A\"\n}\napply E$A @smithy.api#enumValue(Missing)"; "apply")]
#[test_case("intEnum E { A = Missing\n}"; "integer assignment")]
fn failed_explicit_enum_value_is_not_inferred(body: &str) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("invalid", &doc)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::UnknownTraitValueTarget("ns#Missing".into())
    );
    assert_eq!(&source[error.primary.span.clone()], "Missing");
    assert!(error.related.is_none());
}

#[test]
fn failed_enum_value_keeps_other_duplicates() {
    let source = format!("{HEADER}enum E {{ A = Missing\nB = \"A\"\nC = \"A\"\n}}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("invalid", &doc)]);
    let [unresolved, duplicate] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(
        unresolved.kind,
        DiagnosticKind::UnknownTraitValueTarget(_)
    ));
    assert_eq!(
        duplicate.kind,
        DiagnosticKind::DuplicateEnumValue("ns#E$C".into())
    );
    let first = duplicate.related.as_ref().unwrap().span.start;
    assert!(source[..first].ends_with("B = "));
}

#[test_case("enum E { A B = \"\\u0041\"\n}", "A", "\"\\u0041\""; "decoded and inferred")]
#[test_case("intEnum E { A = -0\nB = 0\n}", "-0", "0"; "signed zero")]
#[test_case("enum E { A B }\napply E$B @enumValue(\"A\")", "A", "@enumValue(\"A\")"; "applied duplicate")]
#[test_case("@mixin enum M { A }\nenum E with [M] { B = \"A\"\n}", "A", "\"A\""; "inherited first value")]
#[test_case("@mixin enum M { BASE }\nenum E with [M] { A B }\napply E$B @enumValue(\"A\")", "A", "@enumValue(\"A\")"; "local first value and explicit apply after inheritance")]
fn locates_both_duplicate_values(body: &str, first: &str, second: &str) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("duplicates", &doc)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(&error.kind, DiagnosticKind::DuplicateEnumValue(id) if id == "ns#E$B"));
    assert_eq!(&source[error.primary.span.clone()], second);
    assert_eq!(&source[error.related.as_ref().unwrap().span.clone()], first);
}

#[test_case(true; "applications first")]
#[test_case(false; "declarations first")]
fn locates_duplicate_enum_value_across_files(applications_first: bool) {
    let definitions = format!("{HEADER}enum E {{ A = \"same\"\nB }}");
    let applications = "$version: \"2.0\"\nnamespace app\nuse ns#E\napply E$B @enumValue(\"same\")";
    let defs = parse_document(&definitions).unwrap();
    let apps = parse_document(applications).unwrap();
    let mut files = [("defs.smithy", &defs), ("apply.smithy", &apps)];
    if applications_first {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(report.model.is_none());
    assert_eq!(
        error.kind,
        DiagnosticKind::DuplicateEnumValue("ns#E$B".into())
    );
    assert_eq!(error.primary.source, "apply.smithy");
    assert_eq!(
        &applications[error.primary.span.clone()],
        "@enumValue(\"same\")"
    );
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "defs.smithy");
    assert_eq!(&definitions[related.span.clone()], "\"same\"");
}

#[test]
fn orders_enum_resolution_errors_with_other_file_findings() {
    let definitions = format!("{HEADER}enum E {{ A B = \"A\"\nC = UnknownAssignment\n}}");
    let applications = concat!(
        "$version: \"2.0\"\nnamespace app\nuse ns#E\nuse missing#Unused\n",
        "structure Before { member: UnknownMember }\n",
        "apply E$A @enumValue(UnknownApply)\n",
        "intEnum N { @enumValue(UnknownAnnotation) A }\n",
    );
    let defs = parse_document(&definitions).unwrap();
    let apps = parse_document(applications).unwrap();
    let files = [("defs.smithy", &defs), ("apply.smithy", &apps)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let findings: Vec<_> = report
        .diagnostics
        .iter()
        .map(|error| {
            let source = error.primary.source.as_str();
            let text = if source == "defs.smithy" {
                &definitions
            } else {
                applications
            };
            (source, &text[error.primary.span.clone()])
        })
        .collect();
    assert_eq!(
        findings,
        [
            ("defs.smithy", "UnknownAssignment"),
            ("apply.smithy", "missing#Unused"),
            ("apply.smithy", "UnknownMember"),
            ("apply.smithy", "UnknownApply"),
            ("apply.smithy", "UnknownAnnotation"),
        ]
    );
    let first = assemble(&files).unwrap_err();
    assert_eq!(first.source, "defs.smithy");
    assert_eq!(&definitions[first.span], "UnknownAssignment");
}

#[test_case(true, "expected enum member in ns#E", "E"; "empty enum")]
#[test_case(false, "expected smithy.api#Unit target for ns#E$A", "String"; "wrong target")]
fn rejects_mutated_enum_document(empty: bool, message: &str, token: &str) {
    let source = format!("{HEADER}enum E {{ A }}\nstring String");
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements[2].kind else {
        panic!("expected shape")
    };
    let ShapeKind::Enum { members, .. } = &mut shape.kind else {
        panic!("expected enum")
    };
    if empty {
        members.clear();
    } else {
        let start = source.find("String").unwrap();
        members[0].target = Target::Relative(SpannedText {
            value: "String".into(),
            span: start..source.len(),
        });
    }
    let error = assemble(&[("mutated", &doc)]).unwrap_err();
    assert_eq!(error.message, message);
    assert_eq!(&source[error.span], token);
}

#[test_case("enum E { A B = \"A\"\n}"; "invalid target does not infer a duplicate")]
#[test_case("intEnum E { A = 1\n}"; "invalid target does not require a value")]
fn skips_effective_value_checks_on_invalid_enum_target(body: &str) {
    let source = format!("{HEADER}{body}\nstructure S {{ value: String }}");
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements[2].kind else {
        panic!("expected shape")
    };
    let ShapeKind::Enum { members, .. } = &mut shape.kind else {
        panic!("expected enum")
    };
    let start = source.find("String").unwrap();
    let span = start..start + "String".len();
    members[0].target = Target::Relative(SpannedText {
        value: "String".into(),
        span: span.clone(),
    });

    let files = [("edited", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::InvalidEnumTarget("ns#E$A".into())
    );
    assert_eq!(error.primary.source, "edited");
    assert_eq!(error.primary.span, span);
    assert!(error.related.is_none());
    assert_eq!(assemble(&files).unwrap_err(), error.clone().into());
}

#[test_case(0, "A"; "invalid target on first spelling")]
#[test_case(1, "a"; "invalid target on colliding spelling")]
fn reports_invalid_enum_target_and_member_case_collision(index: usize, name: &str) {
    let source = format!("{HEADER}enum E {{ A a }}\nstructure S {{ value: smithy.api#String }}");
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements[2].kind else {
        panic!("expected shape")
    };
    let ShapeKind::Enum { members, .. } = &mut shape.kind else {
        panic!("expected enum")
    };
    let target = "smithy.api#String";
    let start = source.find(target).unwrap();
    members[index].target = Target::Absolute(SpannedText {
        value: target.into(),
        span: start..start + target.len(),
    });

    let report = assemble_with_diagnostics(&[("edited", &doc)]);
    assert!(report.model.is_none());
    let [invalid, collision] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        invalid.kind,
        DiagnosticKind::InvalidEnumTarget(format!("ns#E${name}"))
    );
    assert_eq!(invalid.primary.source, "edited");
    assert_eq!(&source[invalid.primary.span.clone()], target);
    assert_eq!(
        collision.kind,
        DiagnosticKind::MemberCaseConflict("ns#E$a".into(), "ns#E$A".into())
    );
    assert_eq!(collision.primary.source, "edited");
    assert_eq!(&source[collision.primary.span.clone()], "a");
}

#[test_case("enum E { @default(\"x\") A }\nstructure S { value: String }", true, "A"; "invalid target")]
#[test_case("enum E { A @default(\"x\") a }", false, "a"; "case collision")]
fn reports_illegal_default_on_invalid_enum_member(body: &str, invalid_target: bool, name: &str) {
    let source = format!("{HEADER}{body}");
    let mut doc = parse_document(&source).unwrap();
    let id = format!("ns#E${name}");
    let (first_kind, first_token) = if invalid_target {
        let StatementKind::Shape(shape) = &mut doc.statements[2].kind else {
            panic!("expected shape");
        };
        let ShapeKind::Enum { members, .. } = &mut shape.kind else {
            panic!("expected enum");
        };
        let start = source.find("String").unwrap();
        members[0].target = Target::Relative(SpannedText {
            value: "String".into(),
            span: start..start + "String".len(),
        });
        (DiagnosticKind::InvalidEnumTarget(id.clone()), "String")
    } else {
        (
            DiagnosticKind::MemberCaseConflict(id.clone(), "ns#E$A".into()),
            name,
        )
    };

    let files = [("invalid", &doc)];
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [first, default] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(first.kind, first_kind);
    assert_eq!(&source[first.primary.span.clone()], first_token);
    assert_eq!(default.kind, DiagnosticKind::InvalidDefaultTarget(id));
    assert_eq!(default.primary.source, "invalid");
    assert_eq!(&source[default.primary.span.clone()], name);
    let application = default.related.as_ref().unwrap();
    assert_eq!(application.source, "invalid");
    assert_eq!(&source[application.span.clone()], "@default(\"x\")");
    assert_eq!(assemble(&files).unwrap_err(), first.clone().into());
}

#[test_case("+1", 2; "leading plus")]
#[test_case("01", 2; "leading zero")]
#[test_case("-00", 2; "negative leading zero")]
#[test_case("+1", 1; "invalid spelling before duplicate check")]
fn rejects_invalid_integer_spelling_in_public_ast(spelling: &str, first: i32) {
    let source = format!("{HEADER}intEnum E {{ A = {first}\nB = 3\n}}");
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements[2].kind else {
        panic!("expected shape");
    };
    let ShapeKind::Enum { members, .. } = &mut shape.kind else {
        panic!("expected enum");
    };
    let Target::EnumValue(Some(value)) = &mut members[1].target else {
        panic!("expected assignment");
    };
    value.kind = NodeKind::Number(spelling.into());

    let report = assemble_with_diagnostics(&[("edited", &doc)]);
    assert!(report.model.is_none(), "{report:?}");
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::InvalidEnumValue("ns#E$B".into(), "signed 32-bit integer")
    );
    assert_eq!(error.primary.source, "edited");
    assert_eq!(&source[error.primary.span.clone()], "3");
    assert!(error.related.is_none());
}

#[test_case("1", "01", true; "valid annotation before leading zero assignment")]
#[test_case("1", "01", false; "leading zero annotation before valid assignment")]
#[test_case("0", "-00", true; "valid zero before negative leading zero")]
#[test_case("1", "+1", true; "leading plus before trait conflict")]
#[test_case("1", "1.0", true; "decimal before trait conflict")]
#[test_case("1", "1e0", false; "exponent before trait conflict")]
fn validates_explicit_integer_before_merging(integer: &str, invalid: &str, assignment: bool) {
    let (annotated, assigned) = if assignment {
        (integer, "2")
    } else {
        ("2", integer)
    };
    let source = format!("{HEADER}intEnum E {{ @enumValue({annotated}) A = {assigned}\n}}");
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements[2].kind else {
        panic!("expected shape");
    };
    let ShapeKind::Enum { members, .. } = &mut shape.kind else {
        panic!("expected enum");
    };
    let member = &mut members[0];
    let expected = if assignment {
        let Target::EnumValue(Some(node)) = &mut member.target else {
            panic!("expected assignment");
        };
        node.kind = NodeKind::Number(invalid.into());
        "2"
    } else {
        member.annotations.traits[0].value.as_mut().unwrap().kind =
            NodeKind::Number(invalid.into());
        "@enumValue(2)"
    };

    let report = assemble_with_diagnostics(&[("edited", &doc)]);
    assert!(report.model.is_none(), "{report:?}");
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::InvalidEnumValue("ns#E$A".into(), "signed 32-bit integer")
    );
    assert_eq!(error.primary.source, "edited");
    assert_eq!(&source[error.primary.span.clone()], expected);
    assert!(error.related.is_none());
}

#[test_case(true, " = 1\n"; "invalid apply before assignment")]
#[test_case(false, " = 1\n"; "invalid apply after assignment")]
#[test_case(true, ""; "invalid apply without fallback")]
fn validates_integer_enum_apply_before_merging(applications_first: bool, assignment: &str) {
    let declarations = format!("{HEADER}intEnum E {{ A{assignment} }}");
    let applications = concat!(
        "namespace other\nuse ns#E\n",
        "apply E$A @enumValue(1)\n",
        "structure Bad { member: Missing }\n",
    );
    let defs = parse_document(&declarations).unwrap();
    let mut apps = parse_document(applications).unwrap();
    let StatementKind::Apply { traits, .. } = &mut apps.statements[2].kind else {
        panic!("expected apply");
    };
    traits[0].value.as_mut().unwrap().kind = NodeKind::Number("01".into());
    let mut files = [("defs.smithy", &defs), ("apply.smithy", &apps)];
    if applications_first {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none(), "{report:?}");
    let [error, missing] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::InvalidEnumValue("ns#E$A".into(), "signed 32-bit integer")
    );
    assert_eq!(error.primary.source, "apply.smithy");
    assert_eq!(&applications[error.primary.span.clone()], "@enumValue(1)");
    assert!(error.related.is_none());
    assert_eq!(missing.primary.source, "apply.smithy");
    assert_eq!(&applications[missing.primary.span.clone()], "Missing");
    let first = assemble(&files).unwrap_err();
    assert_eq!(first.source, error.primary.source);
    assert_eq!(first.span, error.primary.span);
}

#[test_case("-0", "0"; "negative zero first")]
#[test_case("0", "-0"; "ordinary zero first")]
fn coalesces_valid_integer_enum_zero(first: &str, second: &str) {
    let source = format!("{HEADER}intEnum E {{ @enumValue({first}) A = {second}\n}}");
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("enum", &doc)]).unwrap();
    assert_eq!(
        model.traits["ns#E$A"][ENUM_VALUE],
        MetadataValue::Number(first.into())
    );
}

#[test]
fn locates_conflicting_valid_integer_enum_values() {
    let source = format!("{HEADER}intEnum E {{ @enumValue(1) A = 2\n}}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("enum", &doc)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::TraitConflict {
            target: "ns#E$A".into(),
            trait_id: ENUM_VALUE.into(),
        }
    );
    assert_eq!(error.primary.source, "enum");
    assert_eq!(&source[error.primary.span.clone()], "2");
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "enum");
    assert_eq!(&source[related.span.clone()], "@enumValue(1)");
}

#[test_case("union U { a: String }", None; "bare union")]
#[test_case("union U { a: String }", Some(NodeKind::String("assigned".into())); "assigned union")]
#[test_case("structure U { a: String }", None; "bare structure")]
#[test_case("list U { member: String }", Some(NodeKind::ShapeId("Missing".into())); "unresolved assignment is not lowered")]
#[test_case("map U { key: String value: String }", None; "bare map key")]
fn rejects_enum_targets_on_non_enums(body: &str, assignment: Option<NodeKind>) {
    let source = format!("{HEADER}{body}");
    let mut doc = parse_document(&source).unwrap();
    let assignment = assignment.map(|kind| {
        let start = source.find("String").unwrap();
        Node {
            kind,
            span: start..start + "String".len(),
        }
    });
    let StatementKind::Shape(shape) = &mut doc.statements[2].kind else {
        panic!("expected shape")
    };
    let (ShapeKind::Union { members, .. }
    | ShapeKind::Structure { members, .. }
    | ShapeKind::List { members, .. }
    | ShapeKind::Map { members, .. }) = &mut shape.kind
    else {
        panic!("expected non-enum aggregate")
    };
    let member = &mut members[0];
    let id = format!("ns#U${}", member.name.value);
    let span = assignment
        .as_ref()
        .map_or_else(|| member.name.span.clone(), |node| node.span.clone());
    member.target = Target::EnumValue(assignment);
    let report = assemble_with_diagnostics(&[("edited", &doc)]);
    assert!(report.model.is_none(), "{report:?}");
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(error.kind, DiagnosticKind::UnexpectedEnumValue(id));
    assert_eq!(error.primary.source, "edited");
    assert_eq!(error.primary.span, span);
}

#[test_case("enum", ""; "string enum")]
#[test_case("intEnum", " = 1\n"; "integer enum")]
fn rejects_index_shorthand_in_mutated_enum(kind: &str, assignment: &str) {
    let source = format!("{HEADER}{kind} E {{ A{assignment} }}");
    let mut doc = parse_document(&source).unwrap();
    let StatementKind::Shape(shape) = &mut doc.statements[2].kind else {
        panic!("expected shape")
    };
    let ShapeKind::Enum { members, .. } = &mut shape.kind else {
        panic!("expected enum")
    };
    let span = source.find(" A").unwrap() + 1;
    members[0].index = Some(SpannedText {
        value: "1".into(),
        span: span..span + 1,
    });
    let report = assemble_with_diagnostics(&[("edited", &doc)]);
    assert!(report.model.is_none(), "{report:?}");
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        DiagnosticKind::UnexpectedEnumIndex("ns#E$A".into())
    );
    assert_eq!(error.primary.source, "edited");
    assert_eq!(error.primary.span, span..span + 1);
}

#[test_case(true, "expected enum member in ns#E"; "empty enum")]
#[test_case(false, "expected smithy.api#Unit target for ns#E$A"; "wrong target")]
fn rejects_mutated_enum_model(empty: bool, message: &str) {
    let doc = parse_document(&format!("{HEADER}enum E {{ A }}")).unwrap();
    let mut model = assemble(&[("enum", &doc)]).unwrap();
    let Some(ResolvedShape::Enum(_, members)) = model.shapes.get_mut("ns#E") else {
        panic!("expected enum")
    };
    if empty {
        members.clear();
    } else {
        members[0].target = "smithy.api#String".into();
    }
    assert_eq!(to_json_ast(&model).unwrap_err(), message);
    assert_eq!(to_idl(&model).unwrap_err(), message);
    assert_eq!(
        model.validate_aggregates().unwrap_err().to_string(),
        message
    );
}

#[test_case("smithy.api#Unit", "ns#Offset", "expected smithy.api#Unit"; "wrong target")]
#[test_case("smithy.api#Unit", "ns#Missing", "expected smithy.api#Unit"; "unknown enum target")]
#[test_case("2147483647", "2147483648", "signed 32-bit"; "overflow")]
#[test_case("2147483647", "-2147483648", "duplicate enum value"; "duplicate integer")]
#[test_case("ocean", "RED", "duplicate enum value"; "duplicate string")]
#[test_case("\"BLUE\":", "\"red\":", "case-insensitive"; "case collision")]
#[test_case("smithy.api#documentation", "smithy.api#default", "default cannot apply"; "member default")]
#[test_case("target\":\"example.enums#Color", "target\":\"example.enums#Offset", "map key"; "integer enum as map key")]
#[test_case("\"smithy.api#enumValue\":0", "", "signed 32-bit"; "missing integer")]
fn validates_json_enums(original: &str, replacement: &str, reason: &str) {
    let error = from_json_ast(&JAVA.replacen(original, replacement, 1)).unwrap_err();
    assert!(error.contains(reason), "{error}");
}

#[test_case("enum"; "string enum")]
#[test_case("intEnum"; "integer enum")]
fn rejects_empty_json_enum(kind: &str) {
    let json =
        format!(r#"{{"smithy":"2.0","shapes":{{"ns#E":{{"type":"{kind}","members":{{}}}}}}}}"#);
    assert_eq!(
        from_json_ast(&json).unwrap_err(),
        "expected enum member in ns#E"
    );
}

#[test]
fn infers_omitted_string_trait_in_json() {
    let json = JAVA.replace(",\"smithy.api#enumValue\":\"RED\"", "");
    assert_eq!(to_json_ast(&from_json_ast(&json).unwrap()).unwrap(), JAVA);
}

#[test]
fn applies_json_enum_value_before_inference() {
    let json = r#"{"smithy":"2.0","shapes":{
        "ns#E$A":{"type":"apply","traits":{"smithy.api#enumValue":"applied"}},
        "ns#E":{"type":"enum","members":{
            "A":{"target":"smithy.api#Unit"},
            "B":{"target":"smithy.api#Unit"}
        }}
    }}"#;
    let model = from_json_ast(json).unwrap();
    assert_eq!(
        model.traits["ns#E$A"][ENUM_VALUE],
        MetadataValue::String("applied".into())
    );
    assert_eq!(
        model.traits["ns#E$B"][ENUM_VALUE],
        MetadataValue::String("B".into())
    );
}

#[test_case("@enumValue(\"x\") enum E { A }", "ns#E"; "enum root")]
#[test_case("@enumValue(\"x\") string S", "ns#S"; "simple root")]
#[test_case("structure S { @enumValue(\"x\") a: String }", "ns#S$a"; "structure member")]
#[test_case("union U { a: Unit }\napply U$a @enumValue(\"x\")", "ns#U$a"; "applied unit union member")]
fn rejects_enum_value_outside_enum_members(body: &str, target: &str) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("placement.smithy", &doc)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind.to_string(),
        format!("{ENUM_VALUE} cannot apply to {target}")
    );
    assert_eq!(error.primary.source, "placement.smithy");
    assert_eq!(&source[error.primary.span.clone()], "@enumValue(\"x\")");
}

#[test]
fn rejects_misplaced_enum_value_through_json_apply() {
    let json = r#"{"smithy":"2.0","shapes":{
        "ns#U":{"type":"union","members":{"a":{"target":"smithy.api#Unit"}}},
        "ns#U$a":{"type":"apply","traits":{"smithy.api#enumValue":"x"}}
    }}"#;
    let expected = format!("{ENUM_VALUE} cannot apply to ns#U$a");
    assert_eq!(from_json_ast(json).unwrap_err(), expected);
}

#[test_case(true; "JSON writer")]
#[test_case(false; "IDL writer")]
fn writers_reject_misplaced_enum_value(json: bool) {
    let source = format!("{HEADER}union U {{ a: Unit }}");
    let doc = parse_document(&source).unwrap();
    let mut model = assemble(&[("placement.smithy", &doc)]).unwrap();
    drop(
        model
            .traits
            .entry("ns#U$a".into())
            .or_default()
            .insert(ENUM_VALUE.into(), MetadataValue::String("x".into())),
    );
    let error = if json {
        to_json_ast(&model).unwrap_err()
    } else {
        to_idl(&model).unwrap_err()
    };
    assert_eq!(error, format!("{ENUM_VALUE} cannot apply to ns#U$a"));
}
