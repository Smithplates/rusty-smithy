use std::collections::HashMap;

use rusty_smithy_interpreter::{
    Diagnostic, DiagnosticKind as Kind, IntroducedBindings, MetadataValue, ResolvedShape,
    SourceRange, assemble, assemble_with_diagnostics,
};
use rusty_smithy_parser::parse_document;
use rusty_smithy_serialization::{from_json_ast, to_idl, to_json_ast};
use test_case::test_case;

const HEADER: &str = "$version: \"2.0\"\nnamespace example\n";

#[test_case("String", "Missing", "other", false; "missing alternative cannot reject primary")]
#[test_case("Integer", "Missing", "other", true; "missing alternative cannot rescue primary")]
#[test_case("Missing", "Integer", "first", false; "alternative mismatch cannot override primary recovery")]
fn isolates_selector_recovery(primary: &str, alternative: &str, unknown: &str, rejected: bool) {
    let source = format!(
        "{HEADER}@trait(selector: \"member:test(> string)\") structure mark {{}}\nstructure I {{ @mark value: {primary} }}"
    );
    let first = parse_document(&source).unwrap();
    let other = parse_document(&format!("{HEADER}structure I {{ value: {alternative} }}")).unwrap();
    let report = assemble_with_diagnostics(&[("first", &first), ("other", &other)]);
    let mut errors = report.diagnostics.iter();
    let missing = errors.next().unwrap();
    assert_eq!(missing.kind, Kind::UnknownTarget("example#Missing".into()));
    assert_eq!(missing.primary.source, unknown);
    assert_eq!(
        errors.next().unwrap().kind,
        Kind::IncompatibleShape("example#I".into())
    );
    if rejected {
        let error = errors.next().unwrap();
        assert!(
            matches!(&error.kind, Kind::InvalidTraitTarget { target, .. } if target == "example#I$value")
        );
        assert_eq!(error.primary.source, "first");
        assert_eq!(&source[error.primary.span.clone()], "@mark");
    }
    assert_eq!(errors.next(), None, "{report:?}");
}

#[test_case([0, 1, 2]; "ABC")]
#[test_case([0, 2, 1]; "ACB")]
#[test_case([1, 0, 2]; "BAC")]
#[test_case([1, 2, 0]; "BCA")]
#[test_case([2, 0, 1]; "CAB")]
#[test_case([2, 1, 0]; "CBA")]
fn unanchored_mixin_default_uses_the_consumers_target(order: [usize; 3]) {
    compare_default_with_conflict(
        &[
            ("mixin", "@mixin structure M {x: K = 1\n}"),
            ("consumer", "@default(1) integer K\nstructure S with [M] {}"),
            ("string", "string K"),
        ],
        &order,
        2,
        "example#K",
        None,
    );
}

const DEFAULT_BRIDGE: &str = "@mixin structure M {x: K}\n@mixin structure Bridge with [M] {}";
const DEFAULT_CONSUMER: &str = "@default(1) integer K\nstructure S with [Bridge] {}";

#[test_case([0, 1, 2, 3]; "ABCD")]
#[test_case([0, 1, 3, 2]; "ABDC")]
#[test_case([0, 2, 1, 3]; "ACBD")]
#[test_case([0, 2, 3, 1]; "ACDB")]
#[test_case([0, 3, 1, 2]; "ADBC")]
#[test_case([0, 3, 2, 1]; "ADCB")]
#[test_case([1, 0, 2, 3]; "BACD")]
#[test_case([1, 0, 3, 2]; "BADC")]
#[test_case([1, 2, 0, 3]; "BCAD")]
#[test_case([1, 2, 3, 0]; "BCDA")]
#[test_case([1, 3, 0, 2]; "BDAC")]
#[test_case([1, 3, 2, 0]; "BDCA")]
#[test_case([2, 0, 1, 3]; "CABD")]
#[test_case([2, 0, 3, 1]; "CADB")]
#[test_case([2, 1, 0, 3]; "CBAD")]
#[test_case([2, 1, 3, 0]; "CBDA")]
#[test_case([2, 3, 0, 1]; "CDAB")]
#[test_case([2, 3, 1, 0]; "CDBA")]
#[test_case([3, 0, 1, 2]; "DABC")]
#[test_case([3, 0, 2, 1]; "DACB")]
#[test_case([3, 1, 0, 2]; "DBAC")]
#[test_case([3, 1, 2, 0]; "DBCA")]
#[test_case([3, 2, 0, 1]; "DCAB")]
#[test_case([3, 2, 1, 0]; "DCBA")]
fn unanchored_external_default_survives_transitive_inheritance(order: [usize; 4]) {
    compare_default_with_conflict(
        &[
            ("mixins", DEFAULT_BRIDGE),
            ("consumer", DEFAULT_CONSUMER),
            ("string", "string K"),
            ("applied", "apply M$x @default(1)"),
        ],
        &order,
        2,
        "example#K",
        None,
    );
}

#[test_case([0, 1, 2, 3], 1; "application anchors the integer group")]
#[test_case([2, 3, 0, 1], 2; "matching application, string competitor first")]
fn compatible_external_default_keeps_its_explicit_target_group(
    order: [usize; 4],
    conflicts: usize,
) {
    compare_defaults_with_conflicts(
        &[
            ("mixins", DEFAULT_BRIDGE),
            ("consumer", DEFAULT_CONSUMER),
            ("string", "string K"),
            ("applied", "integer K\napply M$x @default(1)"),
        ],
        &order,
        2,
        ("example#K", conflicts),
        None,
    );
}

#[test_case([1, 0, 2]; "integer consumer first")]
#[test_case([2, 0, 1]; "incompatible application first")]
fn incompatible_external_default_cannot_supply_the_consumers_group(order: [usize; 3]) {
    let mixins = parse_document(&format!("{HEADER}{DEFAULT_BRIDGE}")).unwrap();
    let consumer = parse_document(&format!("{HEADER}{DEFAULT_CONSUMER}")).unwrap();
    let applied = parse_document(&format!("{HEADER}string K\napply M$x @default(\"s\")")).unwrap();
    let files = [
        ("mixins", &mixins),
        ("consumer", &consumer),
        ("applied", &applied),
    ];
    let string_consumer =
        parse_document(&format!("{HEADER}structure S with [Bridge] {{}}")).unwrap();
    assert!(assemble(&[files[0], files[2], ("consumer", &string_consumer)]).is_ok());
    let control = assemble_with_diagnostics(&files[..2]);
    let kind = Kind::DefaultMismatch("example#S$x".into());
    let expected = control
        .diagnostics
        .iter()
        .find(|d| d.kind == kind)
        .unwrap_or_else(|| panic!("{control:?}"));
    let report = assemble_with_diagnostics(&order.map(|i| files[i]));
    assert_eq!(report.diagnostics.len(), 2, "{report:?}");
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.kind == Kind::IncompatibleShape("example#K".into())),
        "{report:?}"
    );
    assert!(report.diagnostics.contains(expected), "{report:?}");
}

#[test_case([0, 1, 2, 3]; "integer consumer before competitor")]
#[test_case([3, 2, 0, 1]; "integer consumer after competitor")]
fn selected_consumer_validates_a_differing_unanchored_default(order: [usize; 4]) {
    let mixins = parse_document(&format!("{HEADER}{DEFAULT_BRIDGE}")).unwrap();
    let consumer_text = format!("{HEADER}{DEFAULT_CONSUMER}");
    let consumer = parse_document(&consumer_text).unwrap();
    let string = parse_document(&format!("{HEADER}string K")).unwrap();
    let applied = parse_document(&format!("{HEADER}apply M$x @default(2)")).unwrap();
    let files = [
        ("mixins", &mixins),
        ("consumer", &consumer),
        ("string", &string),
        ("applied", &applied),
    ];
    let control = assemble_with_diagnostics(&[files[0], files[1], files[3]]);
    let kind = Kind::DefaultMismatch("example#S$x".into());
    let expected = control
        .diagnostics
        .iter()
        .find(|d| d.kind == kind)
        .unwrap_or_else(|| panic!("{control:?}"));
    assert_eq!(&consumer_text[expected.primary.span.clone()], "S");
    assert_eq!(
        &consumer_text[expected.related.as_ref().unwrap().span.clone()],
        "@default(1)"
    );
    let report = assemble_with_diagnostics(&order.map(|i| files[i]));
    let (conflicts, defaults): (Vec<_>, Vec<_>) = report
        .diagnostics
        .iter()
        .partition(|d| d.kind == Kind::IncompatibleShape("example#K".into()));
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(defaults, [expected], "{report:?}");
}

#[test_case([0, 1, 2, 3]; "consumer before unresolved application")]
#[test_case([3, 2, 0, 1]; "unresolved application before consumer")]
fn unresolved_unanchored_default_defers_the_consumers_missing_default(order: [usize; 4]) {
    compare_default_with_conflict(
        &[
            ("mixins", DEFAULT_BRIDGE),
            ("consumer", DEFAULT_CONSUMER),
            ("string", "string K"),
            ("applied", "apply M$x @default(Missing)"),
        ],
        &order,
        2,
        "example#K",
        Some(&Kind::UnknownTraitValueTarget("example#Missing".into())),
    );
}

#[test_case([0, 1, 2], "integer", false; "integer ABC")]
#[test_case([0, 2, 1], "integer", false; "integer ACB")]
#[test_case([1, 0, 2], "integer", false; "integer BAC")]
#[test_case([1, 2, 0], "integer", false; "integer BCA")]
#[test_case([2, 0, 1], "integer", false; "integer CAB")]
#[test_case([2, 1, 0], "integer", false; "integer CBA")]
#[test_case([0, 1, 2], "string", false; "inverse ABC")]
#[test_case([0, 2, 1], "string", false; "inverse ACB")]
#[test_case([1, 0, 2], "string", false; "inverse BAC")]
#[test_case([1, 2, 0], "string", false; "inverse BCA")]
#[test_case([2, 0, 1], "string", false; "inverse CAB")]
#[test_case([2, 1, 0], "string", false; "inverse CBA")]
#[test_case([0, 1, 2], "integer", true; "transitive ABC")]
#[test_case([0, 2, 1], "integer", true; "transitive ACB")]
#[test_case([1, 0, 2], "integer", true; "transitive BAC")]
#[test_case([1, 2, 0], "integer", true; "transitive BCA")]
#[test_case([2, 0, 1], "integer", true; "transitive CAB")]
#[test_case([2, 1, 0], "integer", true; "transitive CBA")]
fn inherited_member_default_uses_the_consumers_target_group(
    order: [usize; 3],
    target: &str,
    transitive: bool,
) {
    const BRIDGE: &str = "\n@mixin structure Bridge with [M] {}";
    let integer = parse_document(&format!(
        "{HEADER}@default(1) integer K\n@mixin structure M {{x: K = 1\n}}"
    ))
    .unwrap();
    let bridge = if transitive { BRIDGE } else { "" };
    let string = parse_document(&format!(
        "{HEADER}string K\n@mixin structure M {{x: K}}{bridge}"
    ))
    .unwrap();
    let parent = if transitive { "Bridge" } else { "M" };
    let consumer = parse_document(&format!(
        "{HEADER}{target} K\nstructure S with [{parent}] {{}}"
    ))
    .unwrap();
    let files = [
        ("integer", &integer),
        ("string", &string),
        ("consumer", &consumer),
    ];
    if transitive {
        let isolated = parse_document(&format!(
            "{HEADER}{target} K{BRIDGE}\nstructure S with [Bridge] {{}}"
        ))
        .unwrap();
        assert!(assemble(&[files[0], ("consumer", &isolated)]).is_ok());
    } else {
        let provider = usize::from(target == "string");
        assert!(assemble(&[files[provider], files[2]]).is_ok());
    }
    let report = assemble_with_diagnostics(&order.map(|i| files[i]));
    let minority = usize::from(target == "integer");
    assert_eq!(
        report
            .diagnostics
            .iter()
            .map(|d| &d.kind)
            .collect::<Vec<_>>(),
        vec![&Kind::IncompatibleShape("example#K".into()); 1 + usize::from(order[0] == minority)],
        "{report:?}"
    );
}

#[test_case([0, 1, 2]; "integer provider first")]
#[test_case([1, 0, 2]; "string provider first")]
fn inherited_integer_default_still_validates_in_the_matching_consumer(order: [usize; 3]) {
    let integer_text = format!("{HEADER}integer K\n@mixin structure M {{x: K = \"bad\"\n}}");
    let consumer_text = format!("{HEADER}integer K\nstructure S with [M] {{}}");
    let integer = parse_document(&integer_text).unwrap();
    let string = parse_document(&format!("{HEADER}string K\n@mixin structure M {{x: K}}")).unwrap();
    let consumer = parse_document(&consumer_text).unwrap();
    let files = [
        ("integer", &integer),
        ("string", &string),
        ("consumer", &consumer),
    ];
    let expected = [
        ("integer", "example#M$x", &integer_text, "\"bad\""),
        ("consumer", "example#S$x", &consumer_text, "S"),
    ];
    let control = assemble_with_diagnostics(&[files[0], files[2]]);
    assert_eq!(control.diagnostics.len(), expected.len(), "{control:?}");
    let report = assemble_with_diagnostics(&order.map(|i| files[i]));
    let (conflicts, defaults): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|d| d.kind == Kind::IncompatibleShape("example#K".into()));
    assert_eq!(
        conflicts.len(),
        1 + usize::from(order[0] == 1),
        "{conflicts:?}"
    );
    assert_eq!(defaults.len(), expected.len(), "{defaults:?}");
    for (source, id, text, token) in expected {
        let kind = Kind::InvalidDefaultValue(id.into());
        let diagnostic = defaults
            .iter()
            .find(|d| d.kind == kind)
            .unwrap_or_else(|| panic!("{defaults:?}"));
        assert!(control.diagnostics.contains(diagnostic));
        assert_eq!(diagnostic.primary.source, source);
        assert_eq!(&text[diagnostic.primary.span.clone()], token);
    }
}

const INHERITING_K: &str = "@mixin @default(1) integer Base\n\
    @mixin integer M with [Base]\n\
    integer K with [M]\n\
    structure S {x: K}";
const PLAIN_M: &str = "@mixin integer M";

#[test_case([0, 1], false; "inheriting provider first")]
#[test_case([1, 0], false; "plain provider first")]
#[test_case([0, 1], true; "transitive inheriting provider first")]
#[test_case([1, 0], true; "transitive plain provider first")]
fn unique_target_inherits_defaults_from_its_selected_mixin(order: [usize; 2], transitive: bool) {
    let inheriting = if transitive {
        INHERITING_K.replace(
            "integer K with [M]",
            "@mixin integer Bridge with [M]\ninteger K with [Bridge]",
        )
    } else {
        INHERITING_K.to_owned()
    };
    compare_default_with_conflict(
        &[("inheriting", &inheriting), ("plain", PLAIN_M)],
        &order,
        1,
        "example#M",
        Some(&Kind::DefaultMismatch("example#S$x".into())),
    );
}

#[test_case([0, 1, 2], "1"; "matching ABC")]
#[test_case([0, 2, 1], "1"; "matching ACB")]
#[test_case([1, 0, 2], "1"; "matching BAC")]
#[test_case([1, 2, 0], "1"; "matching BCA")]
#[test_case([2, 0, 1], "1"; "matching CAB")]
#[test_case([2, 1, 0], "1"; "matching CBA")]
#[test_case([0, 1, 2], "2"; "differing ABC")]
#[test_case([0, 2, 1], "2"; "differing ACB")]
#[test_case([1, 0, 2], "2"; "differing BAC")]
#[test_case([1, 2, 0], "2"; "differing BCA")]
#[test_case([2, 0, 1], "2"; "differing CAB")]
#[test_case([2, 1, 0], "2"; "differing CBA")]
#[test_case([0, 1, 2], "null"; "null ABC")]
#[test_case([0, 2, 1], "null"; "null ACB")]
#[test_case([1, 0, 2], "null"; "null BAC")]
#[test_case([1, 2, 0], "null"; "null BCA")]
#[test_case([2, 0, 1], "null"; "null CAB")]
#[test_case([2, 1, 0], "null"; "null CBA")]
fn ambiguous_mixin_application_only_defers_defaults_it_can_change(order: [usize; 3], value: &str) {
    let inheriting_text = format!("{HEADER}{INHERITING_K}");
    let inheriting = parse_document(&inheriting_text).unwrap();
    let plain = parse_document(&format!("{HEADER}{PLAIN_M}")).unwrap();
    let application = format!("@default({value})");
    let apply_text = format!("{HEADER}apply M {application}");
    let applied = parse_document(&apply_text).unwrap();
    let files = [
        ("inheriting", &inheriting),
        ("plain", &plain),
        ("applied", &applied),
    ];
    let control = assemble_with_diagnostics(&files[..1]);
    let [missing] = control.diagnostics.as_slice() else {
        panic!("{control:?}");
    };
    assert_eq!(missing.kind, Kind::DefaultMismatch("example#S$x".into()));
    assert_eq!(&inheriting_text[missing.primary.span.clone()], "x");

    if value == "null" {
        let plain_control = assemble_with_diagnostics(&files[1..]);
        let [invalid] = plain_control.diagnostics.as_slice() else {
            panic!("{plain_control:?}");
        };
        assert_eq!(invalid.kind, Kind::InvalidDefaultValue("example#M".into()));
        assert_eq!(&apply_text[invalid.primary.span.clone()], application);
    } else {
        assert!(assemble(&files[1..]).is_ok());
    }
    let report = assemble_with_diagnostics(&order.map(|i| files[i]));
    let (conflicts, defaults): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|d| d.kind == Kind::IncompatibleShape("example#M".into()));
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    let expected = if value == "1" {
        control.diagnostics
    } else {
        Vec::new()
    };
    assert_eq!(defaults, expected);
}

#[test_case([0, 1, 2, 3]; "ABCD")]
#[test_case([0, 1, 3, 2]; "ABDC")]
#[test_case([0, 2, 1, 3]; "ACBD")]
#[test_case([0, 2, 3, 1]; "ACDB")]
#[test_case([0, 3, 1, 2]; "ADBC")]
#[test_case([0, 3, 2, 1]; "ADCB")]
#[test_case([1, 0, 2, 3]; "BACD")]
#[test_case([1, 0, 3, 2]; "BADC")]
#[test_case([1, 2, 0, 3]; "BCAD")]
#[test_case([1, 2, 3, 0]; "BCDA")]
#[test_case([1, 3, 0, 2]; "BDAC")]
#[test_case([1, 3, 2, 0]; "BDCA")]
#[test_case([2, 0, 1, 3]; "CABD")]
#[test_case([2, 0, 3, 1]; "CADB")]
#[test_case([2, 1, 0, 3]; "CBAD")]
#[test_case([2, 1, 3, 0]; "CBDA")]
#[test_case([2, 3, 0, 1]; "CDAB")]
#[test_case([2, 3, 1, 0]; "CDBA")]
#[test_case([3, 0, 1, 2]; "DABC")]
#[test_case([3, 0, 2, 1]; "DACB")]
#[test_case([3, 1, 0, 2]; "DBAC")]
#[test_case([3, 1, 2, 0]; "DBCA")]
#[test_case([3, 2, 0, 1]; "DCAB")]
#[test_case([3, 2, 1, 0]; "DCBA")]
fn ambiguous_application_only_affects_eligible_member_groups(order: [usize; 4]) {
    let integer_text = format!("{HEADER}@default(1) integer K\nstructure S {{x: K}}");
    let integer = parse_document(&integer_text).unwrap();
    let string = parse_document(&format!("{HEADER}string K\nstructure S {{x: K}}")).unwrap();
    let larger = parse_document(&format!(
        "{HEADER}string K\nstructure S {{x: K, y: String}}"
    ))
    .unwrap();
    let applied = parse_document(&format!("{HEADER}string K\napply S$x @default(\"s\")")).unwrap();
    let files = [
        ("integer", &integer),
        ("string", &string),
        ("larger", &larger),
        ("applied", &applied),
    ];
    let isolated = assemble_with_diagnostics(&files[..1]);
    let [required] = isolated.diagnostics.as_slice() else {
        panic!("{isolated:?}");
    };
    assert_eq!(required.kind, Kind::DefaultMismatch("example#S$x".into()));
    assert_eq!(&integer_text[required.primary.span.clone()], "x");
    assert_eq!(
        &integer_text[required.related.as_ref().unwrap().span.clone()],
        "@default(1)"
    );
    assert!(assemble(&[files[1], files[3]]).is_ok());
    assert!(assemble(&[files[2], files[3]]).is_ok());

    let report = assemble_with_diagnostics(&order.map(|i| files[i]));
    let mut conflicts = HashMap::new();
    let mut defaults = Vec::new();
    for diagnostic in report.diagnostics {
        if let Kind::IncompatibleShape(id) = diagnostic.kind {
            *conflicts.entry(id).or_insert(0) += 1;
        } else {
            defaults.push(diagnostic);
        }
    }
    assert_eq!(conflicts.len(), 2, "{conflicts:?}");
    assert_eq!(conflicts["example#K"], if order[0] == 0 { 3 } else { 1 });
    assert_eq!(
        conflicts["example#S"],
        if order.into_iter().find(|&i| i != 3) == Some(2) {
            2
        } else {
            1
        }
    );
    assert_eq!(defaults, isolated.diagnostics);
}

#[test_case([0, 1, 2], "1"; "equal default ABC")]
#[test_case([0, 2, 1], "1"; "equal default ACB")]
#[test_case([1, 0, 2], "1"; "equal default BAC")]
#[test_case([1, 2, 0], "1"; "equal default BCA")]
#[test_case([2, 0, 1], "1"; "equal default CAB")]
#[test_case([2, 1, 0], "1"; "equal default CBA")]
#[test_case([0, 1, 2], "2"; "different default ABC")]
#[test_case([0, 2, 1], "2"; "different default ACB")]
#[test_case([1, 0, 2], "2"; "different default BAC")]
#[test_case([1, 2, 0], "2"; "different default BCA")]
#[test_case([2, 0, 1], "2"; "different default CAB")]
#[test_case([2, 1, 0], "2"; "different default CBA")]
#[test_case([0, 1, 2], "null"; "null default ABC")]
#[test_case([2, 1, 0], "null"; "null default CBA")]
fn ambiguous_root_application_only_masks_inheritance_it_can_change(order: [usize; 3], value: &str) {
    let integer_text = format!(
        "{HEADER}@mixin @default(1) integer Base\ninteger K with [Base]\nstructure S {{x: K}}"
    );
    let integer = parse_document(&integer_text).unwrap();
    let string = parse_document(&format!("{HEADER}string K")).unwrap();
    let apply_text = format!("{HEADER}apply K @default({value})");
    let applied = parse_document(&apply_text).unwrap();
    let files = [
        ("integer", &integer),
        ("string", &string),
        ("applied", &applied),
    ];
    let isolated = assemble_with_diagnostics(&files[..1]);
    let [required] = isolated.diagnostics.as_slice() else {
        panic!("{isolated:?}");
    };
    assert_eq!(required.kind, Kind::DefaultMismatch("example#S$x".into()));
    assert_eq!(&integer_text[required.primary.span.clone()], "x");
    let invalid_control = assemble_with_diagnostics(&files[1..]);
    let [invalid] = invalid_control.diagnostics.as_slice() else {
        panic!("{invalid_control:?}");
    };
    assert_eq!(invalid.kind, Kind::InvalidDefaultValue("example#K".into()));
    assert_eq!(
        &apply_text[invalid.primary.span.clone()],
        format!("@default({value})")
    );

    let report = assemble_with_diagnostics(&order.map(|i| files[i]));
    let (conflicts, defaults): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|diagnostic| diagnostic.kind == Kind::IncompatibleShape("example#K".into()));
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    let expected = if value == "1" {
        isolated.diagnostics
    } else {
        Vec::new()
    };
    assert_eq!(defaults, expected);
}

#[test_case([0, 1, 2]; "integer string application")]
#[test_case([0, 2, 1]; "integer application string")]
#[test_case([1, 0, 2]; "string integer application")]
#[test_case([1, 2, 0]; "string application integer")]
#[test_case([2, 0, 1]; "application integer string")]
#[test_case([2, 1, 0]; "application string integer")]
fn application_local_target_only_supplies_its_matching_member_group(order: [usize; 3]) {
    let integer_text = format!("{HEADER}@default(1) integer K\nstructure S {{x: K}}");
    let integer = parse_document(&integer_text).unwrap();
    let string = parse_document(&format!("{HEADER}string K\nstructure S {{x: K}}")).unwrap();
    let applied = parse_document(&format!("{HEADER}string K\napply S$x @default(\"s\")")).unwrap();
    let files = [
        ("integer", &integer),
        ("string", &string),
        ("applied", &applied),
    ];
    let control = assemble_with_diagnostics(&files[..1]);
    let [missing] = control.diagnostics.as_slice() else {
        panic!("{control:?}");
    };
    assert_eq!(missing.kind, Kind::DefaultMismatch("example#S$x".into()));
    assert_eq!(&integer_text[missing.primary.span.clone()], "x");
    assert_eq!(
        &integer_text[missing.related.as_ref().unwrap().span.clone()],
        "@default(1)"
    );
    assert!(assemble(&files[1..]).is_ok());

    let report = assemble_with_diagnostics(&order.map(|i| files[i]));
    let (conflicts, defaults): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|d| d.kind == Kind::IncompatibleShape("example#K".into()));
    assert_eq!(
        conflicts.len(),
        1 + usize::from(order[0] == 0),
        "{conflicts:?}"
    );
    assert_eq!(defaults, control.diagnostics);
}

#[test_case([0, 1]; "owner first")]
#[test_case([1, 0]; "application first")]
fn application_using_an_incompatible_target_does_not_supply_the_owners_default(order: [usize; 2]) {
    compare_default_with_conflict(
        &[
            ("owner", "@default(1) integer K\nstructure S {x: K}"),
            ("applied", "string K\napply S$x @default(\"s\")"),
        ],
        &order,
        1,
        "example#K",
        Some(&Kind::DefaultMismatch("example#S$x".into())),
    );
}

#[test_case([0, 1, 2]; "integer string application")]
#[test_case([0, 2, 1]; "integer application string")]
#[test_case([1, 0, 2]; "string integer application")]
#[test_case([1, 2, 0]; "string application integer")]
#[test_case([2, 0, 1]; "application integer string")]
#[test_case([2, 1, 0]; "application string integer")]
fn ambiguous_external_root_default_is_unavailable_to_its_consumers(order: [usize; 3]) {
    let integer = format!("{HEADER}integer K\nstructure S {{x: K}}");
    let applied = format!("{HEADER}apply K @default(1)");
    let (int_control, str_control) = unanchored_default_controls(order, &integer, &applied);
    let [missing] = int_control.as_slice() else {
        panic!("{int_control:?}");
    };
    assert_eq!(missing.kind, Kind::DefaultMismatch("example#S$x".into()));
    assert_eq!(&integer[missing.primary.span.clone()], "x");
    let root_default = missing.related.as_ref().unwrap();
    assert_eq!(root_default.source, "applied");
    assert_eq!(&applied[root_default.span.clone()], "@default(1)");
    let [invalid] = str_control.as_slice() else {
        panic!("{str_control:?}");
    };
    assert_eq!(invalid.kind, Kind::InvalidDefaultValue("example#K".into()));
    assert_eq!(&applied[invalid.primary.span.clone()], "@default(1)");
}

#[test_case([0, 1, 2]; "anchored root first")]
#[test_case([1, 0, 2]; "incompatible root first")]
fn ambiguous_root_application_does_not_mask_an_independent_root_default(order: [usize; 3]) {
    compare_default_with_conflict(
        &[
            ("owner", "@default(1) integer K\nstructure S {x: K}"),
            ("other", "string K"),
            ("applied", "apply K @default(1)"),
        ],
        &order,
        1,
        "example#K",
        Some(&Kind::DefaultMismatch("example#S$x".into())),
    );
}

#[test_case([0, 1, 2]; "integer string owner")]
#[test_case([0, 2, 1]; "integer owner string")]
#[test_case([1, 0, 2]; "string integer owner")]
#[test_case([1, 2, 0]; "string owner integer")]
#[test_case([2, 0, 1]; "owner integer string")]
#[test_case([2, 1, 0]; "owner string integer")]
fn member_default_without_a_target_anchor_does_not_use_the_canonical_kind(order: [usize; 3]) {
    let owner = format!("{HEADER}structure S {{x: K = 1\n}}");
    let (int_control, str_control) =
        unanchored_default_controls(order, &format!("{HEADER}integer K"), &owner);
    assert!(int_control.is_empty(), "{int_control:?}");
    let [invalid] = str_control.as_slice() else {
        panic!("{str_control:?}");
    };
    assert_eq!(
        invalid.kind,
        Kind::InvalidDefaultValue("example#S$x".into())
    );
    assert_eq!(invalid.primary.source, "applied");
    assert_eq!(&owner[invalid.primary.span.clone()], "1");
}

fn unanchored_default_controls(
    order: [usize; 3],
    integer: &str,
    applied: &str,
) -> (Vec<Diagnostic>, Vec<Diagnostic>) {
    let integer = parse_document(integer).unwrap();
    let string = parse_document(&format!("{HEADER}string K")).unwrap();
    let applied = parse_document(applied).unwrap();
    let files = [
        ("integer", &integer),
        ("string", &string),
        ("applied", &applied),
    ];
    let report = assemble_with_diagnostics(&order.map(|i| files[i]));
    let [conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(conflict.kind, Kind::IncompatibleShape("example#K".into()));
    (
        assemble_with_diagnostics(&[files[0], files[2]]).diagnostics,
        assemble_with_diagnostics(&files[1..]).diagnostics,
    )
}

#[test_case([0, 1, 2]; "default owner peer incompatible target")]
#[test_case([0, 2, 1]; "default owner incompatible target peer")]
#[test_case([1, 0, 2]; "peer default owner incompatible target")]
#[test_case([1, 2, 0]; "peer incompatible target default owner")]
#[test_case([2, 0, 1]; "incompatible target default owner peer")]
#[test_case([2, 1, 0]; "incompatible target peer default owner")]
fn compatible_owners_and_targets_share_the_member_default(order: [usize; 3]) {
    compare_defaults_with_conflicts(
        &[
            ("owner", "@default(1) integer K\nstructure S {x: K = 1\n}"),
            ("peer", "integer K\nstructure S {x: K}"),
            ("other", "string K"),
        ],
        &order,
        2,
        ("example#K", if order[0] == 2 { 2 } else { 1 }),
        None,
    );
}

#[test_case(false; "required integer first")]
#[test_case(true; "required integer last")]
fn compatible_owners_cannot_share_defaults_across_incompatible_targets(reverse: bool) {
    compare_default_with_conflict(
        &[
            ("integer", "@default(1) integer K\nstructure S {x: K}"),
            ("string", "string K\nstructure S {x: K = \"s\"\n}"),
        ],
        if reverse { &[1, 0] } else { &[0, 1] },
        1,
        "example#K",
        Some(&Kind::DefaultMismatch("example#S$x".into())),
    );
}

#[test_case([0, 1, 2], false; "integer string application")]
#[test_case([0, 2, 1], false; "integer application string")]
#[test_case([1, 0, 2], false; "string integer application")]
#[test_case([1, 2, 0], false; "string application integer")]
#[test_case([2, 0, 1], false; "application integer string")]
#[test_case([2, 1, 0], false; "application string integer")]
#[test_case([0, 1, 2], true; "integer string conflicting applications")]
#[test_case([0, 2, 1], true; "integer conflicting applications string")]
#[test_case([1, 0, 2], true; "string integer conflicting applications")]
#[test_case([1, 2, 0], true; "string conflicting applications integer")]
#[test_case([2, 0, 1], true; "conflicting applications integer string")]
#[test_case([2, 1, 0], true; "conflicting applications string integer")]
fn ambiguous_external_defaults_do_not_validate_against_a_canonical_owner(
    order: [usize; 3],
    conflicting: bool,
) {
    let integer_text = format!("{HEADER}@default(1) integer K\nstructure S {{x: K}}");
    let integer = parse_document(&integer_text).unwrap();
    let string = parse_document(&format!("{HEADER}structure S {{x: String}}")).unwrap();
    let mut source = format!("{HEADER}apply S$x @default(1)");
    if conflicting {
        source.push_str("\napply S$x @default(2)");
    }
    let applied = parse_document(&source).unwrap();
    let files = [
        ("integer", &integer),
        ("string", &string),
        ("applied", &applied),
    ];
    let missing = assemble_with_diagnostics(&files[..1]);
    let [required] = missing.diagnostics.as_slice() else {
        panic!("{missing:?}");
    };
    assert_eq!(required.kind, Kind::DefaultMismatch("example#S$x".into()));
    assert_eq!(&integer_text[required.primary.span.clone()], "x");
    assert_eq!(
        &integer_text[required.related.as_ref().unwrap().span.clone()],
        "@default(1)"
    );

    let invalid = assemble_with_diagnostics(&files[1..]);
    assert_eq!(
        invalid
            .diagnostics
            .iter()
            .filter(|d| d.kind == Kind::InvalidDefaultValue("example#S$x".into()))
            .count(),
        1 + usize::from(conflicting),
        "{invalid:?}"
    );
    let control = assemble_with_diagnostics(&[files[0], files[2]]);
    assert_eq!(
        control.diagnostics.len(),
        usize::from(conflicting),
        "{control:?}"
    );
    let trait_conflicts: Vec<_> = control
        .diagnostics
        .into_iter()
        .filter(|d| matches!(d.kind, Kind::TraitConflict { .. }))
        .collect();
    if let [conflict] = trait_conflicts.as_slice() {
        assert_eq!(&source[conflict.primary.span.clone()], "@default(2)");
        assert_eq!(
            &source[conflict.related.as_ref().unwrap().span.clone()],
            "@default(1)"
        );
    }
    let report = assemble_with_diagnostics(&order.map(|i| files[i]));
    let (conflicts, diagnostics): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|d| d.kind == Kind::IncompatibleShape("example#S".into()));
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(diagnostics, trait_conflicts);
}

#[test_case(false; "mixin default first")]
#[test_case(true; "mixin default last")]
fn checks_defaults_collected_during_mixin_root_preparation(reverse: bool) {
    compare_default_with_conflict(
        &[
            (
                "owner",
                "@mixin(localTraits: [default])\n@default(\"bad\") integer K",
            ),
            ("other", "string K"),
        ],
        if reverse { &[1, 0] } else { &[0, 1] },
        1,
        "example#K",
        Some(&Kind::InvalidDefaultValue("example#K".into())),
    );
}

#[test_case(false; "annotated unresolved elision first")]
#[test_case(true; "annotated unresolved elision last")]
fn default_rejection_does_not_filter_other_traits_on_an_unresolved_elision(reverse: bool) {
    let source = format!(
        "{HEADER}resource R {{identifiers: {{x: Missing}}}}\n\
         structure S for R {{@documentation(\"member\") @default(\"bad\") $x}}\n\
         apply S$x @documentation(\"application\")"
    );
    let annotated = parse_document(&source).unwrap();
    let other = parse_document(&format!(
        "{HEADER}resource T {{identifiers: {{x: Other}}}}\nstructure S for T {{$x}}"
    ))
    .unwrap();
    let mut files = [("annotated", &annotated), ("other", &other)];
    let isolated = assemble_with_diagnostics(&files[..1]);
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let kind = Kind::TraitConflict {
        target: "example#S$x".into(),
        trait_id: "smithy.api#documentation".into(),
    };
    let expected: Vec<_> = isolated
        .diagnostics
        .iter()
        .filter(|d| d.kind == kind)
        .collect();
    let actual: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.kind == kind)
        .collect();
    let [conflict] = expected.as_slice() else {
        panic!("{isolated:?}");
    };
    assert_eq!(actual, expected, "{report:?}");
    assert_eq!(
        &source[conflict.primary.span.clone()],
        "@documentation(\"application\")"
    );
    assert_eq!(
        &source[conflict.related.as_ref().unwrap().span.clone()],
        "@documentation(\"member\")"
    );
}

#[test_case(false, "structure S {y: Integer = \"bad\"\n}", Kind::InvalidDefaultValue; "invalid candidate last")]
#[test_case(true, "structure S {y: Integer = \"bad\"\n}", Kind::InvalidDefaultValue; "invalid candidate first")]
#[test_case(false, "@mixin @default(1) integer Base\ninteger K with [Base]\nstructure S {y: K}", Kind::DefaultMismatch; "missing inherited default last")]
#[test_case(true, "@mixin @default(1) integer Base\ninteger K with [Base]\nstructure S {y: K}", Kind::DefaultMismatch; "missing inherited default first")]
fn validates_defaults_on_members_present_in_only_one_occurrence(
    reverse: bool,
    owner: &str,
    kind: fn(String) -> Kind,
) {
    compare_default_with_conflict(
        &[("owner", owner), ("other", "structure S {x: String}")],
        if reverse { &[1, 0] } else { &[0, 1] },
        1,
        "example#S",
        Some(&kind("example#S$y".into())),
    );
}

#[test_case(false, "integer K", "@mixin @default(1) integer Base\ninteger K with [Base]"; "plain integer first")]
#[test_case(true, "integer K", "@mixin @default(1) integer Base\ninteger K with [Base]"; "mixin integer first")]
#[test_case(false, "list K {member: String}", "@default([]) list K {member: Integer}"; "plain list first")]
#[test_case(true, "list K {member: String}", "@default([]) list K {member: Integer}"; "defaulted incompatible list first")]
fn incompatible_targets_do_not_supply_defaults(reverse: bool, target: &str, other: &str) {
    let owner = format!("{target}\nstructure S {{x: K}}");
    compare_default_with_conflict(
        &[("owner", &owner), ("other", other)],
        if reverse { &[1, 0] } else { &[0, 1] },
        1,
        "example#K",
        None,
    );
}

#[test_case(false; "structure with list target first")]
#[test_case(true; "structure with list target last")]
fn compatible_target_occurrences_share_root_defaults(reverse: bool) {
    const SHARED: &str = "@default([]) list K {member: String}";
    let owner = format!("{HEADER}list K {{member: String}}\nstructure S {{x: K}}");
    let shared = format!("{HEADER}{SHARED}");
    let competing = format!("{HEADER}{SHARED}\nstructure S {{x: String}}");
    let owner = parse_document(&owner).unwrap();
    let control = parse_document(&shared).unwrap();
    let competing = parse_document(&competing).unwrap();
    let expected = assemble_with_diagnostics(&[("owner", &owner), ("shared", &control)]);
    let [mismatch] = expected.diagnostics.as_slice() else {
        panic!("{expected:?}");
    };
    assert_eq!(mismatch.kind, Kind::DefaultMismatch("example#S$x".into()));
    let related = mismatch.related.as_ref().unwrap();
    assert_eq!(related.source, "shared");
    assert_eq!(&shared[related.span.clone()], "@default([])");
    let mut files = [("owner", &owner), ("shared", &competing)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let (conflicts, defaults): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|d| d.kind == Kind::IncompatibleShape("example#S".into()));
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(defaults, expected.diagnostics);
}

#[test_case([0, 1, 2]; "shared default after inheriting occurrence")]
#[test_case([1, 0, 2]; "shared default before inheriting occurrence")]
fn shared_root_default_overrides_inheritance_on_compatible_occurrences(order: [usize; 3]) {
    compare_default_with_conflict(
        &[
            (
                "owner",
                "@mixin @default(\"bad\") integer Base\ninteger K with [Base]",
            ),
            ("shared", "@default(1) integer K with [Base]"),
            ("other", "string K"),
        ],
        &order,
        2,
        "example#K",
        Some(&Kind::InvalidDefaultValue("example#Base".into())),
    );
}

#[test_case(false, true; "rejected override first, accepted invalid default last")]
#[test_case(true, true; "accepted invalid default first, rejected override last")]
#[test_case(false, false; "rejected default first, accepted override last")]
#[test_case(true, false; "accepted override first, rejected default last")]
fn rejected_overrides_only_filter_defaults_in_their_own_file(
    accepted_first: bool,
    accepted_default: bool,
) {
    const BASE: &str = "@mixin structure M {x: Integer}\n";
    let rejected_default = if accepted_default { "" } else { " = \"bad\"\n" };
    let accepted_default = if accepted_default { " = \"bad\"\n" } else { "" };
    let rejected = format!("{HEADER}{BASE}structure S with [M] {{x: Missing{rejected_default}}}");
    let accepted = format!("{HEADER}{BASE}structure S with [M] {{x: Integer{accepted_default}}}");
    let rejected_doc = parse_document(&rejected).unwrap();
    let accepted_doc = parse_document(&accepted).unwrap();
    let mut files = [("rejected", &rejected_doc), ("accepted", &accepted_doc)];
    let rejected_only = assemble_with_diagnostics(&files[..1]);
    assert_eq!(rejected_only.diagnostics.len(), 1, "{rejected_only:?}");
    let unknown = &rejected_only.diagnostics[0];
    assert_eq!(unknown.kind, Kind::UnknownTarget("example#Missing".into()));
    assert_eq!(&rejected[unknown.primary.span.clone()], "Missing");
    let accepted_only = assemble_with_diagnostics(&files[1..]);
    if accepted_default.is_empty() {
        assert!(accepted_only.diagnostics.is_empty(), "{accepted_only:?}");
    } else {
        assert_eq!(accepted_only.diagnostics.len(), 1, "{accepted_only:?}");
        let invalid = &accepted_only.diagnostics[0];
        assert_eq!(
            invalid.kind,
            Kind::InvalidDefaultValue("example#S$x".into())
        );
        assert_eq!(&accepted[invalid.primary.span.clone()], "\"bad\"");
    }
    if accepted_first {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let (conflicts, diagnostics): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|d| d.kind == Kind::IncompatibleShape("example#S".into()));
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(
        diagnostics,
        [rejected_only.diagnostics, accepted_only.diagnostics].concat()
    );
}

#[test_case([0, 1, 2], "1", false; "owner application competitor")]
#[test_case([0, 2, 1], "1", false; "owner competitor application")]
#[test_case([1, 0, 2], "1", false; "application owner competitor")]
#[test_case([1, 2, 0], "1", false; "application competitor owner")]
#[test_case([2, 0, 1], "1", false; "competitor owner application")]
#[test_case([2, 1, 0], "1", false; "competitor application owner")]
#[test_case([0, 1, 2], "true", true; "invalid owner application competitor")]
#[test_case([0, 2, 1], "true", true; "invalid owner competitor application")]
#[test_case([1, 0, 2], "true", true; "invalid application owner competitor")]
#[test_case([1, 2, 0], "true", true; "invalid application competitor owner")]
#[test_case([2, 0, 1], "true", true; "invalid competitor owner application")]
#[test_case([2, 1, 0], "true", true; "invalid competitor application owner")]
fn external_apply_uses_the_only_occurrence_containing_its_member(
    order: [usize; 3],
    value: &str,
    invalid: bool,
) {
    let application = format!("apply S$y @default({value})");
    compare_default_with_conflict(
        &[
            ("owner", "structure S {y: Integer}"),
            ("applied", &application),
            ("other", "structure S {x: String}"),
        ],
        &order,
        2,
        "example#S",
        invalid
            .then(|| Kind::InvalidDefaultValue("example#S$y".into()))
            .as_ref(),
    );
}

#[test]
fn external_default_fallback_does_not_retarget_other_traits_in_the_block() {
    let source = format!("{HEADER}apply S$y {{ @required @smithy.api#default(true) }}");
    let applied = parse_document(&source).unwrap();
    let owner = parse_document(&format!("{HEADER}structure S {{y: Integer}}")).unwrap();
    let other = parse_document(&format!("{HEADER}structure S {{x: String}}")).unwrap();
    let control = assemble_with_diagnostics(&[("applied", &applied), ("owner", &owner)]);
    let [invalid] = control.diagnostics.as_slice() else {
        panic!("{control:?}");
    };
    assert_eq!(
        invalid.kind,
        Kind::InvalidDefaultValue("example#S$y".into())
    );
    let report =
        assemble_with_diagnostics(&[("other", &other), ("owner", &owner), ("applied", &applied)]);
    let [unknown, default, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(unknown.kind, Kind::UnknownApplyTarget("example#S$y".into()));
    assert_eq!(&source[unknown.primary.span.clone()], "S$y");
    assert_eq!(default, invalid);
    assert_eq!(conflict.kind, Kind::IncompatibleShape("example#S".into()));
}

#[test_case(false, "A"; "valid enum default first")]
#[test_case(true, "A"; "valid enum default last")]
#[test_case(false, "bad"; "invalid enum default first")]
#[test_case(true, "bad"; "invalid enum default last")]
fn repeated_member_default_uses_unique_enum_wires(reverse: bool, value: &str) {
    let owner = format!("enum E {{A}}\nstructure S {{x: E = \"{value}\"\n}}");
    compare_default_with_conflict(
        &[("applied", &owner), ("other", "structure S {x: String}")],
        if reverse { &[1, 0] } else { &[0, 1] },
        1,
        "example#S",
        (value == "bad")
            .then(|| Kind::InvalidDefaultValue("example#S$x".into()))
            .as_ref(),
    );
}

const INTEGER_DEFAULT: &str = "integer K\napply S$x @default(1)";
const BAD_INTEGER_DEFAULT: &str = "integer K\napply S$x @default(\"bad\")";
const ENUM_DEFAULT: &str = "enum K {A}\napply S$x @default(\"A\")";
const BAD_ENUM_DEFAULT: &str = "enum K {A}\napply S$x @default(\"bad\")";
const STRUCTURE_DEFAULT: &str = "structure K {}\napply S$x @default(\"A\")";

#[test_case([0, 1, 2], INTEGER_DEFAULT, "string K", None; "valid integer: owner application competitor")]
#[test_case([0, 2, 1], INTEGER_DEFAULT, "string K", None; "valid integer: owner competitor application")]
#[test_case([1, 0, 2], INTEGER_DEFAULT, "string K", None; "valid integer: application owner competitor")]
#[test_case([1, 2, 0], INTEGER_DEFAULT, "string K", None; "valid integer: application competitor owner")]
#[test_case([2, 0, 1], INTEGER_DEFAULT, "string K", None; "valid integer: competitor owner application")]
#[test_case([2, 1, 0], INTEGER_DEFAULT, "string K", None; "valid integer: competitor application owner")]
#[test_case([0, 1, 2], BAD_INTEGER_DEFAULT, "string K", Some(Kind::InvalidDefaultValue); "invalid integer: owner application competitor")]
#[test_case([0, 2, 1], BAD_INTEGER_DEFAULT, "string K", Some(Kind::InvalidDefaultValue); "invalid integer: owner competitor application")]
#[test_case([1, 0, 2], BAD_INTEGER_DEFAULT, "string K", Some(Kind::InvalidDefaultValue); "invalid integer: application owner competitor")]
#[test_case([1, 2, 0], BAD_INTEGER_DEFAULT, "string K", Some(Kind::InvalidDefaultValue); "invalid integer: application competitor owner")]
#[test_case([2, 0, 1], BAD_INTEGER_DEFAULT, "string K", Some(Kind::InvalidDefaultValue); "invalid integer: competitor owner application")]
#[test_case([2, 1, 0], BAD_INTEGER_DEFAULT, "string K", Some(Kind::InvalidDefaultValue); "invalid integer: competitor application owner")]
#[test_case([0, 1, 2], ENUM_DEFAULT, "structure K {}", None; "valid enum: owner application competitor")]
#[test_case([0, 2, 1], ENUM_DEFAULT, "structure K {}", None; "valid enum: owner competitor application")]
#[test_case([1, 0, 2], ENUM_DEFAULT, "structure K {}", None; "valid enum: application owner competitor")]
#[test_case([1, 2, 0], ENUM_DEFAULT, "structure K {}", None; "valid enum: application competitor owner")]
#[test_case([2, 0, 1], ENUM_DEFAULT, "structure K {}", None; "valid enum: competitor owner application")]
#[test_case([2, 1, 0], ENUM_DEFAULT, "structure K {}", None; "valid enum: competitor application owner")]
#[test_case([0, 1, 2], BAD_ENUM_DEFAULT, "structure K {}", Some(Kind::InvalidDefaultValue); "invalid enum: owner application competitor")]
#[test_case([0, 2, 1], BAD_ENUM_DEFAULT, "structure K {}", Some(Kind::InvalidDefaultValue); "invalid enum: owner competitor application")]
#[test_case([1, 0, 2], BAD_ENUM_DEFAULT, "structure K {}", Some(Kind::InvalidDefaultValue); "invalid enum: application owner competitor")]
#[test_case([1, 2, 0], BAD_ENUM_DEFAULT, "structure K {}", Some(Kind::InvalidDefaultValue); "invalid enum: application competitor owner")]
#[test_case([2, 0, 1], BAD_ENUM_DEFAULT, "structure K {}", Some(Kind::InvalidDefaultValue); "invalid enum: competitor owner application")]
#[test_case([2, 1, 0], BAD_ENUM_DEFAULT, "structure K {}", Some(Kind::InvalidDefaultValue); "invalid enum: competitor application owner")]
#[test_case([0, 1, 2], STRUCTURE_DEFAULT, "enum K {A}", Some(Kind::InvalidDefaultTarget); "forbidden structure: owner application competitor")]
#[test_case([0, 2, 1], STRUCTURE_DEFAULT, "enum K {A}", Some(Kind::InvalidDefaultTarget); "forbidden structure: owner competitor application")]
#[test_case([1, 0, 2], STRUCTURE_DEFAULT, "enum K {A}", Some(Kind::InvalidDefaultTarget); "forbidden structure: application owner competitor")]
#[test_case([1, 2, 0], STRUCTURE_DEFAULT, "enum K {A}", Some(Kind::InvalidDefaultTarget); "forbidden structure: application competitor owner")]
#[test_case([2, 0, 1], STRUCTURE_DEFAULT, "enum K {A}", Some(Kind::InvalidDefaultTarget); "forbidden structure: competitor owner application")]
#[test_case([2, 1, 0], STRUCTURE_DEFAULT, "enum K {A}", Some(Kind::InvalidDefaultTarget); "forbidden structure: competitor application owner")]
fn external_member_default_selects_target_before_validation(
    order: [usize; 3],
    application: &str,
    other: &str,
    expected: Option<fn(String) -> Kind>,
) {
    compare_default_with_conflict(
        &[
            ("owner", "structure S {x: K}"),
            ("applied", application),
            ("other", other),
        ],
        &order,
        2,
        "example#K",
        expected.map(|kind| kind("example#S$x".into())).as_ref(),
    );
}

#[test_case([0, 1, 2]; "owner application competitor")]
#[test_case([0, 2, 1]; "owner competitor application")]
#[test_case([1, 0, 2]; "application owner competitor")]
#[test_case([1, 2, 0]; "application competitor owner")]
#[test_case([2, 0, 1]; "competitor owner application")]
#[test_case([2, 1, 0]; "competitor application owner")]
fn external_default_uses_targets_beside_owner(order: [usize; 3]) {
    compare_default_with_conflict(
        &[
            ("owner", "integer K\nstructure S {x: K}"),
            ("applied", "apply S$x @default(1)"),
            ("other", "string K"),
        ],
        &order,
        2,
        "example#K",
        None,
    );
    compare_default_with_conflict(
        &[
            ("owner", "enum K {A}\nstructure S {x: K}"),
            ("applied", "apply S$x @default(\"B\")"),
            ("other", "enum K {A B}"),
        ],
        &order,
        2,
        "example#K",
        Some(&Kind::InvalidDefaultValue("example#S$x".into())),
    );
}

#[test_case(false, "integer K", "x: K = 1\n", "@default(\"s\") string K", "example#K", None; "matching integer first")]
#[test_case(true, "integer K", "x: K = 1\n", "@default(\"s\") string K", "example#K", None; "matching integer last")]
#[test_case(false, "@default(1) integer K", "x: K", "structure S {x: String}", "example#S", Some(Kind::DefaultMismatch); "missing member default first")]
#[test_case(true, "@default(1) integer K", "x: K", "structure S {x: String}", "example#S", Some(Kind::DefaultMismatch); "missing member default last")]
#[test_case(false, "@mixin @default(1) integer Base\ninteger K with [Base]", "x: K", "string K", "example#K", Some(Kind::DefaultMismatch); "inherited root default first")]
#[test_case(true, "@mixin @default(1) integer Base\ninteger K with [Base]", "x: K", "string K", "example#K", Some(Kind::DefaultMismatch); "inherited root default last")]
#[test_case(false, "@default(1) integer K", "x: K = null\n", "structure S {x: String}", "example#S", None; "explicit null first")]
#[test_case(true, "@default(1) integer K", "x: K = null\n", "structure S {x: String}", "example#S", None; "explicit null last")]
fn member_uses_selected_root_default(
    reverse: bool,
    target: &str,
    member: &str,
    other: &str,
    conflict: &str,
    expected: Option<fn(String) -> Kind>,
) {
    let owner = format!("{target}\nstructure S {{{member}}}");
    compare_default_with_conflict(
        &[("owner", &owner), ("other", other)],
        if reverse { &[1, 0] } else { &[0, 1] },
        1,
        conflict,
        expected.map(|kind| kind("example#S$x".into())).as_ref(),
    );
}

#[test_case(false; "unresolved inheritance first")]
#[test_case(true; "unresolved inheritance last")]
fn unresolved_root_default_does_not_use_competing_requirement(reverse: bool) {
    compare_default_with_conflict(
        &[
            (
                "owner",
                "@mixin @default(Missing) integer Base\ninteger K with [Base]\nstructure S {x: K}",
            ),
            ("other", "@default(\"s\") string K"),
        ],
        if reverse { &[1, 0] } else { &[0, 1] },
        1,
        "example#K",
        Some(&Kind::UnknownTraitValueTarget("example#Missing".into())),
    );
}

#[test_case(false; "owner first")]
#[test_case(true; "owner last")]
fn inherited_member_default_meets_its_local_target_requirement(reverse: bool) {
    compare_default_with_conflict(
        &[
            (
                "owner",
                "@default(1) integer K\n@mixin structure M {x: K = 1\n}\nstructure S with [M] {}",
            ),
            ("other", "string K"),
        ],
        if reverse { &[1, 0] } else { &[0, 1] },
        1,
        "example#K",
        None,
    );
}

#[test_case(false, false; "union first then applications in source order")]
#[test_case(false, true; "union first then applications in reverse order")]
#[test_case(true, false; "union last with applications in source order")]
#[test_case(true, true; "union last with applications in reverse order")]
fn validates_both_conflicting_default_applications(reverse: bool, reverse_applications: bool) {
    let union = parse_document(&format!("{HEADER}union S {{x: String}}")).unwrap();
    let structure = parse_document(&format!("{HEADER}structure S {{x: String}}")).unwrap();
    let mut applications = ["one", "two"].map(|value| format!("apply S$x @default(\"{value}\")"));
    if reverse_applications {
        applications.reverse();
    }
    let body = format!("{HEADER}union S {{x: String}}\n{}", applications.join("\n"));
    let applied = parse_document(&body).unwrap();
    let mut files = [("owner", &applied), ("other", &structure)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let defaults: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| d.kind == Kind::InvalidDefaultTarget("example#S$x".into()))
        .collect();
    assert_eq!(report.diagnostics.len(), 4, "{report:?}");
    assert_eq!(defaults.len(), 2, "{report:?}");
    assert!(matches!(
        report.diagnostics[0].kind,
        Kind::TraitConflict { .. }
    ));
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.kind == Kind::IncompatibleShape("example#S".into()))
    );
    for (diagnostic, application) in defaults.into_iter().zip(applications) {
        let control_text = format!("{HEADER}{application}");
        let control = parse_document(&control_text).unwrap();
        let report = assemble_with_diagnostics(&[("owner", &union), ("app", &control)]);
        let [expected] = report.diagnostics.as_slice() else {
            panic!("{report:?}");
        };
        assert_eq!(diagnostic.primary, expected.primary);
        let related = diagnostic.related.as_ref().unwrap();
        assert_eq!(related.source, "owner");
        assert_eq!(
            &body[related.span.clone()],
            &control_text[expected.related.as_ref().unwrap().span.clone()]
        );
    }
}

#[test_case(false, "structure", "\"x\""; "valid structure default first")]
#[test_case(true, "structure", "\"x\""; "valid structure default last")]
#[test_case(false, "structure", "true"; "invalid structure default first")]
#[test_case(true, "structure", "true"; "invalid structure default last")]
#[test_case(false, "union", "\"x\""; "forbidden union default first")]
#[test_case(true, "union", "\"x\""; "forbidden union default last")]
fn member_default_selects_owner_before_target(reverse: bool, owner: &str, value: &str) {
    let application = format!("{owner} S {{x: String}}\napply S$x @default({value})");
    let other = if owner == "union" {
        "structure"
    } else {
        "union"
    };
    let other = format!("{other} S {{x: String}}");
    let expected = if owner == "union" {
        Some(Kind::InvalidDefaultTarget("example#S$x".into()))
    } else {
        (value == "true").then(|| Kind::InvalidDefaultValue("example#S$x".into()))
    };
    compare_default_with_conflict(
        &[("applied", &application), ("other", &other)],
        if reverse { &[1, 0] } else { &[0, 1] },
        1,
        "example#S",
        expected.as_ref(),
    );
}

fn compare_default_with_conflict(
    files: &[(&str, &str)],
    order: &[usize],
    competitor: usize,
    conflict: &str,
    expected: Option<&Kind>,
) {
    compare_defaults_with_conflicts(files, order, competitor, (conflict, 1), expected);
}

fn compare_defaults_with_conflicts(
    files: &[(&str, &str)],
    order: &[usize],
    competitor: usize,
    (conflict, count): (&str, usize),
    expected: Option<&Kind>,
) {
    let documents: Vec<_> = files
        .iter()
        .map(|(source, body)| (*source, parse_document(&format!("{HEADER}{body}")).unwrap()))
        .collect();
    let files: Vec<_> = order
        .iter()
        .map(|&i| (documents[i].0, &documents[i].1))
        .collect();
    let control: Vec<_> = order
        .iter()
        .filter(|&&i| i != competitor)
        .map(|&i| (documents[i].0, &documents[i].1))
        .collect();
    let control = assemble_with_diagnostics(&control);
    assert_eq!(
        control
            .diagnostics
            .iter()
            .map(|d| &d.kind)
            .collect::<Vec<_>>(),
        expected.into_iter().collect::<Vec<_>>()
    );
    let report = assemble_with_diagnostics(&files);
    let (conflicts, defaults): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|d| d.kind == Kind::IncompatibleShape(conflict.into()));
    assert_eq!(conflicts.len(), count, "{conflicts:?}");
    assert_eq!(defaults, control.diagnostics);
}

#[test_case(false, false; "local member declaration first")]
#[test_case(true, false; "local member declaration last")]
#[test_case(false, true; "local inherited member first")]
#[test_case(true, true; "local inherited member last")]
fn member_apply_uses_its_effective_occurrence(reverse: bool, inherited: bool) {
    let body = if inherited {
        "@mixin structure M {x: String}\nstructure S with [M] {}"
    } else {
        "structure S {x: String}"
    };
    let applied = parse_document(&format!("{HEADER}{body}\napply S$x @required")).unwrap();
    let other = parse_document(&format!("{HEADER}structure S {{y: String}}")).unwrap();
    let mut files = [("applied", &applied), ("other", &other)];
    assert!(assemble(&files[..1]).is_ok());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(conflict.kind, Kind::IncompatibleShape("example#S".into()));
}

#[test_case(false; "local declaration first")]
#[test_case(true; "local declaration last")]
fn member_apply_cannot_borrow_from_a_competing_occurrence(reverse: bool) {
    let applied = parse_document(&format!(
        "{HEADER}structure S {{y: String}}\napply S$x @required"
    ))
    .unwrap();
    let other = parse_document(&format!("{HEADER}structure S {{x: String}}")).unwrap();
    let mut files = [("applied", &applied), ("other", &other)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [missing, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(missing.kind, Kind::UnknownApplyTarget("example#S$x".into()));
    assert_eq!(missing.primary.source, "applied");
    assert_eq!(conflict.kind, Kind::IncompatibleShape("example#S".into()));
}

#[test_case(false, "1"; "valid integer default declaration first")]
#[test_case(true, "1"; "valid integer default declaration last")]
#[test_case(false, "\"wrong\""; "invalid integer default declaration first")]
#[test_case(true, "\"wrong\""; "invalid integer default declaration last")]
fn defaults_use_the_occurrences_member_target(reverse: bool, value: &str) {
    let plain = parse_document(&format!("{HEADER}structure S {{x: String}}")).unwrap();
    let source = format!("{HEADER}structure S {{x: Integer = {value}\n}}");
    let applied = parse_document(&source).unwrap();
    let control = assemble_with_diagnostics(&[("applied", &applied)]);
    if value == "1" {
        assert!(control.diagnostics.is_empty(), "{control:?}");
    } else {
        let [diagnostic] = control.diagnostics.as_slice() else {
            panic!("{control:?}");
        };
        assert_eq!(
            diagnostic.kind,
            Kind::InvalidDefaultValue("example#S$x".into())
        );
        assert_eq!(&source[diagnostic.primary.span.clone()], value);
    }
    let mut files = [("applied", &applied), ("plain", &plain)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let (conflicts, defaults): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|d| d.kind == Kind::IncompatibleShape("example#S".into()));
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(defaults, control.diagnostics);
}

#[test_case([0, 1, 2], true; "valid apply after smaller enum")]
#[test_case([0, 2, 1], true; "valid apply after smaller enum and owner")]
#[test_case([1, 0, 2], true; "valid apply before smaller enum")]
#[test_case([1, 2, 0], true; "valid apply before owner and smaller enum")]
#[test_case([2, 0, 1], true; "valid owner first then smaller enum")]
#[test_case([2, 1, 0], true; "valid owner first then larger enum")]
#[test_case([0, 1, 2], false; "invalid apply after larger enum")]
#[test_case([0, 2, 1], false; "invalid apply after larger enum and owner")]
#[test_case([1, 0, 2], false; "invalid apply before larger enum")]
#[test_case([1, 2, 0], false; "invalid apply before owner and larger enum")]
#[test_case([2, 0, 1], false; "invalid owner first then larger enum")]
#[test_case([2, 1, 0], false; "invalid owner first then smaller enum")]
fn external_member_default_uses_application_enum_wires(order: [usize; 3], valid: bool) {
    let (applied_members, other_members) = if valid { ("A B", "A") } else { ("A", "A B") };
    let other = parse_document(&format!("{HEADER}enum E {{{other_members}}}")).unwrap();
    let source = format!("{HEADER}enum E {{{applied_members}}}\napply S$x @default(\"B\")");
    let applied = parse_document(&source).unwrap();
    let owner = parse_document(&format!("{HEADER}structure S {{x: E}}")).unwrap();
    let files = [("other", &other), ("applied", &applied), ("owner", &owner)];
    let report = assemble_with_diagnostics(&order.map(|index| files[index]));
    let (conflicts, defaults): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|d| d.kind == Kind::IncompatibleShape("example#E".into()));
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    if valid {
        assert!(defaults.is_empty(), "{defaults:?}");
    } else {
        let [diagnostic] = defaults.as_slice() else {
            panic!("{defaults:?}");
        };
        assert_eq!(
            diagnostic.kind,
            Kind::InvalidDefaultValue("example#S$x".into())
        );
        assert_eq!(diagnostic.primary.source, "applied");
        assert_eq!(&source[diagnostic.primary.span.clone()], "@default(\"B\")");
    }
}

const BOUND: &str = "operation O {input: I }\nstructure I for R {$id}";
const RESOURCE: &str = "resource R {identifiers: {id: Item}}";
const MIXED: &str =
    "operation O {input: I }\n@mixin structure M for R {$id}\nstructure I with [M] {}";
const PROPERTY: &str = "resource R {properties: {id: Item} operations: [O]}";
const MEMBER: &str = "operation O {input: I }\nstructure I {field: Child}";
const ERROR: &str = "@error(\"client\") structure E {id: Item}";
const MISSING_MEMBER: &str = "@mixin structure M {x:Missing}\nstructure S with [M] {$x}";
const MISSING_ERROR: &str = "@mixin operation M { errors:[Missing] }\noperation S with [M] {}";
const INDIRECT_MEMBER: &str =
    "@mixin structure A {x:Missing}\n@mixin structure M with [A] {}\nstructure S with [M] {$x}";
const INDIRECT_ERROR: &str = "@mixin operation A { errors:[Missing] }\n@mixin operation M with [A] {}\noperation S with [M] {}";
const EXPLICIT_MEMBER: &str = "structure S with [M] {x:example#Missing}";
const EXPLICIT_ERROR: &str = "operation S with [M] { errors:[example#Missing] }";

#[test_case(false, false; "elided string first")]
#[test_case(true, false; "explicit integer first")]
#[test_case(false, true; "alternate parent of first consumer")]
#[test_case(true, true; "local parent of first consumer")]
fn composes_repeated_shapes_with_local_mixins(reverse: bool, unique_consumer: bool) {
    let string_source =
        format!("{HEADER}@mixin structure M {{x: String}}\nstructure A with [M] {{$x}}");
    let integer_consumer = if unique_consumer {
        "structure B with [M] {x: Integer}"
    } else {
        "structure A with [M] {x: Integer}"
    };
    let integer_source = format!("{HEADER}@mixin structure M {{x: Integer}}\n{integer_consumer}");
    let string = parse_document(&string_source).unwrap();
    let integer = parse_document(&integer_source).unwrap();
    let mut files = [("string", &string), ("integer", &integer)];
    assert!(assemble(&files[..1]).is_ok());
    assert!(assemble(&files[1..]).is_ok());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let expected = if unique_consumer {
        vec!["example#M"]
    } else {
        vec!["example#M", "example#A"]
    };
    assert_eq!(report.diagnostics.len(), expected.len(), "{report:?}");
    for (finding, id) in report.diagnostics.iter().zip(expected) {
        assert_eq!(
            finding.kind,
            Kind::IncompatibleShape(id.into()),
            "{report:?}"
        );
        assert_eq!(finding.primary.source, files[1].0);
    }
}

#[test_case(false; "local inherited name from alternate base last")]
#[test_case(true; "local inherited name from alternate base first")]
fn composes_names_through_local_mixin_ancestors(reverse: bool) {
    let a = parse_document(&format!(
        "{HEADER}@mixin structure Base {{x: String}}\n\
         @mixin structure M with [Base] {{}}\nstructure A with [M] {{$x}}"
    ))
    .unwrap();
    let b = parse_document(&format!(
        "{HEADER}@mixin structure Base {{y: Integer}}\n\
         @mixin structure M with [Base] {{}}\nstructure B with [M] {{$y}}"
    ))
    .unwrap();
    let mut files = [("a", &a), ("b", &b)];
    assert!(assemble(&files[..1]).is_ok());
    assert!(assemble(&files[1..]).is_ok());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [base, mixin] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(base.kind, Kind::IncompatibleShape("example#Base".into()));
    assert_eq!(mixin.kind, Kind::IncompatibleShape("example#M".into()));
}

#[test_case(false; "private provider first")]
#[test_case(true; "private provider last")]
fn recursion_cannot_cross_a_target_with_unproven_visibility(reverse: bool) {
    let consumer = parse_document("namespace a\nstructure O {@required t: b#T}").unwrap();
    let target = parse_document("namespace b\nstructure T with [Hide] {@required o: a#O}").unwrap();
    let private =
        parse_document("namespace b\n@private @mixin structure Hide {}\nstructure P {}").unwrap();
    let alternate = parse_document("namespace b\nstructure P {x: String}").unwrap();
    let mut files = [
        ("consumer", &consumer),
        ("target", &target),
        ("private", &private),
        ("alternate", &alternate),
    ];
    let control = assemble_with_diagnostics(&files[..3]);
    assert_eq!(
        control.diagnostics[0].kind,
        Kind::UnknownTarget("b#T".into())
    );
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [privacy, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(privacy.kind, Kind::UnknownTarget("b#T".into()));
    assert_eq!(privacy.primary.source, "consumer");
    assert_eq!(conflict.kind, Kind::IncompatibleShape("b#P".into()));
}

#[test_case(false; "string default target first")]
#[test_case(true; "structure default target first")]
fn repeated_defaults_use_the_local_target_kind(reverse: bool) {
    let owner = "structure S {\n    k: Key = \"x\"\n}";
    let valid = parse_document(&format!("{HEADER}string Key\n{owner}")).unwrap();
    let source = format!("{HEADER}structure Key {{}}\n{owner}");
    let invalid = parse_document(&source).unwrap();
    let mut files = [("valid", &valid), ("invalid", &invalid)];
    assert!(assemble(&files[..1]).is_ok());
    let expected = Kind::InvalidDefaultTarget("example#S$k".into());
    assert_eq!(
        assemble_with_diagnostics(&files[1..]).diagnostics[0].kind,
        expected
    );
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert_eq!(report.diagnostics.len(), 2, "{report:?}");
    let finding = report
        .diagnostics
        .iter()
        .find(|d| d.kind == expected)
        .unwrap_or_else(|| panic!("{report:?}"));
    assert_eq!(finding.primary.source, "invalid");
    assert_eq!(&source[finding.primary.span.clone()], "k");
    let related = finding.related.as_ref().unwrap();
    assert_eq!(related.source, "invalid");
    assert_eq!(&source[related.span.clone()], "\"x\"");
}

#[test_case(false, false; "string assignment first")]
#[test_case(true, false; "integer assignment first")]
#[test_case(false, true; "string annotation first")]
#[test_case(true, true; "structure annotation first")]
fn checks_each_repeated_default_application(reverse: bool, annotation: bool) {
    let (owner, invalid_kind, expected) = if annotation {
        (
            "structure S {@default(\"x\") k: Key}",
            "structure Key {}",
            Kind::InvalidDefaultTarget("example#S$k".into()),
        )
    } else {
        (
            "structure S {\n k: Key = \"x\"\n}",
            "integer Key",
            Kind::InvalidDefaultValue("example#S$k".into()),
        )
    };
    let valid = parse_document(&format!("{HEADER}string Key\n{owner}")).unwrap();
    let source = format!("{HEADER}{invalid_kind}\n{owner}");
    let invalid = parse_document(&source).unwrap();
    let mut files = [("valid", &valid), ("invalid", &invalid)];
    assert!(assemble(&files[..1]).is_ok());
    let control = assemble_with_diagnostics(&files[1..]);
    assert_eq!(control.diagnostics[0].kind, expected);
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert_eq!(report.diagnostics.len(), 2, "{report:?}");
    let finding = report
        .diagnostics
        .iter()
        .find(|d| d.kind == expected)
        .unwrap_or_else(|| panic!("{report:?}"));
    assert_eq!(finding.primary, control.diagnostics[0].primary);
    if annotation {
        let related = finding.related.as_ref().unwrap();
        assert_eq!(related.source, "invalid");
        assert_eq!(&source[related.span.clone()], "@default(\"x\")");
    }
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.kind == Kind::IncompatibleShape("example#Key".into()))
    );
}

#[test_case(false; "list companion first")]
#[test_case(true; "map companion first")]
fn mixed_collection_recursion_requires_a_compatible_selection(reverse: bool) {
    let doc = |body: &str| parse_document(&format!("{HEADER}{body}")).unwrap();
    let a = doc("list A {member: B}\nlist C {member: String}");
    let b = doc("map B {key: String, value: A}\nlist C {member: Integer}");
    let control = doc("list A {member: B}\nmap B {key: String, value: A}");
    let invalid = assemble_with_diagnostics(&[("control", &control)]);
    assert_eq!(invalid.diagnostics.len(), 2, "{invalid:?}");
    assert!(
        invalid
            .diagnostics
            .iter()
            .all(|d| matches!(d.kind, Kind::InvalidRecursion(_)))
    );
    let mut files = [("a", &a), ("b", &b)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(conflict.kind, Kind::IncompatibleShape("example#C".into()));
}

#[test_case(false, r#"@default("x")"#; "valid default application on repeat")]
#[test_case(true, r#"@default("x")"#; "valid default application first")]
#[test_case(false, "@default(true)"; "invalid default application on repeat")]
#[test_case(true, "@default(true)"; "invalid default application first")]
#[test_case(false, r#"@default("x") @default(true)"#; "distinct default origins on repeat")]
#[test_case(true, r#"@default("x") @default(true)"#; "distinct default origins first")]
fn checks_defaults_only_at_their_application_origins(reverse: bool, annotations: &str) {
    let integer = parse_document(&format!("{HEADER}integer Key\nstructure S {{k: Key}}")).unwrap();
    let source = format!("{HEADER}string Key\nstructure S {{{annotations} k: Key}}");
    let string = parse_document(&source).unwrap();
    let mut files = [("integer", &integer), ("string", &string)];
    assert!(assemble(&files[..1]).is_ok());
    let expected = assemble_with_diagnostics(&files[1..]).diagnostics;
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let mut locals = Vec::new();
    let mut conflicts = Vec::new();
    for finding in report.diagnostics {
        if finding.kind == Kind::IncompatibleShape("example#Key".into()) {
            conflicts.push(finding.primary.source);
        } else {
            locals.push(finding);
        }
    }
    assert_eq!(conflicts, [files[1].0]);
    assert_eq!(locals, expected);
}

#[test_case(false, false; "default-bearing declaration first")]
#[test_case(true, false; "default-bearing declaration last")]
#[test_case(false, true; "compatible default-bearing declaration first")]
#[test_case(true, true; "compatible default-bearing declaration last")]
fn contested_default_target_requires_a_local_application(reverse: bool, compatible: bool) {
    let applied = parse_document(&format!(
        "{HEADER}string Key\nstructure S {{@default(\"x\") k: Key}}"
    ))
    .unwrap();
    let kind = if compatible {
        "string Key"
    } else {
        "structure Key {}"
    };
    let plain = parse_document(&format!("{HEADER}{kind}\nstructure S {{k: Key}}")).unwrap();
    let mut files = [("applied", &applied), ("plain", &plain)];
    assert!(assemble(&files[..1]).is_ok());
    assert!(assemble(&files[1..]).is_ok());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    if compatible {
        assert!(report.diagnostics.is_empty(), "{report:?}");
        let model = report.model.unwrap();
        assert_eq!(
            model.traits["example#S$k"]["smithy.api#default"],
            MetadataValue::String("x".into())
        );
    } else {
        let [conflict] = report.diagnostics.as_slice() else {
            panic!("{report:?}");
        };
        assert_eq!(conflict.kind, Kind::IncompatibleShape("example#Key".into()));
    }
}

#[test_case(false; "local default value and independent selector first")]
#[test_case(true; "local default value and independent selector last")]
fn contested_default_preserves_independent_findings(reverse: bool) {
    let source = format!(
        "{HEADER}string Key\n@trait(selector: \"string\") structure mark {{}}\nstructure S {{@mark @default(true) k: Key}}"
    );
    let applied = parse_document(&source).unwrap();
    let plain = parse_document(&format!(
        "{HEADER}structure Key {{}}\nstructure S {{k: Key}}"
    ))
    .unwrap();
    let mut files = [("applied", &applied), ("plain", &plain)];
    let control = assemble_with_diagnostics(&files[..1]);
    assert_eq!(control.diagnostics.len(), 2, "{control:?}");
    assert!(
        control
            .diagnostics
            .iter()
            .any(|d| d.kind == Kind::InvalidDefaultValue("example#S$k".into()))
    );
    assert!(control.diagnostics.iter().any(|d| matches!(&d.kind, Kind::InvalidTraitTarget { trait_id, .. } if trait_id == "example#mark")));
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert_eq!(report.diagnostics.len(), 3, "{report:?}");
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.kind == Kind::IncompatibleShape("example#Key".into()))
    );
    for diagnostic in control.diagnostics {
        assert!(report.diagnostics.contains(&diagnostic), "{report:?}");
    }
}

#[test_case("structure Key {}"; "public selector rejects a structure member target")]
#[test_case("union Key {v: String}"; "public selector rejects a union member target")]
fn resolved_default_selector_requires_an_eligible_target(kind: &str) {
    let document = parse_document(&format!("{HEADER}{kind}\nstructure S {{k: Key}}")).unwrap();
    let mut model = assemble(&[("plain", &document)]).unwrap();
    assert!(
        model
            .traits
            .entry("example#S$k".into())
            .or_default()
            .insert(
                "smithy.api#default".into(),
                MetadataValue::String("x".into())
            )
            .is_none()
    );
    assert!(
        matches!(model.validate_trait_selectors(), Err(Kind::InvalidTraitTarget { target, trait_id, .. }) if target == "example#S$k" && trait_id == "smithy.api#default")
    );
}

#[test_case(false, r#"@default("x") string Key"#, "integer Key"; "string default first")]
#[test_case(true, r#"@default("x") string Key"#, "integer Key"; "integer without default first")]
#[test_case(false, "@default(true) string Key", "integer Key"; "bad string default first")]
#[test_case(true, "@default(true) string Key", "integer Key"; "bad string default last")]
#[test_case(false, r#"@default("x") string Key"#, "structure Key {}"; "string default before structure")]
#[test_case(true, r#"@default("x") string Key"#, "structure Key {}"; "structure before string default")]
#[test_case(false, r#"@default("x") structure Key {}"#, "string Key"; "forbidden root default first")]
#[test_case(true, r#"@default("x") structure Key {}"#, "string Key"; "forbidden root default last")]
fn root_defaults_use_the_application_declaration(reverse: bool, applied: &str, plain: &str) {
    let expected = if applied.ends_with("structure Key {}") {
        Some(Kind::InvalidDefaultTarget("example#Key".into()))
    } else if applied.starts_with("@default(true)") {
        Some(Kind::InvalidDefaultValue("example#Key".into()))
    } else {
        None
    };
    let applied = parse_document(&format!("{HEADER}{applied}")).unwrap();
    let plain = parse_document(&format!("{HEADER}{plain}")).unwrap();
    let mut files = [("applied", &applied), ("plain", &plain)];
    let control = assemble_with_diagnostics(&files[..1]);
    assert_eq!(
        control
            .diagnostics
            .iter()
            .map(|d| &d.kind)
            .collect::<Vec<_>>(),
        expected.iter().collect::<Vec<_>>()
    );
    assert!(assemble(&files[1..]).is_ok());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let (conflicts, local): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|finding| finding.kind == Kind::IncompatibleShape("example#Key".into()));
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(local, control.diagnostics);
}

#[test_case(false, "string Key", "structure Key {}", "$k"; "valid elided default first")]
#[test_case(true, "string Key", "structure Key {}", "$k"; "valid elided default last")]
#[test_case(false, "structure Key {}", "string Key", "$k"; "forbidden elided default first")]
#[test_case(true, "structure Key {}", "string Key", "$k"; "forbidden elided default last")]
#[test_case(false, "integer Key", "string Key", "$k"; "invalid elided value first")]
#[test_case(true, "integer Key", "string Key", "$k"; "invalid elided value last")]
#[test_case(false, "string Key", "structure Key {}", ""; "inherited-only repeat last")]
#[test_case(true, "string Key", "structure Key {}", ""; "inherited-only repeat first")]
fn elided_defaults_use_the_occurrence_target(
    reverse: bool,
    applied_kind: &str,
    plain_kind: &str,
    plain_body: &str,
) {
    let expected = match applied_kind {
        "structure Key {}" => Some(Kind::InvalidDefaultTarget("example#S$k".into())),
        "integer Key" => Some(Kind::InvalidDefaultValue("example#S$k".into())),
        _ => None,
    };
    let provider = "@mixin structure M {k: Key}";
    let source =
        format!("{HEADER}{applied_kind}\n{provider}\nstructure S with [M] {{@default(\"x\") $k}}");
    let applied = parse_document(&source).unwrap();
    let plain = parse_document(&format!(
        "{HEADER}{plain_kind}\n{provider}\nstructure S with [M] {{{plain_body}}}"
    ))
    .unwrap();
    let mut files = [("applied", &applied), ("plain", &plain)];
    let control = assemble_with_diagnostics(&files[..1]);
    assert_eq!(
        control
            .diagnostics
            .iter()
            .map(|d| &d.kind)
            .collect::<Vec<_>>(),
        expected.iter().collect::<Vec<_>>()
    );
    assert!(assemble(&files[1..]).is_ok());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let (conflicts, local): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|finding| finding.kind == Kind::IncompatibleShape("example#Key".into()));
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(local, control.diagnostics);
}

#[test_case(false, false, false; "invalid root enum default first")]
#[test_case(true, false, false; "invalid root enum default last")]
#[test_case(false, true, false; "invalid elided enum default first")]
#[test_case(true, true, false; "invalid elided enum default last")]
#[test_case(false, false, true; "valid explicit enum wire default first")]
#[test_case(true, false, true; "valid explicit enum wire default last")]
#[test_case(false, true, true; "valid elided explicit enum wire default first")]
#[test_case(true, true, true; "valid elided explicit enum wire default last")]
fn contested_enum_defaults_check_wire_membership(reverse: bool, elided: bool, valid: bool) {
    let members = if valid { "A = \"B\"\n" } else { "A" };
    let annotation = r#"@default("B")"#;
    let providers = "@mixin structure M {k: Key}";
    let applied = if elided {
        format!(
            "{HEADER}enum Key {{{members}}}\n{providers}\nstructure S with [M] {{{annotation} $k}}"
        )
    } else {
        format!("{HEADER}{annotation} enum Key {{{members}}}")
    };
    let plain = if elided {
        format!("{HEADER}string Key\n{providers}\nstructure S with [M] {{$k}}")
    } else {
        format!("{HEADER}string Key")
    };
    let annotated = parse_document(&applied).unwrap();
    let other = parse_document(&plain).unwrap();
    let mut files = [("annotated", &annotated), ("other", &other)];
    let control = assemble_with_diagnostics(&files[..1]);
    let root = if elided { "example#S$k" } else { "example#Key" };
    let application = applied.find(annotation).unwrap();
    let expected = (!valid).then(|| Diagnostic {
        kind: Kind::InvalidDefaultValue(root.into()),
        primary: SourceRange {
            source: "annotated".into(),
            span: application..application + annotation.len(),
        },
        related: None,
    });
    assert_eq!(control.diagnostics, expected.as_slice());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let (conflicts, local): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|d| d.kind == Kind::IncompatibleShape("example#Key".into()));
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(local, expected.as_slice());
}

#[test_case(false, "A B", "A", false, true; "larger root enum first")]
#[test_case(true, "A B", "A", false, true; "larger root enum last")]
#[test_case(false, "A", "A B", false, false; "smaller root enum first")]
#[test_case(true, "A", "A B", false, false; "smaller root enum last")]
#[test_case(false, "A B", "A", true, true; "larger member enum first")]
#[test_case(true, "A B", "A", true, true; "larger member enum last")]
#[test_case(false, "A", "A B", true, false; "smaller member enum first")]
#[test_case(true, "A", "A B", true, false; "smaller member enum last")]
fn same_kind_enum_defaults_use_the_application_occurrence(
    reverse: bool,
    applied: &str,
    other: &str,
    member: bool,
    valid: bool,
) {
    let (annotated, plain, id) = enum_default_sources(
        &format!("enum Key {{ {applied} }}"),
        &format!("enum Key {{ {other} }}"),
        member,
        "B",
    );
    assert_enum_occurrence(
        reverse,
        &annotated,
        &plain,
        (!valid).then(|| Kind::InvalidDefaultValue(id.into())),
    );
}

#[test_case(false, false, "B"; "invalid inherited root default first")]
#[test_case(true, false, "B"; "invalid inherited root default last")]
#[test_case(false, true, "B"; "invalid inherited member default first")]
#[test_case(true, true, "B"; "invalid inherited member default last")]
#[test_case(false, false, "wire"; "valid inherited root default first")]
#[test_case(true, false, "wire"; "valid inherited root default last")]
#[test_case(false, true, "wire"; "valid inherited member default first")]
#[test_case(true, true, "wire"; "valid inherited member default last")]
fn enum_defaults_use_effective_inherited_wires(reverse: bool, member: bool, value: &str) {
    let (annotated, plain, id) =
        enum_default_sources("enum Key with [Base] {}", "string Key", member, value);
    let annotated = format!("@mixin enum Base {{ A = \"wire\"\n}}\n{annotated}");
    assert_enum_occurrence(
        reverse,
        &annotated,
        &plain,
        (value != "wire").then(|| Kind::InvalidDefaultValue(id.into())),
    );
}

#[test_case(false, false, false, "wire"; "valid root forward")]
#[test_case(true, false, false, "wire"; "valid root reverse")]
#[test_case(false, false, false, "A"; "invalid root forward")]
#[test_case(true, false, false, "A"; "invalid root reverse")]
#[test_case(false, true, false, "wire"; "valid member forward")]
#[test_case(true, true, false, "wire"; "valid member reverse")]
#[test_case(false, true, false, "A"; "invalid member forward")]
#[test_case(true, true, false, "A"; "invalid member reverse")]
#[test_case(false, false, true, "wire"; "valid root through transitive mixin forward")]
#[test_case(true, false, true, "wire"; "valid root through transitive mixin reverse")]
#[test_case(false, false, true, "A"; "invalid root through transitive mixin forward")]
#[test_case(true, false, true, "A"; "invalid root through transitive mixin reverse")]
#[test_case(false, true, true, "wire"; "valid member through transitive mixin forward")]
#[test_case(true, true, true, "wire"; "valid member through transitive mixin reverse")]
#[test_case(false, true, true, "A"; "invalid member through transitive mixin forward")]
#[test_case(true, true, true, "A"; "invalid member through transitive mixin reverse")]
fn enum_defaults_inherit_merged_compatible_wires(
    reverse: bool,
    member: bool,
    transitive: bool,
    value: &str,
) {
    let provider = if transitive { "Bridge" } else { "Base" };
    let (applied, other, id) = enum_default_sources(
        &format!("enum Key with [{provider}] {{}}"),
        "string Key",
        member,
        value,
    );
    let bridge = if transitive {
        "@mixin enum Bridge with [Base] {}\n"
    } else {
        ""
    };
    let base = parse_document(&format!("{HEADER}@mixin enum Base {{ A }}")).unwrap();
    let annotated = parse_document(&format!("{HEADER}{bridge}{applied}")).unwrap();
    let conflict = parse_document(&format!("{HEADER}{other}")).unwrap();
    let wire = parse_document(&format!("{HEADER}@mixin enum Base {{ A = \"wire\"\n}}")).unwrap();
    let mut files = [
        ("base", &base),
        ("annotated", &annotated),
        ("conflict", &conflict),
        ("wire", &wire),
    ];
    if reverse {
        files.reverse();
    }
    let control: Vec<_> = files
        .iter()
        .copied()
        .filter(|(source, _)| *source != "conflict")
        .collect();
    let control = assemble_with_diagnostics(&control);
    if value == "wire" {
        assert!(control.diagnostics.is_empty(), "{control:?}");
    } else {
        let [diagnostic] = control.diagnostics.as_slice() else {
            panic!("{control:?}");
        };
        assert_eq!(diagnostic.kind, Kind::InvalidDefaultValue(id.into()));
        assert_eq!(diagnostic.primary.source, "annotated");
    }
    let report = assemble_with_diagnostics(&files);
    let (conflicts, local): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|d| d.kind == Kind::IncompatibleShape("example#Key".into()));
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(local, control.diagnostics);
}

#[test_case(false, false, "A"; "valid isolated root forward")]
#[test_case(true, false, "A"; "valid isolated root reverse")]
#[test_case(false, true, "wire"; "invalid isolated member forward")]
#[test_case(true, true, "wire"; "invalid isolated member reverse")]
fn enum_defaults_isolate_incompatible_provider_wires(reverse: bool, member: bool, value: &str) {
    let (applied, other, id) =
        enum_default_sources("enum Key with [Bridge] {}", "string Key", member, value);
    let annotated = parse_document(&format!(
        "{HEADER}@mixin enum Base {{ A }}\n@mixin enum Bridge with [Base] {{}}\n{applied}"
    ))
    .unwrap();
    let wire = parse_document(&format!("{HEADER}@mixin enum Base {{ A = \"wire\"\n B }}")).unwrap();
    let conflict = parse_document(&format!("{HEADER}{other}")).unwrap();
    let control = assemble_with_diagnostics(&[("annotated", &annotated)]);
    if value == "A" {
        assert!(control.diagnostics.is_empty(), "{control:?}");
    } else {
        let [diagnostic] = control.diagnostics.as_slice() else {
            panic!("{control:?}");
        };
        assert_eq!(diagnostic.kind, Kind::InvalidDefaultValue(id.into()));
    }
    let mut files = [
        ("annotated", &annotated),
        ("conflict", &conflict),
        ("wire", &wire),
    ];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let (conflicts, local): (Vec<_>, Vec<_>) = report.diagnostics.into_iter().partition(|d| {
        matches!(&d.kind, Kind::IncompatibleShape(id) if id == "example#Base" || id == "example#Key")
    });
    assert_eq!(conflicts.len(), 2, "{conflicts:?}");
    assert_eq!(local, control.diagnostics);
}

fn enum_default_sources(
    applied: &str,
    plain: &str,
    member: bool,
    value: &str,
) -> (String, String, &'static str) {
    if member {
        (
            format!("{applied}\nstructure S {{k: Key = \"{value}\"\n}}"),
            format!("{plain}\nstructure S {{k: Key}}"),
            "example#S$k",
        )
    } else {
        (
            format!("@default(\"{value}\") {applied}"),
            plain.to_owned(),
            "example#Key",
        )
    }
}

#[test_case(false, "intEnum Key { A }", Kind::InvalidEnumValue("example#Key$A".into(), "signed 32-bit integer"); "missing integer wire first")]
#[test_case(true, "intEnum Key { A }", Kind::InvalidEnumValue("example#Key$A".into(), "signed 32-bit integer"); "missing integer wire last")]
#[test_case(false, "intEnum Key { A = 1\n B = 1\n}", Kind::DuplicateEnumValue("example#Key$B".into()); "duplicate integer wire first")]
#[test_case(true, "intEnum Key { A = 1\n B = 1\n}", Kind::DuplicateEnumValue("example#Key$B".into()); "duplicate integer wire last")]
#[test_case(false, "enum Key { A = \"wire\"\n B = \"wire\"\n}", Kind::DuplicateEnumValue("example#Key$B".into()); "duplicate string wire first")]
#[test_case(true, "enum Key { A = \"wire\"\n B = \"wire\"\n}", Kind::DuplicateEnumValue("example#Key$B".into()); "duplicate string wire last")]
fn enum_wire_diagnostics_survive_incompatible_declarations(
    reverse: bool,
    declaration: &str,
    kind: Kind,
) {
    assert_enum_occurrence(reverse, declaration, "string Key", Some(kind));
}

fn assert_enum_occurrence(reverse: bool, occurrence: &str, other: &str, expected: Option<Kind>) {
    let occurrence = parse_document(&format!("{HEADER}{occurrence}")).unwrap();
    let other = parse_document(&format!("{HEADER}{other}")).unwrap();
    let mut files = [("occurrence", &occurrence), ("other", &other)];
    let control = assemble_with_diagnostics(&files[..1]);
    if let Some(kind) = expected {
        let [diagnostic] = control.diagnostics.as_slice() else {
            panic!("{control:?}");
        };
        assert_eq!(diagnostic.kind, kind);
    } else {
        assert!(control.diagnostics.is_empty(), "{control:?}");
    }
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let (conflicts, local): (Vec<_>, Vec<_>) = report
        .diagnostics
        .into_iter()
        .partition(|d| d.kind == Kind::IncompatibleShape("example#Key".into()));
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(local, control.diagnostics);
}

#[test_case(false; "canonical member order from separate file")]
#[test_case(true; "canonical member order from consumer file")]
fn compatible_structure_mixins_use_first_member_order(reverse: bool) {
    let first = parse_document(&format!(
        "{HEADER}@mixin structure M {{a: String, b: String}}"
    ))
    .unwrap();
    let second = parse_document(&format!(
        "{HEADER}@mixin structure M {{b: String, a: String}}\nstructure S with [M] {{}}"
    ))
    .unwrap();
    let mut files = [("first", &first), ("second", &second)];
    if reverse {
        files.reverse();
    }
    let model = assemble(&files).unwrap();
    let expected = if reverse { ["b", "a"] } else { ["a", "b"] };
    for id in ["example#M", "example#S"] {
        assert_eq!(
            model.shapes[id]
                .members()
                .iter()
                .map(|member| member.name.as_str())
                .collect::<Vec<_>>(),
            expected,
        );
    }
}

#[test_case(false; "canonical error order from separate file")]
#[test_case(true; "canonical error order from consumer file")]
fn compatible_operation_mixins_use_first_error_order(reverse: bool) {
    let first = parse_document(&format!(
        "{HEADER}@error(\"client\") structure A {{}}\n@error(\"client\") structure B {{}}\n\
         @mixin operation M {{errors: [A, B]}}"
    ))
    .unwrap();
    let second = parse_document(&format!(
        "{HEADER}@mixin operation M {{errors: [B, A]}}\noperation O with [M] {{}}"
    ))
    .unwrap();
    let mut files = [("first", &first), ("second", &second)];
    if reverse {
        files.reverse();
    }
    let model = assemble(&files).unwrap();
    let expected = if reverse {
        ["example#B", "example#A"]
    } else {
        ["example#A", "example#B"]
    };
    for id in ["example#M", "example#O"] {
        let ResolvedShape::Operation(operation) = &model.shapes[id] else {
            panic!("expected operation: {id}");
        };
        assert_eq!(operation.errors, expected);
    }
    assert_eq!(model.shapes["example#O"], model.shapes["example#M"]);
    let IntroducedBindings::Operation(local) = &model.introduced_bindings["example#O"] else {
        panic!("expected introduced operation bindings");
    };
    assert_eq!(local, &Vec::<String>::new());
    let mut expanded = model.clone();
    expanded.expand_mixins(&model.mixins).unwrap();
    assert_eq!(expanded, model);
    let mut replay = expanded.into_expanded_mixins(&model.mixins).unwrap();
    assert_eq!(replay, model);
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    let output = to_idl(&model).unwrap();
    let reload = parse_document(&output["example.smithy"]).unwrap();
    assert_eq!(assemble(&[("reload", &reload)]).unwrap(), model);

    let ResolvedShape::Operation(consumer) = replay.shapes.get_mut("example#O").unwrap() else {
        panic!("expected operation O");
    };
    consumer.errors.reverse();
    assert_eq!(
        replay.validate_mixins(),
        Err(Kind::MixinConflict("example#O".into()))
    );
}

#[test_case(false, "Missing"; "unresolved inherited override last")]
#[test_case(true, "Missing"; "unresolved inherited override first")]
#[test_case(false, "String"; "valid inherited restatement last")]
#[test_case(true, "String"; "valid inherited restatement first")]
fn local_mixin_origins_follow_resolved_overrides(reverse: bool, target: &str) {
    let base = "@mixin structure Base {x: String}";
    let original = parse_document(&format!(
        "{HEADER}{base}\n@mixin structure M with [Base] {{}}\nstructure S with [M] {{}}"
    ))
    .unwrap();
    let source = format!(
        "{HEADER}{base}\n@mixin structure M with [Base] {{x: {target}}}\n\
         structure S with [M] {{X: String}}"
    );
    let alternate = parse_document(&source).unwrap();
    let mut files = [("original", &original), ("alternate", &alternate)];
    assert!(assemble(&files[..1]).is_ok());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let collision = Kind::MemberCaseConflict("example#S$X".into(), "example#S$x".into());
    let finding = report
        .diagnostics
        .iter()
        .find(|d| d.kind == collision)
        .unwrap_or_else(|| panic!("{report:?}"));
    assert_eq!(finding.primary.source, "alternate");
    assert_eq!(&source[finding.primary.span.clone()], "X");
    let related = finding.related.as_ref().unwrap();
    assert_eq!(related.source, "alternate");
    let expected = if target == "Missing" {
        assert!(
            report
                .diagnostics
                .iter()
                .any(|d| d.kind == Kind::UnknownTarget("example#Missing".into()))
        );
        source.find("Base {x:").unwrap() + "Base {".len()
    } else {
        source.find("[Base] {x:").unwrap() + "[Base] {".len()
    };
    assert_eq!(related.span, expected..expected + 1);
}

#[test_case(false, false; "structure companion first")]
#[test_case(true, false; "union companion first")]
#[test_case(false, true; "recursive alternative last")]
#[test_case(true, true; "recursive alternative first")]
fn structure_union_recursion_requires_a_compatible_selection(reverse: bool, cycle: bool) {
    let doc = |body: &str| parse_document(&format!("{HEADER}{body}")).unwrap();
    let a = doc(if cycle {
        "structure A {}\nstructure C {}"
    } else {
        "structure A {@required u: U}\nstructure C {}"
    });
    let b = doc(if cycle {
        "structure A {@required u: U}\nunion U {a: A}\nstructure C {x: String}"
    } else {
        "union U {a: A}\nstructure C {x: String}"
    });
    let mut files = [("a", &a), ("b", &b)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let mut recursions = Vec::new();
    let mut conflicts = Vec::new();
    for finding in &report.diagnostics {
        match &finding.kind {
            Kind::InvalidRecursion(id) => recursions.push(id.as_str()),
            Kind::IncompatibleShape(id) => conflicts.push(id.as_str()),
            _ => panic!("{report:?}"),
        }
    }
    if cycle {
        assert_eq!(recursions, ["example#U"]);
        assert_eq!(conflicts, ["example#A", "example#C"]);
    } else {
        assert_eq!(recursions, Vec::<&str>::new());
        assert_eq!(conflicts, ["example#C"]);
    }
}

#[test_case(false; "rejected override in repeat")]
#[test_case(true; "rejected override in first declaration")]
fn case_conflicts_link_to_the_inherited_member_after_rejection(reverse: bool) {
    let base = format!("{HEADER}@mixin structure M {{x: String}}\nstructure S with [M] {{}}");
    let source = format!("{HEADER}structure S with [M] {{x: Integer, X: String}}");
    let a = parse_document(&base).unwrap();
    let b = parse_document(&source).unwrap();
    let mut files = [("a", &a), ("b", &b)];
    assert!(assemble(&files[..1]).is_ok());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.kind == Kind::MixinConflict("example#S$x".into()))
    );
    let case = report
        .diagnostics
        .iter()
        .find(|d| matches!(d.kind, Kind::MemberCaseConflict(..)))
        .unwrap_or_else(|| panic!("{report:?}"));
    assert_eq!(
        case.kind,
        Kind::MemberCaseConflict("example#S$X".into(), "example#S$x".into())
    );
    assert_eq!(case.primary.source, "b");
    assert_eq!(&source[case.primary.span.clone()], "X");
    let related = case.related.as_ref().unwrap();
    assert_eq!(related.source, "a");
    assert_eq!(&base[related.span.clone()], "x");
}

#[test_case(false, false; "inherited lowercase first")]
#[test_case(true, false; "inherited uppercase first")]
#[test_case(false, true; "conflicting local override on repeat")]
#[test_case(true, true; "conflicting local override first")]
fn locates_member_conflicts_at_the_occurrence_suppliers(reverse: bool, override_member: bool) {
    let a = format!("{HEADER}@mixin structure M {{x: String}}\nstructure S with [M] {{}}");
    let (mixin, consumer) = if override_member {
        ("x", "X: String")
    } else {
        ("X", "")
    };
    let b = format!(
        "{HEADER}@mixin structure M {{{mixin}: String}}\nstructure S with [M] {{{consumer}}}"
    );
    let lower = parse_document(&a).unwrap();
    let upper = parse_document(&b).unwrap();
    let mut files = [("a", &lower), ("b", &upper)];
    assert!(assemble(&files[..1]).is_ok());
    if !override_member {
        assert!(assemble(&files[1..]).is_ok());
    }
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let case = report
        .diagnostics
        .iter()
        .find(
            |d| matches!(&d.kind, Kind::MemberCaseConflict(id, _) if id.starts_with("example#S$")),
        )
        .unwrap_or_else(|| panic!("{report:?}"));
    let related = case.related.as_ref().unwrap();
    if override_member {
        assert_eq!(case.primary.source, "b");
        assert_eq!(&b[case.primary.span.clone()], "X");
        assert_eq!(related.source, "b");
        assert_eq!(&b[related.span.clone()], "x");
    } else {
        let (earlier, later, primary, previous) = if reverse {
            (&b, &a, "x", "X")
        } else {
            (&a, &b, "X", "x")
        };
        assert_eq!(case.primary.source, files[1].0);
        assert_eq!(&later[case.primary.span.clone()], primary);
        assert_eq!(related.source, files[0].0);
        assert_eq!(&earlier[related.span.clone()], previous);
    }
}

#[test_case(false; "bad override follows the canonical mixin")]
#[test_case(true; "bad override supplies the canonical mixin")]
fn links_override_errors_to_the_local_mixin(reverse: bool) {
    let valid = parse_document(&format!(
        "{HEADER}@mixin structure M {{x: String}}\nstructure S with [M] {{}}"
    ))
    .unwrap();
    let source =
        format!("{HEADER}@mixin structure M {{x: String}}\nstructure S with [M] {{x: Integer}}");
    let invalid = parse_document(&source).unwrap();
    let mut files = [("valid", &valid), ("invalid", &invalid)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let error = report
        .diagnostics
        .iter()
        .find(|d| d.kind == Kind::MixinConflict("example#S$x".into()))
        .unwrap_or_else(|| panic!("{report:?}"));
    let related = error.related.as_ref().unwrap();
    assert_eq!(error.primary.source, "invalid");
    assert_eq!(related.source, "invalid");
    assert_eq!(related.span.start, source.find("M {").unwrap());
    assert_eq!(&source[related.span.clone()], "M");
}

#[test_case(false, false; "split cycle forward")]
#[test_case(true, false; "split cycle reverse")]
#[test_case(false, true; "cycle in alternate file last")]
#[test_case(true, true; "cycle in alternate file first")]
fn recursion_requires_a_compatible_selection(reverse: bool, cycle: bool) {
    let doc = |body: &str| parse_document(&format!("{HEADER}{body}")).unwrap();
    let (a, b) = if cycle {
        (
            "list A {member: String}\nlist C {member: String}",
            "list A {member: B}\nlist B {member: A}\nlist C {member: Integer}",
        )
    } else {
        (
            "list A {member: B}\nlist C {member: String}",
            "list B {member: A}\nlist C {member: Integer}",
        )
    };
    let (a, b) = (doc(a), doc(b));
    if cycle {
        assert!(assemble(&[("a", &a)]).is_ok());
        assert!(matches!(
            assemble_with_diagnostics(&[("b", &b)]).diagnostics[0].kind,
            Kind::InvalidRecursion(_)
        ));
    } else {
        let stub_b = doc("list B {member: String}");
        let stub_a = doc("list A {member: String}");
        assert!(assemble(&[("a", &a), ("stub", &stub_b)]).is_ok());
        assert!(assemble(&[("b", &b), ("stub", &stub_a)]).is_ok());
    }
    let mut files = [("a", &a), ("b", &b)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let mut cycles = Vec::new();
    let mut conflicts = Vec::new();
    for diagnostic in &report.diagnostics {
        match &diagnostic.kind {
            Kind::InvalidRecursion(id) => {
                assert_eq!(diagnostic.primary.source, "b");
                cycles.push(id.as_str());
            }
            Kind::IncompatibleShape(id) => conflicts.push(id.as_str()),
            _ => panic!("{report:?}"),
        }
    }
    if cycle {
        assert_eq!(cycles, ["example#A", "example#B"]);
        assert_eq!(conflicts, ["example#A", "example#C"]);
    } else {
        assert_eq!(cycles, Vec::<&str>::new());
        assert_eq!(conflicts, ["example#C"]);
    }
}

#[test_case(false; "read resource first")]
#[test_case(true; "read resource last")]
fn resource_witness_uses_the_selected_elision_provider(reverse: bool) {
    let doc = |body: &str| parse_document(&format!("{HEADER}{body}")).unwrap();
    let read =
        doc("resource R {identifiers: {id: String}, read: O}\n@readonly operation O {input: S}");
    let input = "string Key\nstructure S for R {@required $id}";
    let other = doc(&format!("resource R {{identifiers: {{id: Key}}}}\n{input}"));
    let support = doc(input);
    assert!(assemble(&[("read", &read), ("support", &support)]).is_ok());
    assert!(assemble(&[("other", &other)]).is_ok());
    let mut files = [("read", &read), ("other", &other)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(conflict.kind, Kind::IncompatibleShape("example#R".into()));
}

#[test_case(false, "map M {key: Key, value: String}", "string Key", "operation Key {}", &Kind::InvalidMemberTarget("example#Key".into()); "map with operation last")]
#[test_case(true, "map M {key: Key, value: String}", "string Key", "operation Key {}", &Kind::InvalidMemberTarget("example#Key".into()); "map with operation first")]
#[test_case(false, "resource R {identifiers: {id: Key}}", "string Key", "operation Key {}", &Kind::InvalidRelationship { property: "identifiers", target: "example#Key".into() }; "resource with operation last")]
#[test_case(true, "resource R {identifiers: {id: Key}}", "string Key", "operation Key {}", &Kind::InvalidRelationship { property: "identifiers", target: "example#Key".into() }; "resource with operation first")]
#[test_case(false, "operation O {input: Key}", "structure Key {}", "string Key", &Kind::InvalidOperationTarget { property: "input", target: "example#Key".into() }; "operation with string last")]
#[test_case(true, "operation O {input: Key}", "structure Key {}", "string Key", &Kind::InvalidOperationTarget { property: "input", target: "example#Key".into() }; "operation with string first")]
fn repeated_reference_uses_the_local_target_kind(
    reverse: bool,
    owner: &str,
    valid_target: &str,
    invalid_target: &str,
    expected: &Kind,
) {
    let valid = parse_document(&format!("{HEADER}{valid_target}\n{owner}")).unwrap();
    let source = format!("{HEADER}{invalid_target}\n{owner}");
    let invalid = parse_document(&source).unwrap();
    let mut files = [("valid", &valid), ("invalid", &invalid)];
    assert!(assemble(&files[..1]).is_ok());
    let invalid_alone = assemble_with_diagnostics(&files[1..]);
    assert_eq!(&invalid_alone.diagnostics[0].kind, expected);
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert_eq!(report.diagnostics.len(), 2, "{report:?}");
    let invalid = report
        .diagnostics
        .iter()
        .find(|d| &d.kind == expected)
        .unwrap_or_else(|| panic!("{report:?}"));
    assert_eq!(invalid.primary.source, "invalid");
    assert_eq!(&source[invalid.primary.span.clone()], "Key");
    if !matches!(expected, Kind::InvalidMemberTarget(_)) {
        let related = invalid.related.as_ref().unwrap();
        assert_eq!(related.source, "invalid");
        assert_eq!(&source[related.span.clone()], "Key");
    }
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.kind == Kind::IncompatibleShape("example#Key".into()))
    );
}

#[test_case(false; "resource and mixin first")]
#[test_case(true; "mixin only first")]
fn reports_private_elisions_in_each_repeat(reverse: bool) {
    let data = parse_document(
        "namespace data\n@private string Key\nresource R {identifiers: {x: Key}}\n\
         @mixin structure Fields for R {$x}",
    )
    .unwrap();
    let bound_source = format!("{HEADER}structure S for data#R with [data#Fields] {{$x}}");
    let bound = parse_document(&bound_source).unwrap();
    let mixed_source = format!("{HEADER}structure S with [data#Fields] {{$x}}");
    let mixed = parse_document(&mixed_source).unwrap();
    let mut files = [("bound", &bound), ("mixed", &mixed), ("data", &data)];
    for (site, doc) in &files[..2] {
        let control = assemble_with_diagnostics(&[(*site, *doc), files[2]]);
        assert_eq!(control.diagnostics.len(), 1, "{control:?}");
        assert_eq!(
            control.diagnostics[0].kind,
            Kind::PrivateTarget("data#Key".into())
        );
    }
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    assert_eq!(report.diagnostics.len(), 2, "{report:?}");
    for (site, source) in [("bound", &bound_source), ("mixed", &mixed_source)] {
        let error = report
            .diagnostics
            .iter()
            .find(|d| d.primary.source == site)
            .unwrap_or_else(|| panic!("{report:?}"));
        assert_eq!(error.kind, Kind::PrivateTarget("data#Key".into()));
        assert_eq!(&source[error.primary.span.clone()], "$x");
        assert_eq!(
            error.related.as_ref().unwrap().source,
            if site == "bound" { "bound" } else { "data" }
        );
    }
}

#[test_case(false, ""; "private provider first")]
#[test_case(true, ""; "private provider last")]
#[test_case(false, "@input structure I {}\noperation X {input:I}\noperation Y {input:I}"; "independent reuse forward")]
#[test_case(true, "@input structure I {}\noperation X {input:I}\noperation Y {input:I}"; "independent reuse reverse")]
fn partial_witness_io(reverse: bool, extra: &str) {
    let provider =
        parse_document("namespace b\n@private @mixin structure Hide {}\nstructure P {}").unwrap();
    let other = parse_document("namespace b\nstructure P {x:String}").unwrap();
    let target = parse_document("namespace b\n@input structure T with [Hide] {}").unwrap();
    let owners = parse_document(&format!(
        "namespace a\noperation O {{input:b#T }}\noperation Q {{input:b#T }}\n{extra}"
    ))
    .unwrap();
    let mut files = [
        ("provider", &provider),
        ("other", &other),
        ("target", &target),
        ("owners", &owners),
    ];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let mut expected = Vec::new();
    if !extra.is_empty() {
        expected.push(Kind::ReusedOperationIo("a#I".into()));
    }
    expected.extend([
        Kind::UnknownTarget("b#T".into()),
        Kind::UnknownTarget("b#T".into()),
        Kind::IncompatibleShape("b#P".into()),
    ]);
    assert!(
        report.diagnostics.iter().map(|d| &d.kind).eq(&expected),
        "{report:?}"
    );
}

#[test_case(false, "E"; "restated private error last")]
#[test_case(true, "E"; "restated private error first")]
#[test_case(false, "Other"; "additional accepted error last")]
#[test_case(true, "Other"; "additional accepted error first")]
fn bridged_operation_errors(reverse: bool, target: &str) {
    let base = parse_document(
        "namespace b\n@private @error(\"client\") structure E {}\n\
         @error(\"client\") structure Other {}\n@mixin operation M { errors:[E] }",
    )
    .unwrap();
    let bridge = parse_document("namespace a\n@mixin operation Bridge with [b#M] {}").unwrap();
    let implicit = parse_document("namespace b\noperation S with [a#Bridge] {}").unwrap();
    let explicit = parse_document(&format!(
        "namespace b\noperation S with [a#Bridge] {{errors:[{target}] }}"
    ))
    .unwrap();
    let mut files = [
        ("base", &base),
        ("bridge", &bridge),
        ("implicit", &implicit),
        ("explicit", &explicit),
    ];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let mut expected = vec![Kind::PrivateInheritedOperationError {
        operation: "a#Bridge".into(),
        target: "b#E".into(),
    }];
    if target != "E" {
        expected.push(Kind::IncompatibleShape("b#S".into()));
    }
    assert!(
        report.diagnostics.iter().map(|d| &d.kind).eq(&expected),
        "{report:?}"
    );
}

#[test_case(false, ""; "structure first")]
#[test_case(true, ""; "union first")]
#[test_case(false, "@mixin structure C with [C] {}"; "independent cycle first")]
#[test_case(true, "@mixin structure C with [C] {}"; "independent cycle last")]
fn kind_change_excludes_companion_edge(reverse: bool, extra: &str) {
    let a = parse_document(&format!(
        "{HEADER}@mixin structure A with [B] {{}}\n{extra}"
    ))
    .unwrap();
    let b = parse_document(&format!(
        "{HEADER}@mixin union A {{ x:String }}\n@mixin structure B with [A] {{}}"
    ))
    .unwrap();
    let mut files = [("a", &a), ("b", &b)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let mut expected = Vec::new();
    if !extra.is_empty() {
        expected.push(Kind::MixinCycle("example#C".into()));
    }
    if reverse {
        expected.push(Kind::MixinKind("example#A".into()));
    }
    expected.push(Kind::IncompatibleShape("example#A".into()));
    assert!(
        report.diagnostics.iter().map(|d| &d.kind).eq(&expected),
        "{report:?}"
    );
}

#[test_case(false, 1; "invalid key last")]
#[test_case(true, 1; "invalid key first")]
#[test_case(false, 10; "invalid key beyond witness budget")]
#[test_case(true, 10; "valid key beyond witness budget")]
fn repeated_map_keys(reverse: bool, count: usize) {
    let valid = parse_document(&format!("{HEADER}map M {{key:String,value:String}}")).unwrap();
    let text = format!("{HEADER}map M {{key:Integer,value:String}}");
    let invalid = parse_document(&text).unwrap();
    let mut files = vec![("valid", &valid); count];
    files.push(("invalid", &invalid));
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let (key, conflicts) = report.diagnostics.split_first().unwrap();
    assert_eq!(key.kind, Kind::InvalidMapKey("smithy.api#Integer".into()));
    assert_eq!(key.primary.source, "invalid");
    assert_eq!(&text[key.primary.span.clone()], "Integer");
    assert_eq!(conflicts.len(), if reverse { count } else { 1 });
    assert!(
        conflicts
            .iter()
            .all(|d| d.kind == Kind::IncompatibleShape("example#M".into()))
    );
}

#[test_case(false, 1; "string key declaration first")]
#[test_case(true, 1; "integer key declaration first")]
#[test_case(false, 8; "integer key beyond witness budget")]
#[test_case(true, 8; "string keys beyond witness budget")]
fn checks_map_key_kind_in_compatible_files(reverse: bool, valid_count: usize) {
    let map = "map M {key:Key,value:String}";
    let valid = parse_document(&format!("{HEADER}string Key\n{map}")).unwrap();
    let source = format!("{HEADER}integer Key\n{map}");
    let invalid = parse_document(&source).unwrap();
    let names: Vec<_> = (0..valid_count).map(|i| format!("valid-{i}")).collect();
    let mut files: Vec<_> = names.iter().map(|name| (name.as_str(), &valid)).collect();
    assert!(assemble(&files).is_ok());
    let invalid_alone = assemble(&[("invalid", &invalid)]).unwrap_err();
    files.push(("invalid", &invalid));
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let (key, conflicts) = report.diagnostics.split_first().unwrap();
    assert_eq!(key.kind, Kind::InvalidMapKey("example#Key".into()));
    assert_eq!(key.primary.source, "invalid");
    assert_eq!(&source[key.primary.span.clone()], "Key");
    assert_eq!(assemble(&files).unwrap_err(), invalid_alone);
    assert_eq!(conflicts.len(), if reverse { valid_count } else { 1 });
    let first_conflict = if reverse { 1 } else { valid_count };
    for (conflict, &(source, _)) in conflicts.iter().zip(&files[first_conflict..]) {
        assert_eq!(conflict.kind, Kind::IncompatibleShape("example#Key".into()));
        assert_eq!(conflict.primary.source, source);
    }
}

#[test_case(false; "unambiguous resource first")]
#[test_case(true; "ambiguous resource first")]
fn repeated_structures_elide_against_their_local_resource(reverse: bool) {
    let valid = parse_document(&format!(
        "{HEADER}structure S for R {{$id}}\nresource R {{ identifiers: {{id: String}} }}"
    ))
    .unwrap();
    let source = format!(
        "{HEADER}structure S for R {{$id}}\n\
         resource R {{ identifiers: {{id: String}} properties: {{id: Integer}} }}"
    );
    let invalid = parse_document(&source).unwrap();
    let mut files = [("valid", &valid), ("invalid", &invalid)];
    assert!(assemble(&files[..1]).is_ok());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [elision, structure, resource, fields @ ..] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        elision.kind,
        Kind::ConflictingElision {
            member: "id".into(),
            first: "smithy.api#String".into(),
            second: "smithy.api#Integer".into(),
        }
    );
    assert_eq!(elision.primary.source, "invalid");
    assert_eq!(&source[elision.primary.span.clone()], "$id");
    let related = elision.related.as_ref().unwrap();
    assert_eq!(related.source, "invalid");
    assert_eq!(&source[related.span.clone()], "R");
    assert_eq!(structure.kind, Kind::IncompatibleShape("example#S".into()));
    assert_eq!(resource.kind, Kind::IncompatibleShape("example#R".into()));
    assert!(
        fields
            .iter()
            .all(|d| d.kind == Kind::InvalidResourceField("id".into()))
    );
}

#[test_case(false, false; "identifier first")]
#[test_case(true, false; "identifier last")]
#[test_case(false, true; "nested list first")]
#[test_case(true, true; "nested list last")]
fn partial_witness_compatibility(reverse: bool, nested: bool) {
    let doc = |body: &str| parse_document(&format!("$version: \"2.0\"\nnamespace {body}")).unwrap();
    let service = doc(if nested {
        "a\nservice S {operations:[O]}\noperation O {input: I}\nstructure I {x:b#Keys,y:c#Keys}"
    } else {
        "a\nservice S {resources:[R]}\nresource R {identifiers:{x:b#Key,y:c#Key}}"
    });
    let lists = if nested {
        "\nlist Keys {member: Inner}\nlist Inner {member: Key}"
    } else {
        ""
    };
    let b = doc(&format!("b\nstring Key\nstring P{lists}"));
    let c = doc(&format!("c\nstring Key{lists}"));
    let other = doc("b\ninteger P");
    let mut files = [
        ("service", &service),
        ("b", &b),
        ("c", &c),
        ("other", &other),
    ];
    drop(assemble(&files[..3]).unwrap());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(conflict.kind, Kind::IncompatibleShape("b#P".into()));
}

#[test_case(false, MISSING_MEMBER, EXPLICIT_MEMBER, "", 2; "inherited member first")]
#[test_case(true, MISSING_MEMBER, EXPLICIT_MEMBER, "", 2; "inherited member last")]
#[test_case(false, MISSING_ERROR, EXPLICIT_ERROR, "", 2; "inherited error first")]
#[test_case(true, MISSING_ERROR, EXPLICIT_ERROR, "", 2; "inherited error last")]
#[test_case(false, INDIRECT_MEMBER, EXPLICIT_MEMBER, "", 2; "transitive member first")]
#[test_case(true, INDIRECT_MEMBER, EXPLICIT_MEMBER, "", 2; "transitive member last")]
#[test_case(false, INDIRECT_ERROR, EXPLICIT_ERROR, "", 2; "transitive error first")]
#[test_case(true, INDIRECT_ERROR, EXPLICIT_ERROR, "", 2; "transitive error last")]
#[test_case(false, MISSING_MEMBER, "structure S with [M] {x:Other}", "S", 2; "other member last")]
#[test_case(true, MISSING_MEMBER, "structure S with [M] {x:Other}", "S", 2; "other member first")]
#[test_case(false, MISSING_ERROR, "operation S with [M] { errors:[Other] }", "S", 2; "other error last")]
#[test_case(true, MISSING_ERROR, "operation S with [M] { errors:[Other] }", "S", 2; "other error first")]
#[test_case(false, "operation O {}", "operation O {errors:[Missing]}", "O", 1; "missing error last")]
#[test_case(true, "operation O {}", "operation O {errors:[Missing]}", "O", 1; "missing error first")]
#[test_case(false, "structure S {x:X}", "structure S {x:Y}", "S", 2; "different members forward")]
#[test_case(true, "structure S {x:X}", "structure S {x:Y}", "S", 2; "different members reverse")]
#[test_case(false, "structure S {x:X}", "structure S {x:example#X}", "", 2; "same member forward")]
#[test_case(true, "structure S {x:X}", "structure S {x:example#X}", "", 2; "same member reverse")]
#[test_case(false, "operation O {errors:[X]}", "operation O {errors:[example#X]}", "", 2; "same error forward")]
#[test_case(true, "operation O {errors:[X]}", "operation O {errors:[example#X]}", "", 2; "same error reverse")]
fn rejected_reference_identity(
    reverse: bool,
    left: &str,
    right: &str,
    conflict: &str,
    unknown: usize,
) {
    let doc = |body| parse_document(&format!("{HEADER}{body}")).unwrap();
    let a = doc(left);
    let b = doc(right);
    let mut files = [("a", &a), ("b", &b)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let mut findings = report.diagnostics.as_slice();
    if !conflict.is_empty() {
        let (last, rest) = findings.split_last().unwrap();
        assert_eq!(
            last.kind,
            Kind::IncompatibleShape(format!("example#{conflict}")),
            "{report:?}"
        );
        assert_eq!(last.primary.source, files[1].0);
        assert_eq!(last.related.as_ref().unwrap().source, files[0].0);
        findings = rest;
    }
    assert_eq!(findings.len(), unknown, "{report:?}");
    assert!(
        findings
            .iter()
            .all(|d| matches!(d.kind, Kind::UnknownTarget(_)))
    );
}

#[test_case(false, BOUND, RESOURCE, "resource"; "resource last")]
#[test_case(true, BOUND, RESOURCE, "resource"; "resource first")]
#[test_case(false, MIXED, PROPERTY, "resource"; "mixin resource last")]
#[test_case(true, MIXED, PROPERTY, "resource"; "mixin resource first")]
#[test_case(false, MEMBER, "structure Child {id: Item}", "structure"; "member last")]
#[test_case(true, MEMBER, "structure Child {id: Item}", "structure"; "member first")]
#[test_case(false, "operation O {errors: [E]}", ERROR, "structure"; "operation error last")]
#[test_case(true, "operation O {errors: [E]}", ERROR, "structure"; "operation error first")]
#[test_case(false, BOUND, RESOURCE, "string"; "identifier target last")]
#[test_case(true, BOUND, RESOURCE, "string"; "identifier target first")]
fn partial_witness_member(reverse: bool, operation: &str, dependency: &str, layer: &str) {
    let doc = |body: &str| parse_document(&format!("{HEADER}{body}")).unwrap();
    let (first, second, stable, omitted) = match layer {
        "resource" => (
            "resource P {identifiers: {x: String}}",
            "resource P {}",
            "string Item",
            dependency,
        ),
        "structure" => (
            "structure P {x: String}",
            "structure P {}",
            "string Item",
            dependency,
        ),
        _ => ("integer P", "string P", dependency, "string Item"),
    };
    let service = doc(&format!(
        "service S {{operations: [O] rename: {{\"example#Item\": \"Alias\"}}}}\n\
         {operation}\n{stable}"
    ));
    let a = doc(first);
    let b = doc(&format!("{omitted}\n{second}"));
    let mut files = [("service", &service), ("b", &b), ("a", &a)];
    drop(assemble(&files[..2]).unwrap());
    if !reverse {
        files.swap(1, 2);
    }
    let report = assemble_with_diagnostics(&files);
    let [conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(conflict.kind, Kind::IncompatibleShape("example#P".into()));
}

#[test_case(false; "mixin last")]
#[test_case(true; "mixin first")]
fn partial_witness_rename(reverse: bool) {
    let doc = |body: &str| parse_document(&format!("{HEADER}{body}")).unwrap();
    let service = doc(
        "service S {operations: [O] rename: {\"example#Item\": \"Alias\" \"example#O\": \"Bad\"}}\n\
         operation O {input: I}\nstructure I with [M] {}\nstructure Item {}",
    );
    let other = doc("structure P {x: Item}");
    let mixin = doc("@mixin structure M {x: Item}\nstructure P {}");
    let mut files = [("service", &service), ("other", &other), ("mixin", &mixin)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [conflict, rename] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(conflict.kind, Kind::IncompatibleShape("example#P".into()));
    assert_eq!(rename.kind, Kind::InvalidRename("example#O".into()));
}

#[test_case(false, false; "resource operation first")]
#[test_case(true, false; "resource operation last")]
#[test_case(false, true; "local identifier first")]
#[test_case(true, true; "local identifier last")]
fn partial_witness_does_not_rebind_to_prelude(reverse: bool, identifiers: bool) {
    let doc = |body| parse_document(&format!("{HEADER}{body}")).unwrap();
    let (resource, bound, other) = if identifiers {
        (
            doc(
                "resource Parent {identifiers: {id: String}, resources: [Child]}\n\
                 resource Child {identifiers: {id: example#String}}",
            ),
            doc("string String\nstring P"),
            doc("integer P"),
        )
    } else {
        (
            doc(
                "resource R {properties: {label: smithy.api#String}, read: String }\n\
         structure I {label: smithy.api#String}",
            ),
            doc("@readonly operation String {output: I }\noperation P {}"),
            doc("operation P {input: I }"),
        )
    };
    let mut files = [
        ("resource", &resource),
        ("bound", &bound),
        ("other", &other),
    ];
    drop(assemble(&files[..2]).unwrap());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(conflict.kind, Kind::IncompatibleShape("example#P".into()));
}

#[test_case(false, "Integer", ""; "same explicit target last")]
#[test_case(true, "Integer", ""; "same explicit target first")]
#[test_case(false, "String", ""; "different explicit target last")]
#[test_case(true, "String", ""; "different explicit target first")]
#[test_case(false, "Integer", "with [M]"; "same retained target last")]
#[test_case(true, "Integer", "with [M]"; "same retained target first")]
#[test_case(false, "String", "with [M]"; "different retained target last")]
#[test_case(true, "String", "with [M]"; "different retained target first")]
fn rejected_identifier_elision_matches_known_target(reverse: bool, target: &str, mixin: &str) {
    let resource = format!(
        "{HEADER}resource R {{identifiers: {{id: Integer}}}}\n@mixin structure M {{id: Integer}}"
    );
    let base = parse_document(&resource).unwrap();
    let elided = parse_document(&format!("{HEADER}structure S for R {mixin} {{$id}}")).unwrap();
    let explicit =
        parse_document(&format!("{HEADER}structure S {mixin} {{id: {target}}}")).unwrap();
    let mut files = [
        ("elided", &elided),
        ("explicit", &explicit),
        ("base", &base),
    ];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let (invalid, conflicts) = report
        .diagnostics
        .split_last()
        .unwrap_or_else(|| panic!("{report:?}"));
    assert_eq!(
        invalid.kind,
        Kind::InvalidRelationship {
            property: "identifiers",
            target: "smithy.api#Integer".into(),
        }
    );
    assert_eq!(invalid.primary.source, "base");
    assert_eq!(&resource[invalid.primary.span.clone()], "Integer");
    if target == "Integer" {
        assert!(conflicts.is_empty(), "{report:?}");
        assert_eq!(
            assemble(&files).unwrap_err().message,
            invalid.kind.to_string()
        );
    } else {
        let conflicts = if mixin.is_empty() {
            conflicts
        } else {
            let (failure, rest) = conflicts.split_first().unwrap();
            assert_eq!(failure.kind, Kind::MixinConflict("example#S$id".into()));
            rest
        };
        let [conflict] = conflicts else {
            panic!("{report:?}")
        };
        assert_eq!(conflict.kind, Kind::IncompatibleShape("example#S".into()));
    }
}

#[test_case(false, true; "distinct private elisions forward")]
#[test_case(true, true; "distinct private elisions reverse")]
#[test_case(false, false; "same private target explicit last")]
#[test_case(true, false; "same private target explicit first")]
fn rejected_elision_identity(reverse: bool, distinct: bool) {
    let resource = |ns| {
        parse_document(&format!(
            "namespace {ns}\n@private string Key\nresource R {{identifiers: {{id: Key}}}}"
        ))
        .unwrap()
    };
    let b = resource("b");
    let c = resource("c");
    let first = parse_document(&format!("{HEADER}structure S for b#R {{$id}}")).unwrap();
    let body = if distinct {
        "for c#R {$id}"
    } else {
        "{id: b#Key}"
    };
    let second = parse_document(&format!("{HEADER}structure S {body}")).unwrap();
    let mut files = [("first", &first), ("second", &second), ("b", &b), ("c", &c)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let mut expected = vec![
        Kind::PrivateTarget("b#Key".into()),
        if distinct {
            Kind::PrivateTarget("c#Key".into())
        } else {
            Kind::UnknownTarget("b#Key".into())
        },
    ];
    if reverse {
        expected.reverse();
    }
    if distinct {
        expected.push(Kind::IncompatibleShape("example#S".into()));
    }
    assert!(
        report.diagnostics.iter().map(|d| &d.kind).eq(&expected),
        "{report:?}"
    );
}

#[test_case(false, "E"; "matching private error last")]
#[test_case(true, "E"; "matching private error first")]
#[test_case(false, "Other"; "distinct private error last")]
#[test_case(true, "Other"; "distinct private error first")]
fn private_inherited_operation_error_identity(reverse: bool, target: &str) {
    let base = parse_document(
        "namespace b\n@private @error(\"client\") structure E {}\n\
         @private @error(\"client\") structure Other {}\n@mixin operation M { errors: [E] }",
    )
    .unwrap();
    let operation = |body: &str| {
        parse_document(&format!("namespace a\noperation S with [b#M] {{ {body} }}")).unwrap()
    };
    let inherited = operation("");
    let explicit = operation(&format!("errors: [b#{target}]"));
    let mut files = [
        ("inherited", &inherited),
        ("explicit", &explicit),
        ("b", &base),
    ];
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    let mut expected = vec![
        Kind::UnknownTarget(format!("b#{target}")),
        Kind::PrivateInheritedOperationError {
            operation: "a#S".into(),
            target: "b#E".into(),
        },
    ];
    if target != "E" {
        expected.push(Kind::IncompatibleShape("a#S".into()));
    }
    assert!(
        report.diagnostics.iter().map(|d| &d.kind).eq(&expected),
        "{report:?}"
    );
}

#[test_case(false, "Key"; "matching explicit target last")]
#[test_case(true, "Key"; "matching explicit target first")]
#[test_case(false, "Other"; "different explicit target last")]
#[test_case(true, "Other"; "different explicit target first")]
fn rejected_inherited_elision_identity(reverse: bool, target: &str) {
    let base = parse_document(
        "namespace b\n@private string Key\n@private string Other\n\
         @mixin structure M {id: Key}",
    )
    .unwrap();
    let inherited = parse_document(&format!("{HEADER}structure S with [b#M] {{$id}}")).unwrap();
    let explicit = parse_document(&format!(
        "{HEADER}structure S with [b#M] {{id: b#{target}}}"
    ))
    .unwrap();
    let mut files = [
        ("inherited", &inherited),
        ("explicit", &explicit),
        ("b", &base),
    ];
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    let mut expected = vec![
        Kind::UnknownTarget(format!("b#{target}")),
        Kind::PrivateTarget("b#Key".into()),
        Kind::PrivateInheritedTarget {
            member: "example#S$id".into(),
            target: "b#Key".into(),
        },
    ];
    if reverse {
        expected.swap(1, 2);
    }
    if target != "Key" {
        expected.push(Kind::IncompatibleShape("example#S".into()));
    }
    assert!(
        report.diagnostics.iter().map(|d| &d.kind).eq(&expected),
        "{report:?}"
    );
}

#[test_case(false, "String"; "different resource targets forward")]
#[test_case(true, "String"; "different resource targets reverse")]
#[test_case(false, "Key"; "same resource target forward")]
#[test_case(true, "Key"; "same resource target reverse")]
fn conflicting_resource_elision_identity(reverse: bool, second: &str) {
    let base = parse_document(&format!(
        "{HEADER}string Key\n@mixin structure M {{id: Integer}}\n\
         resource R {{identifiers: {{id: Key}}}}\nresource Q {{identifiers: {{id: {second}}}}}"
    ))
    .unwrap();
    let r = parse_document(&format!("{HEADER}structure S for R with [M] {{$id}}")).unwrap();
    let q = parse_document(&format!("{HEADER}structure S for Q with [M] {{$id}}")).unwrap();
    let mut files = [("r", &r), ("q", &q), ("base", &base)];
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    let conflict = |target: &str| Kind::ConflictingElision {
        member: "id".into(),
        first: "smithy.api#Integer".into(),
        second: target.into(),
    };
    let mut expected = vec![conflict("example#Key")];
    if second != "Key" {
        expected.push(conflict("smithy.api#String"));
        if reverse {
            expected.reverse();
        }
        expected.push(Kind::IncompatibleShape("example#S".into()));
    }
    assert!(
        report.diagnostics.iter().map(|d| &d.kind).eq(&expected),
        "{report:?}"
    );
}

const DIRECT_PROPERTY: &str = "resource R {properties: {used: T} operations: [O]}\n\
    operation O {input: I }\nstructure I {used: T}";
const NESTED_PROPERTY: &str = "resource R {properties: {used: String} operations: [O]}\n\
    operation O {input: I }\nstructure I {@nestedProperties data: T}";
const NESTED_ELEMENT: &str = "resource R {identifiers: {id: String} properties: {used: String} list: O}\n\
    @readonly operation O {output: Out }\nstructure Out {@nestedProperties data: Items}\n\
    list Items {member: T}";
const EXPLICIT_IDENTIFIER: &str = "resource R {identifiers: {id: T} operations: [O]}\n\
    operation O {input: I }\nstructure I {@required @resourceIdentifier(\"id\") alias: T}";
const MIXED_READ: &str = "resource R {read: O}\noperation O with [T] {}";

#[test_case(false, DIRECT_PROPERTY, "string T\nstring P", "integer P"; "property target first")]
#[test_case(true, DIRECT_PROPERTY, "string T\nstring P", "integer P"; "property target last")]
#[test_case(false, NESTED_PROPERTY, "structure T {used: String}\nstructure P {}", "structure P {x: String}"; "nested structure first")]
#[test_case(true, NESTED_PROPERTY, "structure T {used: String}\nstructure P {}", "structure P {x: String}"; "nested structure last")]
#[test_case(false, NESTED_ELEMENT, "structure T {used: String}\nstructure P {}", "structure P {x: String}"; "nested list element first")]
#[test_case(true, NESTED_ELEMENT, "structure T {used: String}\nstructure P {}", "structure P {x: String}"; "nested list element last")]
#[test_case(false, EXPLICIT_IDENTIFIER, "string T\nstring P", "integer P"; "explicit identifier target first")]
#[test_case(true, EXPLICIT_IDENTIFIER, "string T\nstring P", "integer P"; "explicit identifier target last")]
#[test_case(false, MIXED_READ, "@readonly @mixin operation T {}\noperation P {}", "operation P {input: I }\nstructure I {}"; "readonly mixin first")]
#[test_case(true, MIXED_READ, "@readonly @mixin operation T {}\noperation P {}", "operation P {input: I }\nstructure I {}"; "readonly mixin last")]
fn partial_witness_resource_binding(reverse: bool, body: &str, first: &str, second: &str) {
    let doc = |body| parse_document(&format!("{HEADER}{body}")).unwrap();
    let resource = doc(body);
    let dependency = doc(first);
    let alternative = doc(second);
    let mut files = [
        ("resource", &resource),
        ("dependency", &dependency),
        ("alternative", &alternative),
    ];
    drop(assemble(&files[..2]).unwrap());
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(error.kind, Kind::IncompatibleShape("example#P".into()));
}

#[test_case(false, "@readonly", "id"; "complete read forward")]
#[test_case(true, "@readonly", "id"; "complete read reverse")]
#[test_case(false, "", "id"; "missing readonly forward")]
#[test_case(true, "", "id"; "missing readonly reverse")]
#[test_case(false, "@readonly", "other"; "missing identifier forward")]
#[test_case(true, "@readonly", "other"; "missing identifier reverse")]
fn partial_witness_read(reverse: bool, marker: &str, field: &str) {
    let doc = |body: &str| parse_document(&format!("{HEADER}{body}")).unwrap();
    let a = doc(&format!(
        "resource R {{identifiers: {{id: String}} read: O}}\n\
        {marker} operation O {{input: I}}\nstructure I with [M] {{}}"
    ));
    let b = doc(&format!(
        "@mixin structure M {{@required {field}: String}}\nstructure P {{}}"
    ));
    let c = doc("structure P {z: String}");
    let mut files = [("a", &a), ("b", &b), ("c", &c)];
    let valid = !marker.is_empty() && field == "id";
    if valid {
        drop(assemble(&files[..2]).unwrap());
    }
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert_eq!(
        report.diagnostics.len(),
        if valid { 1 } else { 2 },
        "{report:?}"
    );
    assert_eq!(
        report.diagnostics[0].kind,
        Kind::IncompatibleShape("example#P".into())
    );
    if !valid {
        assert_eq!(
            report.diagnostics[1].kind,
            Kind::InvalidRelationship {
                property: "read",
                target: "example#O".into()
            }
        );
    }
}

#[test_case(false; "property mixin first")]
#[test_case(true; "property mixin last")]
fn partial_witness_property(reverse: bool) {
    let doc = |body: &str| parse_document(&format!("{HEADER}{body}")).unwrap();
    let a = doc(
        "resource R {properties: {used: String unused: String} operations: [O]}\n\
        operation O {input: I }\nstructure I with [M] {}",
    );
    let b = doc("@mixin structure M {used: String}\nstructure P {}");
    let c = doc("structure P {z: String}");
    let mut files = [("a", &a), ("b", &b), ("c", &c)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [conflict, unused] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(conflict.kind, Kind::IncompatibleShape("example#P".into()));
    assert_eq!(unused.kind, Kind::InvalidResourceField("unused".into()));
}

#[test_case(false; "bound repeat")]
#[test_case(true; "bound first")]
fn partial_witness_private_elision(reverse: bool) {
    let data = parse_document(
        "namespace data\n@private string Key\nresource R {identifiers: {id: Key}}\n\
         @mixin structure Fields for R {$id}",
    )
    .unwrap();
    let empty = parse_document(&format!("{HEADER}structure S {{}}")).unwrap();
    let source = format!("{HEADER}structure S for data#R with [data#Fields] {{$id}}");
    let bound = parse_document(&source).unwrap();
    let mut files = [("empty", &empty), ("bound", &bound), ("data", &data)];
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    let [privacy, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(privacy.kind, Kind::PrivateTarget("data#Key".into()));
    assert_eq!(privacy.primary.source, "bound");
    assert_eq!(&source[privacy.primary.span.clone()], "$id");
    let related = privacy.related.as_ref().unwrap();
    assert_eq!(related.source, "bound");
    assert_eq!(&source[related.span.clone()], "data#R");
    assert_eq!(conflict.kind, Kind::IncompatibleShape("example#S".into()));
}

#[test_case(false, "", "B A", &[]; "A before B")]
#[test_case(true, "", "B A", &[]; "B before A")]
#[test_case(false, "with [Base]", "B A", &["example#A", "example#B"]; "mixed A before B")]
#[test_case(true, "with [Base]", "B A", &["example#B", "example#A"]; "mixed B before A")]
#[test_case(false, "with [Base]", "B A C", &["example#A", "example#B", "example#C"]; "explicit inherited error at end")]
#[test_case(false, "with [Base]", "B C A", &["example#A", "example#C", "example#B"]; "explicit inherited error in middle")]
#[test_case(false, "with [Base]", "A C B", &["example#A", "example#C", "example#B"]; "explicit inherited error without effective reorder")]
fn preserves_first_operation_error_order(
    reverse: bool,
    parents: &str,
    repeat: &str,
    introduced: &[&str],
) {
    let doc = |body: &str| parse_document(&format!("{HEADER}{body}")).unwrap();
    let errors = doc(
        "@error(\"client\") structure A {}\n@error(\"server\") structure B {}\n\
         @error(\"client\") structure C {}\n@mixin operation Base { errors: [C] }",
    );
    let a = doc(&format!("operation O {parents} {{ errors: [A B] }}"));
    let b = doc(&format!("operation O {parents} {{ errors: [{repeat}] }}"));
    let mut files = [("errors", &errors), ("a", &a), ("b", &b)];
    if reverse {
        files.swap(1, 2);
    }
    let model = assemble(&files).unwrap();
    let ResolvedShape::Operation(op) = &model.shapes["example#O"] else {
        panic!("expected operation O");
    };
    let mut expected = ["example#A", "example#B"];
    if reverse {
        expected.reverse();
    }
    if parents.is_empty() {
        assert_eq!(op.errors, expected);
    } else {
        assert_eq!(op.errors, ["example#C", expected[0], expected[1]]);
        let IntroducedBindings::Operation(local) = &model.introduced_bindings["example#O"] else {
            panic!("expected introduced operation bindings");
        };
        assert_eq!(local, introduced);
    }
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    let output = to_idl(&model).unwrap();
    let reload = parse_document(&output["example.smithy"]).unwrap();
    assert_eq!(assemble(&[("reload", &reload)]).unwrap(), model);
}

#[test_case(false; "service before alternative P")]
#[test_case(true; "service after alternative P")]
fn preserves_independent_service_rename(reverse: bool) {
    let a = parse_document(&format!(
        "{HEADER}service S {{ operations: [O] rename: {{\"example#Item\": \"Alias\"}} }}
        operation O {{ input: Item }}
        structure Item {{}}
        operation P {{}}"
    ))
    .unwrap();
    let b = parse_document(&format!("{HEADER}operation P {{ output: Item }}")).unwrap();
    let mut files = [("a", &a), ("b", &b)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(error.kind, Kind::IncompatibleShape("example#P".into()));
}

#[test]
fn checks_every_local_edge_past_the_graph_budget() {
    let docs: Vec<_> = (0..16)
        .map(|n| {
            let name = format!("Missing{n}");
            let doc =
                parse_document(&format!("{HEADER}service S {{operations: [{name}]}}")).unwrap();
            (name, doc)
        })
        .collect();
    let files: Vec<_> = docs
        .iter()
        .map(|(name, doc)| (name.as_str(), doc))
        .collect();
    let report = assemble_with_diagnostics(&files);
    assert_eq!(report.diagnostics.len(), 2 * files.len() - 1, "{report:?}");
    for (name, _) in files {
        assert!(report.diagnostics.iter().any(|d| d.primary.source == name
            && d.kind == Kind::UnknownTarget(format!("example#{name}"))));
    }
}

#[test_case(false, "@mixin structure A with [B] {}", "@mixin structure A {}\n@mixin structure B with [A] {}"; "removed mixin edge last")]
#[test_case(true, "@mixin structure A with [B] {}", "@mixin structure A {}\n@mixin structure B with [A] {}"; "removed mixin edge first")]
#[test_case(false, "resource A {resources: [B]}", "resource A {}\nresource B {resources: [A]}"; "removed resource edge last")]
#[test_case(true, "resource A {resources: [B]}", "resource A {}\nresource B {resources: [A]}"; "removed resource edge first")]
#[test_case(false, "@input structure I {}\noperation A {input: I}\noperation B {}", "operation A {}\noperation B {input: I}"; "input moves from A to B")]
#[test_case(true, "@input structure I {}\noperation A {input: I}\noperation B {}", "operation A {}\noperation B {input: I}"; "input moves from B to A")]
fn excludes_incompatible_edges(reverse: bool, first: &str, second: &str) {
    let a = parse_document(&format!("{HEADER}{first}")).unwrap();
    let b = parse_document(&format!("{HEADER}{second}")).unwrap();
    let mut files = [("a", &a), ("b", &b)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    assert!(
        report
            .diagnostics
            .iter()
            .all(|d| matches!(d.kind, Kind::IncompatibleShape(_))),
        "{report:?}"
    );
}

#[test_case(false; "blocked mixin path before real cycle")]
#[test_case(true; "blocked mixin path after real cycle")]
fn finds_independent_mixin_cycle(reverse: bool) {
    let doc = |body: &str| parse_document(&format!("{HEADER}{body}")).unwrap();
    let plain = doc("@mixin structure A {}\n@mixin structure B {}\n@mixin structure C {}");
    let a = doc("@mixin structure A with [B, C] {}\n@mixin structure B {}");
    let b = doc("@mixin structure B with [C] {}");
    let c = doc("@mixin structure C with [A] {}");
    let mut files = [("plain", &plain), ("a", &a), ("b", &b), ("c", &c)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let cycles: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| matches!(d.kind, Kind::MixinCycle(_)))
        .collect();
    assert_eq!(cycles.len(), 1, "{report:?}");
    assert_eq!(cycles[0].primary.source, "c");
}

#[test_case(false, false; "independent resource cycle last")]
#[test_case(true, false; "independent resource cycle first")]
#[test_case(false, true; "independent service bindings last")]
#[test_case(true, true; "independent service bindings first")]
fn combines_independent_resource_files(reverse: bool, service: bool) {
    let doc = |body: &str| parse_document(&format!("{HEADER}{body}")).unwrap();
    let plain = doc("resource A {}\nresource B {}");
    let base = doc("operation O {}\nservice S {resources: [A B]}");
    let (a, b, kind) = if service {
        (
            doc("resource A {operations: [O]}"),
            doc("resource B {operations: [O]}"),
            Kind::MultipleBindings("example#O".into()),
        )
    } else {
        (
            doc("resource A {resources: [B]}"),
            doc("resource B {resources: [A]}"),
            Kind::ResourceCycle("example#A".into()),
        )
    };
    let mut files = vec![("plain", &plain), ("a", &a), ("b", &b)];
    if service {
        files.push(("base", &base));
    }
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert_eq!(
        report.diagnostics.iter().filter(|d| d.kind == kind).count(),
        1,
        "{report:?}"
    );
}

#[test_case("structure S with [data#Hidden] {}", &Kind::PrivateMixin("data#Hidden".into()), "data#Hidden"; "private parent")]
#[test_case("structure S for data#R {$id}", &Kind::PrivateResource("data#R".into()), "data#R"; "private resource")]
#[test_case("structure S with [data#Fields] {$id}", &Kind::PrivateTarget("data#Key".into()), "$id"; "private inherited target")]
#[test_case("structure S {id: data#Key}", &Kind::UnknownTarget("data#Key".into()), "data#Key"; "private explicit target")]
fn checks_visibility_on_repeated_bindings(body: &str, expected: &Kind, token: &str) {
    let data = parse_document("namespace data\n@private string Key\n@mixin structure Fields {id: Key}\n@private @mixin structure Hidden {}\n@private resource R {identifiers: {id: Key}}").unwrap();
    let first = parse_document(&format!("{HEADER}structure S {{}}")).unwrap();
    let source = format!("{HEADER}{body}");
    let repeat = parse_document(&source).unwrap();
    let files = [("first", &first), ("repeat", &repeat), ("data", &data)];
    let report = assemble_with_diagnostics(&files);
    let [privacy, incompatible] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(&privacy.kind, expected);
    assert_eq!(privacy.primary.source, "repeat");
    assert_eq!(&source[privacy.primary.span.clone()], token);
    assert_eq!(
        incompatible.kind,
        Kind::IncompatibleShape("example#S".into())
    );
    assert_eq!(assemble(&files).unwrap_err(), privacy.clone().into());
}

#[test_case(false; "elided schema first")]
#[test_case(true; "explicit schema first")]
fn validates_merged_schema_once(reverse: bool) {
    let elided = parse_document(&format!(
        "{HEADER}resource R {{identifiers: {{id: String}}}}\n@trait structure note for R {{@required $id}}"
    )).unwrap();
    let source = format!("{HEADER}structure note {{id: String}}\n@note string Name");
    let explicit = parse_document(&source).unwrap();
    let mut files = [("elided", &elided), ("explicit", &explicit)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        matches!(&error.kind, Kind::InvalidTraitValue { target, trait_id, reason }
        if target == "example#Name" && trait_id == "example#note" && reason.contains("missing required member id"))
    );
    assert_eq!(error.primary.source, "explicit");
    assert_eq!(&source[error.primary.span.clone()], "@note");
}

#[test_case(false; "required elision first")]
#[test_case(true; "recommended explicit first")]
fn conflicts_link_both_member_declarations(reverse: bool) {
    let elided = parse_document(&format!(
        "{HEADER}resource R {{identifiers: {{id: String}}}}\nstructure S for R {{@required $id}}"
    ))
    .unwrap();
    let explicit =
        parse_document(&format!("{HEADER}structure S {{@recommended id: String}}")).unwrap();
    let mut files = [("elided", &elided), ("explicit", &explicit)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        matches!(&error.kind, Kind::ConflictingTraits { target, .. } if target == "example#S$id")
    );
    assert_eq!(error.primary.source, files[1].0);
    assert_eq!(error.related.as_ref().unwrap().source, files[0].0);
}

#[test_case(false, include_str!("../../fixtures/reconcile/extended.json"); "inherited first")]
#[test_case(true, include_str!("../../fixtures/reconcile/reversed.json"); "restated first")]
fn matches_java_effective_service_and_data(reverse: bool, java: &str) {
    let base = parse_document(include_str!("../../fixtures/reconcile/bases.smithy")).unwrap();
    let inherited =
        parse_document(include_str!("../../fixtures/reconcile/inherited.smithy")).unwrap();
    let restated =
        parse_document(include_str!("../../fixtures/reconcile/restated.smithy")).unwrap();
    let protocol =
        parse_document(include_str!("../../fixtures/protocol-index/indexed.smithy")).unwrap();
    let mut files = [
        ("base", &base),
        ("inherited", &inherited),
        ("restated", &restated),
        ("protocol", &protocol),
    ];
    if reverse {
        files.reverse();
    }
    let model = assemble(&files).unwrap();
    assert_eq!(model, from_json_ast(java).unwrap());
    // Protocol trait object keys differ in order; the binding provenance must not.
    assert_eq!(from_json_ast(&to_json_ast(&model).unwrap()).unwrap(), model);
    assert_eq!(
        model.traits["example#Result$count"]["smithy.protocols#idx"],
        MetadataValue::Number("1".into())
    );
    assert_eq!(
        model.traits["example#Result$count"]["smithy.api#default"],
        MetadataValue::Number("1".into())
    );
}

#[test_case(false; "import first")]
#[test_case(true; "qualified first")]
fn matches_java_merged_traits_and_targets(reverse: bool) {
    let imported =
        parse_document(include_str!("../../fixtures/reconcile/imported.smithy")).unwrap();
    let qualified =
        parse_document(include_str!("../../fixtures/reconcile/qualified.smithy")).unwrap();
    let types = parse_document(include_str!("../../fixtures/reconcile/types.smithy")).unwrap();
    let mut files = [
        ("imported", &imported),
        ("qualified", &qualified),
        ("types", &types),
    ];
    if reverse {
        files.reverse();
    }
    let model = assemble(&files).unwrap();
    assert_eq!(
        to_json_ast(&model).unwrap(),
        include_str!("../../fixtures/reconcile/model.json")
    );
}

#[test_case("structure S { z: String a: Integer }", "structure S { a: Integer z: String }"; "structure")]
#[test_case("map S { value: Integer key: String }", "map S { key: String value: Integer }"; "map")]
#[test_case("union S { z: String a: Unit }", "union S { a: Unit z: String }"; "union")]
#[test_case("enum S { Z A }", "enum S { A Z }"; "enum")]
#[test_case("intEnum S { Z = 1\nA = 2\n}", "intEnum S { A = 2\nZ = 1\n}"; "int enum")]
fn preserves_first_member_order(left: &str, right: &str) {
    let a = parse_document(&format!("{HEADER}{left}")).unwrap();
    let b = parse_document(&format!("{HEADER}{right}")).unwrap();
    let forward = assemble(&[("a", &a), ("b", &b)]).unwrap();
    let reverse = assemble(&[("b", &b), ("a", &a)]).unwrap();
    assert_eq!(forward, assemble(&[("a", &a)]).unwrap());
    assert_eq!(reverse, assemble(&[("b", &b)]).unwrap());
    assert_ne!(forward.shapes, reverse.shapes);
}

#[test_case(false, ""; "valid map first")]
#[test_case(true, ""; "duplicate key first")]
#[test_case(false, " with [M]"; "valid mixed map first")]
#[test_case(true, " with [M]"; "duplicate mixed key first")]
fn compares_map_member_multiplicity(reverse: bool, mixin: &str) {
    let text = format!("{HEADER}map S{mixin} {{key: String value: String}}");
    let parents = parse_document(&format!(
        "{HEADER}@mixin map M {{key: String value: String}}"
    ))
    .unwrap();
    let valid = parse_document(&text).unwrap();
    let mut malformed = valid.clone();
    let members = malformed
        .statements
        .iter_mut()
        .find_map(|statement| {
            if let rusty_smithy_ast::StatementKind::Shape(shape) = &mut statement.kind
                && let rusty_smithy_ast::ShapeKind::Map { members, .. } = &mut shape.kind
            {
                return Some(members);
            }
            None
        })
        .unwrap();
    members[1].name.value = "key".into();
    let mut files = [("valid", &valid), ("malformed", &malformed)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&[files[0], files[1], ("parents", &parents)]);
    assert!(report.model.is_none());
    if mixin.is_empty() {
        let error = report
            .diagnostics
            .iter()
            .find(|error| error.kind == Kind::IncompatibleShape("example#S".into()))
            .unwrap();
        assert_eq!(error.primary.source, files[1].0);
        assert_eq!(error.related.as_ref().unwrap().source, files[0].0);
    } else {
        assert!(assemble(&[("valid", &valid), ("parents", &parents)]).is_ok());
    }
    let duplicate = report
        .diagnostics
        .iter()
        .find(|error| {
            error.kind == Kind::MemberCaseConflict("example#S$key".into(), "example#S$key".into())
        })
        .unwrap();
    assert_eq!(duplicate.primary.source, "malformed");
    assert_eq!(&text[duplicate.primary.span.clone()], "value");
    let related = duplicate.related.as_ref().unwrap();
    assert_eq!(related.source, "malformed");
    assert_eq!(&text[related.span.clone()], "key");
}

#[test_case("", r#","version":"""#; "empty version preserved")]
#[test_case("1", r#","version":"1""#; "nonempty version preserved")]
fn normalizes_service_versions_across_formats(version: &str, expected_field: &str) {
    let doc = parse_document(&format!("{HEADER}service S {{version: \"{version}\"}}")).unwrap();
    let decoded = from_json_ast(&format!(
        r#"{{"smithy":"2.0","shapes":{{"example#S":{{"type":"service","version":"{version}"}}}}}}"#
    ))
    .unwrap();
    assert_eq!(decoded, assemble(&[("idl", &doc)]).unwrap());
    assert_eq!(
        to_json_ast(&decoded).unwrap(),
        format!(
            r#"{{"smithy":"2.0","shapes":{{"example#S":{{"type":"service"{expected_field}}}}}}}"#
        )
    );
}

#[test_case("", r#","version":"""#; "empty public version")]
#[test_case("1", r#","version":"1""#; "nonempty public version")]
fn normalizes_service_versions_in_both_writers(version: &str, expected_field: &str) {
    let json = r#"{"smithy":"2.0","shapes":{"example#S":{"type":"service"}}}"#;
    let mut model = from_json_ast(json).unwrap();
    let ResolvedShape::Service(service) = model.shapes.get_mut("example#S").unwrap() else {
        panic!("expected service");
    };
    service.version = Some(version.into());
    let written = to_json_ast(&model).unwrap();
    assert_eq!(
        written,
        json.replace(r#""service""#, &format!(r#""service"{expected_field}"#))
    );
    let canonical = from_json_ast(&written).unwrap();
    assert_eq!(to_json_ast(&canonical).unwrap(), written);
    let files = to_idl(&model).unwrap();
    let source = &files["example.smithy"];
    assert!(source.contains("\n    version:"));
    let doc = parse_document(source).unwrap();
    assert_eq!(assemble(&[("idl", &doc)]).unwrap(), canonical);
}

#[test_case(false; "empty version first")]
#[test_case(true; "omitted version first")]
fn rejects_empty_and_omitted_versions(reverse: bool) {
    let empty = parse_document(&format!("{HEADER}service S {{version: \"\"}}")).unwrap();
    let omitted = parse_document(&format!("{HEADER}service S {{}}")).unwrap();
    let mut files = [("empty", &empty), ("omitted", &omitted)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert_eq!(
        report.diagnostics[0].kind,
        Kind::IncompatibleShape("example#S".into())
    );
}

#[test_case(false; "omitted mixin version first")]
#[test_case(true; "empty mixin version first")]
fn rejects_distinct_service_overlays(reverse: bool) {
    let omitted = parse_document(&format!("{HEADER}@mixin service A {{version: \"1\"}}\n@mixin service B {{}}\nservice S with [A B] {{}}")).unwrap();
    let empty = parse_document(&format!(
        "{HEADER}@mixin service B {{version: \"\"}}\nservice S with [A B] {{version: \"1\"}}"
    ))
    .unwrap();
    let mut files = [("omitted", &omitted), ("empty", &empty)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    assert!(
        report
            .diagnostics
            .iter()
            .any(|d| d.kind == Kind::IncompatibleShape("example#B".into())),
        "{report:?}"
    );
}

#[test_case("a"; "same filename")]
#[test_case("b"; "different filenames")]
fn repeated_document_has_one_inline_input_owner(second: &str) {
    let doc = parse_document(&format!("{HEADER}operation O {{input := {{}}}}")).unwrap();
    let expected = assemble(&[("a", &doc), (second, &doc.clone())]).unwrap();
    assert_eq!(assemble(&[("a", &doc), (second, &doc)]).unwrap(), expected);
}

#[test_case("operation O {}\noperation P {}\nservice S {operations: [O P]}", "service S {operations: [example#P O]}"; "service operation set")]
#[test_case("operation O {}\noperation P {}\nresource S {operations: [O P]}", "resource S {operations: [P example#O]}"; "resource operation set")]
#[test_case("@mixin structure M { x: String }\nstructure S with [M] {}", "structure S with [M example#M] {}"; "repeated parent")]
#[test_case("structure S { x: Integer = 1\n}", "structure S { x: Integer }"; "assignment merges like a trait")]
#[test_case("structure S { x: Integer = 1\n}", "structure S { @default(1) x: Integer }"; "assignment and annotation")]
#[test_case("resource R {identifiers: {id: String}}\nstructure S for R {$id}", "structure S {id: smithy.api#String}"; "resource elision and explicit target")]
#[test_case("resource R {identifiers: {id: String}}\nresource Q {identifiers: {id: String}}\nstructure S for R {$id}", "structure S for Q {$id}"; "distinct bindings with equal targets")]
#[test_case("@mixin structure M {id: String}\nstructure S with [M] {$id}", "structure S with [example#M] {id: String}"; "mixin elision and explicit target")]
#[test_case("resource R {identifiers: {id: String}}\n@mixin structure M for R {$id}\nstructure S with [M] {$id}", "structure S with [M] {id: String}"; "transitive resource elision")]
fn keeps_effective_definition_in_both_orders(original: &str, equivalent: &str) {
    let first = parse_document(&format!("{HEADER}{original}")).unwrap();
    let second = parse_document(&format!("{HEADER}{equivalent}")).unwrap();
    let expected = assemble(&[("first", &first)]).unwrap();
    assert_eq!(
        assemble(&[("first", &first), ("second", &second)]).unwrap(),
        expected
    );
    assert_eq!(
        assemble(&[("second", &second), ("first", &first)]).unwrap(),
        expected
    );
}

#[test_case("string S", "integer S"; "simple kind")]
#[test_case("structure S { x: String }", "union S { x: String }"; "aggregate kind")]
#[test_case("structure S { x: String }", "structure S {}"; "missing member")]
#[test_case("structure S { x: String }", "structure S { y: String }"; "member identity")]
#[test_case("list S { member: String }", "list S { member: Integer }"; "list target")]
#[test_case("use a#T\nstructure S { x: T }", "use b#T\nstructure S { x: T }"; "file local imports")]
#[test_case("use b#T\nstructure S { x: T }", "use a#T\nstructure S { x: T }"; "reversed imports")]
#[test_case("operation S {}", "operation S { input: I }\nstructure I {}"; "operation input")]
#[test_case("operation S {}", "operation S { errors: [E] }\n@error(\"client\") structure E {}"; "operation errors")]
#[test_case("service S {version: \"1\"}", "service S {version: \"2\"}"; "service version")]
#[test_case("operation O {}\n@mixin service Base {version: \"1\" operations: [O]}\nservice S with [Base] {}", "service S with [Base] {version: \"\" operations: [O]}"; "empty version overrides inherited service version")]
#[test_case("service S {version: \"\"}", "service S {version: \"2\"}"; "empty version differs from nonempty")]
#[test_case("use a#O\nservice S {operations: [O]}", "use b#O\nservice S {operations: [O]}"; "service target imports")]
#[test_case("service S {resources: [R]}\nresource R {}", "service S {}"; "service resources")]
#[test_case("service S {version: \"\" operations: [a#O]}", "service S {}"; "empty version does not hide changed edges")]
#[test_case("use a#T\nresource S {identifiers: {id: T}}", "use b#T\nresource S {identifiers: {id: T}}"; "resource identifier imports")]
#[test_case("@idempotent operation O {}\nresource S {put: O}", "resource S {delete: O}"; "resource lifecycle roles")]
#[test_case("use a#M\nstructure S with [M] {}", "use b#M\nstructure S with [M] {}"; "different parents identical members")]
#[test_case("structure S with [a#M] {}", "structure S { x: String }"; "missing parent")]
#[test_case("structure S { x: String }", "structure S with [a#M] {}"; "added parent")]
#[test_case("structure S with [a#M b#M] {}", "structure S with [b#M a#M] {}"; "parent precedence")]
#[test_case("use a#R\nstructure S for R {$id}", "use b#R\nstructure S for R {$id}"; "different resources from file imports")]
#[test_case("use b#R\nstructure S for R {$id}", "use a#R\nstructure S for R {$id}"; "different resources reversed")]
#[test_case("structure S for a#R {$id}", "structure S {id: b#T}"; "wrong explicit target")]
#[test_case("structure S {id: b#T}", "structure S for a#R {$id}"; "wrong elided target")]
fn reports_both_incompatible_names(left: &str, right: &str) {
    let first = format!("{HEADER}{left}");
    let second = format!("{HEADER}{right}");
    let a = parse_document(&first).unwrap();
    let b = parse_document(&second).unwrap();
    let definitions = |namespace| {
        parse_document(&format!("$version: \"2.0\"\nnamespace {namespace}\nstring T\nresource R {{identifiers: {{id: T}}}}\n@readonly operation O {{}}\n@mixin structure M {{ x: String }}")).unwrap()
    };
    let one = definitions("a");
    let two = definitions("b");
    let report = assemble_with_diagnostics(&[("a", &a), ("b", &b), ("one", &one), ("two", &two)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(error.kind, Kind::IncompatibleShape("example#S".into()));
    assert_eq!(error.primary.source, "b");
    assert_eq!(&second[error.primary.span.clone()], "S");
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "a");
    assert_eq!(&first[related.span.clone()], "S");
}

#[test]
fn counts_dedicated_io_once_and_resolves_operation_defaults() {
    let a = parse_document(&format!(
        "{HEADER}@input structure I {{}}\noperation S {{ input: I }}"
    ))
    .unwrap();
    let b = parse_document(&format!(
        "{HEADER}operation S {{ output: Unit input: example#I }}"
    ))
    .unwrap();
    assert_eq!(
        assemble(&[("a", &a), ("b", &b)]).unwrap(),
        assemble(&[("a", &a)]).unwrap()
    );
}

#[test_case(false; "documented input first")]
#[test_case(true; "required member first")]
fn reconciles_repeated_inline_io(reverse: bool) {
    let documented = parse_document(&format!(
        "{HEADER}operation O {{ input := @documentation(\"request\") {{x: String}} output := {{}} }}"
    ))
    .unwrap();
    let required = parse_document(&format!(
        "{HEADER}operation O {{ input := {{@required x: smithy.api#String}} output := {{}} }}"
    ))
    .unwrap();
    let mut files = [("documented", &documented), ("required", &required)];
    if reverse {
        files.reverse();
    }
    let model = assemble(&files).unwrap();
    assert_eq!(
        model,
        from_json_ast(
            r#"{"smithy":"2.0","shapes":{
                "example#O":{"type":"operation","input":{"target":"example#OInput"},"output":{"target":"example#OOutput"}},
                "example#OInput":{"type":"structure","traits":{"smithy.api#documentation":"request","smithy.api#input":{}},
                    "members":{"x":{"target":"smithy.api#String","traits":{"smithy.api#required":{}}}}},
                "example#OOutput":{"type":"structure","traits":{"smithy.api#output":{}},"members":{}}
            }}"#
        )
        .unwrap()
    );
}

#[test_case("String", "Integer"; "string input first")]
#[test_case("Integer", "String"; "integer input first")]
fn rejects_incompatible_repeated_inline_io(first: &str, second: &str) {
    let input = |target| {
        parse_document(&format!("{HEADER}operation O {{input := {{x: {target}}}}}")).unwrap()
    };
    let report = assemble_with_diagnostics(&[("first", &input(first)), ("second", &input(second))]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(error.kind, Kind::IncompatibleShape("example#OInput".into()));
    assert_eq!(error.primary.source, "second");
    assert_eq!(error.related.as_ref().unwrap().source, "first");
}

#[test]
fn appends_trait_arrays_once_per_declaration() {
    let a = parse_document(&format!("{HEADER}@tags([\"a\"]) string S")).unwrap();
    let b = parse_document(&format!("{HEADER}@tags([\"b\"]) string S")).unwrap();
    let model = assemble(&[("a", &a), ("b", &b)]).unwrap();
    assert_eq!(
        model.traits["example#S"]["smithy.api#tags"],
        MetadataValue::Array(vec![
            MetadataValue::String("a".into()),
            MetadataValue::String("b".into()),
        ])
    );
}

#[test_case("@documentation(\"one\") string S", "@documentation(\"two\") string S", "example#S"; "root trait")]
#[test_case("enum S { A = \"one\"\n}", "enum S { A = \"two\"\n}", "example#S$A"; "member value")]
#[test_case("@default(1) integer S", "@default(2) integer S", "example#S"; "root default")]
#[test_case("structure S { x: Integer = 1\n}", "structure S { @default(2) x: Integer }", "example#S$x"; "member default")]
fn locates_trait_conflicts(left: &str, right: &str, expected: &str) {
    let a = parse_document(&format!("{HEADER}{left}")).unwrap();
    let b = parse_document(&format!("{HEADER}{right}")).unwrap();
    let report = assemble_with_diagnostics(&[("a", &a), ("b", &b)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(matches!(&error.kind, Kind::TraitConflict { target, .. } if target == expected));
    assert_eq!(error.primary.source, "b");
    assert_eq!(error.related.as_ref().unwrap().source, "a");
}

#[test_case("structure S with [Fields] { x: String, X: String }", true; "restated inherited member")]
#[test_case("structure S with [Fields] { X: String, x: String }", true; "restatement last")]
#[test_case("structure S with [Fields] { X: String }", false; "local member")]
#[test_case("@mixin structure Other { X: String }\nstructure S with [Fields Other] {}", false; "second parent")]
fn rejects_case_collisions_after_inheritance(body: &str, restated: bool) {
    let base =
        parse_document("$version: \"2.0\"\nnamespace base\n@mixin structure Fields { x: String }")
            .unwrap();
    let doc = parse_document(&format!("{HEADER}use base#Fields\n{body}")).unwrap();
    let report = assemble_with_diagnostics(&[("base", &base), ("consumer", &doc)]);
    assert!(report.model.is_none());
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert!(
        matches!(&error.kind, Kind::MemberCaseConflict(a,b) if a.eq_ignore_ascii_case("example#S$x") && a.eq_ignore_ascii_case(b))
    );
    let related = error.related.as_ref().unwrap();
    assert_eq!(error.primary.source == related.source, restated);
    assert_ne!(&error.primary, related);
}

#[test_case("@mixin ", false; "mixin empty first")]
#[test_case("@mixin ", true; "mixin collision first")]
#[test_case("", false; "nonmixin empty first")]
#[test_case("", true; "nonmixin collision first")]
fn diagnoses_case_collisions_on_composed_repeats(marker: &str, reverse: bool) {
    let parent = format!("{HEADER}{marker}structure M {{ x: String }}");
    let collision = format!("{HEADER}structure S with [M] {{ X: String }}");
    let base = parse_document(&parent).unwrap();
    let empty = parse_document(&format!("{HEADER}structure S with [M] {{}}")).unwrap();
    let explicit = parse_document(&collision).unwrap();
    let mut files = [("empty", &empty), ("explicit", &explicit), ("base", &base)];
    if reverse {
        files.swap(0, 1);
    }

    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let [error, incompatible] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        incompatible.kind,
        Kind::IncompatibleShape("example#S".into())
    );
    if marker.is_empty() {
        assert_eq!(error.kind, Kind::NotAMixin("example#M".into()));
    } else {
        assert_eq!(
            error.kind,
            Kind::MemberCaseConflict("example#S$X".into(), "example#S$x".into())
        );
        assert_eq!(error.primary.source, "explicit");
        assert_eq!(&collision[error.primary.span.clone()], "X");
        let related = error.related.as_ref().unwrap();
        assert_eq!(related.source, "base");
        assert_eq!(&parent[related.span.clone()], "x");
    }
    let first = assemble(&files).unwrap_err();
    assert_eq!(first.source, error.primary.source);
    assert_eq!(first.span, error.primary.span);
    assert_eq!(first.message, error.kind.to_string());
}

#[test]
fn locates_case_collision_in_repeats_own_transitive_parent() {
    let parent = format!("{HEADER}@mixin structure Root {{ x: String }}");
    let root = parse_document(&parent).unwrap();
    let first = parse_document(&format!("{HEADER}structure S {{}}")).unwrap();
    let collision = format!(
        "{HEADER}@mixin structure M with [Root] {{}}\nstructure S with [M] {{ X: String }}"
    );
    let repeated = parse_document(&collision).unwrap();
    let report =
        assemble_with_diagnostics(&[("first", &first), ("repeat", &repeated), ("root", &root)]);

    let [error, incompatible] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        incompatible.kind,
        Kind::IncompatibleShape("example#S".into())
    );
    assert_eq!(
        error.kind,
        Kind::MemberCaseConflict("example#S$X".into(), "example#S$x".into())
    );
    assert_eq!(error.primary.source, "repeat");
    assert_eq!(&collision[error.primary.span.clone()], "X");
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "root");
    assert_eq!(&parent[related.span.clone()], "x");
}

#[test_case("@mixin ", false; "valid mixin on repeat")]
#[test_case("@mixin ", true; "valid mixin first")]
#[test_case("", false; "unmarked parent on repeat")]
#[test_case("", true; "unmarked parent first")]
fn diagnoses_repeats_with_distinct_parents(marker: &str, reverse: bool) {
    let empty = format!("{HEADER}{marker}structure M {{x: String}}\nstructure S {{}}");
    let with_parent = format!("{HEADER}structure S with [M] {{$x}}");
    let a = parse_document(&empty).unwrap();
    let b = parse_document(&with_parent).unwrap();
    let mut files = [("empty", &a), ("with_parent", &b)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let expected = Kind::IncompatibleShape("example#S".into());
    let first = if marker.is_empty() {
        let [missing, invalid, incompatible] = report.diagnostics.as_slice() else {
            panic!("{report:?}")
        };
        assert_eq!(missing.kind, Kind::MissingElision("x".into()));
        assert_eq!(incompatible.kind, expected);
        assert_eq!(invalid.kind, Kind::NotAMixin("example#M".into()));
        assert_eq!(invalid.primary.source, "with_parent");
        assert_eq!(&with_parent[invalid.primary.span.clone()], "M");
        let parent = invalid.related.as_ref().unwrap();
        assert_eq!(parent.source, "empty");
        assert_eq!(&empty[parent.span.clone()], "M");
        missing
    } else {
        let [incompatible] = report.diagnostics.as_slice() else {
            panic!("{report:?}")
        };
        assert_eq!(incompatible.kind, expected);
        incompatible
    };
    let error = assemble(&files).unwrap_err();
    assert_eq!(error.source, first.primary.source);
    assert_eq!(error.span, first.primary.span);
    assert_eq!(error.message, first.kind.to_string());
}

#[test_case("structure S {}", "structure S with [M N] {}", "N", false; "conflicting parents on repeat")]
#[test_case("structure S {}", "structure S with [M N] {}", "N", true; "conflicting parents first")]
#[test_case("structure S with [M] {}", "structure S with [M] {x: Integer}", "M", false; "incompatible inherited override")]
#[test_case("structure S with [M] {}", "structure S with [M] {x: Integer}", "M", true; "incompatible inherited override first")]
#[test_case("structure S with [M] {$x}", "structure S with [M] {x: Integer}", "M", false; "wrong restated mixin target")]
fn locates_mixin_conflicts_in_repeated_definitions(
    other: &str,
    bad: &str,
    parent: &str,
    conflict_first: bool,
) {
    let base =
        format!("{HEADER}@mixin structure M {{x: String}}\n@mixin structure N {{x: Integer}}");
    let source = format!("{HEADER}{bad}");
    let parents = parse_document(&base).unwrap();
    let conflict = parse_document(&source).unwrap();
    let other = parse_document(&format!("{HEADER}{other}")).unwrap();
    let mut files = [
        ("other", &other),
        ("conflict", &conflict),
        ("base", &parents),
    ];
    if conflict_first {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    let [error, incompatible] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(error.kind, Kind::MixinConflict("example#S$x".into()));
    assert_eq!(error.primary.source, "conflict");
    assert_eq!(&source[error.primary.span.clone()], parent);
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "base");
    assert_eq!(&base[related.span.clone()], parent);
    assert_eq!(
        incompatible.kind,
        Kind::IncompatibleShape("example#S".into())
    );
    let first = assemble(&files).unwrap_err();
    assert_eq!(first.source, error.primary.source);
    assert_eq!(first.span, error.primary.span);
    assert_eq!(first.message, error.kind.to_string());
}

#[test_case("with [M] {x: Integer}", "with [N M] {}"; "local conflict before inherited conflict")]
#[test_case("with [N M] {}", "with [M] {x: Integer}"; "inherited conflict before local conflict")]
#[test_case("with [M] {x: Integer}", "with [M] {x: Boolean}"; "same participants with different targets")]
#[test_case("with [M] {x: Boolean}", "with [M] {x: Integer}"; "same participants with different targets reversed")]
#[test_case("with [N M] {}", "with [P M] {}"; "different mixins with the same targets")]
fn preserves_distinct_repeated_mixin_conflicts(first: &str, second: &str) {
    let base = parse_document(&format!(
        "{HEADER}@mixin structure M {{x: String}}\n@mixin structure N {{x: Boolean}}\n@mixin structure P {{x: Boolean}}"
    ))
    .unwrap();
    let first = format!("{HEADER}structure S {first}");
    let second = format!("{HEADER}structure S {second}");
    let a = parse_document(&first).unwrap();
    let b = parse_document(&second).unwrap();
    let files = [("a", &a), ("b", &b), ("base", &base)];
    let report = assemble_with_diagnostics(&files);
    let [first_error, second_error, incompatible] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    for (index, (error, source)) in [(first_error, first), (second_error, second)]
        .into_iter()
        .enumerate()
    {
        assert_eq!(error.kind, Kind::MixinConflict("example#S$x".into()));
        assert_eq!(error.primary.source, files[index].0);
        assert_eq!(&source[error.primary.span.clone()], "M");
        assert_eq!(error.related.as_ref().unwrap().source, "base");
    }
    assert_eq!(
        incompatible.kind,
        Kind::IncompatibleShape("example#S".into())
    );
}

#[test]
fn reports_identical_conflicts_once_when_only_repeats_fail() {
    let base = parse_document(&format!(
        "{HEADER}@mixin structure M {{x: String}}\n@mixin structure N {{x: Boolean}}\nstructure S {{}}"
    ))
    .unwrap();
    let repeat = parse_document(&format!("{HEADER}structure S with [N M] {{}}")).unwrap();
    let report =
        assemble_with_diagnostics(&[("base", &base), ("first", &repeat), ("second", &repeat)]);
    let [conflict, first, second] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(conflict.kind, Kind::MixinConflict("example#S$x".into()));
    assert_eq!(conflict.primary.source, "first");
    for error in [first, second] {
        assert_eq!(error.kind, Kind::IncompatibleShape("example#S".into()));
    }
}

#[test_case("M N", "", "", false, false; "same conflicting parents forward")]
#[test_case("M N", "", "", true, false; "same conflicting parents reverse")]
#[test_case("M", "x: Integer", "x: smithy.api#Integer", false, false; "same failed override forward")]
#[test_case("M", "x: Integer", "x: smithy.api#Integer", true, false; "same failed override reverse")]
#[test_case("M N", "x: Boolean", "x: Integer", false, true; "masked overrides forward")]
#[test_case("M N", "x: Boolean", "x: Integer", true, true; "masked overrides reverse")]
fn compares_overrides_after_a_shared_conflict(
    parents: &str,
    left: &str,
    right: &str,
    reverse: bool,
    incompatible: bool,
) {
    let doc = |body: &str| parse_document(&format!("{HEADER}{body}")).unwrap();
    let base = doc("@mixin structure M {x: String}\n@mixin structure N {x: Integer}");
    let a = doc(&format!("structure S with [{parents}] {{{left}}}"));
    let b = doc(&format!("structure S with [{parents}] {{{right}}}"));
    let mut files = [("a", &a), ("b", &b), ("base", &base)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [conflict, rest @ ..] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(conflict.kind, Kind::MixinConflict("example#S$x".into()));
    assert_eq!(conflict.primary.source, if reverse { "b" } else { "a" });
    assert_eq!(conflict.related.as_ref().unwrap().source, "base");
    assert_eq!(rest.len(), usize::from(incompatible), "{report:?}");
    if incompatible {
        assert_eq!(rest[0].kind, Kind::IncompatibleShape("example#S".into()));
    }
}

#[test]
fn distinguishes_failed_overrides_before_recovering_the_inherited_target() {
    let base = parse_document(&format!(
        "{HEADER}@mixin structure M {{x: String}}\nstructure S with [M] {{}}"
    ))
    .unwrap();
    let repeat =
        |target| parse_document(&format!("{HEADER}structure S with [M] {{x: {target}}}")).unwrap();
    let a = repeat("Integer");
    let b = repeat("Boolean");
    let report = assemble_with_diagnostics(&[("base", &base), ("a", &a), ("b", &b), ("again", &a)]);
    let conflicts: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| matches!(d.kind, Kind::MixinConflict(_)))
        .map(|d| d.primary.source.as_str())
        .collect();
    assert_eq!(conflicts, ["a", "b"]);
    assert_eq!(report.diagnostics.len(), 5);
}

#[test]
fn links_member_case_conflicts_between_later_declarations() {
    let doc = |members| parse_document(&format!("{HEADER}structure S {{{members}}}")).unwrap();
    let report = assemble_with_diagnostics(&[
        ("empty", &doc("")),
        ("lower", &doc("x: String")),
        ("upper", &doc("X: String")),
    ]);
    let case = report
        .diagnostics
        .iter()
        .find(|d| matches!(d.kind, Kind::MemberCaseConflict(..)))
        .unwrap();
    assert_eq!(case.primary.source, "upper");
    assert_eq!(case.related.as_ref().unwrap().source, "lower");
}

#[test_case("String", false; "equivalent forward")]
#[test_case("String", true; "equivalent reversed")]
#[test_case("Integer", false; "incompatible forward")]
#[test_case("Integer", true; "incompatible reversed")]
fn compares_composed_definitions_after_unrelated_cycle(target: &str, reverse: bool) {
    let a = parse_document(&format!(
        "{HEADER}@mixin structure Base {{z: String}}\n@mixin structure M with [Base] {{}}\nstructure S with [M] {{x: String}}"
    ))
    .unwrap();
    let b = parse_document(&format!(
        "{HEADER}structure S with [M] {{z: String, x: {target}}}"
    ))
    .unwrap();
    let cycle = parse_document(&format!(
        "{HEADER}@mixin structure Loop with [Bridge] {{}}\n@mixin structure Bridge with [Loop] {{}}"
    ))
    .unwrap();
    let mut files = [("a", &a), ("b", &b), ("cycle", &cycle)];
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    let (error, remaining) = report.diagnostics.split_first().unwrap();
    assert_eq!(error.kind, Kind::MixinCycle("example#Bridge".into()));
    assert_eq!(error.primary.source, "cycle");
    if target == "String" {
        assert!(assemble(&files[..2]).is_ok());
        assert!(remaining.is_empty(), "{report:?}");
    } else {
        let [incompatible] = remaining else {
            panic!("{report:?}");
        };
        assert_eq!(
            incompatible.kind,
            Kind::IncompatibleShape("example#S".into())
        );
        assert_eq!(incompatible.primary.source, files[1].0);
        assert_eq!(incompatible.related.as_ref().unwrap().source, files[0].0);
    }
}

#[test_case(false; "inherited first")]
#[test_case(true; "explicit first")]
fn locates_case_collision_across_composed_definitions(reverse: bool) {
    let base = format!("{HEADER}@mixin structure M {{x: String}}");
    let parent = parse_document(&base).unwrap();
    let inherited = parse_document(&format!("{HEADER}structure S with [M] {{}}")).unwrap();
    let explicit = format!("{HEADER}structure S {{X: String}}");
    let local = parse_document(&explicit).unwrap();
    let mut files = [
        ("inherited", &inherited),
        ("local", &local),
        ("base", &parent),
    ];
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    let [case, incompatible] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        case.kind,
        Kind::MemberCaseConflict("example#S$X".into(), "example#S$x".into())
    );
    assert_eq!(case.primary.source, "local");
    assert_eq!(&explicit[case.primary.span.clone()], "X");
    let related = case.related.as_ref().unwrap();
    assert_eq!(related.source, "base");
    assert_eq!(&base[related.span.clone()], "x");
    assert_eq!(
        incompatible.kind,
        Kind::IncompatibleShape("example#S".into())
    );
}

#[test_case("", false; "invalid read on repeat")]
#[test_case("", true; "invalid read first")]
#[test_case("@mixin ", false; "mixin binding on repeat")]
#[test_case("@mixin ", true; "mixin binding first")]
fn checks_repeated_resource_bindings(marker: &str, reverse: bool) {
    let plain = parse_document(&format!(
        "{HEADER}operation O {{}}\n{marker}resource R {{}}"
    ))
    .unwrap();
    let source = format!("{HEADER}{marker}resource R {{ read: O }}");
    let bound = parse_document(&source).unwrap();
    let mut files = [("plain", &plain), ("bound", &bound)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [incompatible, binding] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        incompatible.kind,
        Kind::IncompatibleShape("example#R".into())
    );
    let expected = if marker.is_empty() {
        Kind::InvalidRelationship {
            property: "read",
            target: "example#O".into(),
        }
    } else {
        Kind::MixinResource("example#R".into())
    };
    assert_eq!(binding.kind, expected);
    assert_eq!(binding.primary.source, "bound");
    assert_eq!(&source[binding.primary.span.clone()], "O");
}

#[test_case("service S", "operations: [Missing]", "S", false, false; "service edge on repeat")]
#[test_case("service S", "operations: [Missing]", "S", true, false; "service edge on first")]
#[test_case("resource R", "read: Missing", "R", false, false; "resource edge on repeat")]
#[test_case("resource R", "read: Missing", "R", true, false; "resource edge on first")]
#[test_case("service S", "operations: [Missing]", "S", true, true; "shared invalid edge")]
fn locates_invalid_repeated_entity_edges(
    declaration: &str,
    edge: &str,
    name: &str,
    reverse: bool,
    shared: bool,
) {
    let first = format!(
        "{HEADER}{declaration} {{{}}}",
        if shared { edge } else { "" }
    );
    let bad = format!("{HEADER}{declaration} {{{edge}}}");
    let a = parse_document(&first).unwrap();
    let b = parse_document(&bad).unwrap();
    let mut files = [("a", &a), ("b", &b)];
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    assert_eq!(
        report.diagnostics.len(),
        if shared { 1 } else { 2 },
        "{report:?}"
    );
    let error = report
        .diagnostics
        .iter()
        .find(|error| error.kind == Kind::UnknownTarget("example#Missing".into()))
        .unwrap_or_else(|| panic!("{report:?}"));
    assert_eq!(error.primary.source, "b");
    assert_eq!(&bad[error.primary.span.clone()], "Missing");
    assert!(error.related.is_none());
    if !shared {
        assert!(
            report
                .diagnostics
                .iter()
                .any(|error| { error.kind == Kind::IncompatibleShape(format!("example#{name}")) })
        );
    }
}

#[test_case("", false; "rename on repeat")]
#[test_case("", true; "rename on first")]
#[test_case(r#"rename: {"example#Missing": "Alias"} operations: [O]"#, false; "shared rename failure across different closures")]
fn locates_invalid_repeated_rename(first: &str, reverse: bool) {
    let first = format!("{HEADER}operation O {{}}\nservice S {{{first}}}");
    let bad = format!("{HEADER}service S {{rename: {{\"example#Missing\": \"Alias\"}}}}");
    let a = parse_document(&first).unwrap();
    let b = parse_document(&bad).unwrap();
    let mut files = [("a", &a), ("b", &b)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let mut errors = report
        .diagnostics
        .iter()
        .filter(|error| error.kind == Kind::InvalidRename("example#Missing".into()));
    let error = errors.next().unwrap_or_else(|| panic!("{report:?}"));
    assert!(errors.next().is_none());
    let (source, text) = if first.contains("rename") {
        ("a", &first)
    } else {
        ("b", &bad)
    };
    assert_eq!(error.primary.source, source);
    assert!(text[error.primary.span.clone()].contains("example#Missing"));
    assert!(error.related.is_none());
}

#[test_case(false; "repeat drops renamed shape from closure")]
#[test_case(true; "repeat restores renamed shape to closure")]
fn validates_rename_against_its_own_service_closure(reverse: bool) {
    let base = format!(
        "{HEADER}string Item\nstructure Input {{value: Item}}\noperation O {{input: Input}}"
    );
    let valid =
        format!("{HEADER}service S {{operations: [O] rename: {{\"example#Item\": \"Alias\"}}}}");
    let bad = format!("{HEADER}service S {{rename: {{\"example#Item\": \"Alias\"}}}}");
    let base = parse_document(&base).unwrap();
    let a = parse_document(&valid).unwrap();
    let b = parse_document(&bad).unwrap();
    let mut files = [("valid", &a), ("bad", &b)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&[files[0], files[1], ("base", &base)]);
    let mut errors = report
        .diagnostics
        .iter()
        .filter(|error| error.kind == Kind::InvalidRename("example#Item".into()));
    let error = errors.next().unwrap_or_else(|| panic!("{report:?}"));
    assert!(errors.next().is_none());
    assert_eq!(error.primary.source, "bad");
    assert!(bad[error.primary.span.clone()].contains("example#Item"));
}

#[test_case(false, true; "cyclic resources together last")]
#[test_case(true, true; "cyclic resources together first")]
#[test_case(false, false; "exclusive resource edges forward")]
#[test_case(true, false; "exclusive resource edges reversed")]
fn replaces_resource_documents_atomically(reverse: bool, cyclic: bool) {
    let edge = "resources: [B]";
    let (left, right) = if cyclic { ("", edge) } else { (edge, "") };
    let a = parse_document(&format!("{HEADER}resource A {{{left}}}\nresource B {{}}")).unwrap();
    let b = parse_document(&format!(
        "{HEADER}resource A {{{right}}}\nresource B {{resources: [A]}}"
    ))
    .unwrap();
    let mut files = [("a", &a), ("b", &b)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let cycles: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| matches!(d.kind, Kind::ResourceCycle(_)))
        .collect();
    assert_eq!(cycles.len(), usize::from(cyclic), "{report:?}");
    assert_eq!(report.diagnostics.len(), 2 + cycles.len());
    if cyclic {
        assert_eq!(cycles[0].primary.source, "b");
    }
}

#[test_case(false; "resource gains service operation")]
#[test_case(true; "resource loses service operation")]
fn rechecks_service_bindings_after_resource_change(reverse: bool) {
    let a = parse_document(&format!(
        "{HEADER}service S {{operations: [O] resources: [R]}}\noperation O {{}}\nresource R {{}}"
    ))
    .unwrap();
    let b = parse_document(&format!("{HEADER}resource R {{operations: [O]}}")).unwrap();
    let mut files = [("empty", &a), ("bound", &b)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [incompatible, multiple] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        incompatible.kind,
        Kind::IncompatibleShape("example#R".into())
    );
    assert_eq!(multiple.kind, Kind::MultipleBindings("example#O".into()));
}

#[test_case(false, true; "independent mixin edges last")]
#[test_case(true, true; "independent mixin edges first")]
#[test_case(false, false; "exclusive mixin edges forward")]
#[test_case(true, false; "exclusive mixin edges reversed")]
fn checks_compatible_mixin_documents(reverse: bool, independent: bool) {
    let plain = parse_document(&format!(
        "{HEADER}@mixin structure A {{}}\n@mixin structure B {{}}"
    ))
    .unwrap();
    let (a, b) = if independent {
        ("", "")
    } else {
        ("@mixin structure A {}", "@mixin structure B {}")
    };
    let left = parse_document(&format!("{HEADER}@mixin structure A with [B] {{}}\n{b}")).unwrap();
    let right = parse_document(&format!("{HEADER}@mixin structure B with [A] {{}}\n{a}")).unwrap();
    let mut files = [("plain", &plain), ("left", &left), ("right", &right)];
    if reverse {
        if independent {
            files.reverse();
        } else {
            files.swap(1, 2);
        }
    }
    let report = assemble_with_diagnostics(&files);
    let cycles = report
        .diagnostics
        .iter()
        .filter(|d| matches!(d.kind, Kind::MixinCycle(_)))
        .count();
    assert_eq!(cycles, usize::from(independent), "{report:?}");
    assert_eq!(report.diagnostics.len(), 2 + cycles);
}

#[test_case(false, ""; "cyclic parent and first declaration together")]
#[test_case(true, ""; "cyclic parent and repeated declaration together")]
#[test_case(false, "$x"; "cyclic elision forward")]
#[test_case(true, "$x"; "cyclic elision reverse")]
fn repeating_a_cyclic_mixin_excludes_its_parent(reverse: bool, member: &str) {
    let a = format!("{HEADER}@mixin structure A with [B] {{{member}}}");
    let with_parent = format!("{a}\n@mixin structure B with [A] {{x: String}}");
    let repeat = parse_document(&a).unwrap();
    let base = parse_document(&with_parent).unwrap();
    let mut files = [("base", &base), ("repeat", &repeat)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [cycle, rest @ ..] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        rest.len(),
        if member.is_empty() { 0 } else { 2 },
        "{report:?}"
    );
    assert!(
        rest.iter()
            .all(|d| d.kind == Kind::MissingElision("x".into()))
    );
    assert_eq!(cycle.kind, Kind::MixinCycle("example#A".into()));
    assert_eq!(cycle.primary.source, "base");
    assert_eq!(&with_parent[cycle.primary.span.clone()], "A");
}

#[test_case("", false; "cycle on repeat")]
#[test_case("", true; "cycle on first")]
#[test_case("resources: [C D]", false; "shared cycle across different edges")]
fn locates_repeated_resource_cycles(first: &str, reverse: bool) {
    let base = format!("{HEADER}resource C {{resources: [R]}}\nresource D {{}}");
    let common = parse_document(&base).unwrap();
    let first = format!("{HEADER}resource R {{{first}}}");
    let bad = format!("{HEADER}resource R {{resources: [C]}}");
    let a = parse_document(&first).unwrap();
    let b = parse_document(&bad).unwrap();
    let mut files = [("a", &a), ("b", &b), ("base", &common)];
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    assert!(report.model.is_none());
    let mut errors = report
        .diagnostics
        .iter()
        .filter(|error| error.kind == Kind::ResourceCycle("example#C".into()));
    let error = errors.next().unwrap_or_else(|| panic!("{report:?}"));
    assert!(errors.next().is_none());
    let (source, text) = if first.contains("[C D]") {
        ("a", &first)
    } else {
        ("b", &bad)
    };
    assert_eq!(error.primary.source, source);
    assert_eq!(&text[error.primary.span.clone()], "C");
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "base");
    assert_eq!(&base[related.span.clone()], "C");
}

#[test_case("input", false; "repeat introduces a second input owner")]
#[test_case("input", true; "first declaration introduces a second input owner")]
#[test_case("output", false; "repeat introduces a second output owner")]
fn counts_distinct_dedicated_io_owners(role: &str, reverse: bool) {
    let base = format!("{HEADER}@{role} structure I {{}}\noperation O {{{role}: I}}");
    let empty = format!("{HEADER}operation P {{}}");
    let bound = format!("{HEADER}operation P {{{role}: I}}");
    let a = parse_document(&base).unwrap();
    let b = parse_document(&empty).unwrap();
    let c = parse_document(&bound).unwrap();
    let mut repeats = [("empty", &b), ("bound", &c)];
    if reverse {
        repeats.reverse();
    }
    let report = assemble_with_diagnostics(&[("base", &a), repeats[0], repeats[1], ("again", &c)]);
    assert!(report.model.is_none());
    let mut errors = report
        .diagnostics
        .iter()
        .filter(|error| error.kind == Kind::ReusedOperationIo("example#I".into()));
    let error = errors.next().unwrap_or_else(|| panic!("{report:?}"));
    assert!(errors.next().is_none());
    assert_eq!(error.primary.source, "bound");
    assert_eq!(&bound[error.primary.span.clone()], "I");
    let related = error.related.as_ref().unwrap();
    assert_eq!(related.source, "base");
    assert_eq!(&base[related.span.clone()], "I");
}

#[test_case("M", "", false; "self cycle on repeat")]
#[test_case("M", "", true; "self cycle first")]
#[test_case("Bridge", "@mixin structure Bridge with [M] {}", false; "indirect cycle on repeat")]
#[test_case("Bridge", "@mixin structure Bridge with [M] {}", true; "indirect cycle first")]
fn diagnoses_cycles_in_repeated_mixins(parent: &str, extra: &str, reverse: bool) {
    let common = parse_document(&format!("{HEADER}{extra}")).unwrap();
    let plain = format!("{HEADER}@mixin structure M {{}}");
    let cyclic = format!("{HEADER}@mixin structure M with [{parent}] {{}}");
    let a = parse_document(&plain).unwrap();
    let b = parse_document(&cyclic).unwrap();
    let mut files = [("plain", &a), ("cyclic", &b), ("base", &common)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [cycle, incompatible] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(cycle.kind, Kind::MixinCycle(format!("example#{parent}")));
    assert_eq!(cycle.primary.source, "cyclic");
    assert_eq!(&cyclic[cycle.primary.span.clone()], parent);
    assert_eq!(
        incompatible.kind,
        Kind::IncompatibleShape("example#M".into())
    );
}

#[test_case(false, "A"; "two cyclic replacements")]
#[test_case(true, "A"; "two cyclic originals")]
#[test_case(false, "A, B"; "replacement closes two cycles")]
#[test_case(true, "A, B"; "original closes two cycles")]
fn diagnoses_cycle_spanning_two_declarations_in_one_file(reverse: bool, parents: &str) {
    let plain = parse_document(&format!(
        "{HEADER}@mixin structure A {{}}\n@mixin structure B {{}}"
    ))
    .unwrap();
    let source = format!(
        "{HEADER}@mixin structure A with [B] {{}}\n@mixin structure B with [{parents}] {{}}"
    );
    let cyclic = parse_document(&source).unwrap();
    let mut files = [("plain", &plain), ("cyclic", &cyclic)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let cycles: Vec<_> = report
        .diagnostics
        .iter()
        .filter(|d| matches!(d.kind, Kind::MixinCycle(_)))
        .collect();
    let expected: Vec<_> = parents.split(", ").collect();
    assert_eq!(cycles.len(), expected.len(), "{report:?}");
    assert_eq!(report.diagnostics.len(), expected.len() + 2);
    for (cycle, parent) in cycles.iter().zip(expected) {
        assert_eq!(cycle.primary.source, "cyclic");
        assert_eq!(&source[cycle.primary.span.clone()], parent);
        assert_eq!(cycle.kind, Kind::MixinCycle(format!("example#{parent}")));
    }
}

#[test_case(false; "valid elision first")]
#[test_case(true; "conflicting elision first")]
fn diagnoses_conflicting_resource_elision_in_repeats(reverse: bool) {
    let base = parse_document(&format!(
        "{HEADER}resource R {{identifiers: {{x: String}}}}\n@mixin structure M {{x: Integer}}"
    ))
    .unwrap();
    let valid = parse_document(&format!("{HEADER}structure S with [M] {{$x}}")).unwrap();
    let source = format!("{HEADER}structure S for R with [M] {{$x}}");
    let conflict = parse_document(&source).unwrap();
    let mut files = [("valid", &valid), ("conflict", &conflict), ("base", &base)];
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    let [error, ..] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert!(report.model.is_none());
    assert_eq!(
        error.kind,
        Kind::ConflictingElision {
            member: "x".into(),
            first: "smithy.api#Integer".into(),
            second: "smithy.api#String".into(),
        }
    );
    assert_eq!(error.primary.source, "conflict");
    assert_eq!(&source[error.primary.span.clone()], "$x");
    assert_eq!(error.related.as_ref().unwrap().source, "base");
}

const INDIRECT: &str = "@mixin structure A with [Unknown] {}\nstructure B with [A] {}";
const UNRESOLVED: &str = "@mixin(localTraits: [Unknown]) structure A {}\n\
    @mixin(localTraits: [Unknown]) union B {x: String}";

#[test_case(false, INDIRECT; "accepted ancestry first")]
#[test_case(true, INDIRECT; "rejected ancestry first")]
#[test_case(false, UNRESOLVED; "same kind unresolved first")]
#[test_case(true, UNRESOLVED; "wrong kind unresolved first")]
fn unknown_ancestry_is_local_to_each_declarations_accepted_parents(reverse: bool, parents: &str) {
    let base = parse_document(&format!("{HEADER}{parents}")).unwrap();
    let accepted = parse_document(&format!("{HEADER}structure S with [A] {{$x}}")).unwrap();
    let source = format!("{HEADER}structure S with [B] {{$x}}");
    let rejected = parse_document(&source).unwrap();
    let mut files = [
        ("base", &base),
        ("accepted", &accepted),
        ("rejected", &rejected),
    ];
    if reverse {
        files.swap(1, 2);
    }
    let report = assemble_with_diagnostics(&files);
    let mut missing = report
        .diagnostics
        .iter()
        .filter(|d| d.kind == Kind::MissingElision("x".into()));
    let error = missing.next().unwrap_or_else(|| panic!("{report:?}"));
    assert_eq!(error.primary.source, "rejected");
    assert_eq!(&source[error.primary.span.clone()], "$x");
    assert!(missing.next().is_none(), "{report:?}");
}

#[test_case(false, "Integer"; "matching ambiguous overrides forward")]
#[test_case(true, "Integer"; "matching ambiguous overrides reverse")]
#[test_case(false, "Boolean"; "different ambiguous overrides forward")]
#[test_case(true, "Boolean"; "different ambiguous overrides reverse")]
fn ambiguous_resource_overrides_preserve_both_targets(reverse: bool, property: &str) {
    let base = parse_document(&format!(
        "{HEADER}@mixin structure M {{id: Long}}\n\
         resource R {{identifiers: {{id: String}} properties: {{id: Integer}}}}\n\
         resource Q {{identifiers: {{id: String}} properties: {{id: {property}}}}}"
    ))
    .unwrap();
    let r = parse_document(&format!("{HEADER}structure S for R with [M] {{$id}}")).unwrap();
    let q = parse_document(&format!("{HEADER}structure S for Q with [M] {{$id}}")).unwrap();
    let mut files = [("r", &r), ("q", &q), ("base", &base)];
    if reverse {
        files.swap(0, 1);
    }
    let report = assemble_with_diagnostics(&files);
    assert_eq!(
        report
            .diagnostics
            .iter()
            .filter(|d| matches!(d.kind, Kind::ConflictingElision { .. }))
            .count(),
        2,
        "{report:?}"
    );
    assert_eq!(
        report
            .diagnostics
            .iter()
            .any(|d| d.kind == Kind::IncompatibleShape("example#S".into())),
        property != "Integer",
        "{report:?}"
    );
}

#[test]
fn rejects_elision_without_the_repeats_own_parent() {
    let first = parse_document(&format!(
        "{HEADER}@mixin structure M {{x: String}}\nstructure S with [M] {{$x}}"
    ))
    .unwrap();
    let source = format!("{HEADER}structure S {{$x}}");
    let repeated = parse_document(&source).unwrap();
    let error = assemble(&[("first", &first), ("repeat", &repeated)]).unwrap_err();
    assert_eq!(error.message, Kind::MissingElision("x".into()).to_string());
    assert_eq!(error.source, "repeat");
    assert_eq!(&source[error.span], "$x");
}

#[test_case(false; "elision in repeated declaration")]
#[test_case(true; "elision in first declaration")]
fn unresolved_private_mixin_cannot_supply_repeated_elision(reverse: bool) {
    let shared = parse_document(
        "namespace shared\n@private @mixin(localTraits: [Missing]) structure Hidden { id: String }",
    )
    .unwrap();
    let plain = parse_document(&format!("{HEADER}structure S with [shared#Hidden] {{}}")).unwrap();
    let source = format!("{HEADER}structure S with [shared#Hidden] {{$id}}");
    let elided = parse_document(&source).unwrap();
    let mut files = [("shared", &shared), ("plain", &plain), ("elided", &elided)];
    if reverse {
        files.swap(1, 2);
    }
    let report = assemble_with_diagnostics(&files);
    let [marker, missing, private, conflict] = report.diagnostics.as_slice() else {
        panic!("{report:?}");
    };
    assert_eq!(
        marker.kind,
        Kind::UnknownTraitValueTarget("shared#Missing".into())
    );
    assert_eq!(missing.kind, Kind::MissingElision("id".into()));
    assert_eq!(missing.primary.source, "elided");
    assert_eq!(&source[missing.primary.span.clone()], "$id");
    assert_eq!(private.kind, Kind::PrivateMixin("shared#Hidden".into()));
    assert_eq!(private.primary.source, files[1].0);
    assert_eq!(conflict.kind, Kind::IncompatibleShape("example#S".into()));
}

#[test_case(1; "single consumer")]
#[test_case(50; "fifty equivalent consumers")]
fn retains_inherited_member_documentation_with_repeats(count: usize) {
    let documentation = "Inherited member documentation.";
    let base = parse_document(&format!(
        "{HEADER}@mixin structure M {{ @documentation(\"{documentation}\") x: String }}"
    ))
    .unwrap();
    let source = format!("{HEADER}structure S with [M] {{}}");
    let consumers: Vec<_> = (0..count)
        .map(|_| parse_document(&source).unwrap())
        .collect();
    let names: Vec<_> = (0..count)
        .map(|index| format!("consumer-{index}"))
        .collect();
    let mut files: Vec<_> = names.iter().map(String::as_str).zip(&consumers).collect();
    files.push(("base", &base));

    let model = assemble(&files).unwrap();
    assert!(matches!(
        &model.traits["example#S$x"]["smithy.api#documentation"],
        MetadataValue::String(value) if value == documentation
    ));
}

#[test_case("Example\nstring s", "Example#s"; "namespace and name")]
#[test_case("example\nstring s", "example#s"; "name only")]
fn compares_full_ids_without_case(body: &str, later: &str) {
    let a = parse_document(&format!("{HEADER}string S")).unwrap();
    let b = parse_document(&format!("$version: \"2.0\"\nnamespace {body}")).unwrap();
    let report = assemble_with_diagnostics(&[("a", &a), ("b", &b)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        Kind::ShapeCaseCollision(later.into(), "example#S".into())
    );
    assert_eq!(error.related.as_ref().unwrap().source, "a");
}

#[test_case("structure S { a: String A: String }"; "structure members")]
#[test_case("enum S { a A }"; "enum members")]
fn locates_case_colliding_members(body: &str) {
    let source = format!("{HEADER}{body}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("file", &doc)]);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(
        error.kind,
        Kind::MemberCaseConflict("example#S$A".into(), "example#S$a".into())
    );
    assert_eq!(&source[error.primary.span.clone()], "A");
    assert_eq!(&source[error.related.as_ref().unwrap().span.clone()], "a");
}

#[test_case("Smithy.Api", "string", &Kind::ShapeCaseCollision("Smithy.Api#string".into(), "smithy.api#String".into()); "public prelude")]
#[test_case("smithy.api", "traitdiffrule", &Kind::ShapeCaseCollision("smithy.api#traitdiffrule".into(), "smithy.api#TraitDiffRule".into()); "private prelude")]
fn rejects_reserved_id(namespace: &str, name: &str, expected: &Kind) {
    let source = format!("$version: \"2.0\"\nnamespace {namespace}\nstring {name}");
    let doc = parse_document(&source).unwrap();
    let report = assemble_with_diagnostics(&[("file", &doc)]);
    assert!(report.model.is_none());
    assert_eq!(&report.diagnostics[0].kind, expected);
}

#[test_case("example\nstring S", "example\nstring s",
    r#""example#S":{"type":"string"},"example#s":{"type":"string"}"#,
    &Kind::ShapeCaseCollision("example#s".into(), "example#S".into()); "case colliding roots")]
#[test_case("Example\nstring S", "example\nstring s",
    r#""Example#S":{"type":"string"},"example#s":{"type":"string"}"#,
    &Kind::ShapeCaseCollision("example#s".into(), "Example#S".into()); "case colliding namespaces")]
#[test_case("example\nstructure S { x: String }", "example\nstructure S { x: String X: String }",
    r#""example#S":{"type":"structure","members":{"x":{"target":"smithy.api#String"},"X":{"target":"smithy.api#String"}}}"#,
    &Kind::MemberCaseConflict("example#S$X".into(), "example#S$x".into()); "case colliding members")]
#[test_case("example", "Smithy.Api\nstring string", r#""Smithy.Api#string":{"type":"string"}"#,
    &Kind::ShapeCaseCollision("Smithy.Api#string".into(), "smithy.api#String".into()); "case colliding prelude")]
fn interchange_rejects_invalid_declaration_identities(
    first: &str,
    second: &str,
    shapes: &str,
    expected: &Kind,
) {
    let parse = |body| parse_document(&format!("$version: \"2.0\"\nnamespace {body}")).unwrap();
    let a = parse(first);
    let b = parse(second);
    let message = expected.to_string();
    assert_eq!(
        assemble(&[("first", &a), ("second", &b)])
            .unwrap_err()
            .message,
        message
    );
    assert_eq!(
        from_json_ast(&format!(r#"{{"smithy":"2.0","shapes":{{{shapes}}}}}"#)).unwrap_err(),
        if second.starts_with("Smithy.Api\n") {
            "invalid user shape ID: Smithy.Api#string".into()
        } else {
            message
        }
    );
}

#[test_case("smithy.protocols"; "protocol model")]
#[test_case("smithy.example"; "examples")]
#[test_case("smithy.api.extra"; "separate namespace")]
fn permits_other_namespaces(namespace: &str) {
    let source = format!("$version: \"2.0\"\nnamespace {namespace}\nstring String");
    let doc = parse_document(&source).unwrap();
    let model = assemble(&[("file", &doc)]).unwrap();
    assert!(model.shapes.contains_key(&format!("{namespace}#String")));
}

#[test_case(false; "inline first")]
#[test_case(true; "explicit first")]
fn rejects_even_equivalent_generated_name_collisions(reverse: bool) {
    let api = parse_document(&format!("{HEADER}operation O {{ input := {{}} }}")).unwrap();
    let types = parse_document(&format!("{HEADER}structure OInput {{}}")).unwrap();
    let mut files = [("api", &api), ("types", &types)];
    if reverse {
        files.reverse();
    }
    let report = assemble_with_diagnostics(&files);
    let [error] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(error.kind, Kind::DuplicateShape("example#OInput".into()));
    assert_eq!(error.primary.source, files[1].0);
    assert_eq!(error.related.as_ref().unwrap().source, files[0].0);
}

#[test_case("$operationOutputSuffix: \"Input\"", "operation O {output := {}}"; "different roles")]
#[test_case("$operationInputSuffix: \"nput\"", "operation OI {input := {}}"; "different operations")]
fn rejects_colliding_inline_io(control: &str, body: &str) {
    let a = parse_document(&format!("{HEADER}operation O {{input := {{}}}}")).unwrap();
    let b = parse_document(&format!("{control}\n{HEADER}{body}")).unwrap();
    let error = assemble(&[("first", &a), ("second", &b)]).unwrap_err();
    assert_eq!(
        error.message,
        Kind::DuplicateShape("example#OInput".into()).to_string()
    );
    assert_eq!(error.source, "second");
}

#[test]
fn rejects_same_file_repeated_inline_operation() {
    let doc = parse_document(&format!(
        "{HEADER}operation O {{input := {{}}}}\noperation O {{input := {{}}}}"
    ))
    .unwrap();
    let report = assemble_with_diagnostics(&[("file", &doc)]);
    assert!(report.model.is_none());
    let [operation] = report.diagnostics.as_slice() else {
        panic!("{report:?}")
    };
    assert_eq!(operation.kind, Kind::DuplicateShape("example#O".into()));
}
